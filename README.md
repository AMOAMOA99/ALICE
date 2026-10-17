# ALICE

Автономная, расширяемая, отказоустойчивая персональная ИИ-система.

- Спецификация: [`Promt.txt`](./Promt.txt)
- Документация: [`docs/`](./docs)
  - [Требования](docs/REQUIREMENTS.md) · [Архитектура](docs/ARCHITECTURE.md) · [Компоненты и контракты](docs/COMPONENTS.md)
  - [Безопасность](docs/SECURITY_MODEL.md) · [Модель отказов](docs/FAILURE_MODEL.md) · [Бюджеты ресурсов](docs/RESOURCE_BUDGETS.md)
  - [Тестирование](docs/TEST_STRATEGY.md) · [Правила репозитория](docs/CONTRIBUTING.md)
  - [Решения (ADR)](docs/DECISIONS) · [Состояние разработки](docs/DEVELOPMENT_STATUS.md)

## Текущий статус

**Этап 1 — фундамент проекта** (каркас ядра на Rust). План и приоритеты — в спецификации; отчёт о состоянии — в [`docs/DEVELOPMENT_STATUS.md`](docs/DEVELOPMENT_STATUS.md).

## Сборка и запуск

Требуется Rust ≥ 1.75 (см. `rust-version`).

```
cargo build --workspace          # сборка
cargo test --workspace           # тесты
cargo run -p alice-cli -- --self-check --config путь/к/alice.toml
```

`alice-cli --self-check` выполняет полный цикл: запуск → загрузка и валидация конфигурации → READY/DEGRADED → штатное завершение.

## Структура

См. [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md). Ядро — `crates/alice-core`, интерфейс v1 — `crates/alice-cli`.
