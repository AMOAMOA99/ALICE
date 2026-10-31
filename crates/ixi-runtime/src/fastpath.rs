//! Быстрый путь: ответ на частую фразу без модели.
//!
//! # Зачем
//!
//! Голосовой ход через модель стоит секунд: поднять сервер, прочитать 3 ГиБ с
//! диска, дождаться первого токена. «Который час» этого не стоит — ответ
//! известен заранее. Здесь стоит проверка: если правило словаря совпало,
//! ответ собирается сразу, а модель **не загружается вовсе** (в том числе не
//! занимает VRAM рядом с синтезом речи).
//!
//! # Границы, которые нельзя сдвигать
//!
//! * **Только безопасное.** Правило может ссылаться на инструмент, но
//!   выполнить его разрешено, лишь если *контракт инструмента* объявляет
//!   низкий риск. Проверяется контракт, а не запись в словаре: правило не
//!   может назваться безопасным, чтобы обойти проверку.
//! * **Только уверенное совпадение.** Правило либо совпало целиком по
//!   нормализованной фразе, либо нет. «Похоже» не бывает: сомнение — это
//!   ответ модели, а не догадка.
//! * **Только явный успех.** Инструмент вернул не `Ok`/`Partial` — ответа нет,
//!   и слово берёт модель. Молчаливая подмена неудачи гладкой фразой хуже
//!   лишней задержки.
//!
//! Любое нарушение этих границ возвращает `None`: вызывающий идёт обычным
//! путём, и поведение остаётся прежним.

use std::sync::{Arc, OnceLock};

use ixi_ai::tools::Confirmer;
use ixi_core::journal::Chain;
use ixi_matcher::{Hit, Matcher};
use ixi_security::{Provenance, RiskClass};
use tracing::{debug, warn};

/// Матчер процесса.
///
/// Словарь читается и регэкспы компилируются один раз: на каждой фразе это
/// была бы работа, сравнимая с самим ответом. Изменённый файл словаря
/// подхватывается при следующем запуске — цена перечитывания в горячем пути
/// выше цены перезапуска.
fn matcher() -> &'static Matcher {
    static MATCHER: OnceLock<Matcher> = OnceLock::new();
    MATCHER.get_or_init(|| {
        let matcher = Matcher::load();
        if matcher.is_empty() {
            warn!("словарь правил пуст: быстрый путь выключен");
        } else {
            debug!(rules = matcher.len(), "словарь правил загружен");
        }
        matcher
    })
}

/// Ответ без модели, если правило совпало.
///
/// `None` — правило не совпало или выполнить его нельзя: решает модель.
///
/// `chain` — цепочка журнала: действие правила в ней тоже остаётся, иначе
/// быстрый путь был бы «невидимым» действием без следа.
pub fn answer(
    text: &str,
    confirmer: Option<Arc<dyn Confirmer>>,
    chain: &Chain,
) -> Option<(String, Vec<String>)> {
    let hit = matcher().recognize(text)?;
    debug!(rule = %hit.rule, "правило совпало");
    match hit.tool {
        None => {
            let reply = hit.say(None)?;
            Some((reply, Vec::new()))
        }
        Some(_) => run_tool(&hit, confirmer, chain),
    }
}

/// Ответ правила, которому не нужны инструменты.
///
/// Отдельный вход для раннего старта: по частичной гипотезе можно произнести
/// текст, но нельзя выполнять действие — гипотеза ещё может измениться.
/// Поэтому здесь нет пути к инструментам вообще, а не «обычно нет».
pub fn spoken_answer(text: &str) -> Option<String> {
    matcher().answer(text).map(|reply| reply.text)
}

/// Выполнить действие правила на готовом мосте инструментов.
///
/// Отдельно от [`answer`], чтобы проверять выполнение без поднятия словаря:
/// тест подаёт свой мост с подставным инструментом.
pub fn run_tool(
    hit: &Hit,
    confirmer: Option<Arc<dyn Confirmer>>,
    chain: &Chain,
) -> Option<(String, Vec<String>)> {
    let tool = hit.tool.as_deref()?;
    // Правило, объявившее значимое действие, быстрым путём не идёт: у матчера
    // нет рассуждения, которым он объяснил бы человеку, что собирается делать.
    if hit.risk != RiskClass::Safe {
        debug!(rule = %hit.rule, "значимое правило: ухожу на модель");
        return None;
    }
    let bridge = crate::agent::build_tool_bridge_with(confirmer).ok()?;
    let Some(contract) = bridge.contract(tool) else {
        debug!(
            tool,
            "правило ссылается на неизвестный инструмент: ухожу на модель"
        );
        return None;
    };
    // Класс риска берётся у инструмента, а не у правила: словарь может
    // ошибиться, контракт — нет.
    let tool_risk = RiskClass::from_tool(contract.risk);
    if tool_risk != RiskClass::Safe {
        debug!(
            tool,
            risk = tool_risk.as_str(),
            "инструмент не безопасен: ухожу на модель"
        );
        return None;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .ok()?;
    let call = ixi_ai::message::ToolCall::new("ixi-matcher", tool.to_string(), hit.args.clone());
    let outcome = runtime.block_on(bridge.execute_in_chain(
        &call,
        &tokio_util::sync::CancellationToken::new(),
        // Голос пользователя — доверенный источник: он говорит сам за себя, а
        // не пересказывает содержимое страницы.
        Provenance::Trusted,
        chain,
    ));
    if !outcome.is_success() {
        debug!(
            rule = %hit.rule,
            tool,
            status = %outcome.status,
            "инструмент не выполнился: ухожу на модель"
        );
        return None;
    }
    let reply = hit.say(Some(&outcome.content))?;
    Some((reply, vec![format!("{tool}: {}", outcome.content)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ixi_matcher::RuleSet;

    /// Вшитый словарь — без пользовательского файла и переменной окружения:
    /// проверка не должна зависеть от машины, на которой её запустили.
    fn builtin() -> Matcher {
        Matcher::from_rules(RuleSet::builtin().expect("вшитый словарь разбирается"))
    }

    #[test]
    fn a_rule_without_a_tool_needs_no_bridge() {
        // Правило часов отвечает само: мост инструментов не строится, модель
        // не поднимается.
        match builtin().answer("который час?") {
            Some(reply) => {
                assert_eq!(reply.rule, "time.now");
                assert!(
                    reply.text.starts_with("Сейчас "),
                    "ответ должен начинаться с «Сейчас »: {}",
                    reply.text
                );
            }
            // Платформа не отдаёт локальные часы (не Windows): честного ответа
            // нет, и это правильный исход — слово берёт модель.
            None => assert!(
                ixi_platform::local_time_label().is_none(),
                "часы есть, а ответа нет"
            ),
        }
    }

    #[test]
    fn a_phrase_outside_the_dictionary_is_left_to_the_model() {
        assert!(answer("открой блокнот и напиши письмо", None, &Chain::detached()).is_none());
    }

    #[test]
    fn the_dictionary_is_loaded_once() {
        let first = matcher() as *const Matcher;
        let second = matcher() as *const Matcher;
        assert_eq!(first, second, "словарь не должен перечитываться");
    }

    /// Правило, называющее несуществующий инструмент, молча уходит на модель:
    /// выигрыш в задержке пропадает без ошибки в журнале. Здесь словарь и
    /// реестр инструментов проверяются вместе — впервые это стало возможным,
    /// когда у правил появились настоящие инструменты (громкость, таймер).
    #[test]
    fn every_tool_named_by_the_dictionary_exists() {
        let rules = RuleSet::builtin().expect("вшитый словарь");
        let bridge = crate::agent::build_tool_bridge_with(None).expect("мост инструментов");
        let named = rules.tools();
        assert!(
            !named.is_empty(),
            "в словаре нет правил с инструментами: проверять нечего"
        );
        for tool in named {
            assert!(
                bridge.contract(tool).is_some(),
                "правило ссылается на инструмент {tool}, которого нет в реестре"
            );
        }
    }
}
