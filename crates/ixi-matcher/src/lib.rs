//! IXI: детерминированный матчер частых команд (Фаза 5).
//!
//! # Зачем это существует
//!
//! «Который час» не требует модели на 3 ГиБ. Каждый такой вопрос сегодня стоит
//! секунд загрузки с диска, места в VRAM и риска не поместиться рядом с
//! синтезом речи — ради ответа, который целиком известен заранее. Матчер
//! отвечает на частые фразы **без модели вообще**: словарь регэкспов, ответ по
//! шаблону, задержка в микросекундах.
//!
//! Это не «маленькая модель» и не «упрощённый ИИ»: здесь нет вероятностей.
//! Одна и та же фраза всегда даёт один и тот же результат, поэтому поведение
//! можно проверить тестом, а не оценивать на глазок.
//!
//! # Границы
//!
//! Матчер отвечает только тогда, когда **уверен**: правило совпало целиком по
//! нормализованной фразе. Любое сомнение — не совпадение, и дальше работает
//! модель. Ошибка матчера стоит дороже выигрыша в задержке: неверно понятая
//! команда ломает доверие ко всему голосовому управлению.
//!
//! Поэтому же словарь проверяется при загрузке: опасные и необратимые
//! действия в него не попадают вообще (см. [`rule`]).
//!
//! # Состав
//!
//! * [`normalize`] — приведение фразы к виду для сравнения;
//! * [`rule`] — словарь: разбор, проверка, сопоставление;
//! * [`Matcher`] — фасад: загрузить словарь и получить ответ.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod normalize;
pub mod rule;

pub use normalize::normalize;
pub use rule::{Hit, RuleError, RuleSet, RULES_ENV, RULES_VERSION};

/// Имя пользовательского словаря в каталоге данных.
pub const RULES_FILE_NAME: &str = "matcher.json";

/// Ответ правила: что сказать и по какому правилу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// Имя правила — для журнала и проверок.
    pub rule: String,
    /// Готовая фраза.
    pub text: String,
}

impl Hit {
    /// Ответ по правилу с часами и датой этой машины.
    ///
    /// `result` — вывод инструмента, если правило его вызывает. `None` —
    /// шаблон ответа не заполнился (например, часы недоступны), и тогда
    /// отвечать нечем: пусть отвечает модель.
    pub fn say(&self, result: Option<&str>) -> Option<String> {
        let clock = ixi_platform::local_time_label();
        let date = ixi_platform::local_date_label();
        self.render(result, clock.as_deref(), date.as_deref())
    }
}

/// Матчер: словарь правил и ответы по нему.
///
/// Загружается один раз за процесс: словарь читается с диска, регэкспы
/// компилируются, и держать это в горячем пути незачем. Изменённый файл
/// подхватывается при следующем запуске — цена ошибки в обратную сторону
/// (перечитывать словарь на каждую фразу) выше, чем неудобство.
#[derive(Debug)]
pub struct Matcher {
    rules: RuleSet,
}

impl Matcher {
    /// Загрузить действующий словарь.
    ///
    /// Порядок источников: `IXI_MATCHER_RULES` → [`RULES_FILE_NAME`] в
    /// каталоге данных → вшитый словарь. Сломанный файл не выключает матчер:
    /// он попадает в журнал, и берётся следующий источник.
    pub fn load() -> Self {
        Self {
            rules: RuleSet::load(),
        }
    }

    /// Матчер на готовом словаре.
    pub fn from_rules(rules: RuleSet) -> Self {
        Self { rules }
    }

    /// Выключенный матчер: всё уходит модели.
    pub fn disabled() -> Self {
        Self {
            rules: RuleSet::empty(),
        }
    }

    /// Действующий словарь.
    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    /// Путь к пользовательскому словарю.
    pub fn user_rules_path() -> std::path::PathBuf {
        ixi_platform::data_dir::data_dir()
            .join("config")
            .join(RULES_FILE_NAME)
    }

    /// Пуст ли словарь (матчер выключен или не загрузился).
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Сколько правил в словаре.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Что матчер понял из фразы — без выполнения действий.
    ///
    /// `None` — правило не совпало, решает модель.
    pub fn recognize(&self, text: &str) -> Option<Hit> {
        self.rules.matches(text)
    }

    /// Ответ на фразу, которой не нужны инструменты (часы, дата).
    ///
    /// `None` — либо правила нет, либо оно требует инструмент: такой ответ
    /// собирает вызывающий, потому что выполнять действие — не дело матчера.
    pub fn answer(&self, text: &str) -> Option<Reply> {
        let hit = self.recognize(text)?;
        if hit.tool.is_some() {
            return None;
        }
        let text = hit.say(None)?;
        Some(Reply {
            rule: hit.rule,
            text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ixi_security::RiskClass;

    /// Словарь на одно правило: проверяется фасад, а не вшитый файл.
    fn one_rule(tool: Option<&str>, reply: &str) -> Matcher {
        let tool = match tool {
            Some(tool) => format!(r#""tool": "{tool}","#),
            None => String::new(),
        };
        let json = format!(
            r#"{{"version": 1, "rules": [
                {{"id": "probe", "patterns": ["^проверка$"], {tool}
                 "reply": "{reply}", "risk": "safe", "reversible": true}}
            ]}}"#
        );
        Matcher::from_rules(RuleSet::parse(&json).expect("словарь собран"))
    }

    #[test]
    fn the_builtin_dictionary_is_valid() {
        let rules = RuleSet::builtin().expect("вшитый словарь разбирается");
        assert!(!rules.is_empty(), "вшитый словарь не должен быть пустым");
        assert!(
            rules.ids().contains(&"time.now"),
            "правило времени пропало: {:?}",
            rules.ids()
        );
    }

    #[test]
    fn a_rule_without_a_tool_answers_itself() {
        let matcher = one_rule(None, "Проверено.");
        let reply = matcher.answer("Проверка!").expect("ответ");
        assert_eq!(reply.rule, "probe");
        assert_eq!(reply.text, "Проверено.");
    }

    #[test]
    fn a_rule_with_a_tool_is_not_answered_here() {
        let matcher = one_rule(Some("time.get"), "{result}");
        assert_eq!(
            matcher.answer("проверка"),
            None,
            "ответ на действие собирает тот, кто действие выполняет"
        );
        let hit = matcher.recognize("проверка").expect("совпадение");
        assert_eq!(hit.tool.as_deref(), Some("time.get"));
        assert_eq!(hit.risk, RiskClass::Safe);
    }

    #[test]
    fn a_foreign_phrase_is_left_to_the_model() {
        let matcher = one_rule(None, "Проверено.");
        assert!(matcher.recognize("открой блокнот").is_none());
        assert!(matcher.answer("").is_none());
    }

    #[test]
    fn a_disabled_matcher_answers_nothing() {
        let matcher = Matcher::disabled();
        assert!(matcher.is_empty());
        assert!(matcher.recognize("который час").is_none());
    }

    #[test]
    fn the_user_dictionary_lives_in_the_data_directory() {
        let path = Matcher::user_rules_path();
        assert!(path.ends_with(RULES_FILE_NAME), "{}", path.display());
        assert!(
            path.to_string_lossy().contains("IXI"),
            "словарь должен лежать в каталоге данных IXI: {}",
            path.display()
        );
    }

    #[test]
    fn the_builtin_dictionary_understands_volume() {
        let matcher = Matcher::from_rules(RuleSet::builtin().expect("вшитый словарь"));
        let hit = matcher
            .recognize("Выключи звук!")
            .expect("выключение звука");
        assert_eq!(hit.rule, "volume.mute");
        assert_eq!(hit.tool.as_deref(), Some("volume.set"));
        assert_eq!(hit.args["muted"], serde_json::json!(true));

        // «пятьдесят» приходит из распознавания словами: нормализация обязана
        // довести его до цифры, иначе правило уровня не совпадёт.
        let hit = matcher.recognize("громкость пятьдесят").expect("уровень");
        assert_eq!(hit.rule, "volume.level");
        assert_eq!(hit.args["level"], serde_json::json!("50"));

        let hit = matcher.recognize("громче").expect("шаг вверх");
        assert_eq!(hit.rule, "volume.up");
        assert_eq!(hit.args["delta"], serde_json::json!(10));
    }

    #[test]
    fn the_builtin_dictionary_understands_a_timer() {
        let matcher = Matcher::from_rules(RuleSet::builtin().expect("вшитый словарь"));
        let hit = matcher
            .recognize("Поставь таймер на 5 минут")
            .expect("таймер на минуты");
        assert_eq!(hit.rule, "timer.minutes");
        assert_eq!(hit.tool.as_deref(), Some("timer.set"));
        assert_eq!(hit.args["minutes"], serde_json::json!("5"));

        let hit = matcher
            .recognize("таймер на 30 секунд")
            .expect("таймер на секунды");
        assert_eq!(hit.rule, "timer.seconds");
        assert_eq!(hit.args["seconds"], serde_json::json!("30"));
    }

    #[test]
    fn the_builtin_dictionary_understands_a_screenshot_and_media_keys() {
        let matcher = Matcher::from_rules(RuleSet::builtin().expect("вшитый словарь"));
        let hit = matcher
            .recognize("Сделай скриншот")
            .expect("скриншот");
        assert_eq!(hit.rule, "screen.shot");
        assert_eq!(hit.tool.as_deref(), Some("screen.capture"));
        assert_eq!(hit.args, serde_json::json!({}), "скриншоту аргументы не нужны");

        let hit = matcher
            .recognize("поставь на паузу")
            .expect("пауза");
        assert_eq!(hit.rule, "media.pause");
        assert_eq!(hit.args["action"], serde_json::json!("play_pause"));

        let hit = matcher
            .recognize("следующий трек")
            .expect("следующий трек");
        assert_eq!(hit.rule, "media.next");
        assert_eq!(hit.args["action"], serde_json::json!("next"));

        let hit = matcher
            .recognize("останови музыку")
            .expect("стоп");
        assert_eq!(hit.rule, "media.stop");
        assert_eq!(hit.args["action"], serde_json::json!("stop"));

        // Голое «дальше» в разговоре значит «продолжай», а не «следующий
        // трек»: без контекста воспроизведения правило не должно совпадать.
        assert!(matcher.recognize("дальше").is_none());
    }

    /// Правило, ссылающееся на инструмент, бесполезно, если инструмента нет:
    /// матчер тогда молча уходит на модель. Этот тест держит словарь и
    /// реестр инструментов вместе — но проверяется он там, где реестр виден
    /// (`ixi-runtime`), а здесь фиксируется только форма ссылки.
    #[test]
    fn tool_rules_name_an_area_dot_action() {
        let rules = RuleSet::builtin().expect("вшитый словарь");
        let mut tools: Vec<String> = Vec::new();
        for phrase in [
            "выключи звук",
            "громкость 50",
            "поставь таймер на 5 минут",
            "который час",
        ] {
            if let Some(hit) = rules.matches(phrase) {
                if let Some(tool) = hit.tool {
                    tools.push(tool);
                }
            }
        }
        assert!(!tools.is_empty(), "в словаре нет правил с инструментами");
        for tool in tools {
            assert!(tool.contains('.'), "имя инструмента без области: {tool}");
        }
    }
}
