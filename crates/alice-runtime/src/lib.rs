//! Composition root ALICE: собирает работающий runtime без интерфейса.
//!
//! До этого этапа runtime целиком собирал легаси-интерфейс: провайдера модели,
//! память, инструменты и профиль ресурсов создавали прямо в окне, поэтому
//! проверить их без окна было нельзя, а CLI умел только `--self-check`.
//!
//! Здесь живут:
//! * [`agent`] — инструкция модели и цикл «модель ↔ инструменты»;
//! * [`runtime`] — сборка частей, запрос и корректное завершение.

pub mod agent;
pub mod playbooks;
pub mod runtime;

pub use agent::{
    agent_request, build_tool_bridge, granted_permissions, run_agent, MAX_ROUNDS, SYSTEM_PROMPT,
};
pub use runtime::{memory_path, resources_profile, Answer, Runtime};

/// Подготовить процесс к работе с координатами и захватом экрана.
///
/// Обёртка над [`alice_platform::prepare_process`]: точки входа зависят от
/// composition root, а не от платформенного крейта. Вызывать до создания
/// первого окна — иначе DPI-осведомлённость уже не изменить.
pub fn prepare_process() {
    alice_platform::prepare_process();
}
