//! IXI: ИИ-слой (Этап 12, Шаги 12.1–12.3).
//!
//! Крейт даёт ядру один контракт провайдера и всё, что нужно, чтобы работать
//! с локальной моделью честно:
//!
//! * [`provider::AiProvider`] — проверка доступности, возможности, генерация,
//!   вызов инструментов, тайм-ауты, отмена, ограничение контекста, ошибки;
//! * [`openai::OpenAiCompatProvider`] — один адаптер для `llama-server`, Ollama,
//!   vLLM и совместимых удалённых API (потоковая передача, настоящая отмена);
//! * [`catalog`] — модели с оценками по русскому языку, скорости, RAM/VRAM,
//!   вызову инструментов, лицензии и автономности (Шаг 12.2);
//! * [`selection`] — выбор модели под требования и ресурсы с перечнем причин
//!   отказа (Шаг 12.3);
//! * [`onboarding`] — план первого запуска: профиль под машину и модели,
//!   которых не хватает;
//! * [`local`] — обнаружение `llama-server`, проверка ресурсов до загрузки,
//!   запуск и остановка сервера.
//!
//! Правила те же, что у платформенного слоя: нет фиктивных ответов. Если
//! runtime, модель или память недоступны — это [`error::AiError::Unavailable`]
//! либо [`error::AiError::NoModel`] с причиной.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod catalog;
pub mod context;
pub mod error;
pub mod gguf;
pub mod kv_cache;
pub mod local;
pub mod message;
pub mod model_registry;
pub mod onboarding;
pub mod openai;
pub mod provider;
pub mod routing;
pub mod selection;
pub mod service;
pub mod tools;

pub use catalog::{
    builtin_catalog, find as find_model, ModelSpec, Rating, HEAVY_MODEL_ID, VOICE_MODEL_ID,
};
pub use context::{fit, ContextBudget, Fitted};
pub use error::{AiError, Result};
pub use gguf::{GgufInfo, KvGeometry};
pub use kv_cache::{
    choose_dtype, estimate, estimate_bytes, plan as plan_kv_cache, KvCacheDtype, KvCacheEstimate,
    KvCachePlan, KV_CACHE_ENV,
};
pub use local::{
    default_root, llm_model_id, llm_owner, stop_stale_servers, tts_vram_reserve, Inventory,
    LlamaServer, LocalRuntime, ModelFile, OrphanFile, MODELS_ENV, SERVER_ENV,
};
pub use message::{
    ChatRequest, ChatResponse, FinishReason, Message, Role, ToolCall, ToolSpec, Usage,
};
pub use onboarding::{
    dialogue_need, human_name, installer_name, profile_view, recommend, voice_need, ModelNeed,
    ProfileView, Recommendation,
};
pub use openai::OpenAiCompatProvider;
pub use provider::{AiProvider, Availability, ProviderCapabilities};
pub use routing::{
    classify, fast_candidates, Classification, Decision, FastState, Mode, Policy, Router, Shape,
    Tier, ROUTING_ENV,
};
pub use selection::{
    dialogue_requirements, select, select_available, select_exact, select_exact_available,
    Rejection, Requirements, Selection,
};
pub use service::{AiRouter, ChatOutcome, LocalAi, PreparedAi, RouterStep};
