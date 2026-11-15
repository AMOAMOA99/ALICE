//! Инструменты расписания: создать, включить, показать.
//!
//! До этого расписание умел заводить только человек через интерфейс: у
//! модели не было ни одного инструмента, и «напоминай мне каждый день в
//! девять» кончалось словами вместо дела. Здесь три инструмента, и все они
//! работают с той же базой и тем же `ixi_memory::schedule_store`, что и окно
//! «Расписания»: второго хранилища и второго планировщика нет.
//!
//! # Почему создание и включение — два шага
//!
//! [`save_schedule_draft`] сохраняет задание **выключенным**, а включает его
//! отдельный [`ScheduleEnableTool`] с высоким риском: включённое расписание
//! срабатывает без человека и переживает перезапуск. Модель может ошибиться в
//! дне недели или во времени — черновик это видно и можно поправить, а
//! включение требует подтверждения человека. Тот же порядок, что у окна.
//!
//! # Что умеет действие
//!
//! Только `notify`: напоминание в ленту событий. `tool` и `macro` сознательно
//! не выдаются: unattended-запуск инструментов без человека — отдельное
//! решение с отдельным списком безопасных действий, и расширять его «заодно»
//! нельзя.
//!
//! [`save_schedule_draft`]: ixi_memory::MemoryDb::save_schedule_draft

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_memory::schedule_store::parse_spec;
use ixi_memory::MemoryDb;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;
use ixi_tools::contract::{
    ContractedTool, InputSchema, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
use ixi_tools::parse_args;

/// Разрешения инструментов расписания.
///
/// Чтение и запись разделены: показать расписания можно и там, где создавать
/// новое нельзя.
pub const SCHEDULE_PERMISSIONS: [&str; 2] = ["schedule.read", "schedule.write"];

/// Имена инструментов расписания — один список для моста и тестов.
pub const SCHEDULE_TOOLS: [&str; 3] = ["schedule.create", "schedule.enable", "schedule.list"];

/// Сколько ждать открытие базы: полный `integrity_check` не мгновенный.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Создать расписание.
pub struct ScheduleCreateTool {
    db_path: PathBuf,
}

impl ScheduleCreateTool {
    /// Инструмент над базой памяти по пути `db_path`.
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }

    /// Имя инструмента.
    pub const NAME: &'static str = "schedule.create";
}

/// Включить или выключить расписание.
pub struct ScheduleEnableTool {
    db_path: PathBuf,
}

impl ScheduleEnableTool {
    /// Инструмент над базой памяти по пути `db_path`.
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }

    /// Имя инструмента.
    pub const NAME: &'static str = "schedule.enable";
}

/// Показать расписания.
pub struct ScheduleListTool {
    db_path: PathBuf,
}

impl ScheduleListTool {
    /// Инструмент над базой памяти по пути `db_path`.
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }

    /// Имя инструмента.
    pub const NAME: &'static str = "schedule.list";
}

/// Все три инструмента над одной базой.
pub fn schedule_contracted_tools(
    db_path: impl Into<PathBuf>,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    let db_path = db_path.into();
    vec![
        std::sync::Arc::new(ScheduleCreateTool::new(db_path.clone())),
        std::sync::Arc::new(ScheduleEnableTool::new(db_path.clone())),
        std::sync::Arc::new(ScheduleListTool::new(db_path)),
    ]
}

// ─── общие помощники ────────────────────────────────────────────────────────

/// Упаковка будущего в единый `OperationResult`.
fn boxed<F>(fut: F) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>
where
    F: Future<Output = Result<OperationResult<String>, OperationResult<String>>> + Send + 'static,
{
    Box::pin(async move {
        match fut.await {
            Ok(value) => value,
            Err(failure) => failure,
        }
    })
}

/// Разбор аргументов; пустая строка — пустой объект.
///
/// `schedule.list` не требует полей, и модель вправе не прислать ничего.
#[allow(clippy::result_large_err)]
fn arguments(raw: &str) -> Result<Map<String, Value>, OperationResult<String>> {
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    parse_args(raw).map_err(|error| OperationResult::failure("аргументы повреждены", error))
}

/// Непустое строковое поле.
fn text(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Целое поле: число или строка с цифрами в начале («15 мин»).
///
/// Схема отдаёт поля строками, и модель нередко пишет единицы измерения
/// вместе с числом. Отказ на «15 минут» был бы отказом на верный ответ.
fn integer(args: &Map<String, Value>, key: &str) -> Option<i64> {
    match args.get(key)? {
        Value::Number(number) => number.as_i64(),
        Value::String(raw) => {
            let digits: String = raw
                .trim()
                .chars()
                .take_while(|symbol| symbol.is_ascii_digit() || *symbol == '-')
                .collect();
            digits.parse().ok()
        }
        _ => None,
    }
}

/// Открыть базу памяти так же, как приложение.
#[allow(clippy::result_large_err)]
fn open_db(path: &Path) -> Result<MemoryDb, OperationResult<String>> {
    MemoryDb::open_secure(path).map_err(|error| {
        OperationResult::unavailable(
            "не удалось открыть расписания",
            format!("{}: {error}", path.display()),
        )
    })
}

/// Час и минута из «ЧЧ:ММ» (допускается «9:00»).
fn minute_of_day(raw: &str) -> Option<i64> {
    let (hour, minute) = raw.split_once(':').or_else(|| raw.split_once('.'))?;
    let hour: i64 = hour.trim().parse().ok()?;
    let minute: i64 = minute.trim().parse().ok()?;
    ((0..24).contains(&hour) && (0..60).contains(&minute)).then_some(hour * 60 + minute)
}

/// День недели в форме, которую понимает хранилище: `mon`…`sun`.
fn weekday(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "mon" | "monday" | "пн" | "понедельник" => Some("mon"),
        "tue" | "tuesday" | "вт" | "вторник" => Some("tue"),
        "wed" | "wednesday" | "ср" | "среда" => Some("wed"),
        "thu" | "thursday" | "чт" | "четверг" => Some("thu"),
        "fri" | "friday" | "пт" | "пятница" => Some("fri"),
        "sat" | "saturday" | "сб" | "суббота" => Some("sat"),
        "sun" | "sunday" | "вс" | "воскресенье" => Some("sun"),
        _ => None,
    }
}

/// Список дней: «пн, ср, пт» и «mon,tue» одинаково понятны.
#[allow(clippy::result_large_err)]
fn weekdays(raw: &str) -> Result<Vec<&'static str>, OperationResult<String>> {
    let mut days = Vec::new();
    for part in raw
        .split([',', ';', ' '])
        .filter(|part| !part.trim().is_empty())
    {
        let day = weekday(part).ok_or_else(|| {
            OperationResult::failure(
                "непонятный день недели",
                format!("«{part}»; нужны пн, вт, ср, чт, пт, сб, вс"),
            )
        })?;
        if !days.contains(&day) {
            days.push(day);
        }
    }
    if days.is_empty() {
        return Err(OperationResult::failure(
            "не указаны дни недели",
            "для kind=weekly задайте days: например «пн,ср,пт»",
        ));
    }
    Ok(days)
}

/// Смещение местного времени для `daily`/`weekly`.
///
/// Хранилище не угадывает часовые пояса: оно берёт смещение, снятое в момент
/// создания. Если система его не отдала, расписание «в 9:00» неоднозначно, и
/// честнее отказать, чем сработать в UTC под видом местного времени.
#[allow(clippy::result_large_err)]
fn local_offset() -> Result<i64, OperationResult<String>> {
    ixi_platform::local_utc_offset_min().ok_or_else(|| {
        OperationResult::unavailable(
            "не удалось узнать часовой пояс",
            "ежедневное и недельное расписание требует местного времени; \
             задайте разовое напоминание через inMinutes",
        )
    })
}

/// Собрать триггер по полям инструмента.
#[allow(clippy::result_large_err)]
fn trigger(args: &Map<String, Value>) -> Result<Value, OperationResult<String>> {
    let kind = text(args, "kind")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let now = ixi_memory::now_millis();
    match kind.as_str() {
        "at" | "once" | "разово" | "разовое" => {
            let minutes = integer(args, "inMinutes").ok_or_else(|| {
                OperationResult::failure(
                    "не указано время напоминания",
                    "для kind=at задайте inMinutes — через сколько минут напомнить",
                )
            })?;
            if minutes <= 0 {
                return Err(OperationResult::failure(
                    "время уже прошло",
                    "inMinutes должно быть больше нуля",
                ));
            }
            let at_ms = now + minutes * 60_000;
            Ok(json!({"kind": "at", "atMs": at_ms}))
        }
        "every" | "interval" | "каждые" => {
            let minutes = integer(args, "everyMinutes").ok_or_else(|| {
                OperationResult::failure(
                    "не указан интервал",
                    "для kind=every задайте everyMinutes — через сколько минут повторять",
                )
            })?;
            if minutes <= 0 {
                return Err(OperationResult::failure(
                    "интервал должен быть положительным",
                    "everyMinutes считается в минутах и больше нуля",
                ));
            }
            Ok(json!({"kind": "every", "intervalMs": minutes * 60_000}))
        }
        "daily" | "ежедневно" => {
            let time = text(args, "time").ok_or_else(|| {
                OperationResult::failure(
                    "не указано время",
                    "для kind=daily задайте time в формате ЧЧ:ММ",
                )
            })?;
            let minute = minute_of_day(&time).ok_or_else(|| {
                OperationResult::failure(
                    "время не разобрано",
                    format!("«{time}»; нужно ЧЧ:ММ, например 09:00"),
                )
            })?;
            Ok(json!({
                "kind": "daily",
                "time": format!("{:02}:{:02}", minute / 60, minute % 60),
                "utcOffsetMin": local_offset()?,
            }))
        }
        "weekly" | "еженедельно" => {
            let time = text(args, "time").ok_or_else(|| {
                OperationResult::failure(
                    "не указано время",
                    "для kind=weekly задайте time в формате ЧЧ:ММ",
                )
            })?;
            let minute = minute_of_day(&time).ok_or_else(|| {
                OperationResult::failure(
                    "время не разобрано",
                    format!("«{time}»; нужно ЧЧ:ММ, например 09:00"),
                )
            })?;
            let days = match text(args, "days") {
                Some(value) => weekdays(&value)?,
                None => Vec::new(),
            };
            if days.is_empty() {
                return Err(OperationResult::failure(
                    "не указаны дни недели",
                    "для kind=weekly задайте days: например «пн,ср,пт»",
                ));
            }
            Ok(json!({
                "kind": "weekly",
                "time": format!("{:02}:{:02}", minute / 60, minute % 60),
                "days": days,
                "utcOffsetMin": local_offset()?,
            }))
        }
        "file_changed" | "file" => {
            let path = text(args, "path").ok_or_else(|| {
                OperationResult::failure(
                    "не указан путь",
                    "для kind=file_changed задайте path к файлу или каталогу",
                )
            })?;
            Ok(json!({"kind": "file_changed", "path": path}))
        }
        "startup" | "при_запуске" => {
            Ok(json!({"kind": "system_event", "event": "startup"}))
        }
        other => Err(OperationResult::failure(
            "неизвестный вид расписания",
            format!(
                "kind=«{other}»; поддерживаются at, every, daily, weekly, file_changed, startup"
            ),
        )),
    }
}

/// Описание следующего запуска в минутах — без календарной арифметики.
fn describe_delay(next_ms: i64, now: i64) -> String {
    let minutes = (next_ms - now) / 60_000;
    if minutes <= 0 {
        return "вот-вот".to_string();
    }
    if minutes < 60 {
        return format!("через {minutes} мин");
    }
    let hours = minutes / 60;
    if hours < 48 {
        return format!("через {hours} ч");
    }
    format!("через {} дн", hours / 24)
}

// ─── schedule.create ────────────────────────────────────────────────────────

impl ToolExecutor for ScheduleCreateTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        let path = self.db_path.clone();
        boxed(async move {
            let map = arguments(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("создание расписания отменено"));
            }
            let name = text(&map, "name").ok_or_else(|| {
                OperationResult::failure(
                    "не указано название",
                    "name — короткое имя расписания для списка",
                )
            })?;
            let message = text(&map, "message").ok_or_else(|| {
                OperationResult::failure(
                    "не указан текст напоминания",
                    "message — что сказать, когда время придёт",
                )
            })?;
            let trigger = trigger(&map)?;
            let spec = json!({
                "trigger": trigger,
                "action": {"kind": "notify", "args": {"message": message}},
            });
            // Проверяем до записи: ошибка формы должна звучать как ошибка
            // инструмента, а не как «база недоступна».
            parse_spec(&spec).map_err(|error| {
                OperationResult::failure("расписание не принято", error.to_string())
            })?;
            let db = open_db(&path)?;
            let id = db
                .save_schedule_draft(&name, &spec.to_string())
                .map_err(|error| {
                    OperationResult::failure("расписание не сохранено", error.to_string())
                })?;
            Ok(OperationResult::success(format!(
                "Расписание «{name}» создано черновиком (id {id}).\n\
                 Оно выключено и не сработает, пока его не включить: \
                 schedule.enable id={id} (человек подтверждает включение)."
            )))
        })
    }
}

impl ContractedTool for ScheduleCreateTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "создать расписание-напоминание (выключенный черновик). \
                kind: at (inMinutes), every (everyMinutes), daily (time), \
                weekly (days + time), file_changed (path), startup. \
                message — что напомнить. Включение — отдельно, schedule.enable."
                .to_string(),
            input: InputSchema::new(&[
                ("name", true),
                ("message", true),
                ("kind", true),
                ("inMinutes", false),
                ("everyMinutes", false),
                ("time", false),
                ("days", false),
                ("path", false),
            ]),
            output_schema: "id созданного черновика и напоминание, что он выключен".to_string(),
            permissions: vec!["schedule.write".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: OPEN_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ создан выключенный черновик расписания-напоминания".to_string()
    }
}

// ─── schedule.enable ────────────────────────────────────────────────────────

impl ToolExecutor for ScheduleEnableTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        let path = self.db_path.clone();
        boxed(async move {
            let map = arguments(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("изменение расписания отменено"));
            }
            let id = text(&map, "id").ok_or_else(|| {
                OperationResult::failure(
                    "не указан id расписания",
                    "возьми id из ответа schedule.create или schedule.list",
                )
            })?;
            let enabled = match map.get("enabled") {
                None => true,
                Some(Value::Bool(value)) => *value,
                Some(Value::String(value)) => {
                    !matches!(value.trim().to_lowercase().as_str(), "false" | "нет" | "0")
                }
                Some(_) => true,
            };
            let db = open_db(&path)?;
            let changed = db.set_schedule_enabled(&id, enabled).map_err(|error| {
                OperationResult::failure("расписание не изменено", error.to_string())
            })?;
            if !changed {
                return Err(OperationResult::failure(
                    "расписание не изменилось",
                    format!(
                        "нет {} расписания с id {id}",
                        if enabled {
                            "выключенного"
                        } else {
                            "включённого"
                        }
                    ),
                ));
            }
            Ok(OperationResult::success(if enabled {
                format!("Расписание {id} включено и сработает по своему триггеру.")
            } else {
                format!("Расписание {id} выключено и больше не сработает.")
            }))
        })
    }
}

impl ContractedTool for ScheduleEnableTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "включить расписание по id (enabled=false — выключить). \
                Включённое расписание срабатывает без человека, поэтому включение \
                требует подтверждения."
                .to_string(),
            input: InputSchema::new(&[("id", true), ("enabled", false)]),
            output_schema: "подтверждение, что расписание включено или выключено".to_string(),
            permissions: vec!["schedule.write".to_string()],
            risk: RiskLevel::High,
            resources: ResourceNeeds { lightweight: true },
            timeout: OPEN_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        let id = parse_args(args)
            .ok()
            .and_then(|map| text(&map, "id"))
            .unwrap_or_else(|| "не задан".to_string());
        format!("БУДЕТ включено расписание {id}: оно начнёт срабатывать само")
    }
}

// ─── schedule.list ──────────────────────────────────────────────────────────

impl ToolExecutor for ScheduleListTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        let path = self.db_path.clone();
        boxed(async move {
            let _ = arguments(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("чтение расписаний отменено"));
            }
            let db = open_db(&path)?;
            let jobs = db.schedule_drafts().map_err(|error| {
                OperationResult::failure("расписания не прочитаны", error.to_string())
            })?;
            if jobs.is_empty() {
                return Ok(OperationResult::success(
                    "Расписаний нет: ни одного черновика и ни одного включённого.".to_string(),
                ));
            }
            let now = ixi_memory::now_millis();
            let mut lines = vec![format!("Расписаний: {}", jobs.len())];
            for job in &jobs {
                let id = job.get("id").and_then(Value::as_str).unwrap_or("?");
                let name = job
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("без имени");
                let enabled = job.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let trigger = job
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("триггер не разобран");
                let action = job
                    .get("actionKind")
                    .and_then(Value::as_str)
                    .unwrap_or("действие не разобрано");
                let mut line = format!(
                    "• «{name}» [{id}] — {}; когда: {trigger}; действие: {action}",
                    if enabled {
                        "включено"
                    } else {
                        "выключено"
                    }
                );
                if let Some(next) = job.get("nextRunMs").and_then(Value::as_i64) {
                    line.push_str(&format!("; следующий запуск {}", describe_delay(next, now)));
                }
                if let Some(reason) = job.get("pausedReason").and_then(Value::as_str) {
                    line.push_str(&format!("; пауза: {reason}"));
                }
                lines.push(line);
            }
            Ok(OperationResult::success(lines.join("\n")))
        })
    }
}

impl ContractedTool for ScheduleListTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "показать расписания: имя, id, включено ли, когда срабатывает \
                и когда следующий запуск"
                .to_string(),
            input: InputSchema::new(&[]),
            output_schema: "список расписаний строками".to_string(),
            permissions: vec!["schedule.read".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: OPEN_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ прочитан список расписаний".to_string()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn db() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("memory.sqlite");
        MemoryDb::open_secure(&path).expect("база");
        (dir, path)
    }

    #[allow(clippy::result_large_err)]
    fn run(tool: &dyn ToolExecutor, args: Value) -> Result<String, OperationResult<String>> {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(tool.execute(&args.to_string(), &CancellationToken::new()));
        match result.status {
            ixi_core::result::OperationStatus::Ok => Ok(result.data.unwrap_or_default()),
            _ => Err(result),
        }
    }

    fn drafts(path: &Path) -> Vec<Value> {
        MemoryDb::open_secure(path)
            .expect("база")
            .schedule_drafts()
            .expect("список")
    }

    #[test]
    fn a_created_schedule_is_a_disabled_draft() {
        let (_dir, path) = db();
        let tool = ScheduleCreateTool::new(&path);
        let text = run(
            &tool,
            json!({"name": "Сводка", "message": "Пора пить чай", "kind": "daily", "time": "09:00"}),
        )
        .expect("черновик");
        assert!(text.contains("выключено"), "{text}");
        let jobs = drafts(&path);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["name"], "Сводка");
        assert_eq!(jobs[0]["enabled"], false);
        assert_eq!(jobs[0]["actionKind"], "notify");
        assert_eq!(jobs[0]["triggerKind"], "daily");
        assert_eq!(
            jobs[0]["specification"]["action"]["args"]["message"],
            "Пора пить чай"
        );
    }

    #[test]
    fn enable_turns_the_draft_on_and_disable_turns_it_off() {
        let (_dir, path) = db();
        let create = ScheduleCreateTool::new(&path);
        run(
            &create,
            json!({"name": "Через пять", "message": "Проверка", "kind": "at", "inMinutes": 5}),
        )
        .expect("черновик");
        let id = drafts(&path)[0]["id"].as_str().unwrap().to_string();

        let enable = ScheduleEnableTool::new(&path);
        run(&enable, json!({"id": id})).expect("включение");
        let jobs = drafts(&path);
        assert_eq!(jobs[0]["enabled"], true);
        assert!(jobs[0]["nextRunMs"].as_i64().unwrap() > ixi_memory::now_millis());

        run(&enable, json!({"id": id, "enabled": false})).expect("выключение");
        assert_eq!(drafts(&path)[0]["enabled"], false);
    }

    #[test]
    fn enabling_a_missing_schedule_does_not_pretend_success() {
        let (_dir, path) = db();
        let enable = ScheduleEnableTool::new(&path);
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(enable.execute(
                &json!({"id": "нет-такого"}).to_string(),
                &CancellationToken::new(),
            ));
        assert!(!result.is_success(), "выдуманный id не должен «включаться»");
    }

    #[test]
    fn weekly_needs_days_and_a_real_time() {
        let (_dir, path) = db();
        let tool = ScheduleCreateTool::new(&path);
        let missing_days = run(
            &tool,
            json!({"name": "Без дней", "message": "x", "kind": "weekly", "time": "09:00"}),
        );
        assert!(missing_days.is_err());
        let bad_time = run(
            &tool,
            json!({"name": "Кривое время", "message": "x", "kind": "daily", "time": "25:99"}),
        );
        assert!(bad_time.is_err());
        assert!(drafts(&path).is_empty(), "негодное расписание не сохранено");

        run(
            &tool,
            json!({"name": "Пн и ср", "message": "x", "kind": "weekly", "days": "пн, ср", "time": "9:30"}),
        )
        .expect("недельное расписание");
        let jobs = drafts(&path);
        assert_eq!(jobs[0]["triggerKind"], "weekly");
        assert_eq!(jobs[0]["specification"]["trigger"]["time"], "09:30");
    }

    #[test]
    fn minutes_are_understood_with_units() {
        let (_dir, path) = db();
        let tool = ScheduleCreateTool::new(&path);
        run(
            &tool,
            json!({"name": "Повтор", "message": "x", "kind": "every", "everyMinutes": "15 мин"}),
        )
        .expect("повтор");
        assert_eq!(
            drafts(&path)[0]["specification"]["trigger"]["intervalMs"],
            900_000
        );
    }

    #[test]
    fn unknown_kind_names_the_supported_ones() {
        let (_dir, path) = db();
        let tool = ScheduleCreateTool::new(&path);
        let error = run(
            &tool,
            json!({"name": "Что-то", "message": "x", "kind": "каждый вторник и дождь"}),
        )
        .expect_err("неизвестный вид");
        let detail = format!("{error:?}");
        assert!(detail.contains("at, every, daily, weekly"), "{detail}");
    }

    #[test]
    fn list_shows_the_draft_and_the_next_run() {
        let (_dir, path) = db();
        let create = ScheduleCreateTool::new(&path);
        run(
            &create,
            json!({"name": "Напоминание", "message": "x", "kind": "at", "inMinutes": 10}),
        )
        .expect("черновик");
        let id = drafts(&path)[0]["id"].as_str().unwrap().to_string();
        run(&ScheduleEnableTool::new(&path), json!({"id": id})).expect("включение");

        let text = run(&ScheduleListTool::new(&path), json!({})).expect("список");
        assert!(text.contains("Напоминание"), "{text}");
        assert!(text.contains(&id), "{text}");
        assert!(text.contains("включено"), "{text}");
        assert!(
            text.contains("следующий запуск через 9 мин") || text.contains("через 10 мин"),
            "{text}"
        );
    }

    #[test]
    fn an_empty_list_is_an_honest_answer() {
        let (_dir, path) = db();
        let text = run(&ScheduleListTool::new(&path), json!({})).expect("список");
        assert!(text.contains("Расписаний нет"), "{text}");
    }

    #[test]
    fn every_tool_names_its_permission() {
        for tool in schedule_contracted_tools("нет.sqlite") {
            let contract = tool.contract();
            assert!(SCHEDULE_TOOLS.contains(&contract.name.as_str()));
            for permission in &contract.permissions {
                assert!(
                    SCHEDULE_PERMISSIONS.contains(&permission.as_str()),
                    "{} просит незаданное разрешение {permission}",
                    contract.name
                );
            }
        }
    }
}
