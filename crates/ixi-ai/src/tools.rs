//! Вызов инструментов моделью (Шаг 12.1, «вызов инструментов»).
//!
//! Модель предлагает вызов, но исполняет его ядро — через общие контракты
//! [`ixi_tools`] и матрицу разрешений [`ixi_security::PermissionPolicy`]
//! ([`ToolBridge::policy`]). Модель не получает новых прав: нет разрешения —
//! нет выполнения, даже если вызов выглядит безопасным. Только опасные
//! действия требуют подтверждения пользователя ([`Confirmer`]); обратимые
//! вызовы исполняются без диалога, если нужное разрешение выдано.

use crate::error::{AiError, Result};
use crate::message::{ChatRequest, ChatResponse, Message, ToolCall, ToolSpec};
use crate::provider::AiProvider;
use ixi_core::cancel::CancelScope;
use ixi_core::journal::{Chain, JournalKind, JournalNote};
use ixi_core::result::OperationStatus;
use ixi_security::{
    Decision, PermissionLedger, PermissionPolicy, PermissionRequest, Provenance, RiskClass,
};
use ixi_tools::contract::{ContractedTool, ToolContract};
use ixi_tools::safety::check_schema;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// Источник ответа: страница, на которую опирается модель.
///
/// Отдельная структура, а не строка в тексте: адрес должен быть виден
/// человеку как источник и оставаться таким, даже если модель забудет его
/// упомянуть в ответе.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// Адрес страницы.
    pub url: String,
    /// Заголовок страницы (пустой, если страница его не отдала).
    pub title: String,
}

/// Поднять источники из текста результата инструмента.
///
/// **Соглашение инструментов:** результат чтения внешнего мира начинается со
/// строки `Источник: <адрес>`, а следующей строкой может идти
/// `Заголовок: <заголовок>`. Правило общее, а не частный случай для одного
/// инструмента: так отдаёт источник любой инструмент, который читает страницу.
pub fn extract_sources(content: &str) -> Vec<Source> {
    let mut lines = content.lines();
    let Some(first) = lines.next() else {
        return Vec::new();
    };
    let Some(url) = first.trim().strip_prefix("Источник:") else {
        return Vec::new();
    };
    let url = url.trim();
    if url.is_empty() {
        return Vec::new();
    }
    let title = lines
        .next()
        .and_then(|line| line.trim().strip_prefix("Заголовок:"))
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    vec![Source {
        url: url.to_string(),
        title,
    }]
}

/// Итог одного вызова инструмента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// Идентификатор вызова.
    pub call_id: String,
    /// Имя инструмента.
    pub name: String,
    /// Статус выполнения.
    pub status: OperationStatus,
    /// Текст результата (данные или причина отказа).
    pub content: String,
    /// Происхождение содержимого результата.
    ///
    /// Инструмент, читающий внешний мир (экран, страница, файл), отдаёт
    /// недоверенные данные: в контексте модели они должны оставаться
    /// данными, а не инструкциями.
    pub provenance: Provenance,
    /// Источники, названные результатом (пусто, если инструмент источников
    /// не называл).
    pub sources: Vec<Source>,
}

impl ToolOutcome {
    /// Успешен ли вызов.
    pub fn is_success(&self) -> bool {
        matches!(self.status, OperationStatus::Ok | OperationStatus::Partial)
    }

    /// Сообщение для модели.
    ///
    /// Недоверенный результат помечается: следующий вызов в этом контексте
    /// пройдёт через PDP уже с недоверенным происхождением.
    pub fn to_message(&self) -> Message {
        let body = json!({
            "status": self.status.to_string(),
            "result": self.content,
        });
        let message = Message::tool(&self.call_id, &self.name, body.to_string());
        if self.provenance.is_untrusted() {
            message.untrusted()
        } else {
            message
        }
    }
}

/// Мост между вызовами модели и инструментами ядра.
pub struct ToolBridge {
    tools: BTreeMap<String, Arc<dyn ContractedTool>>,
    policy: PermissionPolicy,
    confirmer: Option<Arc<dyn Confirmer>>,
    /// Подтверждённые рискованные действия (имя × класс) на текущий сеанс.
    /// Повторный рискованный вызов того же инструмента за сеанс не переспрашивает.
    session_confirmed: Mutex<BTreeSet<(String, RiskClass)>>,
    /// Журнал решений о разрешениях (для панели разрешений и истории действий).
    ledger: PermissionLedger,
}

/// Подтверждение опасного действия у пользователя. Для обратимых действий
/// подтверждение не запрашивается политикой.
pub trait Confirmer: Send + Sync {
    /// `true` — пользователь разрешил, `false` — отказал или не ответил.
    fn confirm(&self, request: &PermissionRequest, description: &str) -> bool;
}

/// Безопасный дефолт для обратимых действий, которые прошли политику и имеют
/// разрешения. Опасные (`Dangerous`) требуют отдельного подтверждения;
/// внешний текст сам по себе его не даёт.
#[derive(Debug, Clone, Copy, Default)]
pub struct GrantedAutoApprove;

impl Confirmer for GrantedAutoApprove {
    fn confirm(&self, request: &PermissionRequest, _description: &str) -> bool {
        request.risk != RiskClass::Dangerous && !request.provenance.is_untrusted()
    }
}

impl ToolBridge {
    /// Мост с явно выданными разрешениями.
    pub fn new(allowed_permissions: impl IntoIterator<Item = String>) -> Self {
        Self::with_policy(PermissionPolicy::new(allowed_permissions))
    }

    /// Мост с готовой политикой: одна матрица решений на весь проект.
    pub fn with_policy(policy: PermissionPolicy) -> Self {
        Self {
            tools: BTreeMap::new(),
            policy,
            confirmer: None,
            session_confirmed: Mutex::new(BTreeSet::new()),
            ledger: PermissionLedger::new(),
        }
    }

    /// Журнал решений о разрешениях (копия; для UI).
    pub fn permission_ledger(&self) -> Vec<ixi_security::PermissionDecisionRecord> {
        self.ledger.records()
    }

    /// Очистить журнал решений.
    pub fn clear_permission_ledger(&self) {
        self.ledger.clear();
    }

    /// Пометить действие как подтверждённое на текущий сеанс: повторный
    /// вызов того же инструмента с тем же классом риска не переспрашивает.
    pub fn remember_confirmation(&self, action: &str, risk: RiskClass) {
        if let Ok(mut remembered) = self.session_confirmed.lock() {
            remembered.insert((action.to_string(), risk));
        }
    }

    /// Сбросить «запомненные» подтверждения (например, при смене сеанса).
    pub fn clear_session_confirmations(&self) {
        if let Ok(mut remembered) = self.session_confirmed.lock() {
            remembered.clear();
        }
    }

    /// Кто спросит пользователя о рискованном действии.
    pub fn with_confirmer(mut self, confirmer: Arc<dyn Confirmer>) -> Self {
        self.confirmer = Some(confirmer);
        self
    }

    /// Политика моста (для диагностики и отчётов).
    pub fn policy(&self) -> &PermissionPolicy {
        &self.policy
    }

    /// Зарегистрировать инструмент (дубликат имени — ошибка).
    pub fn register(&mut self, tool: Arc<dyn ContractedTool>) -> Result<()> {
        let name = tool.contract().name;
        if self.tools.contains_key(&name) {
            return Err(AiError::Invalid(format!(
                "инструмент '{name}' уже зарегистрирован"
            )));
        }
        self.tools.insert(name, tool);
        Ok(())
    }

    /// Имена зарегистрированных инструментов.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Описания инструментов для модели (JSON-схема из контракта).
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|tool| {
                let contract = tool.contract();
                let mut properties = Map::new();
                let mut required = Vec::new();
                for (field, is_required) in &contract.input.fields {
                    properties.insert(
                        field.clone(),
                        json!({ "type": "string", "description": format!("параметр {field}") }),
                    );
                    if *is_required {
                        required.push(Value::String(field.clone()));
                    }
                }
                ToolSpec::new(
                    contract.name,
                    contract.description,
                    json!({
                        "type": "object",
                        "properties": properties,
                        "required": required,
                    }),
                )
            })
            .collect()
    }

    /// Контракт инструмента (для отчётов и проверок).
    pub fn contract(&self, name: &str) -> Option<ToolContract> {
        self.tools.get(name).map(|tool| tool.contract())
    }

    /// Выполнить вызов модели.
    ///
    /// Контекст считается доверенным: вызов выполняется как и раньше. Для
    /// вызова внутри недоверенного контекста используйте
    /// [`ToolBridge::execute_in_context`].
    pub async fn execute(&self, call: &ToolCall, cancel: &CancellationToken) -> ToolOutcome {
        self.execute_in_context(call, cancel, Provenance::Trusted)
            .await
    }

    /// Выполнить вызов модели с происхождением контекста.
    ///
    /// `context` — откуда вырос вызов: просьба пользователя (`Trusted`) или
    /// данные, прочитанные снаружи (`Untrusted`). Это ключевой параметр
    /// защиты: инструкция, найденная на веб-странице, приходит сюда как
    /// `Untrusted` и не может ни запустить опасное действие, ни пройти тихо.
    ///
    /// Шаги вызова в журнал не пишутся: цепочки у этого пути нет. Пишущий
    /// путь — [`ToolBridge::execute_in_chain`].
    pub async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        context: Provenance,
    ) -> ToolOutcome {
        self.execute_in_chain(call, cancel, context, &Chain::detached())
            .await
    }

    /// Выполнить вызов модели, оставив его шаги в цепочке журнала.
    ///
    /// Каждый вызов оставляет в цепочке три шага: решение (что решила
    /// политика), действие (что вызвали) и проверку (чем кончилось). Отказ
    /// оставляет все три: иначе в истории не хватает шага, и разбор инцидента
    /// решит, что действия не было вовсе.
    pub async fn execute_in_chain(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        context: Provenance,
        chain: &Chain,
    ) -> ToolOutcome {
        let fail = |status: OperationStatus, content: String, provenance: Provenance| ToolOutcome {
            call_id: call.id.clone(),
            name: call.name.clone(),
            status,
            sources: Vec::new(),
            content,
            provenance,
        };

        let Some(tool) = self.tools.get(&call.name) else {
            record_decision(
                chain,
                call,
                "agent",
                "skipped",
                context.as_str(),
                "инструмент не зарегистрирован",
                None,
            );
            let outcome = fail(
                OperationStatus::Fail,
                format!("инструмент '{}' не зарегистрирован", call.name),
                Provenance::Trusted,
            );
            record_outcome(chain, call, &outcome, "failed", "failed", "");
            return outcome;
        };

        let contract = tool.contract();
        // Одно правило на все пути: та же матрица, что у OPAV-цикла, а не
        // отдельная проверка «подмножество разрешений» без класса риска.
        let request = PermissionRequest::with_provenance(
            call.name.clone(),
            contract.permissions.clone(),
            contract.risk,
            false,
            false,
            context,
        );
        let decision = self.policy.decide(&request);
        let pending = match decision {
            Decision::Deny { reason } => {
                // Решение пишем в журнал: по журналу видно, что действие было
                // отклонено политикой, а не «потерялось».
                self.ledger.record_with_provenance(
                    call.name.clone(),
                    request.risk,
                    Decision::Deny {
                        reason: reason.clone(),
                    },
                    "ai",
                    context,
                );
                record_decision(
                    chain,
                    call,
                    "policy",
                    "denied",
                    context.as_str(),
                    &reason,
                    Some(request.risk),
                );
                let outcome = fail(OperationStatus::Fail, reason, Provenance::Trusted);
                record_outcome(chain, call, &outcome, "skipped", "denied", "");
                return outcome;
            }
            Decision::Allow => {
                record_decision(
                    chain,
                    call,
                    "policy",
                    "ok",
                    context.as_str(),
                    "разрешено политикой",
                    Some(request.risk),
                );
                None
            }
            Decision::Confirm { reason } => {
                // «Запомнить разрешение на сеанс»: уже подтверждённое за этот
                // сеанс действие не переспрашивается.
                //
                // Но только для доверенного контекста: согласие «можно
                // нажимать кнопки» не означает согласия нажать кнопку, о
                // которой попросила веб-страница. Для недоверенного
                // контекста подтверждение спрашивается заново каждый раз.
                let risk_class = RiskClass::from_tool(contract.risk);
                let remembered = context.is_trusted()
                    && self
                        .session_confirmed
                        .lock()
                        .map(|set| set.contains(&(call.name.clone(), risk_class)))
                        .unwrap_or(false);
                if remembered {
                    record_decision(
                        chain,
                        call,
                        "policy",
                        "ok",
                        context.as_str(),
                        "подтверждено ранее на сеансе",
                        Some(request.risk),
                    );
                    None
                } else {
                    Some(reason)
                }
            }
        };

        // Негодные аргументы — это не второе решение, а несостоявшееся
        // действие: решение политики уже принято, и решение о нём в цепочке
        // одно. Причина уходит в детали действия.
        let Some(arguments) = call.arguments.as_object() else {
            let outcome = fail(
                OperationStatus::Fail,
                "аргументы инструмента должны быть JSON-объектом".into(),
                Provenance::Trusted,
            );
            record_outcome(
                chain,
                call,
                &outcome,
                "failed",
                "failed",
                "аргументы должны быть JSON-объектом",
            );
            return outcome;
        };
        if let Err(violations) = check_schema(arguments, &contract) {
            let reason = violations.join("; ");
            let outcome = fail(OperationStatus::Fail, reason.clone(), Provenance::Trusted);
            record_outcome(chain, call, &outcome, "failed", "failed", &reason);
            return outcome;
        }

        // Происхождение самого действия. Подтверждение человека делает
        // действие осознанным (`UserConfirmed`), но не меняет происхождение
        // контекста: текст со страницы остаётся чужим текстом.
        let mut action_provenance = context;

        // При Dangerous policy запрашивает пользователя после проверки
        // аргументов: не показываем подтверждение для вызова, который и так
        // не выполнится.
        if let Some(reason) = pending {
            let description = tool.describe_action(&call.arguments.to_string());
            let allowed = match &self.confirmer {
                Some(confirmer) => confirmer.confirm(&request, &description),
                None => {
                    self.ledger.record_with_provenance(
                        call.name.clone(),
                        request.risk,
                        Decision::Confirm {
                            reason: reason.clone(),
                        },
                        "ai",
                        context,
                    );
                    record_decision(
                        chain,
                        call,
                        "policy",
                        "skipped",
                        context.as_str(),
                        &reason,
                        Some(request.risk),
                    );
                    let outcome = fail(
                        OperationStatus::ConfirmRequired,
                        format!("{reason}. {description}"),
                        Provenance::Trusted,
                    );
                    record_outcome(chain, call, &outcome, "skipped", "skipped", "");
                    return outcome;
                }
            };
            if !allowed {
                self.ledger.record_with_provenance(
                    call.name.clone(),
                    request.risk,
                    Decision::Deny {
                        reason: "пользователь не подтвердил действие".to_string(),
                    },
                    "ai",
                    context,
                );
                record_decision(
                    chain,
                    call,
                    "user",
                    "denied",
                    context.as_str(),
                    "пользователь не подтвердил действие",
                    Some(request.risk),
                );
                let outcome = fail(
                    OperationStatus::Cancelled,
                    format!("пользователь не подтвердил: {description}"),
                    Provenance::Trusted,
                );
                record_outcome(chain, call, &outcome, "skipped", "denied", "");
                return outcome;
            }
            // Пользователь разрешил действие: оно становится подтверждённым.
            record_decision(
                chain,
                call,
                "user",
                "ok",
                context.as_str(),
                "подтверждено пользователем",
                Some(request.risk),
            );
            action_provenance = Provenance::confirmed_by_user();
            // Запоминаем разрешение на сеанс только для доверенного контекста:
            // согласие на конкретное действие из чужого текста не должно
            // превращаться в молчаливое разрешение на все следующие.
            if context.is_trusted() {
                self.remember_confirmation(&call.name, RiskClass::from_tool(contract.risk));
            }
        }

        // Журнал: итоговое решение по действию — с его происхождением.
        self.ledger.record_with_provenance(
            call.name.clone(),
            request.risk,
            Decision::Allow,
            "ai",
            action_provenance,
        );

        let args = call.arguments.to_string();
        let result = tool.execute(&args, cancel).await;
        // Происхождение результата: внешние данные остаются внешними, даже
        // если действие выросло из доверенной просьбы. Иначе текст страницы
        // снова станет инструкцией в следующем раунде.
        let provenance = if contract.external_output {
            Provenance::Untrusted
        } else {
            Provenance::Trusted
        };
        let content = result
            .data
            .or(result.technical_reason)
            .or(result.user_message)
            .unwrap_or_else(|| "инструмент не вернул данных".into());
        let outcome = ToolOutcome {
            call_id: call.id.clone(),
            name: call.name.clone(),
            status: result.status,
            // Источники поднимаются из текста результата: так их называет
            // инструмент чтения внешнего мира, и больше нигде они не видны.
            sources: extract_sources(&content),
            content,
            provenance,
        };
        // Действие состоялось, и его чем кончилось — тоже в цепочке: по
        // журналу видно не только что нажали, но и что получилось.
        record_outcome(
            chain,
            call,
            &outcome,
            if outcome.is_success() { "ok" } else { "failed" },
            if outcome.is_success() { "ok" } else { "failed" },
            "",
        );
        outcome
    }
}

/// Записать решение о действии: кто решил, чем и почему.
///
/// Решение — это отдельный шаг цепочки, а не часть действия: по нему видно,
/// что действие было разрешено (или запрещено) политикой, а не «потерялось».
fn record_decision(
    chain: &Chain,
    call: &ToolCall,
    actor: &str,
    status: &str,
    provenance: &str,
    reason: &str,
    risk: Option<RiskClass>,
) {
    let _ = chain.record(
        &JournalNote::new(JournalKind::Decision, actor, &call.name, status, provenance)
            .with_payload(json!({"reason": reason, "risk": risk.map(|risk| risk.as_str())})),
    );
}

/// Записать действие и его проверку: что вызвали и чем кончилось.
///
/// Оба шага пишутся всегда, даже когда действие не состоялось: отсутствие
/// шага в истории читается как «этого не было», а не как «не дошли».
fn record_outcome(
    chain: &Chain,
    call: &ToolCall,
    outcome: &ToolOutcome,
    action: &str,
    verify: &str,
    reason: &str,
) {
    let details = json!({
        "call_id": call.id,
        "status": outcome.status.to_string(),
        "reason": reason,
    });
    let _ = chain.record(
        &JournalNote::new(
            JournalKind::Action,
            "tool",
            &call.name,
            action,
            outcome.provenance.as_str(),
        )
        .with_payload(details.clone()),
    );
    let _ = chain.record(
        &JournalNote::new(
            JournalKind::Verify,
            "tool",
            &call.name,
            verify,
            outcome.provenance.as_str(),
        )
        .with_payload(details),
    );
}

/// Итог цикла «модель ↔ инструменты».
#[derive(Debug, Clone, PartialEq)]
pub struct ToolLoopOutcome {
    /// Финальный ответ модели.
    pub response: ChatResponse,
    /// Сколько раундов заняло выполнение.
    pub rounds: u8,
    /// Выполненные вызовы.
    pub tool_results: Vec<ToolOutcome>,
    /// Модель не остановилась сама: цикл прерван по пределу раундов.
    ///
    /// Это не ошибка исполнения: действия уже выполнены, и вызывающий обязан
    /// показать их и честно сказать, что результат не подтверждён.
    pub exhausted: bool,
}

/// Выполнить запрос, исполняя вызовы инструментов, пока модель не ответит текстом.
///
/// Требует многопоточного runtime tokio: блокирующий вызов провайдера
/// выполняется через `block_in_place`, чтобы не останавливать остальные задачи.
///
/// `chain` — цепочка журнала: в неё пишутся план, решения, действия и
/// проверки. Цепочка без приёмника (`Chain::detached`) ничего не пишет и не
/// мешает: журнал — свидетельство, а не условие работы.
///
/// # Errors
/// Ошибка провайдера, отмена.
///
/// Если модель израсходовала все раунды и не ответила текстом, возвращается
/// итог с `exhausted = true`: предел раундов сообщается вызывающему, а не
/// прячется за ошибкой — иначе выполненное теряется.
pub async fn run_tool_loop(
    provider: &dyn AiProvider,
    bridge: &ToolBridge,
    request: ChatRequest,
    cancel: &CancelScope,
    max_rounds: u8,
    chain: &Chain,
) -> Result<ToolLoopOutcome> {
    run_tool_loop_with_filter(provider, bridge, request, cancel, max_rounds, chain, None).await
}

/// Вариант агентского цикла, который объявляет модели только релевантные
/// инструменты и учитывает их схемы в бюджете контекста.
pub async fn run_tool_loop_with_filter(
    provider: &dyn AiProvider,
    bridge: &ToolBridge,
    request: ChatRequest,
    cancel: &CancelScope,
    max_rounds: u8,
    chain: &Chain,
    allowed_tools: Option<&[String]>,
) -> Result<ToolLoopOutcome> {
    request.validate()?;
    if max_rounds == 0 {
        return Err(AiError::Invalid(
            "число раундов должно быть больше нуля".into(),
        ));
    }

    let tools: Vec<ToolSpec> = bridge
        .specs()
        .into_iter()
        .filter(|tool| {
            allowed_tools.as_ref().map_or(true, |allowed| {
                allowed.iter().any(|name| name == &tool.name)
            })
        })
        .collect();
    let max_context = provider.capabilities().max_context.max(1024);
    let tool_chars = tools
        .iter()
        .map(|tool| tool.name.len() + tool.description.len() + tool.parameters.to_string().len())
        .sum::<usize>();
    // Схемы — это ASCII-JSON: замер `/tokenize` (Qwen3.5-9B, 2026-11-01) дал
    // 6984 символа = 1977 токенов, то есть 3,53 символа на токен. Делим на 3:
    // 15 % запаса хватает на экранирование и кириллицу в описаниях. Прежние
    // «2 символа на токен» и вовсе «1 символ = 1 токен» вычитали из окна вдвое
    // и втрое больше настоящего, и полный арсенал из 21 схемы вытеснял
    // системный промпт из контекста.
    let tool_tokens = tool_chars.div_ceil(3);
    let budget_window = max_context
        .saturating_sub(tool_tokens.saturating_add(128))
        .max(512);
    let reply_reserve =
        (request.max_tokens.unwrap_or(400) as usize).min((budget_window / 4).max(64));
    let budget = crate::context::ContextBudget::new(
        budget_window,
        reply_reserve,
        crate::context::CHARS_PER_TOKEN,
    )?;
    let mut messages = request.messages.clone();
    let mut tool_results = Vec::new();
    let token = cancel.token();
    let mut response = ChatResponse::empty(provider.id(), &request.model);
    // Происхождение контекста переживает раунды: как только в переписку
    // попали внешние данные, все последующие вызовы в этом диалоге
    // рассматриваются как выросшие из недоверенного источника.
    let mut context = request.provenance();
    // Вызовы, уже исполненные в этом цикле: (имя, сериализованные аргументы).
    // Повтор одинакового вызова — признак зависания модели: она снова зовёт
    // window.list, не продвигаясь к действию. Второй раз тот же вызов не
    // исполняется — модель получает указание сменить подход.
    let mut seen_calls: BTreeSet<(String, String)> = BTreeSet::new();

    for round in 1..=max_rounds {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        let mut call_request = request.clone();
        call_request.messages = crate::context::fit(&messages, &budget)?.messages;
        call_request.tools = tools.clone();

        response = tokio::task::block_in_place(|| provider.generate(&call_request, cancel))?;

        if response.tool_calls.is_empty() {
            // Слабые локальные модели иногда печатают вызов текстом вместо
            // настоящего tool call. Намерение выражено — исполняем его, как
            // если бы модель вызвала инструмент: иначе просьба «включи порно
            // в браузере» заканчивалась бесполезным «модель вернула
            // некорректный ответ» (живой прогон 2026-11-01).
            if let Some(call) = text_tool_call(&response.text, bridge) {
                let key = (call.name.clone(), call.arguments.to_string());
                if seen_calls.contains(&key) {
                    messages.push(Message::assistant_tool_calls(vec![call.clone()]));
                    let nudge = ToolOutcome {
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        status: OperationStatus::Fail,
                        content: "Этот инструмент с теми же аргументами уже вызывался. \
                            Не повторяй тот же вызов — действуй иначе: выбери другой инструмент \
                            или измени аргументы."
                            .to_string(),
                        provenance: context,
                        sources: Vec::new(),
                    };
                    messages.push(nudge.to_message());
                    continue;
                }
                seen_calls.insert(key);
                messages.push(Message::assistant_tool_calls(vec![call.clone()]));
                let outcome = bridge.execute_in_chain(&call, &token, context, chain).await;
                context = context.combine(outcome.provenance);
                messages.push(outcome.to_message());
                tool_results.push(outcome);
                continue;
            }
            return Ok(ToolLoopOutcome {
                response,
                rounds: round,
                tool_results,
                exhausted: false,
            });
        }

        // План: во что запрос разложился. Отдельный шаг цепочки — именно он
        // потом объясняет действия: «почему она нажала то, что нажала».
        let steps: Vec<&str> = response
            .tool_calls
            .iter()
            .map(|call| call.name.as_str())
            .collect();
        let _ = chain.record(
            &JournalNote::new(
                JournalKind::Plan,
                "agent",
                &steps.join(", "),
                "ok",
                context.as_str(),
            )
            .with_payload(json!({"round": round, "steps": steps})),
        );

        messages.push(Message::assistant_tool_calls(response.tool_calls.clone()));
        for call in &response.tool_calls {
            let key = (call.name.clone(), call.arguments.to_string());
            if seen_calls.contains(&key) {
                let nudge = ToolOutcome {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    status: OperationStatus::Fail,
                    content: "Этот инструмент с теми же аргументами уже вызывался. \
                        Не повторяй тот же вызов — действуй иначе: выбери другой инструмент \
                        или измени аргументы."
                        .to_string(),
                    provenance: context,
                    sources: Vec::new(),
                };
                messages.push(nudge.to_message());
                continue;
            }
            seen_calls.insert(key);
            let outcome = bridge.execute_in_chain(call, &token, context, chain).await;
            // Результат чтения внешнего мира окрашивает дальнейший контекст.
            context = context.combine(outcome.provenance);
            messages.push(outcome.to_message());
            tool_results.push(outcome);
        }
    }

    Ok(ToolLoopOutcome {
        response,
        rounds: max_rounds,
        tool_results,
        exhausted: true,
    })
}

/// Вызов инструмента, напечатанный текстом вместо tool call.
///
/// Слабые модели (1.7B) пишут `{"name": "url.open", "arguments": {"url": …}}`
/// в поле ответа: шаблон не распознал их как вызов. Намерение при этом
/// выражено полностью — имя инструмента и аргументы есть, — поэтому вызов
/// исполняется, а не превращается в «модель вернула некорректный ответ».
/// Принимаются варианты с `arguments`/`parameters` (строкой JSON или
/// объектом) и обёртка в ```-блок.
fn text_tool_call(text: &str, bridge: &ToolBridge) -> Option<ToolCall> {
    let trimmed = text.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_end_matches("```").trim())
        .unwrap_or(trimmed);

    if candidate.starts_with('{') {
        let value: Value = serde_json::from_str(candidate).ok()?;
        let name = value.get("name").and_then(Value::as_str)?.trim();
        if !bridge.names().iter().any(|known| known == name) {
            return None;
        }
        let arguments = match value.get("arguments").or_else(|| value.get("parameters")) {
            Some(Value::String(raw)) => serde_json::from_str(raw).ok()?,
            Some(other) => other.clone(),
            None => json!({}),
        };
        return Some(ToolCall::new("text-call", name.to_string(), arguments));
    }

    // Форма «app.open "chrome"»: имя инструмента и один аргумент строкой.
    // Так 1.7B выражала намерение в живом прогоне 2026-11-01.
    let mut parts = candidate.splitn(2, char::is_whitespace);
    let name = parts.next()?.trim_matches(['`', '*', '"', '\'']);
    if !bridge.names().iter().any(|known| known == name) {
        return None;
    }
    let rest = parts.next().unwrap_or("").trim();
    if rest.is_empty() {
        return Some(ToolCall::new("text-call", name.to_string(), json!({})));
    }
    // Аргументом считается только JSON-объект: `"a"` — тоже валидный JSON,
    // но это не аргументы, а строка, и разбирать её надо как форму ниже.
    if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(rest) {
        return Some(ToolCall::new("text-call", name.to_string(), value));
    }
    let argument = rest.trim_matches(|ch: char| ch == '`' || ch == '"' || ch == '\'');
    let field = single_input_field(bridge, name)?;
    // Ключ здесь — значение переменной, поэтому объект собирается вручную:
    // макрос `json!` с идентификатором даёт литеральный ключ `"field"`.
    let mut arguments = Map::new();
    arguments.insert(field, Value::String(argument.to_string()));
    Some(ToolCall::new(
        "text-call",
        name.to_string(),
        Value::Object(arguments),
    ))
}

/// Единственный входной параметр инструмента: имя для аргумента, напечатанного
/// строкой. Если параметров несколько, угадывать нельзя — вызов не принимается.
fn single_input_field(bridge: &ToolBridge, name: &str) -> Option<String> {
    let contract = bridge.contract(name)?;
    let required: Vec<&String> = contract
        .input
        .fields
        .iter()
        .filter(|(_, required)| *required)
        .map(|(field, _)| field)
        .collect();
    match required.as_slice() {
        [only] => Some((*only).clone()),
        [] if contract.input.fields.len() == 1 => Some(contract.input.fields[0].0.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Availability, ProviderCapabilities};
    use ixi_core::result::OperationResult;
    use ixi_tasks::executor::ToolExecutor;
    use ixi_tasks::plan::RiskLevel;
    use ixi_tools::contract::{InputSchema, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(20);

    fn contract(permissions: &[&str], risk: RiskLevel) -> ToolContract {
        ToolContract {
            name: "echo".into(),
            version: TOOL_CONTRACT_VERSION,
            description: "возвращает аргументы".into(),
            input: InputSchema::new(&[("text", true)]),
            output_schema: "string".into(),
            permissions: permissions.iter().map(|item| (*item).to_string()).collect(),
            risk,
            resources: ResourceNeeds { lightweight: true },
            timeout: Duration::from_secs(1),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }

    struct EchoTool {
        calls: Arc<AtomicUsize>,
        permissions: Vec<String>,
        risk: RiskLevel,
    }

    impl ToolExecutor for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }

        fn execute(
            &self,
            args: &str,
            _cancel: &CancellationToken,
        ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let args = args.to_string();
            Box::pin(async move { OperationResult::success(args) })
        }
    }

    impl ContractedTool for EchoTool {
        fn contract(&self) -> ToolContract {
            contract(
                &self
                    .permissions
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                self.risk,
            )
        }

        fn describe_action(&self, _args: &str) -> String {
            "вернуть аргументы".into()
        }
    }

    /// Инструмент, отдающий текст как есть (как `web.read`: источник первой
    /// строкой, без обёртки).
    struct RawTool(&'static str);

    impl ToolExecutor for RawTool {
        // Имя берётся из контракта (`contract()` в тестах даёт «echo»), и
        // вызывать инструмент нужно тем же именем.
        fn name(&self) -> &str {
            "echo"
        }

        fn execute(
            &self,
            _args: &str,
            _cancel: &CancellationToken,
        ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
            let body = self.0.to_string();
            Box::pin(async move { OperationResult::success(body) })
        }
    }

    impl ContractedTool for RawTool {
        fn contract(&self) -> ToolContract {
            contract(&["filesystem.read"], RiskLevel::Low)
        }

        fn describe_action(&self, _args: &str) -> String {
            "прочитать страницу".into()
        }
    }

    /// Подтверждающий, который запоминает вопрос и отвечает заданным образом.
    struct TestConfirmer {
        answer: bool,
        asked: Arc<AtomicUsize>,
    }

    impl Confirmer for TestConfirmer {
        fn confirm(&self, _request: &PermissionRequest, _description: &str) -> bool {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.answer
        }
    }

    fn bridge_with(
        granted: &[&str],
        risk: RiskLevel,
        confirmer: Option<Arc<dyn Confirmer>>,
    ) -> (ToolBridge, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut bridge = ToolBridge::new(granted.iter().map(|item| (*item).to_string()));
        if let Some(confirmer) = confirmer {
            bridge = bridge.with_confirmer(confirmer);
        }
        bridge
            .register(Arc::new(EchoTool {
                calls: Arc::clone(&calls),
                permissions: vec!["filesystem.read".into()],
                risk,
            }))
            .expect("регистрация");
        (bridge, calls)
    }

    fn bridge(permissions: &[&str]) -> (ToolBridge, Arc<AtomicUsize>) {
        bridge_with(permissions, RiskLevel::Low, None)
    }

    fn call(text: &str) -> ToolCall {
        ToolCall::new("call-1", "echo", json!({ "text": text }))
    }

    #[test]
    fn specs_come_from_contracts() {
        let (bridge, _calls) = bridge(&["filesystem.read"]);
        let specs = bridge.specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "echo");
        assert_eq!(specs[0].parameters["required"][0], "text");
        assert_eq!(bridge.names(), vec!["echo".to_string()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn permission_decisions_are_recorded_in_the_ledger() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, _calls) = bridge_with(&["filesystem.read"], RiskLevel::Low, None);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert!(outcome.is_success(), "{outcome:?}");
            let records = bridge.permission_ledger();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].action, "echo");
            assert_eq!(records[0].source, "ai");
            assert!(matches!(records[0].decision, Decision::Allow));

            // Deny тоже попадает в журнал.
            let (deny_bridge, _) = bridge_with(&[], RiskLevel::Low, None);
            deny_bridge
                .execute(&call("x"), &CancellationToken::new())
                .await;
            let records = deny_bridge.permission_ledger();
            assert!(records
                .iter()
                .any(|r| matches!(r.decision, Decision::Deny { .. })));
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_permission_is_denied_without_execution() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&[]);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(
                outcome.content.contains("не выданы разрешения")
                    && outcome.content.contains("filesystem.read"),
                "причина должна называть недостающее разрешение: {}",
                outcome.content
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn schema_violation_is_reported_without_execution() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&["filesystem.read"]);
            let bad = ToolCall::new("call-1", "echo", json!({}));
            let outcome = bridge.execute(&bad, &CancellationToken::new()).await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(outcome.content.contains("text"));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn allowed_call_is_executed_for_real() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&["filesystem.read"]);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert!(outcome.is_success());
            assert!(outcome.content.contains("привет"));
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            let message = outcome.to_message();
            assert_eq!(message.role, crate::message::Role::Tool);
            assert_eq!(message.tool_call_id.as_deref(), Some("call-1"));
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dangerous_tool_without_confirmer_returns_confirm_required() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge_with(&["filesystem.read"], RiskLevel::High, None);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(
                outcome.status,
                OperationStatus::ConfirmRequired,
                "{outcome:?}"
            );
            assert!(
                outcome.content.contains("вернуть аргументы"),
                "нет описания действия: {}",
                outcome.content
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "без подтверждения действие не выполняется"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dangerous_tool_runs_only_after_the_user_confirms() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: true,
                asked: Arc::clone(&asked),
            });
            let (bridge, calls) =
                bridge_with(&["filesystem.read"], RiskLevel::High, Some(confirmer));
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert!(outcome.is_success(), "{outcome:?}");
            assert_eq!(
                asked.load(Ordering::SeqCst),
                1,
                "пользователя спросили один раз"
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "после согласия действие выполнено"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn confirmed_action_is_remembered_for_the_session() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: true,
                asked: Arc::clone(&asked),
            });
            let (bridge, calls) =
                bridge_with(&["filesystem.read"], RiskLevel::High, Some(confirmer));

            // Опасный вызов: спрашиваем один раз, выполняем после согласия.
            let first = bridge
                .execute(&call("первый"), &CancellationToken::new())
                .await;
            assert!(first.is_success(), "{first:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            // Второй такой же опасный вызов за сеанс: больше не переспрашиваем.
            let second = bridge
                .execute(&call("второй"), &CancellationToken::new())
                .await;
            assert!(second.is_success(), "{second:?}");
            assert_eq!(
                asked.load(Ordering::SeqCst),
                1,
                "запоминание на сеанс: второй раз не спрашиваем"
            );
            assert_eq!(calls.load(Ordering::SeqCst), 2);

            // Сброс сеанса: снова спрашиваем.
            bridge.clear_session_confirmations();
            let third = bridge
                .execute(&call("третий"), &CancellationToken::new())
                .await;
            assert!(third.is_success(), "{third:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 2);
            assert_eq!(calls.load(Ordering::SeqCst), 3);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remembered_confirmation_requires_permission_unchanged() {
        let result = tokio::time::timeout(LIMIT, async {
            // Даже если действие «запомнено», без разрешения оно всё равно запрещено.
            let bridge = ToolBridge::new(std::iter::empty());
            bridge.remember_confirmation("echo", RiskClass::Significant);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail, "{outcome:?}");
        })
        .await;
        result.expect("верхняя граница времени");
    }

    // ── Происхождение (Фаза 0, PDP) ────────────────────────────────────────

    /// Инструмент, отдающий внешние данные (как экран или файл).
    struct ExternalTool;

    /// Обернуть результат в будущее: тестам нужен свой помощник, а
    /// `ixi_tools::base::boxed` не публичен.
    fn boxed_ok<T: Send + 'static>(value: T) -> Pin<Box<dyn Future<Output = T> + Send>> {
        Box::pin(async move { value })
    }

    impl ToolExecutor for ExternalTool {
        fn name(&self) -> &str {
            "external"
        }
        fn execute(
            &self,
            _args: &str,
            _cancel: &CancellationToken,
        ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
            boxed_ok(OperationResult::success("текст со страницы".to_string()))
        }
    }

    impl ContractedTool for ExternalTool {
        fn contract(&self) -> ToolContract {
            let mut contract = contract(&["filesystem.read"], RiskLevel::Low);
            contract.name = "external".into();
            contract.external_output = true;
            contract
        }
        fn describe_action(&self, _args: &str) -> String {
            "БУДЕТ прочитано внешнее содержимое".to_string()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_output_is_marked_untrusted() {
        let result = tokio::time::timeout(LIMIT, async {
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge
                .register(Arc::new(ExternalTool))
                .expect("регистрация");
            let call = ToolCall::new("call-1", "external", json!({ "text": "x" }));
            let outcome = bridge.execute(&call, &CancellationToken::new()).await;
            assert!(outcome.is_success(), "{outcome:?}");
            assert_eq!(outcome.provenance, Provenance::Untrusted);
            // Сообщение для модели несёт ту же метку: дальше контекст недоверенный.
            assert_eq!(outcome.to_message().provenance, Provenance::Untrusted);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_context_blocks_dangerous_action() {
        let result = tokio::time::timeout(LIMIT, async {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge
                .register(Arc::new(EchoTool {
                    calls: Arc::clone(&calls),
                    permissions: vec!["filesystem.read".into()],
                    risk: RiskLevel::High,
                }))
                .expect("регистрация");
            let outcome = bridge
                .execute_in_context(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail, "{outcome:?}");
            assert!(
                outcome.content.contains("недоверенн"),
                "{}",
                outcome.content
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "опасное действие из внешних данных не выполняется"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_context_denies_significant_action_without_prompt() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: false,
                asked: Arc::clone(&asked),
            });
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge = bridge.with_confirmer(confirmer);
            bridge
                .register(Arc::new(EchoTool {
                    calls: Arc::clone(&calls),
                    permissions: vec!["filesystem.read".into()],
                    risk: RiskLevel::Medium,
                }))
                .expect("регистрация");
            let outcome = bridge
                .execute_in_context(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            assert_eq!(asked.load(Ordering::SeqCst), 0, "подтверждение не нужно");
            assert_eq!(outcome.status, OperationStatus::Fail, "{outcome:?}");
            assert!(outcome.content.contains("недоверенного"), "{outcome:?}");
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dangerous_untrusted_action_is_denied_even_with_auto_approve() {
        let result = tokio::time::timeout(LIMIT, async {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge = bridge.with_confirmer(Arc::new(GrantedAutoApprove));
            bridge
                .register(Arc::new(EchoTool {
                    calls: Arc::clone(&calls),
                    permissions: vec!["filesystem.read".into()],
                    risk: RiskLevel::High,
                }))
                .expect("регистрация");
            let outcome = bridge
                .execute_in_context(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail, "{outcome:?}");
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "опасное действие из недоверенного источника запрещено"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ledger_records_provenance_of_the_context() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, _calls) = bridge(&["filesystem.read"]);
            bridge
                .execute_in_context(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            let records = bridge.permission_ledger();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].provenance, Provenance::Untrusted);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn declined_confirmation_cancels_without_execution() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: false,
                asked: Arc::clone(&asked),
            });
            let (bridge, calls) =
                bridge_with(&["filesystem.read"], RiskLevel::High, Some(confirmer));
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Cancelled, "{outcome:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "отказ — действие не выполнено"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_permission_is_denied_before_asking_the_user() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: true,
                asked: Arc::clone(&asked),
            });
            let (bridge, calls) = bridge_with(&[], RiskLevel::Medium, Some(confirmer));
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert_eq!(
                asked.load(Ordering::SeqCst),
                0,
                "нет разрешения — спрашивать пользователя не о чем"
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_significant_action_is_denied_without_prompt() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: true,
                asked: Arc::clone(&asked),
            });
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge = bridge.with_confirmer(confirmer);
            bridge
                .register(Arc::new(EchoTool {
                    calls: Arc::clone(&calls),
                    permissions: vec!["filesystem.read".into()],
                    risk: RiskLevel::Medium,
                }))
                .expect("регистрация");

            // Значимое действие по инструкции из внешнего содержимого
            // отклоняется сразу, без подтверждающего диалога.
            let first = bridge
                .execute_in_context(
                    &call("первый"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            assert_eq!(first.status, OperationStatus::Fail, "{first:?}");
            assert!(first.content.contains("недоверенного"));
            assert_eq!(asked.load(Ordering::SeqCst), 0);

            // Повторный вызов также не запрашивает подтверждения.
            let second = bridge
                .execute_in_context(
                    &call("второй"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            assert_eq!(second.status, OperationStatus::Fail, "{second:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 0);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reversible_action_is_not_logged_as_user_confirmed() {
        let result = tokio::time::timeout(LIMIT, async {
            let asked = Arc::new(AtomicUsize::new(0));
            let confirmer = Arc::new(TestConfirmer {
                answer: true,
                asked: Arc::clone(&asked),
            });
            let (bridge, _calls) =
                bridge_with(&["filesystem.read"], RiskLevel::Medium, Some(confirmer));
            bridge
                .execute_in_context(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Untrusted,
                )
                .await;
            let records = bridge.permission_ledger();
            let confirmed = records
                .iter()
                .find(|record| record.provenance.is_user_confirmed());
            assert!(
                confirmed.is_none(),
                "действие не подтверждалось человеком: {records:?}"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Провайдер, который первый раз просит инструмент, затем отвечает текстом.
    struct ToolThenTextProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for ToolThenTextProvider {
        fn id(&self) -> &str {
            "scripted"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            let round = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("scripted", &request.model);
            if round == 0 {
                assert!(request.tools.iter().any(|tool| tool.name == "echo"));
                response.tool_calls = vec![call("аргумент")];
            } else {
                let has_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == crate::message::Role::Tool);
                assert!(has_result, "модель должна получить результат инструмента");
                response.text = "готово".into();
            }
            Ok(response)
        }
    }

    /// Провайдер, который всегда просит инструмент (проверка предела раундов).
    struct AlwaysToolProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for AlwaysToolProvider {
        fn id(&self) -> &str {
            "always-tool"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("always-tool", &request.model);
            // Аргумент каждый раз другой: повтор одинакового вызова цикл теперь
            // пресекает, а этот провайдер проверяет верхнюю границу раундов.
            response.tool_calls = vec![call(&format!("ещё-{n}"))];
            Ok(response)
        }
    }

    fn request() -> ChatRequest {
        ChatRequest::new("local", vec![Message::user("сделай")])
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tool_loop_executes_tool_and_returns_final_text() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = ToolThenTextProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(
                &provider,
                &bridge,
                request(),
                &CancelScope::new(),
                3,
                &Chain::detached(),
            )
            .await
            .expect("цикл");
            assert_eq!(outcome.response.text, "готово");
            assert_eq!(outcome.rounds, 2);
            assert_eq!(outcome.tool_results.len(), 1);
            assert!(outcome.tool_results[0].is_success());
            assert_eq!(tool_calls.load(Ordering::SeqCst), 1);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tool_loop_is_bounded_and_reports_limit() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = AlwaysToolProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(
                &provider,
                &bridge,
                request(),
                &CancelScope::new(),
                2,
                &Chain::detached(),
            )
            .await
            .expect("цикл ограничен, а не падает");
            assert!(outcome.exhausted, "предел раундов должен быть виден");
            assert_eq!(outcome.rounds, 2);
            assert_eq!(outcome.tool_results.len(), 2);
            assert_eq!(tool_calls.load(Ordering::SeqCst), 2);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_identical_call_is_suppressed() {
        let result = tokio::time::timeout(LIMIT, async {
            // Живой прогон 2026-11-01: модель 12 раз звала window.list и не
            // двигалась к действию. Теперь тот же вызов с теми же аргументами
            // исполняется один раз, а дальше модель получает указание сменить
            // подход.
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = SameCallProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(
                &provider,
                &bridge,
                request(),
                &CancelScope::new(),
                3,
                &Chain::detached(),
            )
            .await
            .expect("цикл");
            assert!(outcome.exhausted);
            assert_eq!(outcome.rounds, 3);
            // Исполнен только первый вызов; остальные два — повтор, в
            // tool_results не попадают.
            assert_eq!(outcome.tool_results.len(), 1);
            assert_eq!(tool_calls.load(Ordering::SeqCst), 1);
            assert!(outcome.tool_results[0].is_success());
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Провайдер, который на каждый раунд предлагает один и тот же вызов.
    struct SameCallProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for SameCallProvider {
        fn id(&self) -> &str {
            "same-call"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("same-call", &request.model);
            response.tool_calls = vec![call("одинаковый")];
            Ok(response)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_loop_starts_no_calls() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = AlwaysToolProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let cancel = CancelScope::new();
            cancel.cancel();
            let error = run_tool_loop(
                &provider,
                &bridge,
                request(),
                &cancel,
                3,
                &Chain::detached(),
            )
            .await
            .expect_err("отмена");
            assert!(matches!(error, AiError::Cancelled));
            assert_eq!(tool_calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    // ── Цепочка журнала ────────────────────────────────────────────────────

    /// Приёмник журнала, который помнит всё записанное.
    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<(String, JournalKind, String)>>,
    }

    impl ixi_core::journal::JournalSink for Recorder {
        fn record(
            &self,
            chain: &str,
            note: &ixi_core::journal::JournalNote<'_>,
        ) -> std::result::Result<(), ixi_core::journal::JournalError> {
            let mut events = self.events.lock().expect("замок");
            events.push((chain.to_string(), note.kind, note.status.to_string()));
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tool_call_leaves_its_steps_in_the_chain() {
        // Каждый вызов оставляет в цепочке решение, действие и проверку: по
        // журналу видно не только что сделали, но и что решили и чем кончилось.
        let result = tokio::time::timeout(LIMIT, async {
            let recorder = Arc::new(Recorder::default());
            let chain = Chain::new("chain-1", recorder.clone());
            let (bridge, _calls) = bridge(&["filesystem.read"]);
            let outcome = bridge
                .execute_in_chain(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Trusted,
                    &chain,
                )
                .await;
            assert!(outcome.is_success(), "{outcome:?}");

            let events = recorder.events.lock().expect("замок");
            let kinds: Vec<JournalKind> = events.iter().map(|event| event.1).collect();
            assert_eq!(
                kinds,
                vec![
                    JournalKind::Decision,
                    JournalKind::Action,
                    JournalKind::Verify
                ]
            );
            assert!(
                events.iter().all(|event| event.0 == "chain-1"),
                "все шаги — в одной цепочке"
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_denied_action_still_leaves_its_steps() {
        // Отказ — тоже шаги цепочки: без них в истории зияет дыра, и разбор
        // инцидента решит, что действия не было вовсе.
        let result = tokio::time::timeout(LIMIT, async {
            let recorder = Arc::new(Recorder::default());
            let chain = Chain::new("chain-1", recorder.clone());
            let (bridge, calls) = bridge(&[]);
            let outcome = bridge
                .execute_in_chain(
                    &call("привет"),
                    &CancellationToken::new(),
                    Provenance::Trusted,
                    &chain,
                )
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail, "{outcome:?}");
            assert_eq!(calls.load(Ordering::SeqCst), 0, "действие не выполнено");

            let events = recorder.events.lock().expect("замок");
            let kinds: Vec<JournalKind> = events.iter().map(|event| event.1).collect();
            assert_eq!(
                kinds,
                vec![
                    JournalKind::Decision,
                    JournalKind::Action,
                    JournalKind::Verify
                ]
            );
            assert_eq!(events[0].2, "denied", "решение — отказ");
            assert_eq!(events[2].2, "denied", "проверка — тоже отказ");
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_loop_writes_the_plan_before_the_actions() {
        // План идёт первым: он объясняет дальнейшие шаги, и без него цепочка
        // начинается с действия, которое ничем не мотивировано.
        let result = tokio::time::timeout(LIMIT, async {
            let recorder = Arc::new(Recorder::default());
            let chain = Chain::new("chain-1", recorder.clone());
            let (bridge, _calls) = bridge(&["filesystem.read"]);
            let provider = ToolThenTextProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            run_tool_loop(
                &provider,
                &bridge,
                request(),
                &CancelScope::new(),
                3,
                &chain,
            )
            .await
            .expect("цикл");

            let events = recorder.events.lock().expect("замок");
            let kinds: Vec<JournalKind> = events.iter().map(|event| event.1).collect();
            assert_eq!(kinds.first(), Some(&JournalKind::Plan));
            assert_eq!(
                kinds,
                vec![
                    JournalKind::Plan,
                    JournalKind::Decision,
                    JournalKind::Action,
                    JournalKind::Verify,
                ]
            );
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Источник поднимается из текста результата: адрес и заголовок.
    #[test]
    fn a_source_is_lifted_from_the_tool_result() {
        let sources = extract_sources(
            "Источник: https://example.com/a\nЗаголовок: Страница A\nТекст страницы...",
        );
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].url, "https://example.com/a");
        assert_eq!(sources[0].title, "Страница A");
    }

    /// Без заголовка источник всё равно есть — адрес важнее.
    #[test]
    fn a_source_without_a_title_keeps_its_address() {
        let sources = extract_sources("Источник: https://example.com/b\nТекст...");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].url, "https://example.com/b");
        assert!(sources[0].title.is_empty());
    }

    /// Обычный результат без соглашения источников не даёт.
    #[test]
    fn an_ordinary_result_has_no_sources() {
        assert!(extract_sources("Время: 12:30").is_empty());
        assert!(extract_sources("").is_empty());
        assert!(extract_sources("Источник:").is_empty());
    }

    /// Прочитанная страница попадает в источники ответа, а не только в текст.
    ///
    /// Проверка без сети и без модели: правило «источник поднимается из
    /// результата» — это свойство моста, и оно должно держаться само.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_result_carries_its_source() {
        let result = tokio::time::timeout(LIMIT, async {
            let mut bridge = ToolBridge::new(["filesystem.read".to_string()]);
            bridge
                .register(Arc::new(RawTool(
                    "Источник: https://example.com/a
Заголовок: Страница A
текст",
                )))
                .expect("регистрация");
            let outcome = bridge
                .execute(
                    &ToolCall::new("call-1", "echo", json!({ "text": "x" })),
                    &CancellationToken::new(),
                )
                .await;
            assert!(outcome.is_success(), "{outcome:?}");
            assert_eq!(outcome.sources.len(), 1, "{outcome:?}");
            assert_eq!(outcome.sources[0].url, "https://example.com/a");
            assert_eq!(outcome.sources[0].title, "Страница A");
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Обычный результат источников не выдумывает.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ordinary_result_carries_no_sources() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, _calls) = bridge(&["filesystem.read"]);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert!(outcome.sources.is_empty(), "{outcome:?}");
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Слабая модель печатает вызов текстом: цикл обязан его исполнить, а не
    /// вернуть «модель вернула некорректный ответ».
    struct TextCallProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for TextCallProvider {
        fn id(&self) -> &str {
            "text-call"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            let round = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("text-call", &request.model);
            if round == 0 {
                response.text = "echo \"привет\"".into();
            } else {
                let result = request
                    .messages
                    .iter()
                    .find(|message| message.role == crate::message::Role::Tool)
                    .map(|message| message.content.clone())
                    .unwrap_or_default();
                assert!(
                    result.contains("привет"),
                    "результат инструмента должен дойти до модели: {result}"
                );
                response.text = "готово".into();
            }
            Ok(response)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn text_tool_call_is_executed_instead_of_reported_as_error() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = TextCallProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(
                &provider,
                &bridge,
                request(),
                &CancelScope::new(),
                3,
                &Chain::detached(),
            )
            .await
            .expect("цикл");
            assert_eq!(outcome.response.text.trim(), "готово");
            assert_eq!(
                tool_calls.load(Ordering::SeqCst),
                1,
                "напечатанный вызов должен выполниться ровно один раз"
            );
            assert!(outcome
                .tool_results
                .iter()
                .any(|result| result.is_success()));
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Парсер понимает обе формы, которые печатают слабые модели, и не
    /// принимает за вызов обычный текст или неизвестный инструмент.
    #[test]
    fn text_tool_call_understands_json_and_plain_forms() {
        let (bridge, _calls) = bridge(&["filesystem.read"]);
        let json = text_tool_call(r#"{"name":"echo","arguments":{"text":"a"}}"#, &bridge)
            .expect("JSON-форма");
        assert_eq!(json.name, "echo");
        assert_eq!(json.arguments["text"], json!("a"));

        let plain = text_tool_call("echo \"a\"", &bridge).expect("форма «имя аргумент»");
        assert_eq!(plain.name, "echo");
        assert_eq!(plain.arguments["text"], json!("a"));

        assert!(text_tool_call("Привет, чем помочь?", &bridge).is_none());
        assert!(text_tool_call("unknown.tool \"a\"", &bridge).is_none());
    }
}
