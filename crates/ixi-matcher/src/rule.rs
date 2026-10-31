//! Словарь правил: разбор JSON, проверка и сопоставление.
//!
//! # Почему правила проверяются при загрузке
//!
//! Матчер отвечает без модели, значит без модели принимает и решение о
//! действии. Единственная защита — отказ **загрузить** правило, которое
//! способно навредить: опасные и необратимые действия в словарь не попадают
//! вообще, а не отсеиваются потом. Проверка стоит один раз при старте и
//! делает невозможным состояние «правило есть, но выполнять его нельзя».
//!
//! # Формат
//!
//! ```json
//! {
//!   "version": 1,
//!   "rules": [
//!     {
//!       "id": "time.now",
//!       "patterns": ["^который час$"],
//!       "reply": "Сейчас {clock}.",
//!       "risk": "safe",
//!       "reversible": true,
//!       "priority": 10
//!     }
//!   ]
//! }
//! ```
//!
//! Поля правила:
//!
//! * `id` — уникальное имя для журнала;
//! * `patterns` — регэкспы (rust `regex`: без просмотра вперёд/назад и без
//!   обратных ссылок); фраза сравнивается после [`crate::normalize`];
//! * `tool` — что вызвать; если поля нет, правило отвечает само, текстом
//!   `reply`;
//! * `args` — аргументы инструмента; `{1}`, `{2}` подставляют группы захвата;
//! * `reply` — что сказать; `{result}` — вывод инструмента, `{clock}` и
//!   `{date}` — локальные часы и дата;
//! * `risk` — `safe` или `significant`; `dangerous` запрещён;
//! * `reversible` — обратимо ли действие; для `significant` обязано быть
//!   `true`;
//! * `priority` — больше значит важнее; при равенстве выигрывает более
//!   длинное совпадение, затем более раннее правило.

use crate::normalize;
use ixi_security::RiskClass;
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

/// Версия формата словаря.
pub const RULES_VERSION: u32 = 1;

/// Переменная с путём к своему словарю правил.
pub const RULES_ENV: &str = "IXI_MATCHER_RULES";

/// Сколько символов вывода инструмента попадает в ответ.
///
/// Голосовой ответ — это секунды синтеза: длинный вывод инструмента не должен
/// превращаться в минуту звука.
const RESULT_LIMIT: usize = 200;

/// Ошибка словаря правил.
#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    /// JSON не разобрался.
    #[error("словарь правил не разобран: {0}")]
    Json(String),
    /// Версия формата не поддерживается.
    #[error("версия словаря {found} не поддерживается (ожидается {expected})")]
    Version {
        /// Что написано в файле.
        found: u32,
        /// Что понимает эта сборка.
        expected: u32,
    },
    /// Правило не прошло проверку.
    #[error("правило '{rule}': {reason}")]
    Rule {
        /// Имя правила.
        rule: String,
        /// Что именно не так.
        reason: String,
    },
    /// Файл не прочитан.
    #[error("словарь правил не прочитан ({path}): {reason}")]
    Io {
        /// Путь к файлу.
        path: String,
        /// Причина от операционной системы.
        reason: String,
    },
}

/// Совпадение: что вызвать и что сказать.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Имя правила, по которому совпало.
    pub rule: String,
    /// Инструмент; `None` — правило отвечает само.
    pub tool: Option<String>,
    /// Аргументы инструмента с подставленными группами захвата.
    pub args: serde_json::Value,
    /// Шаблон ответа.
    pub reply: String,
    /// Класс риска действия.
    pub risk: RiskClass,
}

impl Hit {
    /// Собрать текст ответа.
    ///
    /// `None` — если в шаблоне есть подстановка, а значения для неё нет
    /// (например, часы недоступны). Честнее уйти на модель, чем сказать
    /// «Сейчас .»: незаполненный шаблон — это не ответ.
    pub fn render(
        &self,
        result: Option<&str>,
        clock: Option<&str>,
        date: Option<&str>,
    ) -> Option<String> {
        let result = result.map(|text| shorten(text, RESULT_LIMIT));
        let mut missing = false;
        let text = fill(&self.reply, result.as_deref(), clock, date, &mut missing);
        if missing {
            return None;
        }
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// Обрезать длинный вывод, не разрывая символ.
fn shorten(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Подставить значения в шаблон.
///
/// Незаполненная подстановка остаётся как есть и помечает результат флагом:
/// вызывающий сам решает, что с этим делать.
fn fill(
    template: &str,
    result: Option<&str>,
    clock: Option<&str>,
    date: Option<&str>,
    missing: &mut bool,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        let value = match name {
            "result" => result,
            "clock" => clock,
            "date" => date,
            _ => None,
        };
        match value {
            Some(text) => out.push_str(text),
            None => {
                *missing = true;
                out.push_str(&rest[start..start + 1 + end + 1]);
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Проверенное и скомпилированное правило.
#[derive(Debug)]
struct Compiled {
    id: String,
    patterns: Vec<Regex>,
    tool: Option<String>,
    args: serde_json::Value,
    reply: String,
    risk: RiskClass,
    priority: i32,
    /// Порядок в файле: при равном весе выигрывает более раннее правило.
    order: usize,
}

/// Словарь правил.
#[derive(Debug)]
pub struct RuleSet {
    rules: Vec<Compiled>,
}

impl RuleSet {
    /// Словарь, вшитый в сборку.
    ///
    /// # Errors
    /// [`RuleError`], если вшитый файл не разобрался. Это ошибка сборки, а не
    /// пользователя: её ловит тест.
    pub fn builtin() -> Result<Self, RuleError> {
        Self::parse(include_str!("rules.json"))
    }

    /// Пустой словарь: матчер выключен.
    pub fn empty() -> Self {
        Self { rules: Vec::new() }
    }

    /// Разобрать словарь из строки.
    ///
    /// # Errors
    /// [`RuleError`], если JSON сломан, версия чужая или правило небезопасно.
    pub fn parse(json: &str) -> Result<Self, RuleError> {
        let file: RawFile =
            serde_json::from_str(json).map_err(|error| RuleError::Json(error.to_string()))?;
        if file.version != RULES_VERSION {
            return Err(RuleError::Version {
                found: file.version,
                expected: RULES_VERSION,
            });
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut rules = Vec::with_capacity(file.rules.len());
        for (order, raw) in file.rules.into_iter().enumerate() {
            rules.push(compile(raw, order, &mut seen)?);
        }
        Ok(Self { rules })
    }

    /// Прочитать словарь из файла.
    ///
    /// # Errors
    /// [`RuleError::Io`], если файл недоступен, иначе как [`RuleSet::parse`].
    pub fn from_file(path: &Path) -> Result<Self, RuleError> {
        let text = std::fs::read_to_string(path).map_err(|error| RuleError::Io {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;
        Self::parse(&text)
    }

    /// Действующий словарь: свой файл, пользовательский или встроенный.
    ///
    /// Порядок: `IXI_MATCHER_RULES` → `config/matcher.json` в каталоге данных
    /// → вшитый словарь. Сломанный файл не отменяет матчер: он попадает в
    /// журнал, и берётся следующий источник. Это осознанно — правило, которое
    /// пользователь правил руками, не должно тихо выключать всю функцию.
    pub fn load() -> Self {
        if let Some(path) = std::env::var_os(RULES_ENV) {
            let path = std::path::PathBuf::from(path);
            match Self::from_file(&path) {
                Ok(set) => return set,
                Err(error) => tracing::warn!(
                    %error,
                    "словарь правил из переменной окружения не прочитан: беру следующий"
                ),
            }
        }
        let user = ixi_platform::data_dir::data_dir()
            .join("config")
            .join("matcher.json");
        if user.is_file() {
            match Self::from_file(&user) {
                Ok(set) => return set,
                Err(error) => tracing::warn!(
                    %error,
                    path = %user.display(),
                    "словарь правил не прочитан: беру встроенный"
                ),
            }
        }
        match Self::builtin() {
            Ok(set) => set,
            Err(error) => {
                tracing::error!(%error, "встроенный словарь правил сломан: матчер выключен");
                Self::empty()
            }
        }
    }

    /// Найти правило для фразы.
    ///
    /// Выигрывает правило с большим `priority`; при равенстве — с более
    /// длинным совпадением; при равенстве — более раннее в файле. Длинное совпадение
    /// важнее короткого: «сколько времени в лондоне» не должно уходить в
    /// правило «время».
    pub fn matches(&self, text: &str) -> Option<Hit> {
        let normalized = normalize::normalize(text);
        if normalized.is_empty() {
            return None;
        }
        let mut best: Option<(i32, usize, usize, Hit)> = None;
        for rule in &self.rules {
            for pattern in &rule.patterns {
                let Some(captures) = pattern.captures(&normalized) else {
                    continue;
                };
                let length = captures.get(0).map_or(0, |found| found.as_str().len());
                let better = match &best {
                    None => true,
                    Some((best_priority, best_length, best_order, _)) => {
                        (rule.priority, length) > (*best_priority, *best_length)
                            || ((rule.priority, length) == (*best_priority, *best_length)
                                && rule.order < *best_order)
                    }
                };
                if better {
                    best = Some((
                        rule.priority,
                        length,
                        rule.order,
                        Hit {
                            rule: rule.id.clone(),
                            tool: rule.tool.clone(),
                            args: interpolate(&rule.args, &captures),
                            reply: rule.reply.clone(),
                            risk: rule.risk,
                        },
                    ));
                }
            }
        }
        best.map(|(_, _, _, hit)| hit)
    }

    /// Сколько правил в словаре.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Пуст ли словарь.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Имена правил — для журнала и проверок.
    pub fn ids(&self) -> Vec<&str> {
        self.rules.iter().map(|rule| rule.id.as_str()).collect()
    }

    /// Имена инструментов, на которые ссылаются правила.
    ///
    /// Нужно проверке «словарь ↔ реестр инструментов»: правило, называющее
    /// несуществующий инструмент, молча уходит на модель, и выигрыш в
    /// задержке пропадает без единой ошибки в журнале.
    pub fn tools(&self) -> Vec<&str> {
        self.rules
            .iter()
            .filter_map(|rule| rule.tool.as_deref())
            .collect()
    }
}

/// Правило как оно записано в JSON.
#[derive(Debug, Deserialize)]
struct RawFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    rules: Vec<RawRule>,
}

fn default_version() -> u32 {
    RULES_VERSION
}

#[derive(Debug, Deserialize)]
struct RawRule {
    id: String,
    #[serde(default)]
    patterns: Vec<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    args: serde_json::Value,
    #[serde(default)]
    reply: Option<String>,
    #[serde(default = "default_risk")]
    risk: String,
    #[serde(default)]
    reversible: bool,
    #[serde(default)]
    priority: i32,
}

fn default_risk() -> String {
    "safe".to_string()
}

/// Проверить и скомпилировать одно правило.
fn compile(raw: RawRule, order: usize, seen: &mut BTreeSet<String>) -> Result<Compiled, RuleError> {
    let id = raw.id.trim().to_string();
    let fail = |reason: &str| RuleError::Rule {
        rule: id.clone(),
        reason: reason.to_string(),
    };

    if id.is_empty() {
        return Err(fail("пустое имя правила"));
    }
    if !seen.insert(id.clone()) {
        return Err(fail("имя правила повторяется"));
    }
    if raw.patterns.is_empty() {
        return Err(fail("нет ни одного шаблона"));
    }
    let mut patterns = Vec::with_capacity(raw.patterns.len());
    for source in &raw.patterns {
        let pattern = Regex::new(source)
            .map_err(|error| fail(&format!("шаблон '{source}' не компилируется: {error}")))?;
        patterns.push(pattern);
    }

    let risk = match raw.risk.trim().to_ascii_lowercase().as_str() {
        "safe" => RiskClass::Safe,
        "significant" => RiskClass::Significant,
        "dangerous" => {
            return Err(fail(
                "матчер не выполняет опасные действия: правило с risk=dangerous запрещено",
            ))
        }
        other => return Err(fail(&format!("неизвестный класс риска '{other}'"))),
    };
    if risk == RiskClass::Significant && !raw.reversible {
        return Err(fail(
            "значимое действие обязано быть обратимым: иначе его место — у модели с подтверждением",
        ));
    }

    let tool = match raw.tool {
        Some(tool) => {
            let tool = tool.trim().to_string();
            if !tool_name_ok(&tool) {
                return Err(fail(&format!(
                    "имя инструмента '{tool}' не похоже на 'область.действие'"
                )));
            }
            Some(tool)
        }
        None => None,
    };

    let reply = match (raw.reply, tool.is_some()) {
        (Some(reply), _) if !reply.trim().is_empty() => reply,
        (Some(_), _) => return Err(fail("шаблон ответа пуст")),
        (None, true) => "{result}".to_string(),
        (None, false) => {
            return Err(fail(
                "правило без инструмента обязано сказать, что ответить (поле reply)",
            ))
        }
    };

    let args = match raw.args {
        serde_json::Value::Null => serde_json::json!({}),
        value @ serde_json::Value::Object(_) => value,
        _ => return Err(fail("аргументы должны быть объектом")),
    };

    Ok(Compiled {
        id,
        patterns,
        tool,
        args,
        reply,
        risk,
        priority: raw.priority,
        order,
    })
}

/// Похоже ли имя на `область.действие`.
fn tool_name_ok(name: &str) -> bool {
    let Some((namespace, action)) = name.split_once('.') else {
        return false;
    };
    !namespace.is_empty()
        && !action.is_empty()
        && !action.contains('.')
        && namespace.chars().all(|symbol| symbol.is_ascii_lowercase())
        && action
            .chars()
            .all(|symbol| symbol.is_ascii_lowercase() || symbol == '_')
}

/// Подставить группы захвата в аргументы.
fn interpolate(value: &serde_json::Value, captures: &regex::Captures<'_>) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(fill_captures(text, captures)),
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| interpolate(item, captures))
                .collect(),
        ),
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), interpolate(item, captures)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Заменить `{1}`…`{9}` группами захвата.
fn fill_captures(text: &str, captures: &regex::Captures<'_>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        if let Some(rest) = text[index..].strip_prefix('{') {
            if let Some(close) = rest.find('}') {
                let name = &rest[..close];
                if let Ok(group) = name.parse::<usize>() {
                    if let Some(found) = captures.get(group) {
                        out.push_str(found.as_str().trim());
                        index += 1 + close + 1;
                        continue;
                    }
                }
            }
        }
        let symbol = text[index..].chars().next().unwrap_or(' ');
        out.push(symbol);
        index += symbol.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_template_is_filled_from_the_named_values() {
        let hit = Hit {
            rule: "time.now".into(),
            tool: None,
            args: serde_json::json!({}),
            reply: "Сейчас {clock}.".into(),
            risk: RiskClass::Safe,
        };
        assert_eq!(
            hit.render(None, Some("18:30"), None).as_deref(),
            Some("Сейчас 18:30.")
        );
    }

    #[test]
    fn an_unfilled_placeholder_makes_the_answer_unavailable() {
        let hit = Hit {
            rule: "time.now".into(),
            tool: None,
            args: serde_json::json!({}),
            reply: "Сейчас {clock}.".into(),
            risk: RiskClass::Safe,
        };
        assert_eq!(
            hit.render(None, None, None),
            None,
            "пустая подстановка — не ответ"
        );
    }

    #[test]
    fn a_long_result_is_shortened_for_speech() {
        let hit = Hit {
            rule: "long".into(),
            tool: Some("sys.info".into()),
            args: serde_json::json!({}),
            reply: "{result}".into(),
            risk: RiskClass::Safe,
        };
        let long = "я".repeat(500);
        let text = hit.render(Some(&long), None, None).expect("ответ");
        assert!(
            text.chars().count() <= RESULT_LIMIT,
            "{}",
            text.chars().count()
        );
        assert!(text.ends_with('…'));
    }

    #[test]
    fn tool_names_are_area_dot_action() {
        assert!(tool_name_ok("time.get"));
        assert!(tool_name_ok("window.focus"));
        assert!(tool_name_ok("ui.keys"));
        assert!(!tool_name_ok("time"));
        assert!(!tool_name_ok("Time.Get"));
        assert!(!tool_name_ok("a.b.c"));
        assert!(!tool_name_ok(".get"));
    }

    #[test]
    fn the_longest_match_wins() {
        // «сколько времени в лондоне» не должно уходить в правило «время»:
        // ответ был бы про местные часы, хотя спросили про другой город.
        let json = r#"{"version": 1, "rules": [
            {"id": "time.now", "patterns": ["время"], "reply": "Местное время."},
            {"id": "time.other", "patterns": ["сколько времени в \\w+"],
             "reply": "Про другой город не знаю."}
        ]}"#;
        let rules = RuleSet::parse(json).expect("словарь собран");
        let hit = rules
            .matches("Сколько времени в Лондоне?")
            .expect("совпадение");
        assert_eq!(hit.rule, "time.other");
    }

    #[test]
    fn a_higher_priority_wins_over_a_longer_match() {
        let json = r#"{"version": 1, "rules": [
            {"id": "long", "patterns": ["громкость на максимум"], "reply": "А."},
            {"id": "urgent", "patterns": ["громкость"], "priority": 100,
             "reply": "Б."}
        ]}"#;
        let rules = RuleSet::parse(json).expect("словарь собран");
        assert_eq!(
            rules
                .matches("громкость на максимум")
                .expect("совпадение")
                .rule,
            "urgent"
        );
    }

    #[test]
    fn capture_groups_are_substituted_into_the_arguments() {
        let json = r#"{"version": 1, "rules": [
            {"id": "volume.set", "patterns": ["громкость (\\d+)"],
             "tool": "volume.set", "args": {"level": "{1}"}, "reply": "Готово."}
        ]}"#;
        let rules = RuleSet::parse(json).expect("словарь собран");
        let hit = rules.matches("громкость пятьдесят").expect("совпадение");
        assert_eq!(hit.args["level"], serde_json::json!("50"));
    }

    #[test]
    fn a_dangerous_rule_is_refused_at_load_time() {
        let json = r#"{"version": 1, "rules": [
            {"id": "bad", "patterns": ["удали"], "tool": "file.delete",
             "risk": "dangerous", "reply": "Удалено."}
        ]}"#;
        let error = RuleSet::parse(json).expect_err("опасное правило не должно загружаться");
        assert!(
            error.to_string().contains("dangerous"),
            "причина отказа должна называть класс риска: {error}"
        );
    }

    #[test]
    fn an_irreversible_significant_rule_is_refused() {
        let json = r#"{"version": 1, "rules": [
            {"id": "risky", "patterns": ["сделай"], "tool": "ui.click",
             "risk": "significant", "reversible": false, "reply": "Сделано."}
        ]}"#;
        let error = RuleSet::parse(json).expect_err("необратимое значимое не должно грузиться");
        assert!(error.to_string().contains("обратимым"), "{error}");
    }

    #[test]
    fn a_foreign_version_is_refused() {
        let error = RuleSet::parse(r#"{"version": 99, "rules": []}"#).expect_err("чужая версия");
        assert!(error.to_string().contains("99"), "{error}");
    }

    #[test]
    fn a_broken_rule_names_itself() {
        let json = r#"{"version": 1, "rules": [
            {"id": "broken", "patterns": ["("], "reply": "А."}
        ]}"#;
        let error = RuleSet::parse(json).expect_err("шаблон не компилируется");
        assert!(error.to_string().contains("broken"), "{error}");
    }

    #[test]
    fn the_dictionary_is_read_from_a_file() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("matcher.json");
        std::fs::write(
            &path,
            r#"{"version": 1, "rules": [
                {"id": "probe", "patterns": ["^проверка$"], "reply": "Есть."}
            ]}"#,
        )
        .expect("файл записан");
        let rules = RuleSet::from_file(&path).expect("словарь прочитан");
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn a_missing_dictionary_is_reported_with_its_path() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("нет-такого.json");
        let error = RuleSet::from_file(&path).expect_err("файла нет");
        assert!(
            error.to_string().contains("нет-такого.json"),
            "в ошибке должен быть путь: {error}"
        );
    }
}
