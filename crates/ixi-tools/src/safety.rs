//! Проверки безопасности до исполнения (Шаг 5.3 спеки).
//!
//! Проверяются: типы аргументов, допустимость путей (в пределах базовых
//! корней реестра), доступность ресурса, пользовательские разрешения,
//! текущая платформа и необходимость подтверждения для High-риска.

use serde_json::{Map, Value};

use crate::contract::{ToolContract, TOOL_CONTRACT_VERSION};

/// Итог предпроверки (Шаг 5.3).
#[derive(Debug, Clone, PartialEq)]
pub struct Preflight {
    /// Исполнение разрешено (без подтверждения).
    pub proceed: bool,
    /// Требуется подтверждение пользователя (High риск без флага).
    pub confirmation_needed: bool,
    /// Найденные нарушения.
    pub violations: Vec<String>,
}

/// Независимый от платформы разбор аргументов из JSON-строки.
pub fn parse_args(args: &str) -> Result<Map<String, Value>, String> {
    let v: Value = serde_json::from_str(args.trim())
        .map_err(|e| format!("аргументы должны быть JSON-объектом: {e}"))?;
    match v {
        Value::Object(m) => Ok(m),
        _ => Err("аргументы должны быть JSON-объектом".to_string()),
    }
}

/// Безопасный заголовок заметки → имя файла: без путевых разделителей,
/// управляющих символов, точек-суффиксов и слишком длинных строк.
pub fn is_safe_note_title(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.len() > 64 {
        return false;
    }
    if t.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return false;
    }
    if t.starts_with('.') || t.ends_with('.') {
        return false;
    }
    t.chars().all(|c| !c.is_control())
}

/// Проверка типов аргументов по схеме (Шаг 5.3 пункт 1, 2 — структура).
pub fn check_schema(args: &Map<String, Value>, contract: &ToolContract) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for (key, required) in &contract.input.fields {
        match args.get(key) {
            None => {
                if *required {
                    errors.push(format!("отсутствует обязательный аргумент '{key}'"));
                }
            }
            Some(Value::Null) => {
                if *required {
                    errors.push(format!("аргумент '{key}' обязателен, получен null"));
                }
            }
            Some(_) => {} // тип содержания проверяет операция (строковые поля)
        }
    }
    // Неизвестные ключи — не молчим: контракт предписывает явность.
    // Служебные ключи контура (confirm, dry_run) вне схем допустимы.
    for key in args.keys() {
        if !contract.input.fields.iter().any(|(k, _)| k == key)
            && key != "dry_run"
            && key != "confirm"
        {
            errors.push(format!("неожиданный аргумент '{key}' вне схемы"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Допустимость пути: итог (после лексической нормализации «..» и «.»)
/// обязан лежать внутри базового корня. Кандидат либо относительный
/// (считается от корня), либо абсолютный (сравнивается по нормализованному
/// префиксу). Выход через `..` за пределы корня — отказ.
pub fn check_path_within(
    base_root: &std::path::Path,
    requested: &str,
) -> Result<std::path::PathBuf, String> {
    if requested.trim().is_empty() {
        return Err("путь пуст".to_string());
    }
    let candidate = std::path::Path::new(requested);
    // Относительные пути интерпретируются от базового корня.
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_root.join(candidate)
    };

    // Лексическая нормализация без обращения к файловой системе.
    let mut stack: Vec<String> = Vec::new();
    for part in full.components() {
        use std::path::Component::*;
        match part {
            Prefix(_) | RootDir => {}
            CurDir => {}
            ParentDir => {
                if stack.pop().is_none() {
                    return Err("путь выходит за пределы файловой системы ('..')".to_string());
                }
            }
            Normal(n) => stack.push(n.to_string_lossy().to_string()),
        }
    }

    let mut cleaned = std::path::PathBuf::new();
    for part in full.components() {
        use std::path::Component::*;
        if let Prefix(p) = part {
            cleaned.push(p.as_os_str());
        }
    }
    if full.is_absolute() {
        cleaned.push(std::path::MAIN_SEPARATOR_STR);
    }
    for n in &stack {
        cleaned.push(n);
    }

    // Сравнение лексическое (без fs-канонизации): ожидаемая порча
    // регистра не приводит к обходу корня, а канонизация хрупка для
    // несуществующих каталогов.
    let base_clean = base_root.to_path_buf();
    if !cleaned.starts_with(&base_clean) {
        return Err(format!(
            "путь '{}' вне разрешённого корня '{}'",
            cleaned.display(),
            base_clean.display()
        ));
    }
    Ok(cleaned)
}

/// Полная предпроверка инструмента перед исполнением.
///
/// Решение о разрешениях и подтверждении принимает
/// [`ixi_security::PermissionPolicy`]; здесь остаются проверки контракта,
/// схемы аргументов и платформы. Это сохраняет прежнее поведение, но убирает
/// вторую, независимую реализацию матрицы «разрешение × риск».
pub fn preflight(
    contract: &ToolContract,
    args: &Map<String, Value>,
    allowed_permissions: &[String],
    platform_supported: bool,
    dry_run: bool,
) -> Preflight {
    let mut violations = Vec::new();

    // Версия контракта: совместимость (Шаг 3.5).
    if let Err(e) = ixi_core::contracts::check_compatibility(
        ixi_core::contracts::ContractDescriptor {
            name: "tools",
            schema_version: TOOL_CONTRACT_VERSION,
        },
        contract.version,
    ) {
        violations.push(e.to_string());
    }

    // Типы аргументов.
    if let Err(errs) = check_schema(args, contract) {
        violations.extend(errs);
    }

    // Доступность ресурса: платформа (Шаг 5.3 пункт 5).
    if !platform_supported {
        violations.push("инструмент не поддерживает текущую платформу".to_string());
    }

    // Разрешения и подтверждение — единый движок (Шаг 12.6.1.5).
    let confirmed = args
        .get("confirm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let policy = ixi_security::PermissionPolicy::new(allowed_permissions.iter().cloned());
    let request = ixi_security::PermissionRequest::new(
        contract.name.clone(),
        contract.permissions.clone(),
        contract.risk,
        confirmed,
        dry_run,
    );
    let mut confirmation_needed = false;
    match policy.decide(&request) {
        ixi_security::Decision::Allow => {}
        ixi_security::Decision::Confirm { reason } => {
            confirmation_needed = true;
            // Не нарушение: пользователь ещё может подтвердить.
            let _ = reason;
        }
        ixi_security::Decision::Deny { reason } => violations.push(reason),
    }

    Preflight {
        proceed: violations.is_empty() && !confirmation_needed,
        confirmation_needed,
        violations,
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::contract::{InputSchema, ResourceNeeds};
    use ixi_tasks::plan::RiskLevel;

    fn contract(risk: RiskLevel) -> ToolContract {
        ToolContract {
            name: "test".to_string(),
            version: 1,
            description: "тестовый инструмент".to_string(),
            input: InputSchema::new(&[("path", true)]),
            output_schema: "строковое описание результата".to_string(),
            permissions: vec!["fs".to_string()],
            risk,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 1,
            external_output: false,
        }
    }

    #[test]
    fn schema_ok_and_missing_required_detected() {
        let c = contract(RiskLevel::Low);
        let mut args = Map::new();
        args.insert("path".to_string(), Value::String("x".to_string()));
        assert!(check_schema(&args, &c).is_ok());

        args.remove("path").unwrap();
        let errs = check_schema(&args, &c).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("обязательный аргумент")));

        // Неизвестный ключ вне схемы — нарушение.
        args.insert("surprise".to_string(), Value::Bool(true));
        let errs = check_schema(&args, &c).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("вне схемы")));
    }

    #[test]
    fn path_stays_within_base_root() {
        let base = std::path::Path::new("C:\\tmp\\base");
        assert!(check_path_within(base, "child/file.txt").is_ok());
        let in_root = check_path_within(base, "child/file.txt").unwrap();
        assert!(in_root.starts_with(base));

        // Выход через .. — отказ.
        assert!(check_path_within(base, "..\\secret").is_err());
        // Абсолютный вне корня — отказ.
        assert!(check_path_within(base, "C:\\Users\\other\\f.txt").is_err());
    }

    #[test]
    fn preflight_allows_medium_risk_without_confirmation_but_checks_high() {
        let c = contract(RiskLevel::Medium);
        let mut args = Map::new();
        args.insert("path".to_string(), Value::String("x".to_string()));

        let perms = vec!["fs".to_string()];
        // Medium action proceeds without a confirmation prompt.
        let pf = preflight(&c, &args, &perms, true, false);
        assert!(!pf.confirmation_needed);
        assert!(pf.proceed);
        // Explicit confirm is harmless and also proceeds.
        args.insert("confirm".to_string(), Value::Bool(true));
        let pf = preflight(&c, &args, &perms, true, false);
        assert!(pf.proceed && !pf.confirmation_needed);
        // Dry-run не требует подтверждения (Шаг 5.4).
        args.remove("confirm").unwrap();
        let pf = preflight(&c, &args, &perms, true, true);
        assert!(pf.proceed && !pf.confirmation_needed);

        let dangerous = contract(RiskLevel::High);
        let pf = preflight(&dangerous, &args, &perms, true, false);
        assert!(pf.confirmation_needed);
        assert!(!pf.proceed);
    }

    #[test]
    fn preflight_detects_permissions_and_platform() {
        let c = contract(RiskLevel::Low);
        let mut args = Map::new();
        args.insert("path".to_string(), Value::String("x".to_string()));
        let pf = preflight(&c, &args, &[], false, false);
        assert!(!pf.proceed);
        assert!(pf.violations.iter().any(|v| v.contains("разрешения")));
        assert!(pf.violations.iter().any(|v| v.contains("платформу")));
    }

    #[test]
    fn parse_args_rejects_non_object() {
        assert!(parse_args("[1,2]").is_err());
        assert!(parse_args("   ").is_err());
        assert!(parse_args("{\"file_find\":1}").is_ok());
    }
}
