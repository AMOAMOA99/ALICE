//! Composition root IXI: собирает работающий runtime без интерфейса.
//!
//! До этого этапа runtime целиком собирал легаси-интерфейс: провайдера модели,
//! память, инструменты и профиль ресурсов создавали прямо в окне, поэтому
//! проверить их без окна было нельзя, а CLI умел только `--self-check`.
//!
//! Здесь живут:
//! * [`agent`] — инструкция модели и цикл «модель ↔ инструменты»;
//! * [`fastpath`] — ответ на частую фразу без модели (матчер, Фаза 5);
//! * [`runtime`] — сборка частей, запрос и корректное завершение.

// Проверки пользуются `expect` с внятным сообщением: в тесте паника и есть
// результат проверки, поэтому запрет на `expect` действует только в коде.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod agent;
pub mod fastpath;
pub mod playbooks;
pub mod runtime;

pub use agent::{
    agent_request, build_tool_bridge, granted_permissions, run_agent, MAX_ROUNDS, SYSTEM_PROMPT,
};
pub use runtime::{
    ai_readiness, memory_path, resources_profile, AiReadiness, Answer, ModelRetry, Runtime,
};

/// Подготовить процесс к работе с координатами и захватом экрана.
///
/// Обёртка над [`ixi_platform::prepare_process`]: точки входа зависят от
/// composition root, а не от платформенного крейта. Вызывать до создания
/// первого окна — иначе DPI-осведомлённость уже не изменить.
pub fn prepare_process() {
    ixi_platform::prepare_process();
}
