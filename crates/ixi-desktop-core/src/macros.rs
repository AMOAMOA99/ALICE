//! Исполнитель макросов: шаги по порядку, каждый через мост инструментов.
//!
//! Макрос — записанный человеком список шагов `{tool, args}`. Хранилище
//! (`ixi-memory`) принимает только инструменты из списка безопасной
//! автоматизации и отклоняет секреты в аргументах; здесь ещё раз:
//!
//! * список проверяется **при запуске**, а не только при записи;
//! * каждый шаг идёт через мост и матрицу разрешений ([`ToolRunner`]),
//!   инструмент с высоким риском без человека не выполняется;
//! * после шага смотрится его итог: первый сбой **останавливает** макрос,
//!   дальнейшие шаги не выполняются на неверном состоянии;
//! * весь запуск ограничен по времени, а итог по шагам возвращается целиком.
//!
//! Откат: автоматического «сделать как было» нет. Файловые шаги записывают
//! операции в журнал менеджера и отменяются командой `file.undo`; отчёт
//! подсказывает это, если такие шаги уже выполнены.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ixi_memory::feature_store::SAFE_AUTOMATION_TOOLS;
use ixi_memory::MemoryDb;
use serde_json::{json, Value};

use crate::scheduler::ToolRunner;

/// Верхняя граница числа шагов (то же, что при записи).
const MAX_STEPS: usize = 50;
/// Верхняя граница времени всего запуска.
const RUN_LIMIT: Duration = Duration::from_secs(600);

/// Что умеет выполнять шаги: мост в бою, подделка в тестах.
pub(crate) trait StepExecutor {
    /// Выполнить инструмент; `Ok` — текст результата, `Err` — причина сбоя.
    fn run(&self, tool: &str, args: &Value) -> Result<String, String>;
}

impl StepExecutor for ToolRunner {
    fn run(&self, tool: &str, args: &Value) -> Result<String, String> {
        ToolRunner::run(self, tool, args)
    }
}

/// Итог одного шага.
#[derive(Clone, Debug)]
pub(crate) struct StepReport {
    pub tool: String,
    pub ok: bool,
    pub detail: String,
}

/// Итог запуска макроса.
#[derive(Clone, Debug)]
pub(crate) struct MacroReport {
    pub macro_id: String,
    pub name: String,
    pub total: usize,
    pub steps: Vec<StepReport>,
    /// Почему остановились до конца; `None` — дошли до конца.
    pub stopped: Option<String>,
}

impl MacroReport {
    /// Все шаги выполнены без сбоев.
    pub(crate) fn ok(&self) -> bool {
        self.stopped.is_none() && self.steps.len() == self.total && self.steps.iter().all(|s| s.ok)
    }

    /// Короткий итог для ленты событий и журнала запусков.
    pub(crate) fn summary(&self) -> String {
        let done = self.steps.iter().filter(|step| step.ok).count();
        match &self.stopped {
            None => format!(
                "макрос «{}»: выполнено шагов {done} из {}",
                self.name, self.total
            ),
            Some(reason) => {
                let mut text = format!(
                    "макрос «{}» остановлен: {reason}; выполнено шагов {done} из {}",
                    self.name, self.total
                );
                if self
                    .steps
                    .iter()
                    .any(|step| step.ok && step.tool.starts_with("file."))
                {
                    text.push_str(". Файловые шаги отменяются командой file.undo");
                }
                text
            }
        }
    }

    /// Полный отчёт для интерфейса.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "macroId": self.macro_id,
            "name": self.name,
            "ok": self.ok(),
            "total": self.total,
            "completed": self.steps.iter().filter(|step| step.ok).count(),
            "stopped": self.stopped,
            "summary": self.summary(),
            "steps": self.steps.iter().map(|step| json!({
                "tool": step.tool,
                "ok": step.ok,
                "detail": step.detail,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Запустить сохранённый макрос по идентификатору.
///
/// # Errors
/// Макроса нет, он выключен, шаги повреждены или не собрался мост.
/// Сбои самих шагов в `Err` не попадают: они в [`MacroReport::stopped`].
pub(crate) fn run_macro(db: &Arc<MemoryDb>, id: &str) -> Result<MacroReport, String> {
    let item = db
        .user_macro(id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Макрос не найден".to_string())?;
    if !item.enabled {
        return Err("Макрос выключен: включите его, чтобы запускать".to_string());
    }
    let steps = item
        .steps
        .as_array()
        .ok_or_else(|| "Шаги макроса повреждены".to_string())?;
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(format!("Макрос должен содержать от 1 до {MAX_STEPS} шагов"));
    }
    let runner = ToolRunner::new(db)?;
    Ok(run_steps(
        &runner,
        &item.id,
        &item.name,
        steps,
        Instant::now() + RUN_LIMIT,
    ))
}

/// Выполнить шаги по порядку до первого сбоя или до срока.
pub(crate) fn run_steps(
    executor: &dyn StepExecutor,
    macro_id: &str,
    name: &str,
    steps: &[Value],
    deadline: Instant,
) -> MacroReport {
    let mut report = MacroReport {
        macro_id: macro_id.to_string(),
        name: name.to_string(),
        total: steps.len(),
        steps: Vec::new(),
        stopped: None,
    };
    for (index, step) in steps.iter().enumerate() {
        let number = index + 1;
        if Instant::now() >= deadline {
            report.stopped = Some(format!("шаг {number}: превышено время запуска"));
            break;
        }
        let tool = step.get("tool").and_then(Value::as_str).unwrap_or_default();
        let args = step.get("args").filter(|value| value.is_object());
        let (Some(args), true) = (args, !tool.is_empty()) else {
            report.stopped = Some(format!("шаг {number}: нет tool или args"));
            break;
        };
        if !SAFE_AUTOMATION_TOOLS.contains(&tool) {
            report.stopped = Some(format!(
                "шаг {number}: инструмент «{tool}» вне списка безопасной автоматизации"
            ));
            break;
        }
        match executor.run(tool, args) {
            Ok(detail) => report.steps.push(StepReport {
                tool: tool.to_string(),
                ok: true,
                detail,
            }),
            Err(reason) => {
                report.steps.push(StepReport {
                    tool: tool.to_string(),
                    ok: false,
                    detail: reason.clone(),
                });
                report.stopped = Some(format!("шаг {number} ({tool}): {reason}"));
                break;
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        calls: Mutex<Vec<String>>,
        fail_on: Option<&'static str>,
    }

    impl StepExecutor for Fake {
        fn run(&self, tool: &str, _args: &Value) -> Result<String, String> {
            self.calls.lock().unwrap().push(tool.to_string());
            if self.fail_on == Some(tool) {
                Err("не вышло".to_string())
            } else {
                Ok("ок".to_string())
            }
        }
    }

    fn steps(tools: &[&str]) -> Vec<Value> {
        tools
            .iter()
            .map(|tool| json!({"tool": tool, "args": {}}))
            .collect()
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn runs_every_step_in_order() {
        let fake = Fake {
            calls: Mutex::new(Vec::new()),
            fail_on: None,
        };
        let report = run_steps(
            &fake,
            "m1",
            "Утро",
            &steps(&["volume.set", "file.list"]),
            far(),
        );
        assert!(report.ok(), "{}", report.summary());
        assert_eq!(*fake.calls.lock().unwrap(), vec!["volume.set", "file.list"]);
        assert!(report.summary().contains("2 из 2"));
        assert_eq!(report.to_json()["completed"], 2);
    }

    #[test]
    fn first_failure_stops_the_macro() {
        let fake = Fake {
            calls: Mutex::new(Vec::new()),
            fail_on: Some("file.move"),
        };
        let report = run_steps(
            &fake,
            "m",
            "Уборка",
            &steps(&["file.mkdir", "file.move", "file.trash"]),
            far(),
        );
        assert!(!report.ok());
        assert_eq!(
            *fake.calls.lock().unwrap(),
            vec!["file.mkdir", "file.move"],
            "третий шаг не запускается"
        );
        let summary = report.summary();
        assert!(
            summary.contains("шаг 2") && summary.contains("1 из 3"),
            "{summary}"
        );
        assert!(summary.contains("file.undo"), "{summary}");
    }

    #[test]
    fn tools_outside_the_allowlist_never_reach_the_executor() {
        let fake = Fake {
            calls: Mutex::new(Vec::new()),
            fail_on: None,
        };
        for tool in ["proc.terminate", "service.control", "ui.keys", "file.write"] {
            let report = run_steps(&fake, "m", "Плохой", &steps(&["volume.set", tool]), far());
            assert!(!report.ok(), "{tool}");
        }
        assert_eq!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| *c != "volume.set")
                .count(),
            0
        );
    }

    #[test]
    fn malformed_steps_and_expired_deadline_stop_cleanly() {
        let fake = Fake {
            calls: Mutex::new(Vec::new()),
            fail_on: None,
        };
        let bad = vec![json!({"tool": "volume.set"})];
        assert!(run_steps(&fake, "m", "x", &bad, far()).stopped.is_some());
        let late = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let report = run_steps(&fake, "m", "x", &steps(&["volume.set"]), late);
        assert!(report.stopped.unwrap().contains("время запуска"));
        assert!(fake.calls.lock().unwrap().is_empty());
    }
}
