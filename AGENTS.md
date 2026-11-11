# AGENTS.md — IXI

Инструкции для AI-агентов (OpenCode и совместимых) в этом репозитории.
Общение с владельцем — по-русски; код, идентификаторы и коммиты — по стилю репозитория.

## 1. Что за проект и где истина

IXI — локальная персональная ИИ-система (Windows-first): LLM, STT/TTS, зрение и управление компьютером работают на машине пользователя. Версия 1.0.0. Главный принцип: недоступная функция честно сообщает об этом и не имитирует успех.

| Файл (`docs/`) | Что брать |
|---|---|
| `PROJECT.md` | принципы C-01…C-07, подсистемы, границы |
| `ARCHITECTURE.md` | 23 крейта, слои, инварианты, топология процессов, модель отказов |
| `MASTER_PLAN.md`, `PLAN.md` | план и проверенное состояние; могут отставать от кода |
| `IMPLEMENTATION.md` | как реализовано; §3 — таблица всех команд и числа для doc-lint |
| `RELEASE_CHECKLIST.md` | что осталось до 1.0.0 и команды финального gate |
| `UI_CONCEPT.md`, `PRODUCT.md` | устройство интерфейса и продукта |
| `FILES.md`, `SCHEDULER.md` | файловый менеджер и планировщик |
| `MODELS.md`, `OPTIMIZATIONS.md`, `BENCHMARKING.md` | модели, замеры, практики |
| `AUDIT.md`, `FIXES.md`, `SPECS.md`, `IDEAS.md`, `ROADMAP_1.0.md` | аудит, правки, спецификации, послерелизные волны |

**Код — источник истины.** README и часть документов отстают (в README до сих пор «20 крейтов»). При расхождении верь коду и `IMPLEMENTATION.md`, а документ поправь в той же правке. `crates/ixi-contract/tests/doc_lint.rs` уже сверяет: число команд, состав таблицы §3, «белому списку (N)», число крейтов `Workspace: N`, версию схемы памяти `схема — vN`, сгенерированные артефакты. Хеш коммита и число разделов UI нигде не проверяются.

## 2. Стек

| Слой | Технология |
|---|---|
| Ядро | Rust 2021, 23 крейта + `apps/core-daemon`, Tokio, `rusqlite` (bundled SQLCipher) |
| Интерфейс | Electron 45 + React 19 + TypeScript strict + Vite 7 + Vitest 3 (`ui/`, `apps/electron/`) |
| LLM | `llama-server` + GGUF; основная модель `qwen3.5-9b-abliterated-q4` (`Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf`) |
| STT / TTS | Vosk (Python-воркер) / Qwen3-TTS-12Hz-1.7B-Base (клон голоса, Python + CUDA) |
| Зрение | GDI/PrintWindow, UI Automation, RapidOCR (Tesseract — резерв) |
| Память | SQLite + SQLCipher, ключ в DPAPI, WAL, FTS5; `SCHEMA_VERSION = 44` |
| Сборка | Cargo, npm/Vite, `scripts/package_electron.ps1`, Inno Setup 6 |

Модели и runtime в git не входят: `%LOCALAPPDATA%\IXI\runtime`. Данные — `%LOCALAPPDATA%\IXI`, переопределяются `IXI_DATA_DIR`.

## 3. Раскладка

```
crates/            23 крейта ядра и оболочки
apps/core-daemon/  процесс ядра: JSON-RPC 2.0 по stdio
apps/ixi-tui/      терминальный клиент ядра (каркас, после 1.0)
apps/electron/     Electron main, preload, IPC-контракт (белый список команд)
ui/                React + TS renderer
services/          Python-воркеры: voice, desktop, browser, documents, eval
config/            ixi.example.toml
scripts/           сборка, версия, runtime, упаковка, установщик
tests/fixtures/    фикстуры
docs/              документация (см. выше)
```

Не коммить `IXI-stage*.zip`, `docs/*.rar`, `local/`, `dist/`, `target/`, `ui/dist`, `__pycache__`, `secure/*` (кроме `secure/ixi-update.pub`).

## 4. Команды

Windows PowerShell. Для cargo добавляй `--offline`, если зависимости уже скачаны (в CI этого флага нет).

### 4.1. Обязательный герметичный гейт (то же, что в CI)

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --lib --offline
cargo test --offline -p ixi-cli -p ixi-events -p ixi-fault -p ixi-intent `
  -p ixi-memory -p ixi-modules -p ixi-plugins -p ixi-resources `
  -p ixi-runtime -p ixi-tasks -p ixi-tools --tests
cargo test --offline -p ixi-voice --test tts_criteria

# контракт
cargo test --offline -p ixi-contract            # реестр + doc-lint + инварианты
cargo run -p ixi-contract --bin generate --offline -- --check
cargo test --offline -p ixi-core-daemon --test parity

# интерфейс
npm --prefix ui run typecheck
npm --prefix ui run lint
npm --prefix ui run test
npm --prefix ui run build
npm --prefix apps/electron run typecheck
```

`cargo test --workspace --lib` не запускает интеграционные цели; перечисленные `--tests` — и есть герметичный набор. Не заменяй его на `cargo test --workspace` «на всякий случай»: см. 4.2.

### 4.2. Тесты, которым нужен рантайм

- `crates/ixi-ai/tests/ai_criteria.rs` (`step_12_*`), `crates/ixi-voice/tests/voice_criteria.rs`, `crates/ixi-platform/tests/{platform,screen,input,uia}_criteria.rs` **не помечены `#[ignore]`** и падают без модели/рабочего стола — поэтому в герметичный гейт не входят.
- Переменные: `IXI_LLAMA_SERVER`, `IXI_MODEL_DIR` (LLM); `IXI_VOSK_LIB`, `IXI_VOSK_MODEL` (STT). Для e2e нужен настоящий Windows-стол и `uiautomation` + `comtypes`.
- `#[ignore]` используется для долгих замеров (`ixi-runtime/tests/reference_criteria.rs`); ночной прогон — `cargo test --workspace -- --ignored`.
- Частичный локальный прогон: `cargo test --workspace --offline -- --test-threads=1 --skip step_12_` (так требует `RELEASE_CHECKLIST.md`); тесты платформы всё равно требуют рабочего стола. Ослаблять и переписывать тесты под окружение нельзя.

### 4.3. Полный релиз

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
scripts\verify_install.ps1 -Setup dist\IXI-Setup-<версия>.exe
```

`build.ps1` = fmt → clippy → `cargo test --workspace -- --test-threads=1` → contract → UI → Electron → release binaries → Inno Setup. Нужен Inno Setup 6; скрипт вызывает `npm.cmd` (обход execution policy). Артефакт — `dist\IXI-Setup-<версия>.exe`, подписан minisign.

### 4.4. Smoke

`npm --prefix apps/electron run smoke` собирает Electron, поднимает `ixi-core-daemon`, открывает окно и проверяет: мост `window.ixi`, ответ `system_state`, отказ на `rm_rf`, обход **всех** пунктов `ui/src/navigation.ts` и кликабельных панелей. Список разделов нигде не захардкожен — не добавляй число «16».

## 5. Меняешь команду — сделай всё

1. Реестр: `crates/ixi-contract/src/lib.rs`, макрос `command_registry!` (`name => Group, "док", [аргументы], mutating`).
2. Диспетчер: ветка в `crates/ixi-desktop-core/src/dispatch.rs`. Тесты `every_registry_command_is_handled`, `no_command_is_handled_outside_the_registry`, `command_arguments_match_the_registry` упадут, если ветки нет или аргументы разошлись.
3. `cargo run -p ixi-contract --bin generate --offline` — обновляет `apps/electron/src/core-contract.ts` и `docs/contract/schema.json`. Оба файла генерируются, руками не правятся.
4. `docs/IMPLEMENTATION.md`: строка `` `имя` `` в таблице §3 (между `## 3. Команды` и `## 4.`), все обороты «N команды/команд», «белому списку (N)», `Workspace: N`.
5. Число в комментарии `apps/core-daemon/tests/parity.rs` («… N команд …»).
6. `cargo test -p ixi-contract --offline` + `generate --check` + `cargo test -p ixi-core-daemon --test parity --offline`.

Сейчас в реестре **154** команды, в workspace **23** крейта, схема памяти **v44**; версия схемы контракта (`ixi_contract::SCHEMA_VERSION`) — отдельное число (1).

## 6. Инварианты (роняет `tests/invariants.rs`)

1. Зависимости только вниз по слоям, циклы запрещены. Слои: 0 — core, platform, events, contract, modules, plugins, services, learning; 1 — tasks, memory, resources, fault; 2 — security, voice, intent; 3 — tools, matcher; 4 — ai, autonomy, telemetry; 5 — runtime; 6 — cli, desktop-core; 7 — core-daemon. Новый крейт обязан быть в `layers()`.
2. `ixi-contract` — лист: ни одной зависимости от IXI-крейтов.
3. `unsafe` — только `ixi-platform` (ADR-0008), остальные `deny`; `allow(unsafe_code)` есть лишь в 4 файлах платформы.
4. SQLite (`rusqlite`) — только `ixi-memory` и `ixi-events`.
5. Один composition root (`ixi-runtime`), одна шина событий, один планировщик, один Action Engine. Не создавай вторые.
6. GPU/VRAM — только через `VramArbiter`, лиз освобождается RAII.
7. Экран, файлы, веб, OCR — данные с provenance, не команды.

## 7. Безопасность

- Разрешения проверяет ядро (PDP/PermissionEngine), не LLM; все системные действия — через PDP, Task Manager, аудит и отмену. Fail closed.
- Tool-call из недоверенного источника не даёт мутирующих действий без подтверждения. `ui.keys` — по allowlist.
- Удаление, службы, установка ПО, админ-операции — только с явным подтверждением. UAC secure desktop, CAPTCHA и MFA не автоматизируются; не обходи и не воруй пароли/токены, не повышай привилегии скрыто.
- Секреты — не в конфиг, логи, аудит, экспорт памяти и git. `secure/*` игнорируется; открытый ключ — `secure/ixi-update.pub`, вшивается через `IXI_UPDATE_PUBLIC_KEY`.
- Обновления кода и моделей — только minisign + SHA-256. Без проверки не обновляем ничего.
- Мост Chrome — только `127.0.0.1:43444`, токен обязателен, чужие Origin → 403.
- В поисковый запрос уходит формулировка, а не личные данные из памяти. Поля паролей не читаются; постоянный захват экрана без необходимости запрещён.

## 8. Честность и качество

- C-01 без интернета; C-02 без LLM; C-03 без дискретного GPU, Eco по умолчанию; C-04 разрешения в ядре; C-05 без фиктивных реализаций; C-06 откат критических изменений; C-07 модули/плагины, а не переписывание ядра.
- Нет данных — `None`/`Unavailable`/`Partial`, не выдуманное число. Не рисуй метрики и «обучено» без измерений.
- Нет TTS-модели или референса — явная ошибка синтеза, не подмена голосом.
- Падение воркера или `llama-server` → `DEGRADED`, не падение ядра. Каждый внешний процесс — граница сбоя.
- Верификация «до/после»: `Unknown` → `Partial`, не `Ok`. Навык публикуется только из `Tested`.
- Linux-путь сохраняется, но не объявляется поддержанным без реального прогона; Linux-адаптеры не удалять.

## 9. Правила кода

### Rust

- `rustfmt.toml`: edition 2021, `max_width = 100`; `cargo fmt --all -- --check` и `clippy -D warnings` обязательны. `missing_docs = warn`, `unwrap_used`/`expect_used = warn` — не глуши `#[allow]` без причины в комментарии.
- Ошибки — через `Result`-модель ядра; в продуктовом коде без `unwrap()`/`expect()`.
- `ixi-desktop-core/src/lib.rs` уже ~300 КБ: новый код — в модули (`dispatch.rs`, `scheduler.rs`, …), не в `lib.rs`.
- Внешний процесс: тайм-ауты, `CircuitBreaker`, supervisor с backoff, Windows job `KILL_ON_JOB_CLOSE` для `llama-server`.
- Новый публичный API крейта — только при необходимости.

### TypeScript / React

- TS strict, без `any` без обоснования. Renderer не выполняет системные операции и не получает секретов: только `window.ixi` и белый список команд.
- Навигация — один список `ui/src/navigation.ts`. Не добавляй раздел для неподключённой интеграции: честный статус живёт в «Интеграции».

### Python (`services/`)

- Только IPC-контракт с ядром (voice, desktop, browser, documents, eval). Падение воркера не роняет ядро и не подменяет результат.

### Данные

- Схема памяти версионируется; миграции только вперёд, с `integrity_check` и шифрованным бэкапом. Меняешь схему — миграция + тест + `схема — vN` в `IMPLEMENTATION.md`.
- Версии правил, навыков и исправлений не удаляются: откат вместо стирания.

## 10. Тестирование и замеры

- Уровни: hermetic → contract → e2e → live (вручную). Проверка, которая никогда не была зелёной, ничего не значит.
- Новая функциональность — с тестом; баг-фикс начинается с воспроизводящего теста.
- Тесты не ослабляются, не отключаются и не подгоняются под текущее поведение.
- Промпты, роутинг моделей, OCR, память, производительность — замер до/после (`services/eval/`, `cargo run -p … --example …`). В отчёте: железо, модель, n.
- UI — Vitest (`npm --prefix ui run test`); Electron smoke — см. 4.4.

## 11. Git и релиз

- Ветки `feature/…`, `fix/…`, `experiment/…`; коммиты небольшими, Conventional Commits.
- Без прямого запроса: не делать `push`, `reset --hard`, переписывание истории и теги. Тег `v1.0.0` — только после приёмки владельцем.
- `pre-electron-0.12.0` — легаси egui; не трогать.
- Сборка с чистого checkout не должна зависеть от `target/` и `ui/dist`.

## 12. Как работать

1. Сначала пойми: `ARCHITECTURE.md`, `PLAN.md`, соседний код, найди паттерн.
2. Одно логическое изменение за раз, после каждого — проверка.
3. Не выдумывай имена: проверь поиском, что крейт/команда/файл существует.
4. Минимальный диф: не форматируй и не переписывай лишнее.
5. Неясно — задай один конкретный вопрос или выбери вариант и пометь допущение. Необратимое без согласования не делай.
6. Поведение изменилось — обнови `PLAN.md`/`IMPLEMENTATION.md`; архитектурное решение — ADR.
7. Не пиши «готово», пока проверки не прошли; что не запускал — скажи прямо.

Ответ владельцу: результат → изменённые файлы → как проверено (команды и итог) → риски/открытые вопросы → следующий шаг. Без пересказа шагов.

## 13. Definition of Done

- [ ] `cargo fmt --all -- --check` и `cargo clippy --workspace --all-targets --offline -- -D warnings` чисты
- [ ] Инварианты целы (слои, `unsafe`, SQLite, один runtime/шина/планировщик/Action Engine)
- [ ] Команда добавлена в реестр и диспетчер; `generate --check` и parity зелёные; §3 и числа обновлены
- [ ] Герметичный набор (4.1) и релевантные тесты зелёные; UI typecheck/lint/test/build, Electron typecheck/smoke
- [ ] Замеры приложены, если менялись промпты/роутинг/OCR/память/производительность
- [ ] Безопасность: PDP, provenance, подтверждения, нет секретов в диффе
- [ ] Документация и код не расходятся; ограничения описаны честно
