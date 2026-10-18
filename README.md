# ALICE

Автономная, локальная, открытая персональная ИИ-система для Windows.

- Техзадание: [`Promt.txt`](./Promt.txt)
- Документация: [`docs/`](./docs)
  - [Требования](docs/REQUIREMENTS.md) · [Архитектура](docs/ARCHITECTURE.md) · [Компоненты](docs/COMPONENTS.md)
  - [Безопасность](docs/SECURITY_MODEL.md) · [Модель отказа](docs/FAILURE_MODEL.md) · [Бюджеты ресурсов](docs/RESOURCE_BUDGETS.md)
  - [Тестирование](docs/TEST_STRATEGY.md) · [Правила репозитория](docs/CONTRIBUTING.md)
  - [Решения (ADR)](docs/DECISIONS) · [Статус разработки](docs/DEVELOPMENT_STATUS.md)

## Что уже работает

- **Локальная модель**: llama.cpp + GGUF (Qwen3-4B-Instruct-2507 Q4_K_M
  по умолчанию, Qwen3-1.7B и Qwen2.5 как резерв). Никаких облачных
  вызовов — всё считается на машине.

- **Нативное окно**: Rust + egui, без браузера. Три колонки, объёмное
  ядро с эквалайзером на реальном микрофоне, панели состояния и медиа.
- **Голос**: синтез Silero (xenia/kseniya/baya), распознавание Vosk,
  перебивание — ALICE замолкает, когда вы начинаете говорить.
- **Компьютерная автономия**: снимок экрана, UIA + OCR (Tesseract),
  ввод (SendInput), Permission Engine и OPAV.
- **Память, плагины, задачи, ресурсы, отказоустойчивость** — отдельные
  крейты с тестами и критериями приёмки.

Linux отложен: проект развивается Windows-first и не заявляет поддержку
Linux, пока нет реального прогона.

## Сборка и запуск

Требуется Rust ≥ 1.85 (см. `rust-version`).

```
cargo build --workspace          # сборка
cargo test --workspace           # тесты
cargo run -p alice-cli -- --self-check --config путь/к/alice.toml
cargo run -p alice-ui            # нативное окно
```

`alice-cli --self-check` выполняет цепочку: конфиг → загрузка → проверка
конфигурации → READY/DEGRADED → итоговое сообщение.

Модель в установщик не входит. Скачать её:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1
```

## Структура

См. [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md). Ядро —
`crates/alice-core`, интерфейс v1 — `crates/alice-ui`, CLI —
`crates/alice-cli`.
