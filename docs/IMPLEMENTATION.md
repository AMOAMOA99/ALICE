# IXI — реализация

Версия: 1.0.0 · Дата: 2026-11-02

Документ описывает **как именно устроен код**: крейты, контракты, пайплайны,
схемы данных, команды сборки и проверки. Планы — `PLAN.md`, проверенное
состояние — `STATUS.md`.

## 1. Сборка и запуск

```powershell
# Frontend
npm --prefix ui run build          # tsc --noEmit + vite build
npm --prefix ui run test           # vitest
npm --prefix ui run lint

# Rust
cargo check -p ixi-desktop
cargo build --release -p ixi-desktop
cargo fmt --check
cargo clippy -p ixi-memory -p ixi-events -p ixi-resources -- -D warnings
cargo run --release -p ixi-memory --example memory_bench -- 10000
```

- Продуктовое окно — Electron; frontend собирается в `ui/dist` и раздаётся по
  схеме `ixi://app/`.
- CSP: `default-src 'self'`; `media-src`/`img-src` разрешают `blob:`/`data:` для
  озвучки и иконок; `connect-src` — только IPC.
- Установщик `scripts/ixi.iss` (версия 1.0.0) ставит Electron-раскладку из
  `dist\IXI` (`scripts/package_electron.ps1`): оболочку `IXI.exe`, ядро
  (`resources\core`), интерфейс (`ui\dist`), службы и скрипты докачки
  (`services\*`, `__pycache__` исключён), документацию. Сборка:
  `ISCC.exe scripts/ixi.iss` → `dist\IXI-Setup-1.0.0.exe`. Подпись релиза —
   minisign: открытый ключ `secure/ixi-update.pub` отслеживается в git, закрытый
   `secure/ixi-update.key` остаётся локальным секретом и не коммитится;
   `minisign -S -s secure/ixi-update.key -m <файл>`, проверка —
   `minisign -V -p secure/ixi-update.pub`; `scripts/build.ps1` перед release-
   компиляцией экспортирует ключ через `IXI_UPDATE_PUBLIC_KEY` (§10.5).
   `scripts/sign_release.ps1 -Setup <файл>` делает шаги подписи целиком: считает
   SHA-256 и размер, пишет `dist\ixi-update.json`, подписывает его, проверяет
   подпись и **отказ** при изменённом манифесте и при изменённом артефакте —
   проверка, которая не может провалиться, ничего не проверяет.
- Модели, Vosk, Tesseract, Qwen3-TTS и `llama-server` в репозиторий не входят.

## 2. Крейты

Workspace: 23 крейта + `apps/core-daemon` (воспроизводимое ядро для оболочек) и
`apps/ixi-tui` (терминальный клиент, направление после 1.0).

| Крейт | Ответственность |
|---|---|
| `ixi-core` | Состояния приложения, слои конфигурации (ADR-0007), Result-модель, отмена, IPC |
| `ixi-modules` | Жизненный цикл модулей, граф зависимостей, реестр служб |
| `ixi-events` | Шина событий + Sentinel: `EventStore`, `Correlator`, `IntegrityMonitor`, `Guard`, нормализация |
| `ixi-tasks` | Task Manager, `Plan`/`ActionStep`, планировщик, `ToolExecutor` |
| `ixi-tools` | Реестр инструментов, манифест, dry-run, `allowed_permissions`, `preflight`, постусловия (`Postcondition`) |
| `ixi-resources` | `SystemSnapshot`, бюджеты компонентов, профили, `ResourceManager`, `WorkerSupervisor`, `MetricsLedger` |
| `ixi-telemetry` | Фоновый сэмплер CPU/RAM/диска/GPU для интерфейса |
| `ixi-fault` | Health, `run_chain`, `CircuitBreaker`, восстановление |
| `ixi-memory` | SQLite/SQLCipher, DPAPI-ключ, миграции, домены, FTS5, hashing-поиск, хранилище навыков и опыта |
| `ixi-learning` | Домен обучения без SQL: навыки и их публикация, эксперименты, опыт, нарезка источников, оценка правил, эволюция и XP |
| `ixi-intent` | Правила, слоты, уверенность, контекст, исправления (крейт собран, но не подключён: потребителей нет) |
| `ixi-matcher` | Детерминированный матчер частых команд: словарь регэкспов в JSON, нормализация фразы, ответ без модели (Фаза 5) |
| `ixi-plugins` | Манифест, загрузка, изоляция, ресурсы плагина |
| `ixi-platform` | Windows/Linux-адаптеры, единственный модуль Win32 FFI, экран/ввод/UIA/OCR/буфер, микрофон, горячие клавиши, Qwen TTS-адаптер |
| `ixi-ai` | `AiProvider`, каталог моделей, выбор, `llama-server`, контекст, вызов инструментов |
| `ixi-voice` | VAD, буфер, сессия, Vosk, wake word, горячая клавиша |
| `ixi-autonomy` | OPAV, `snapshot`, `target` (grounding), `verify`, `experience`, `recovery`, web |
| `ixi-security` | `PermissionEngine`: матрица «действие × разрешение × риск» |
| `ixi-runtime` | Composition root: сборка Runtime, `ask`, `ask_with`, shutdown |
| `ixi-cli` | CLI: `--self-check`, `ask`, `--config`, `--profile`, `--help`; подкоманд `status`/`tasks`/`tools`/`memory`/`events` в 0.12.0 нет |
| `ixi-services` | DI-контейнер служб |
| `apps/electron` | Electron-оболочка: main, sandbox-preload, IPC-контракт; ядро отдельным процессом |
| `apps/core-daemon` | Процесс ядра: JSON-RPC 2.0 по stdio, общий `dispatch` |
| `ixi-contract` | Реестр команд ядра: имена, аргументы, типы; генерация TS-контракта и JSON Schema (Фаза 1) |
| `ixi-desktop-core` | Состояние оболочки и 154 команды без Electron (этап 13 + 18) |

Правило зависимостей: только вниз по слоям, без циклов. `ui → runtime → {ai,
autonomy, memory, resources, tools, core}`; обратных зависимостей нет.

## 3. Команды (общий dispatch)

Все имена — в `camelCase` для JSON; Rust-структуры помечены
`serde(rename_all = "camelCase")`. Время — Unix-миллисекунды; отсутствие данных —
`null`; ошибка — `{ "ok": false, "error": "..." }`.

Единый `dispatch` из `ixi-desktop-core` используется обоими процессами:
`apps/core-daemon` (JSON-RPC по stdio) и Electron IPC. Набор (154 команды) —
реестр `ixi-contract::COMMANDS`; из него генерируется белый список IPC в
`apps/electron/src/core-contract.ts`, поэтому renderer не может вызвать ничего
вне него, а расхождение списков ломает сборку, а не работу у пользователя.

### 3.1. Контракт команд (Фаза 1)

Раньше число и имена команд дублировались в четырёх местах — в диспетчере, в
TypeScript-контракте, в тесте паритета и текстом в документации, — и успели
разойтись (52 в документации против 54 в коде). Теперь источник один.

- Реестр объявлен одним макросом `command_registry!`: из одной строки на
  команду выводятся и `COMMANDS` (спецификации), и `COMMAND_NAMES` (имена).
  Разойтись они не могут по построению.
- `SCHEMA_VERSION = 1` объявлена один раз и попадает и в TypeScript, и в JSON
  Schema, и в интерфейс.
- `cargo run -p ixi-contract --bin generate` пишет
  `apps/electron/src/core-contract.ts` и `docs/contract/schema.json`. Флаг
  `--check` ничего не пишет и падает при расхождении — это шаг CI.
- `crates/ixi-contract/tests/doc_lint.rs` сверяет сгенерированные файлы,
  белый список Electron в обе стороны, число команд в `docs/IMPLEMENTATION.md`
  и в тесте паритета, версию схемы, **состав таблицы команд §3** (каждая
  команда реестра названа в тексте), **число крейтов** (против `members` в
  `Cargo.toml`) и **версию схемы памяти** (против `SCHEMA_VERSION` в
  `ixi-memory`). Числа-дубли больше не остаются в покое: расхождение
  ломает CI, а не всплывает через полгода.
- `crates/ixi-contract/tests/invariants.rs` читает `cargo metadata` и
  проверяет: слои зависимостей идут только вниз, циклов нет (обход в глубину),
  `ixi-contract` — лист, `unsafe` только в `ixi-platform` (ADR-0008),
  SQLite только в `ixi-memory` и `ixi-events`.
- Диспетчер сверяется с реестром тестами по исходнику `dispatch.rs`:
  `every_registry_command_is_handled`, `no_command_is_handled_outside_the_registry`,
  `command_arguments_match_the_registry` (наличие аргумента и его
  обязательность — в обе стороны).

| Группа | Команды |
|---|---|
| Состояние | `system_state`, `telemetry`, `events`, `journal_recent`, `journal_chain`, `tasks`, `health`, `health_fix`, `onboarding`, `onboarding_profile`, `onboarding_models`, `knowledge_feed`, `background_reading`, `errors_recent`, `error_help`, `error_fix`, `error_apply`, `error_confirm`, `components_report` |
| Диалог | `send_command` |
| Голос | `synthesize_speech`, `transcribe_audio`, `voice_stream`, `stop_speech`, `warm_voice`, `voice_settings`, `set_voice_setting` |
| Память | `memory_entries`, `memory_similar`, `memory_remember`, `memory_forget`, `memory_set_entry_disabled`, `memory_set_domain`, `memory_import_json`, `memory_prune`, `memory_export_json`, `memory_duplicates` |
| Sentinel | `sentinel_history`, `sentinel_integrity`, `sentinel_defender`, `sentinel_policy` |
| Обучение | `learning_skills`, `learning_experiments`, `learning_candidates`, `evolution_snapshot`, `learning_dataset`, `learning_skill_transition`, `learning_skill_rollback`, `learning_rules`, `learning_evaluate_rule`, `learning_record_experiment`, `learning_sources`, `learning_source_add`, `learning_source_remove`, `learning_source_set_status`, `learning_index_source`, `learning_search`, `learning_experience`, `learning_idle_maintenance`, `feedback_record`, `feedback_recent`, `knowledge_graph`, `knowledge_path` |
| Метрики | `performance_metrics` |
| Обновления | `update_check`, `update_install`, `models_update` |
| Медиа/погода | `media_now_playing`, `weather` |
| Безопасность | `permission_history`, `permission_clear`, `guard_metrics`, `guard_classify`, `permission_pending`, `permission_answer` |
| Личная память: граф фактов | `memory_graph_query`, `memory_graph_alias`, `memory_entry_update`, `memory_graph_coverage`, `memory_graph_remember`, `memory_graph_forget`, `memory_graph_reindex` |
| Личная память: история и wiki | `memory_history_search`, `memory_history_forget`, `memory_history_settings`, `memory_history_status`, `memory_history_clear`, `memory_history_retention`, `memory_wiki_search`, `memory_wiki_page`, `memory_wiki_save`, `memory_wiki_delete` |
| Буфер обмена | `clipboard_history_status`, `clipboard_history_settings`, `clipboard_history_search`, `clipboard_history_capture`, `clipboard_history_pin`, `clipboard_history_forget`, `clipboard_history_exclude`, `clipboard_history_clear`, `clipboard_history_exclusions`, `clipboard_history_auto_capture`, `clipboard_history_auto_status` |
| Файлы и система | `system_processes`, `system_windows`, `system_services`, `system_process_terminate`, `filesystem_roots`, `filesystem_root_set`, `filesystem_index`, `filesystem_search`, `filesystem_move_preview`, `filesystem_move_commit`, `file_recover`, `window_layouts`, `window_layout_save`, `window_layout_apply`, `power_schedule_list`, `power_schedule_add`, `power_schedule_remove`, `system_temperature` |
| Автоматизация и эксперименты | `macro_save`, `macro_list`, `macro_set_enabled`, `macro_preview`, `macro_run`, `macro_delete`, `prompt_eval_runs`, `prompt_eval_save`, `evolution_schedule`, `evolution_schedule_list`, `evolution_schedule_set`, `evolution_schedule_delete` |
| Интеграции и локальные сервисы | `smarthome_devices`, `smarthome_state`, `smarthome_command`, `mobile_pairing_status`, `mobile_pairing_revoke`, `mobile_pairing_enable`, `mobile_pairing_disable`, `calendar_events`, `mail_search`, `mail_draft`, `mail_draft_list`, `integration_list`, `integration_configure`, `integration_test`, `integration_remove` |
| Медиатека | `media_playlist`, `media_queue_add`, `media_library_add`, `media_queue_list`, `media_queue_remove`, `media_queue_play_next` |

`stop_speech` реально останавливает синтез: убивает CUDA-воркер Qwen; следующий
синтез лениво загружает модель заново. UI вызывает `bridge.stopSpeech()` и
дополнительно останавливает WAV в WebView.

## 4. Интерфейс

- `ui/src/pages/`: `CommandCenter`, `ChatPage`, `MemoryPage`, `MonitoringPage`,
  `EventsPage`, `TasksPage`, `SystemPages` (голос, настройки, обучение,
  Defender, производительность).
- `ui/src/components/`: `Sidebar`, `TopBar`, `NeuralCore`, `Gauge`, `Panel`,
  `StatTile`, `CommandInput`, `EventFeed`, `VoiceEqualizer`, `UnavailableCard`.
- Мост — `ui/src/lib/bridge.ts`; типы — `ui/src/lib/types.ts`.
- Опрос снимков: телеметрия 1 с, события 2 с, состояние 5 с. Второй шины и
  push-канала нет.
- Недоступное показывается через `UnavailableCard`, без выдуманных значений.
- Статусы: `ready`, `degraded`, `initializing`, `paused`, `unavailable`, `failed`.
- После успешной финальной приёмки Electron: Tauri-оболочка и egui-окно удалены
  из репозитория (ADR-0021/0022); React-страницы живут в Electron renderer.
  Остаётся только установщик (этап 14).

### 4.1. Electron-оболочка

Ядро вынесено в независимый крейт `ixi-desktop-core` и отдельный процесс
`ixi-core-daemon`; Electron не запускает Rust внутри себя.

- `crates/ixi-desktop-core` — состояние `Desktop`, снимки, голос, память,
  Sentinel, обучение, медиа и погода; 154 команды, аргументы `camelCase`.
- `apps/core-daemon` — JSON-RPC 2.0 поверх stdio: одна строка — запрос, одна
  строка — ответ; в stdout только протокол, диагностика в stderr. Запросы
  выполняются параллельно; при закрытии stdin ядро дожидается ответов и
  выходит. Методы `core_status`, `core_cancel` и `core_shutdown` — служебные:
  `core_cancel` прерывает текущую генерацию и честно отвечает `cancelled`,
  поэтому в реестр команд он не входит. Журнал ядра
  направляется в stderr явно (`ixi_core::logging::set_console(Console::Stderr)`):
  иначе консольный слой tracing писал в stdout и его строки попадали в протокол.
- `apps/electron` — main + sandbox-preload; `main.ts` держит процесс ядра,
  `preload` отдаёт только `window.ixi` (`invoke`, `coreStatus`, `version`).
- окно 1600×1000 (мин. 1100×700), тёмный фон, `contextIsolation`, `sandbox`,
  `nodeIntegration=false`, `webviewTag=false`, меню убрано;
- `ui/dist` раздаётся по схеме `ixi://app/`; CSP ставится заголовком на каждый
  ответ, `file://` не используется;
- IPC: `ixi:invoke` проверяет имя команды по белому списку (154) и отклоняет
  неизвестную; ответ — `{ok:true,value}` / `{ok:false,error}`, поэтому renderer
  получает чистый текст ошибки;
- навигация и новые окна запрещены, браузерные разрешения (микрофон, камера,
  уведомления) отклоняются: голос и захват экрана живут в Rust;
- клиент ядра (`apps/electron/src/core.ts`) ищет бинарник в
  `IXI_CORE_BIN`, `resources/core` (упакованная сборка), `target/release`,
  `target/debug`; при отсутствии — честный статус `unavailable` с командой
  сборки, без фиктивных данных;
- трей (`tray.ts`): открыть/свернуть окно, состояние ядра, подпись горячей
  клавиши, выход; иконка — фирменный «глаз» из `scripts/make_icon.py`
  (`assets/ixi.ico`), она же у окна (`APP_ICON`) и в установщике; отсутствие
  иконки = отсутствие трея, без заглушки;
- глобальная клавиша (`shortcuts.ts`): `Ctrl+Alt+A` показывает/скрывает окно
  (голосовая `Ctrl+Alt+Space` остаётся за Rust-ядром); переопределяется
  `IXI_TOGGLE_SHORTCUT`; занятое сочетание честно показывается как
  «недоступно», а не молча игнорируется;
- уведомления (`notifications.ts`): системное уведомление только по реальному
  событию — падение процесса ядра; `Notification.isSupported()` проверяется;
- `--smoke` — дымовой прогон: загружает окно и проверяет, что React смонтирован,
  мост есть, неизвестная команда отклонена, а `system_state` либо реально
  отвечает, либо честно сообщает, что ядро не собрано; затем обходит все
  разделы рейла и все найденные на них переходы (плитки, карточки, панели,
  ссылки сцены и строки состояния) и падает, если страница пуста или показала
  `.notice--error`. Число страниц не задано константой: прогон сначала считает,
  сколько переходов на каждом разделе, и требует, чтобы пройдены были все, —
  иначе правка интерфейса ломала бы проверку. В отчёт входит
  `shell: {tray, shortcut, notifications}` и `walk: {pages, failures}`.
  Прогон встроен в сборку: `scripts/package_electron.ps1 -Smoke`.
- `apps/core-daemon/tests/parity.rs` — паритет команд: поднимает настоящий
  daemon с изолированным `LOCALAPPDATA`, проверяет все 154 команды по JSON-RPC
  (формы ответов, память round-trip, импорт с подтверждением, обучение, голос,
  отказ неизвестной команде и неверным аргументам). Живые `send_command` и
  `synthesize_speech` в тесте не вызываются: им нужны модель и Qwen-TTS.

**Таблица запросов страниц.** Ниже — что именно запрашивает каждая страница.

| Раздел (`SectionId`) | Команды и данные |
|---|---|
| `home` — Командный центр | `system_state`, `telemetry`, `events`, `tasks`, `media_now_playing`, `weather` |
| `chat` — Диалог | `send_command`, `synthesize_speech`, `stop_speech` (голос) |
| `tasks` — Планировщик | `tasks`, `system_state` |
| `monitoring` — Мониторинг | `telemetry`, `system_state` |
| `events` — Журнал | `events`, `journal_recent`, `journal_chain` |
| `memory` — Память | `memory_entries`, `memory_similar`, `memory_remember`, `memory_forget`, `memory_set_entry_disabled`, `memory_set_domain`, `memory_export_json`, `memory_import_json`, `memory_prune`, `memory_duplicates` |
| `voice` — Голос | `voice_settings`, `set_voice_setting`, `synthesize_speech`, `stop_speech` |
| `learning` — Обучение | `learning_skills`, `learning_experiments`, `learning_candidates`, `learning_rules`, `learning_dataset`, `learning_skill_transition`, `learning_skill_rollback`, `learning_evaluate_rule`, `learning_sources`, `learning_source_add`, `learning_source_remove`, `learning_source_set_status`, `learning_index_source`, `learning_search`, `learning_experience`, `feedback_record`, `feedback_recent`, `knowledge_graph`, `knowledge_path` |
| `vision` — Зрение | `system_state.vision` |
| `models` — Модели | `system_state.ai`, `system_state.vram` |
| `integrations` — Интеграции | `system_state.integrations` |
| `settings` — Настройки | `sentinel_history`, `sentinel_integrity`, `sentinel_policy`, `sentinel_defender`, `performance_metrics`, `permission_history`, `permission_clear`, `guard_metrics`, `guard_classify`, `system_state` |
| `mail` / `calendar` / `notes` | нет команд: честная страница «Не подключено», без фиктивных данных |

Всего 15 разделов; smoke открывает 20 экранов (6 пунктов навигации, 4 плитки,
4 карточки, 6 панелей). Не вызывается ни одной страницей только
`learning_record_experiment` — команда есть в контракте и parity-тесте, но
кнопки в UI нет (закрывается этапом 18).
```powershell
npm --prefix ui run build
npm --prefix apps/electron install
npm --prefix apps/electron run start    # собирает daemon и запускает окно
npm --prefix apps/electron run smoke    # без показа окна
```

Dev-режим: `IXI_DEV_URL=http://127.0.0.1:1420` при запущенном
`npm --prefix ui run dev`; CSP dev-режима разрешает только локальный HMR.
В сети с закрытым GitHub бинарник Electron ставится через
`ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/`.

Ограничение: упаковка daemon в установщик — этап 14 (установка/обновления);
визуальный показ тоста уведомления и работа трея «глазами» не проверялись —
проверено только, что трей создан, клавиша зарегистрирована, уведомления
поддерживаются.

### 4.2. Запуск, сборка и восстановление (этап 13, подэтап 7)

**Требования.** Windows 10/11 x64; Rust ≥ 1.77 и MSVC Build Tools; Node.js ≥ 20;
Python 3 в `PATH` (воркеры UIA/TTS; `fetch_runtime.ps1 -Check` проверяет его и
пакеты); ≈ 20 ГБ на `%LOCALAPPDATA%\IXI\runtime` (модели, TTS, Vosk,
Tesseract, llama.cpp).

**Первичная установка зависимостей.**

```powershell
npm --prefix ui install
npm --prefix apps/electron install
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -Check
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1   # если Check нашёл пробелы
```

В сети с закрытым GitHub: `$env:ELECTRON_MIRROR = "https://npmmirror.com/mirrors/electron/"`
перед `npm --prefix apps/electron install`.

**Сборка и запуск Electron.**

```powershell
npm --prefix ui run build                  # ui/dist — общий renderer
cargo build --release -p ixi-core-daemon # быстрый старт; debug тоже подходит
npm --prefix apps/electron run build       # main/preload в apps/electron/dist
npm --prefix apps/electron run start       # собирает debug-daemon и открывает окно
npm --prefix apps/electron run smoke       # проверка без показа окна, EXIT=0
```

`run start`/`run smoke` сами собирают daemon (debug). Release-бинарник
`target\release\ixi-core-daemon.exe` клиент находит раньше debug. Dev-режим:
`IXI_DEV_URL=http://127.0.0.1:1420` при запущенном `npm --prefix ui run dev`;
CSP dev-режима разрешает только локальный HMR.

**Откат на pre-Electron-версию (до финальной приёмки).** Откат — через тег, а
не через сохранение старого UI в рабочем дереве:

```powershell
git switch --detach pre-electron-0.12.0
npm --prefix ui install
npm --prefix ui run build
cargo run -p ixi-desktop
git switch main                            # вернуться после проверки
```

Тег `pre-electron-0.12.0` хранит полную Tauri-сборку (до удаления легаси-UI);
Electron использует тот же `ui/dist` и те же данные
(`%LOCALAPPDATA%\IXI\config\ixi.toml` и память), поэтому данные не теряются.

**Переменные окружения.**

| Переменная | Назначение |
|---|---|
| `IXI_CORE_BIN` | явный путь к `ixi-core-daemon.exe` (иначе поиск в `resources/core`, `target/release`, `target/debug`) |
| `IXI_DEV_URL` | URL Vite dev-сервера вместо `ixi://app/` |
| `IXI_TOGGLE_SHORTCUT` | сочетание показа/скрытия окна, по умолчанию `Control+Alt+A` |
| `IXI_MODEL_DIR` | каталог модели для llama.cpp |
| `IXI_PYTHON` | Python для воркеров UIA/TTS (по умолчанию `python` из PATH) |
| `IXI_UIA_WORKER` | путь к `uia_worker.py` вместо встроенной копии |
| `IXI_GITHUB_TOKEN` | GitHub-токен для проверки обновлений (иначе `gh auth token`) |
| `IXI_LLM_SPEC_DRAFT` | `1` — включить speculative decoding (по умолчанию выключен) |
| `IXI_UPDATE_PUBLIC_KEY` | публичный ключ minisign, вшиваемый при сборке (см. §10.5) |
| `RUST_LOG` | фильтр журнала (`info`, `debug`, `trace`, …) |
| `LOCALAPPDATA` | подмена каталога данных для тестов/изоляции |

**Диагностика и восстановление.**

- Ядро не подключено: окно показывает честный статус, `smoke` — ошибку. Собрать
  `ixi-core-daemon`, проверить `IXI_CORE_BIN` и что бинарник не заблокирован
  антивирусом.
- Пустое окно: пересобрать `ui/dist` (`npm --prefix ui run build`) и
  `apps/electron/dist` (`npm --prefix apps/electron run build`); проверить, что
  `index.html` существует.
- Зависшие процессы: `Get-Process electron,ixi-core-daemon,ixi-desktop`.
  Ядро завершается само при закрытии stdin; после `Stop-Process` осиротевших
  `ixi-core-daemon` быть не должно (проверено в smoke).
- Журнал ядра: stderr процесса (в Electron — последняя строка ошибки) и файл
  `logs\ixi.log.<дата>` относительно рабочего каталога ядра. При запуске из
  корня репозитория это `logs\ixi.log.YYYY-MM-DD` (проверено: файлы
  2026-10-19/20/22); `RUST_LOG=debug` повышает подробность.
- Память: `%LOCALAPPDATA%\IXI\memory.sqlite` — SQLCipher (AES-256);
  ключ — `%LOCALAPPDATA%\IXI\secure\db.key` в обёртке DPAPI (создаётся при
  первом запуске и привязан к учётной записи Windows). Согласованные копии —
  `%LOCALAPPDATA%\IXI\memory.sqlite.backups\memory-<мс>.sqlite` (создаются
  импортом/очисткой, хранится ограниченное число, тоже шифрованы). Восстановление —
  закрыть приложение, сохранить текущий файл, заменить `memory.sqlite` копией;
  без `secure\db.key` копия не читается.
- Sentinel: `%LOCALAPPDATA%\IXI\runtime\sentinel\sentinel.db`.
- Настройки: `%LOCALAPPDATA%\IXI\config\ixi.toml`, `ui-state.txt`. Копия
  каталога `config`, `memory.sqlite*` и `secure\db.key` — достаточный бэкап
  пользовательских данных; `runtime` (модели) можно не копировать, он
  восстанавливается скриптом.

**Проверка после изменений.**

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test -p ixi-core-daemon --test parity
cargo test --workspace --offline
npm --prefix ui run build
npm --prefix ui run test
npm --prefix apps/electron run smoke
```

Ожидаемый smoke: `"smoke":"ok"`, ядро `ready`, `walk.failures: []`, 20
открытых страниц. Установщик пока легаси (`scripts\ixi.iss`, egui 0.7.0);
упаковка daemon и Electron — этап 14. Linux не проверялся.

### 4.3. Интерфейс и оформление (этап 18)

- Токены — `ui/src/styles/tokens.css`; тема применяется data-атрибутами на
  `<html>`: `data-motion`, `data-glow`, `data-transparency`, `data-density`,
  `data-accent`. Значения по умолчанию — в `tokens.css`, ручные — в
  `localStorage` под ключом `ixi.ui.preferences.v1`.
- «Настройки» → «Интерфейс»: анимация (как в системе / полная / без), свечение,
  прозрачность, плотность, акцент и частота телеметрии 1/2/5 с. Изменения
  применяются сразу; «как в системе» учитывает `prefers-reduced-motion`.
- Командный центр: ядро отражает реальные состояния `listening/thinking/
  speaking/executing/paused`, а также `boot/idle/limited/error`; панель
  «Модули» строится из `system_state` (Core, AI, ASR, TTS, зрение, управление
  ПК, память, обучение, планировщик, сеть). Текущее медиа SMTC и погода
  показаны компактными индикаторами в hero; отдельных панелей нет, чтобы не
  дублировать их.
- Верхняя полоса содержит только локальное время (17 px); статусы ядра, голоса
  и памяти — в «Модулях», на страницах разделов и в hero-сигналах.
- Панель «Состояние компонентов» на командном центре: вердикт по каждому
  компоненту от ядра (`health`), кнопка «исправить» выполняет то действие,
  которое назвала сама строка (`health_fix`). Когда всё в порядке, панель
  молчит: показывает только сломанные компоненты, исправные перечисляет одной
  строкой. Опрос — раз в десять секунд.
- Панель «Первый запуск» (`onboarding`) — четыре шага: машина, профиль,
  модели, референс голоса. Видеокарта обнаруживается, а не выбирается;
  профиль предлагается с основанием и с той моделью, которая достанется на
  этой машине (`onboarding_profile`); модели докачиваются одним нажатием
  (`onboarding_models`), причём модель, которую установщик не умеет качать,
  названа прямо — кнопки «скачать» у неё нет. Когда всё на месте, мастер
  сворачивается в одну строку. Опрос — раз в пятнадцать секунд, раз в две
  секунды пока идёт загрузка.
- Ход загрузки компонентов (`ixi_desktop_core::install`) — установщик работает
  отдельным процессом без окна и пишет `install-status.json` в каталог
  компонентов: состояние, этап, файл, скачано/всего, время записи. Ядро
  читает его и отдаёт мастеру полем `download`. Две минуты тишины — `stalled`,
  итог живёт пять минут, незнакомое состояние считается идущей загрузкой;
  проценты — только при известном размере.
- Ограничение: эталонный скриншот референса в репозитории отсутствует;
  визуальное сравнение и DPI 100/125/150 % — на приёмку. Снимки
  `docs/audit/screenshots/stage18-*.png` сняты в headless Chrome с подменённым
  `window.ixi`: они проверяют компоновку, но не являются живым прогоном ядра.

- Пополнение графа знаний из сети (`knowledge_feed`) — по теме: поиск
  (`web.search`), чтение первых страниц (`web.read`), затем правило домена
  `ixi_learning::knowledge::from_reading` решает, что считать знанием. Тема
  создаётся всегда (иначе первая страница не завела бы граф), связи — только
  по соупоминанию и только `inferred`: страница говорит «встретились вместе»,
  а не «связаны по смыслу». Источник (`web:<адрес>`) и дата проставляются
  хранилищем; уже прочитанный адрес второй раз не читается — иначе повторный
  запуск накручивал бы вес связей, ничего не узнавая. Расписания нет:
  пополнение запускается явно, потому что фоновый поход в сеть без
  выключателя (задача «офлайн-правила») означал бы чтение без спроса.

- Фоновое чтение (`background_reading`) — цикл в `ixi_desktop_core::reading`,
  поднимается в `start()` и живёт до конца процесса. Ходит в сеть только при
  включённой настройке `background_reading` (`on`/`off`, всё кроме явного `on`
  считается «нет»); настройка перечитывается на каждом шаге, поэтому
  выключатель действует сразу. Раз в шесть часов одна тема (самая упоминаемая
  в графе, при равенстве — свежая) и одна страница; результат пишется в
  `background_reading_last`/`_note` и событием `knowledge_feed`. Время из
  будущего считается «давно пора»: иначе перевод часов выключил бы фон
  навсегда.

- Ошибки запросов (`ixi_desktop_core::errors`) — ветка отказа `send_command`
  пишет опыт `request_error`: ключ нормализуется (нижний регистр, пробелы,
  числа → `#`, локальные пути вырезаются), поэтому одна и та же ошибка с
  другим файлом — одно наблюдение, а не два. `errors_recent` показывает
  повторяемость. `error_help` ищет решение **только по явной просьбе** (без
  аргумента — по последней ошибке) и вырезает пути из запроса по тому же
  правилу: текст ошибки содержит имя пользователя и структуру диска, и
  отправлять это в поисковик без спроса нельзя.

- Панель «Знания» (`ui/src/components/KnowledgePanel.tsx`) — ручное пополнение
  графа (тема, до двух страниц) и выключатель фонового чтения. Итог по
  страницам показывает заголовок, адрес, символы и число связей; непрочитанная
  страница названа причиной. Выключенный фон говорит об этом словами: молчание
  читалось бы как «включено». Опрос — раз в тридцать секунд, после действия
  состояние обновляется сразу.

- Панель «Файлы компонентов» (`ui/src/components/ComponentsPanel.tsx`) —
  `components_report` в интерфейсе: спокойная строка, когда всё в порядке,
  и списки проблемных файлов и лишних GGUF, когда нет. Отличается от панели
  состояния намеренно: та говорит вердиктом («модель не загружена»), эта —
  фактом («вместо модели лежит 502»).

- Состав компонентов (`components_report`, `ixi_desktop_core::components`) —
  инвентарь runtime: движок, модели каталога, лишние GGUF. Проверяется не
  только наличие файла, но и сигнатура: файл, не начинающийся с `GGUF`, —
  это не модель (страница ошибки вместо файла). Размер с каталогом не
  сверяется: каталог знает оценки RAM/VRAM, а не байты; выдавать оценку за
  размер значило бы ловить несуществующие дефекты. Отчёт строится и без
  `llama-server`: `discover()` без движка отказывает целиком, а «модели есть,
  движка нет» — состояние, о котором надо говорить, а не молчать.

- Предложение исправления (`error_fix`, `ixi_desktop_core::errors`) — модель
  выбирает одно действие из закрытого списка (`retry_model`, `install_ai`,
  `components_report`, `background_off`, `none`), ядро только предлагает:
  выполнение идёт отдельной командой с подтверждением. Разбор ответа ищет
  действие как отдельное слово в строке — модель пишет `install_ai:`, `install_ai —`
  и «вот install_ai, потому что…» одинаково часто, и форма ответа — её дело.

- Источники ответа (`ixi_ai::tools::Source`) — инструмент, читающий страницу,
  начинает результат строкой `Источник: <адрес>` и может дать
  `Заголовок: <заголовок>`; мост поднимает их в `ToolOutcome.sources`, цикл
  агента собирает в `Answer.sources`, оболочка отдаёт в `CommandResult.sources`,
  нить рисует кликабельными элементами. Соглашение общее: так отдаёт источник
  любой инструмент чтения, а не только `web.read`.
- Воркеры Python (`ixi_autonomy::web`) — интерпретатор выбирается по списку:
  `IXI_PYTHON` (если задан — единственный), затем venv рядом с моделями, затем
  `python`, `python3`. Раньше брался только `python` из PATH, и поиск ломался,
  стоило другому интерпретатору оказаться первым. Лончер `py` в список **не
  входит**: он выбирает свою «любимую» версию (здесь — free-threaded 3.14), где
  playwright импортируется, а greenlet без C-расширения. Ошибка перечисляет все
  испробованные интерпретаторы и подсказывает `IXI_PYTHON`.
- **Готовность воркера — это работающий драйвер, а не импорт.** `browser_worker`
  на старте поднимает и гасит `sync_playwright()`: импорт проходит и на сломанном
  greenlet, а падал бы первый же поиск — уже после «ready», где оболочка не может
  заменить интерпретатор.
- Пополнение графа пишет свою цепочку журнала (`request` → `action` на страницу →
  `verify`), идентификатор отдаётся в `FeedReport.chainId`.

- **Зависимости воркеров ставятся в venv (2026-10-31).** `fetch_runtime.ps1`
  создаёт `runtime/venv` и ставит туда `playwright` и `greenlet`, а `venv`
  входит в проверку «всё на месте»: приложение больше не зависит от того, какой
  `python` первым оказался в PATH. Проверка после установки — не импорт, а
  запуск драйвера. Проверено вживую: поиск и пополнение графа идут через
  `venv\Scripts\python.exe` (4 темы со страницы, цепочка журнала).
  Если venv нет (старая установка), остаются кандидаты `python`/`python3` и
  `IXI_PYTHON` — ошибка перечисляет всё испробованное.

- Применение исправления (`error_apply`) — выполняет предложенное действие, но
  только из закрытого списка и только по точному имени; соответствие
  «действие → команда» живёт в ядре, а не в интерфейсе. Нажатие человека и
  есть подтверждение.
- Панель ошибок (`ui/src/components/ErrorsPanel.tsx`) — что запомнила IXI и с
  числом повторов; «Найти решение» (сеть, только по нажатию), «Предложить
  исправление» и «Выполнить» последним отдельным нажатием.

- Готовность ядра (`send_command`) — команда, пришедшая во время загрузки
  модели, ждёт до 30 с (`READY_WAIT`), а не отвечает сразу «ядро ещё не
  готово»: интерфейс уже на экране, а модель на CPU поднимается десятками
  секунд. Слот ядра заполняется до события `core_ready` — состояние раньше
  объявления о нём.

## 5. Голос

### 5.1. Ввод

1. `ixi-voice` открывает winmm `waveIn`: 16 кГц, моно, 16 бит, 8 буферов по
   50 мс, событийный режим.
2. VAD: порог = max(абсолютный RMS 250, шум × 3); речь ≥ 200 мс, тишина 400 мс,
   предыстория 500 мс.
3. `services/voice/asr_worker.py` (Vosk, `ctypes`) читает PCM из stdin и пишет
   построчный JSON: `ready`, `partial`, `final`, `error`.
4. Активация по имени: нормализация регистра/`ё`/пунктуации, сравнение целыми
   словами, допустимые обращения «эй/слушай/окей», имя удаляется из команды.
5. Горячая клавиша — отдельный поток с очередью сообщений, `RegisterHotKey`,
   `WM_HOTKEY`, RAII-снятие; занятое сочетание → `Denied`.

Модели Vosk: `ru-0.42` → `ru-0.22` → `small-ru-0.22` (выбирается крупнейшая
установленная).

### 5.2. Синтез Qwen3-TTS Base

```
React «Голос» → Electron IPC (synthesize_speech)
  → ixi-desktop-core
  → ixi_platform QwenSpeechService
  → services/voice/qwen_worker.py (venv qwen3tts, CUDA)
  → WAV (base64 / файл) → воспроизведение
```

- Модель: `Qwen3-TTS-12Hz-1.7B-Base`, `tts_model_type="base"`.
- Референс: `%LOCALAPPDATA%\IXI\runtime\qwen3tts\voice-clone\reference.wav`
  (5–20 с чистой речи) + `reference.txt` (точный транскрипт).
- ICL (`x_vector_only=false`) использует тембр и манеру; x-vector — только
  эмбеддинг говорящего.
- Кэш промпта говорящего — в воркере; кэш WAV — по отпечатку модели, референса
  (путь + размер + mtime), x-vector, языку, temperature, лимиту токенов,
  громкости, `IXI_QWEN3_MAX_CHARS`, метке пути (`fast`/`lib`) и тексту.
- Чанкинг — только для текста длиннее 240 символов.
- Быстрый цикл `services/voice/qwen3tts_fast.py` (по умолчанию включён,
  `IXI_QWEN3_FAST=0` — библиотечный путь): статический KV-кэш + CUDA Graphs
  на шаге talker и предсказателя кодеков. Голос не меняется — только способ
  исполнения. Графы снимаются при загрузке модели; при ошибке захвата воркер
  откатывается на библиотечный путь и сообщает событием `fast_path`.
- VRAM-бюджет: `IXI_QWEN3_VRAM_GB=8.0`; фактический пик 4,66–4,76 ГБ.
- Отмена: `taskkill /PID … /T /F`; CUDA-инференс иначе не прервать.
- Нет Base-модели/референса — явная ошибка; резервного голоса нет (D6).

### 5.3. Настройки и окружение

`%LOCALAPPDATA%\IXI\ui-state.txt`: `voice_language`, `voice_clone_reference`,
`voice_clone_text`, `voice_clone_x_vector`, `volume`, `voice`, `speed`, `pitch`.
`speed`/`pitch` влияют только на границы фраз; Qwen их не применяет.

Переменные: `IXI_QWEN3_TTS_CLONE`, `IXI_QWEN3_TTS`, `IXI_QWEN_PYTHON`,
`IXI_QWEN3_VRAM_GB`, `IXI_QWEN3_CACHE`, `IXI_QWEN3_MAX_CHARS`,
`IXI_QWEN3_DISABLE`, `IXI_QWEN3_DEBUG`, `IXI_VOSK_LIB`,
`IXI_VOSK_MODEL`, `IXI_PYTHON`, `IXI_DATA_DIR`.

### 5.4. Ответ без модели: матчер (Фаза 5)

`Runtime::ask_voice_with` сначала спрашивает `ixi_runtime::fastpath`, и только
если тот отказался — поднимает модель. Порядок именно такой: «который час» не
должен стоить загрузки 3 ГиБ с диска и места в VRAM рядом с синтезом речи.

1. Фраза нормализуется (`ixi_matcher::normalize`): нижний регистр, `ё` → `е`,
   пунктуация в пробел, числа словами → цифры («громкость пятьдесят» →
   «громкость 50»).
2. Ищется правило словаря. Выигрывает большее `priority`, затем более длинное
   совпадение, затем более раннее правило — поэтому «сколько времени в
   лондоне» не уходит в правило «время».
3. Правило без `tool` отвечает само: `{clock}` и `{date}` подставляет
   `ixi_platform::local_time_label`/`local_date_label`. Незаполненная
   подстановка (платформа не отдаёт часы) — не ответ, слово берёт модель.
4. Правило с `tool` выполняется через тот же `ToolBridge::execute_in_context`,
   что и вызовы модели, — политика, схема аргументов и журнал разрешений
   остаются единственным путём. Результат попадает в `{result}`, обрезанный до
   200 символов: голосовой ответ — это секунды синтеза.

Границы, за которыми матчер молчит и работает модель:

- **только безопасное.** Класс риска берётся у *контракта инструмента*, а не
  из словаря: правило не может назвать `app.open` безопасным. `dangerous` в
  словарь не загружается вообще, `significant` без обратимости — тоже;
- **только явный успех.** Инструмент вернул не `Ok`/`Partial` — ответа нет.

Словарь: `IXI_MATCHER_RULES` → `%LOCALAPPDATA%\IXI\config\matcher.json` →
вшитый `ixi-matcher/src/rules.json`. Сломанный файл не выключает матчер: он
попадает в журнал, и берётся следующий источник. Словарь читается один раз за
процесс; правка файла действует после перезапуска.

Вшитый словарь отвечает на время и дату, а с 2026-10-31 — ещё и на рутину с
инструментами:

| Правило | Фраза | Инструмент | Ответ |
| --- | --- | --- | --- |
| `volume.mute` / `volume.unmute` | «выключи звук», «включи звук» | `volume.set` (`muted`) | «Звук выключен.» |
| `volume.level` | «громкость 50» | `volume.set` (`level`) | «Громкость: 50%.» |
| `volume.up` / `volume.down` | «громче», «тише» | `volume.set` (`delta`) | «Громкость: 40%.» |
| `volume.max` | «громкость на максимум» | `volume.set` (`level: 100`) | «Громкость: 100%.» |
| `timer.minutes` / `timer.seconds` | «поставь таймер на 5 минут» | `timer.set` (`minutes`/`seconds`) | «Поставил: таймер на 5 мин.» |
| `screen.shot` | «сделай скриншот», «сфотографируй экран» | `screen.capture` | «Скриншот сохранён: …» |
| `media.pause` / `media.next` / `media.prev` / `media.stop` | «поставь на паузу», «следующий трек», «предыдущий трек», «останови музыку» | `media.control` (`action`) | «Нажата медиаклавиша: …» |

Раньше правил с инструментами в словаре не было намеренно: у низкорисковых
инструментов не было пригодного для речи вывода, а `volume.set` честно
отказывался (аудиоподсистемы не было). Теперь обе причины сняты: громкость
работает через подсистему звука платформы, а таймер отвечает текстом.

Инструменты рутины:

- **`volume.set`** (`ixi-tools::base::VolumeSetTool`) — уровень (`level`),
  шаг (`delta`) и режим «без звука» (`muted`). Подсистема приходит снаружи
  трейтом `VolumeController`: Windows — Core Audio (`IAudioEndpointVolume`),
  Linux — `wpctl`/`pactl`. Без неё инструмент отвечает `Unavailable`, а не
  «громкость изменена».
- **`timer.set`** (`ixi-tools::base::TimerSetTool`) — сигнал через заданное
  время (не дольше суток). Отвечает сразу: таймер — обещание, а не ожидание.
  Сигнал подаётся отдельным потоком через трейт `Alarm`; в сборке это звук
  схемы Windows по имени (`PlaySound` + `SND_ALIAS`), потому что он есть
  всегда, в отличие от загруженной модели синтеза.
- **`screen.capture`** (`ixi-autonomy::tools::ScreenShotTool`) — снимок
  экрана файлом в каталог данных IXI (`%LOCALAPPDATA%\IXI\screens`,
  `IXI_DATA_DIR` переопределяет). Захват GDI → PNG через системный WinRT
  `BitmapEncoder` (`ixi_platform::encode_png`), новых зависимостей нет;
  живой замер — захват, кодирование и запись за ~100 мс. Пиксели экрана —
  внешний контент, поэтому у инструмента `external_output = true`.
- **`media.control`** (`ixi-autonomy::tools::MediaControlTool`) — глобальные
  медиаклавиши Windows (`VK_MEDIA_PLAY_PAUSE` и соседи через `SendInput`):
  их понимает любой плеер и браузер, и они не вводят текст в чужое окно.
  Неизвестное действие отклоняется до системного вызова.
- **`core.cancel` — намеренно не сделан.** В системе нет ни одного
  длительного исполнения, которое можно отменять: планировщик задач (этап 19)
  не собран, у потокового ответа нет кнопки «стоп», а быстрый путь матчера
  синхронен. Инструмент без потребителя — порт, который нечем проверить;
  появится вместе с реестром запущенных исполнений в `ixi-tasks`.

Связь словаря и реестра держит тест `ixi-runtime`: каждое правило с
инструментом ссылается на инструмент, который зарегистрирован в мосте.

### 5.5. Потоковый ввод: `voice_stream` (Фаза 5)

Раньше звук уходил в ядро **одним куском после** конца речи: микрофон открывает
рендерер (`ui/src/hooks/useVoice.ts`), он же держит VAD, и только по тишине
отдаёт накопленное в `transcribe_audio`. Распознавание поэтому начиналось
после того, как человек замолчал, — раннему старту не к чему было цепляться.

Теперь звук идёт в ядро, пока человек говорит:

```
рендерер: getUserMedia → VAD (блоки ~85 мс)
  каждые 3 блока (~255 мс) → resample 16 кГц → base64
  → IPC voice_stream { pcm, final, reset }
      → ixi-desktop-core: резидентный Vosk
      → ixi_voice::streaming::EarlyStart (гипотеза созрела?)
      → ixi_runtime::fastpath::spoken_answer (ответ без модели?)
  ← { partial, words, elapsedMs, ready, settled, earlyAnswer, text, agreesWithReady }
```

Канал — опрос, а не события: интерфейсу нужен ответ именно на отправленный
кусок, и запрос-ответ здесь проще любого канала. Первый кусок реплики идёт с
`reset: true`, последний — с `final: true` (ядро закрывает реплику и отдаёт
итоговый текст).

**Когда срабатывает ранний ответ.** `ixi_voice::streaming` требует, чтобы
гипотеза перестала меняться (`settled`): пока человек говорит, Vosk
переписывает хвост, и как только он перестал — гипотеза созрела. Порог по
уверенности из спецификации невыполним: Vosk не отдаёт `conf` в частичной
гипотезе, только в итоговом результате. Дедлайн 800 мс означает «хватит ждать
уточнений», но **не** разрешает отвечать — по нему `settled` может быть ложным.

**Что разрешено по гипотезе.** Только текст: `fastpath::spoken_answer` берёт
правила, которые ничего не делают с машиной (часы, дата). Действие выполняется
только по итоговому тексту — там уже видна вся фраза. Ответ показывается в
диалоге (`useChat.deliver`) и озвучивается сразу, не дожидаясь ~1 с тишины в
VAD и доработки хвоста.

**Откат.** Любая ошибка потока помечает реплику `failed`, и разбор идёт старым
путём — целым куском через `transcribe_audio`. Один и тот же результат, просто
без раннего старта; молчаливой подмены нет.

**Гонка конца реплики.** Ранний старт сам внёс ошибку: тишина может наступить,
пока гипотеза ещё считается. Тогда конец реплики видел `answered === false`,
разбирал остаток и звучал второй раз — на тот же вопрос. Поэтому
`StreamState.inflight` держит запрос, который уже в пути, а `finishUtterance`
ждёт его и только потом решает. Проверено тестами рендерера
(`ui/src/hooks/useVoice.stream.test.ts`): фальшивый Web Audio при 16 кГц,
настоящий мост через `window.ixi.invoke`; без ожидания тест на гонку падает.

**Расхождение.** Если итог не совпал с гипотезой, по которой ответили
(`agreesWithReady = false`), это пишется в журнал рендерера. Ответ уже
прозвучал, и переспрашивать «правильно ли я поняла» хуже, чем один раз
ошибиться на редкой фразе.

## 6. Зрение и автономия

### 6.1. Снимок

`ixi-autonomy::snapshot` собирает:

- мониторы и их геометрию;
- активное окно и список окон;
- OCR-слова с координатами и уверенностью;
- дерево UIA (только при `elements=true`);
- отчёт по источникам: время, статус, причина недоступности;
- общий бюджет 8 с.

### 6.2. Grounding

Порядок: UIA → OCR → координаты.

- UIA: точное совпадение 95 %, частичное 70 %, отключённый элемент −20 %.
- OCR: дословное 80 % × уверенность движка; вхождение 45 % × уверенность.
- Более одного кандидата — не выше 40 %.
- `MIN_CONFIDENCE = 55 %`; ниже — действие не выполняется.

### 6.3. Проверка результата

`Observation`: активное окно/PID/заголовок, хеш дерева UIA, нормализованный OCR,
дайджест пикселей 16×16, время.

`compare` даёт `Changed` / `Unchanged` / `Unknown`:

- `Changed` — успех;
- `Unchanged` — не успех;
- `Unknown` — `Partial`, не `Ok`.

Курсор и часы не считаются изменением интерфейса. `wait_for_change` — верхняя
граница 2 с, шаг 100 мс.

### 6.4. OPAV

```
OBSERVE → INTERPRET → PLAN → VALIDATE → EXECUTE → VERIFY → (RECOVER) → REPORT
```

Каждый шаг — `ActionStep`; каждое действие — инструмент; риск и разрешение
решает `PermissionEngine`. Длинные цепочки без промежуточной проверки
запрещены. При отмене/ошибке удерживаемые клавиши и кнопки отпускаются.

Проверка шага сверяет факт с обещанным постусловием (`Postcondition`,
Фаза 3), а не с «изменилось ли вообще»: `NoChange` не гоняет наблюдение —
снимок процессов в норме не меняет экран, и это не «эффекта нет»;
`TextAppears`/`WindowTitleContains` проверяются по содержимому наблюдения,
потому что «экран как-то изменился» — не подтверждение обещанного текста;
`InterfaceChange` — прежняя проверка «что-то изменилось». Итог честный:
обещанного нет при живых данных — `NoEffect` с причиной; данных не было
вовсе — `Partial` («не проверено» ≠ «отсутствует»).

Инструменты: `window.list`, `window.focus`, `uia.tree`, `ui.click`, `ui.keys`,
`ui.type`, `screen.text`, `app.open` и др. `app.open` не поднимает второй
экземпляр: возвращает `reused: true` и фокусирует существующее окно.

Обратимость на уровне действий (Фаза 3, `Action::inverse`): действие ввода
объявляет компенсацию там, где она **точная** (`InputAction::inverse`) —
прокрутка отменяется противоположной прокруткой, набор текста — удалением
набранных символов (Backspace по их числу). Клики, перетаскивания и одиночные
клавиши необратимы честно: декларации «отменить как-нибудь» у IXI нет.
Компенсация выполняется функцией `compensate` — с теми же правилами
разрешения, что и сам шаг (неподтверждённый откат не выполняется), и с
проверкой экрана: откат обязан вернуть видимое изменение. Шаг без объявленной
компенсации откатывается отказом с причиной, а не «как-нибудь». Планировщик,
который знает контекст, может подставить свою компенсацию через
`Step::with_inverse`.

На уровне плана то же правило: `ActionStep::inverse` объявляет компенсацию
инструментом (`InverseAction{tool, args}`), `validate_plan` требует, чтобы этот
инструмент был зарегистрирован (иначе откат был бы обещанием), а
`OnError::Rollback` выполняет компенсацию и фиксирует её в задаче
(`Task::compensated_steps`). Без объявленной компенсации отката нет, и это
запись в журнале задачи, а не молчание.

### 6.5. OCR и UIA

- OCR — **цепочка двух движков** (`ixi_platform::windows::OcrChain`):
  RapidOCR (PP-OCR + ONNX Runtime) первым, Tesseract резервом. Раньше здесь
  стоял один Tesseract, и на машине без русского `traineddata` OCR не работал
  вовсе — заглушка «недоступно» скрывала причину. Теперь отсутствие движка не
  отменяет второй, а отказ перечисляет обе причины.
- RapidOCR: резидентный воркер `services/desktop/rapidocr_worker.py`, модели
  `runtime/ocr` (детекция `PP-OCRv6_det_small`, распознавание
  `cyrillic_PP-OCRv5_rec_mobile`), Python из `runtime/venvs/ocr`. Протокол тот
  же, что у Tesseract-воркера: строка JSON с длиной, затем кадр BGRA байтами.
  Замер: **p50 381–387 мс, p95 404–423 мс** на кадре 1000×300
  (`cargo run -p ixi-platform --example ocr_bench`). Это замер движка, а не
  рабочая задержка: настоящий снимок экрана 2560×1440 стоит **1,7–3,0 с**
  (`cargo run -p ixi-platform --example screen_ocr_probe`), и почти всё это —
  распознавание. Цену задаёт не разрешение, а число найденных строк: на 0,75
  масштабе медленнее полного кадра, на 0,35 — на четверть быстрее и без 97 %
  слов; чтение одной строки стоит около 30 мс.
- Инкрементальное распознавание: воркер сравнивает кадр с предыдущим блоками
  32×32 побайтно, берёт изменившуюся область, расширяет её до целых прежних
  строк (иначе строка на краю вырезки пропала бы без единой ошибки) и
  перечитывает только её; остальные строки приходят из прошлого результата.
  При изменении больше 25 % экрана — возврат к полному проходу: склеивать
  прежние строки с новыми в этом случае нельзя. **283 мс против 1739 мс** при
  изменении внутри одной строки; корректность проверяется сравнением с полным
  проходом (`services/desktop/ocr_incremental_check.py`): ни одна строка вне
  вырезки не пропала и не появилась. Вырезка читается в своём масштабе
  (`recognize_crop`): с растяжением до 736 пикселей по меньшей стороне полоса
  1200×90 превращалась в 9800×736 и стоила 910 мс. Режим приходит в
  `OcrText::mode` (`Full` / `Incremental` / `Unchanged`): по времени ответа
  «прочитано по частям» от «прочитано целиком» не отличить.
- `Rec.rec_batch_num = 1` и `Cls.cls_batch_num = 1` (было 6): движок дополняет
  каждую строку в пакете до самой широкой в нём, поэтому на CPU большой пакет
  медленнее — чтение кадра 1469 мс против 2705 мс, и точнее, потому что каждая
  строка дополняется по своей ширине.
- Prefetch-кольцо (`ixi_autonomy::prefetch::SnapshotRing`): фоновый поток
  снимает экран, `screen.see` читает последний снимок через `await_fresh`,
  а не снимает второй раз. Семь вызовов подряд — один захват, повторные за
  ~1 мс. Частота не 3 Гц, а 0,2–0,4 Гц: её задаёт OCR; 3 Гц достижимы только на
  неподвижном экране, где кадр берётся из кэша по точному хешу. Кольцо живёт,
  пока его читают, и выходит через `idle` (6 с) — постоянного фонового захвата
  экрана нет.
- Цель снимка: `SnapshotLimits.target` (`CaptureTarget`) доходит до
  `platform.screen().capture`. `screen.see` принимает `window` (часть
  заголовка или `active`) и `region` (`x,y,width,height`); по умолчанию —
  весь экран. Кольцо для окна и области не используется: оно снимает только
  основной монитор. Неоднозначный заголовок, ненайденное и скрытое окно,
  ключ без значения — ошибка, а не молчаливый полноэкранный снимок.
  Выигрыш от площади ограничен: четверть кадра — 2161 мс против 3177 мс
  (`snapshot_probe --region`), развёрнутое окно — 2905 мс.
- Платформа одна на процесс (`tools::shared_platform`). Каждый `Platform` несёт
  свои воркеры: пока инструменты собирали его на каждый вызов, кольцо и
  `screen.see` держали по OCR-воркеру (два процесса Python с моделями ONNX) и
  распознавали один экран дважды — вдвое медленнее, чем один раз.
- Tesseract остаётся резервом: резидентный воркер через `libtesseract`,
  `rus+eng`, TSV, тайм-аут 30 с; путь через CLI с временным BMP — последний
  откат. Принудительно выбрать его для сравнения: `IXI_OCR_ENGINE=tesseract`.
- UIA — Python-воркер `services/desktop/uia_worker.py`; глубина 1–32, узлов
  1–20 000; поля `IsPassword` не отдают имя и значение.
- WinRT-OCR остаётся диагностическим экспериментом, не рабочим движком.
- `web.read` (`ixi_autonomy::web_tools`) — чтение страницы через браузерный
  воркер: возвращает «Источник: <итоговый адрес>», заголовок и текст,
  обрезанный по `max_chars` (по умолчанию 4000, предел 12 000) с пометкой об
  обрезке. Схема — только http/https: локальные файлы читает `doc.read`.
  `external_output: true` — текст страницы недоверенный. Браузер один на
  процесс (`shared_browser`): второй экземпляр поднял бы вторую копию
  Chromium. Живая проверка — `cae_criteria::web_read_tool_returns_the_page_with_its_source`
  (локальный HTTP-сервер, без внешней сети).
- `web.search` (`ixi_autonomy::web_tools`) — поиск через тот же воркер.
  Движок — Яндекс (выбор владельца, 2026-11-03); раньше это был Bing,
  выбранный проверкой 2026-10-29, когда headless-браузеру капчу показывали
  Яндекс, Google и DuckDuckGo (включая lite), а Mojeek отдавал 403. С тех
  пор воркер запускается с настоящим User-Agent того же браузера, и Яндекс
  отдаёт выдачу; капча, если появится, честно возвращается ошибкой по
  маркерам, а не обходится. Ловушки Яндекса закрыты: переходник
  `yabs.yandex.ru/count/…` (у рекламных карточек) раскрывается в настоящий
  адрес по строке пути «домен›путь», клиентский редирект страницы, который
  уничтожает контекст выполнения, снимается ожиданием карточек выдачи и
  повтором разбора, а пустая разметка различает «ничего не найдено» и
  «поисковик требует проверку»: подмена второго первым превратила бы
  недоступность в ложное «не нашла».
  Живая проверка — `cae_criteria::web_search_returns_readable_hits`.
  Живые веб-тесты идут по очереди (`BROWSER_LOCK`): общая страница одна,
  поиск уводит её из-под параллельного чтения.
- **Резервный движок и честный отказ (2026-11-03).** Живой прогон показал,
  что Яндекс отвечает Playwright `429`/капчей: карточек нет, а старый разбор
  отдавал это за «ничего не найдено» — ложное «не нашла» вместо «поисковик
  не пустил». Теперь блокировка распознаётся по признакам (`429`, `captcha`,
  «Очень похоже, что запросы») и честно возвращается ошибкой; при блокировке
  или пустой разметке запрос уходит в `html.duckduckgo.com` (`read_duckduckgo`),
  который отдаёт выдачу без капчи. Результаты двух движков сливаются
  (`merge_hits`): совпадение домена в обеих выдачах поднимает его выше, поэтому
  официальный `bongacams.com` обгоняет клон `bongacamsc.com`, который иначе
  стоит первым. Для кириллических названий брендов тот же запрос повторяется
  в латинской транслитерации (`transliterate_ru`) — без неё DDG ищет по
  кириллице и не находит официальный домен. Дедупликация (`dedupe_hits`) идёт
  по нормализованному адресу; порядок внутри одного движка сохраняется.
  Та же логика в расширении Chrome (`service_worker.js`): `waitForResults`
  принимает селектор выдачи, поэтому ожидание карточек Яндекса не срабатывает
  на разметке DDG. Версия расширения — `1.0.4`; после обновления файлов его
  нужно перезагрузить в `chrome://extensions`.
- `internet` (`ixi_autonomy::browser_tools::InternetTool`) — единый инструмент
  для текущих вкладок: `search`, `open`, `new_tab`, `read`, `click`, `fill`,
  `press`, `links`, `tabs`, `switch`, `state`, `back`, `forward`, `reload`,
  `download`.
  При `IXI_BROWSER_EXTENSION=1` Chrome extension выполняет команды на выбранных
  вкладках профиля пользователя через loopback `127.0.0.1:43444`; мост принимает
  только `chrome-extension://` Origin и локальный токен. Файлы расширения лежат
  в `resources\browser-extension` (в dev — `services\browser\extension`); при
  ручной установке Chrome: `chrome://extensions` → Developer mode → Load unpacked.
  Расширение запрашивает доступ к tabs/страницам и loopback API. Для подключения
  обычного Playwright-профиля остаётся режим по умолчанию; в
  `IXI_BROWSER_ATTACH_ONLY=1` он не запускает отдельный профиль при недоступном
  CDP. Для явной просьбы
  «найди и открой» runtime проверяет выдачу, берёт реальный URL и открывает его;
  общие слова без темы приводят к уточняющему вопросу. Старый fallback `url.open`
  + OCR/UIA больше не используется для поиска и открытия результатов.
- **Продолжение просьбы (2026-11-03).** Короткая реплика после неудачи —
  «сайт отрой», «открой», «выше писал», «я же просил» — не новая задача, а
  ссылка на прошлую. `follow_up_request` берёт из недавнего диалога последнюю
  реплику с предметом (действие или браузерная просьба плюс `browser_query`) и
  отдаёт модели уже восстановленную просьбу; маршрутизация тоже идёт по ней.
  Мета-ссылки («выше писал») пропускаются при поиске предмета, иначе цепочка
  ссылалась бы сама на себя. Опечатка «отрой» входит в глаголы и в словарь
  очистки — иначе «сайт отрой» не распознавался как действие без предмета.
  Если модель всё же напечатала вызов инструмента текстом, он исполняется при
  пустых `tool_results` независимо от `wanted_action`: раньше ответ вида
  «Модель вернула имя инструмента вместо ответа» оставлял просьбу невыполненной.
  Покрыто тестами `agent` (продолжение, мета-ссылка, опечатка, печать вызова).

- **Скачивание файла (2026-11-15).** `internet(action=download, url=...)` берёт
  файл по прямому http(s)-адресу через `ureq` (`ixi_autonomy::download`, не
  Playwright): браузер умеет нажать кнопку, но не говорит, куда лёг файл и
  целый ли он. Имя — из `Content-Disposition` (`filename` и `filename*`) или
  последнего сегмента адреса, санируется (никаких каталогов, `..`,
  зарезервированных имён Windows), повтор отдаёт `имя (1).ext`. Куда — только
  `%USERPROFILE%\Downloads` или `IXI_DOWNLOADS_DIR`; недописанный файл лежит с
  суффиксом `.part` и удаляется при обрыве, отмене и превышении предела
  (`MAX_BYTES` = 2 ГиБ, проверка и по `Content-Length`, и по факту записи).
  Результат — путь, байты, тип: это и есть проверка, что файл есть.
  Запрос идёт через прокси системы (`ixi_platform::system_proxy`): клиент VPN в
  режиме «системный прокси» прописывает `127.0.0.1:10809` в
  `HKCU\…\Internet Settings`, и без этого файл с заблокированного сайта молча
  шёл бы мимо VPN. Локальные адреса (`127.0.0.1`, `localhost`, `::1`) — исключение.

- **Расписания из цикла модели (2026-11-15).** У модели появились
  `schedule.list`, `schedule.create` и `schedule.enable` (разрешения
  `schedule.read` / `schedule.write`, `ixi_autonomy::schedule_tools`). Они
  работают с той же базой и тем же `schedule_store`, что окно «Расписания», —
  второго планировщика нет. `schedule.create` собирает спецификацию
  (`at` + `inMinutes`, `every` + `everyMinutes`, `daily`/`weekly` + `time`,
  `days` на русском или английском, `utcOffsetMin` из
  `ixi_platform::local_utc_offset_min`, `file_changed` + `path`, `startup`),
  проверяет её `parse_spec` и сохраняет **выключенный** черновик: действие —
  только `notify`, `tool`/`macro` не выдаются. Включение — отдельный
  `schedule.enable` с `RiskLevel::High`, то есть через подтверждение человека.
  На Linux без часового пояса `daily`/`weekly` честно отказывают, а не считают
  UTC местным временем.

- **Задачи = настоящие просьбы (2026-11-15).** `TaskManager::submit` вызывался
  только в тестах, поэтому панель «Задачи» всегда была пуста. Теперь
  `send_command` заводит задачу (`record_started`, состояние `Running`) и
  закрывает её итогом (`record_finished`: `Completed` или `Failed`, включая
  прерванный запрос). Внешние задачи лежат отдельно от планировщика
  (`next_by_priority` их не видит), снимок ограничен 50 последними. Запись —
  отображение: её сбой не мешает выполнить просьбу.

- **VPN-клиент владельца (2026-11-15).** `vpn.control`
  (`ixi_autonomy::vpn`, разрешение `vpn.control`) управляет чужим клиентом, а
  не поднимает свой туннель: свой означал бы серверы, ключи, маршруты и DNS в
  ядре. Порядок выбора: **Happ** (он установлен и используется на этой машине),
  иначе **Cloudflare WARP**.

  Happ (`C:\Program Files\FlyFrogLLC\Happ\Happ.exe`, Qt + ядро `xray`) не имеет
  консольных команд: `happd.exe` работает только службой, IPC — именованный
  канал `\\.\pipe\happd-1` с недокументированным протоколом (не используем).
  Состояние определяется по признакам, от сильного к слабому, и в ответе всегда
  сказано, каким именно: подпись на кнопке («ПОДКЛЮЧЕН 00:28:20»; у выключенного
  клиента подписи нет вообще, так что «отключен» по ней не прочитать), живой
  системный прокси Happ и процесс `xray.exe` из каталога Happ (в режиме TUN
  прокси нет, и ядро — единственный признак). Надпись читается OCR-ом с окна:
  слова сравниваются целиком, иначе «отключен» читается как «подключен»;
  подпись появляется с анимацией, поэтому кадров до трёх. Включение — нажатие
  круглой кнопки: у неё нет доступного имени (UIA видит только выпадающий
  список режима и «Тест пинга»), поэтому клик идёт по доле окна (центр круга —
  0.772×0.306 при окне 1037×687) с проверкой размера 850–1400×550–900: при другой
  раскладке честнее отказать, чем нажимать вслепую. Свёрнутое окно сначала
  возвращается в обычный размер (`SW_RESTORE`, не разворот на весь экран — иначе
  доли окна означали бы другое место), фокус забирается через
  `AttachThreadInput`: Windows не даёт фоновому процессу увести его у переднего
  окна, и `SetForegroundWindow` без этого возвращает успех, оставляя окно позади.
  После нажатия состояние должно совпасть дважды подряд с шагом 1,5 с: клиент
  успевает показать «ПОДКЛЮЧЕН» раньше, чем поднимет ядро. Не совпало за 20 с —
  «кнопка нажата, но клиент не переключился».

  WARP — `warp-cli --accept-tos status|connect|disconnect`, путь ищется в
  `%ProgramFiles%\Cloudflare\Cloudflare WARP` и в `PATH`. Вывод команды
  возвращается как есть, `connect` не обещает «подключено»: клиент подключается
  асинхронно, поэтому состояние подтверждает следующий `status`.

  Проверка выхода — `https://www.cloudflare.com/cdn-cgi/trace` (`ip`, `warp`,
  `colo`), напрямую и через системный прокси: разные внешние адреса и означают
  «трафик правда идёт через VPN». В режиме Happ «Прокси» клиент прописывает
  `127.0.0.1:10809` в настройки Windows (`ixi_platform::system_proxy`), и тем же
  адресом пользуются скачивание и поиск IXI. Выключенный Happ запись оставляет,
  а порт перестаёт отвечать — поэтому скачивание честно сообщает «сеть недоступна
  через прокси …: проверь, что VPN-клиент подключён», а не идёт молча напрямую.
  Нет ответа сервиса или нет прокси — «проверить не удалось». Регистрация, вход
  в аккаунт, CAPTCHA и MFA остаются человеку. Живые прогоны на этой машине
  (2026-11-15): `status` при включённом Happ — прямой выход `95.152.63.111`,
  через прокси `89.124.11.17` (`colo=VNO`); `disconnect` → нажатие в −753,705,
  подписи нет, `xray` остановлен, прокси не отвечает; `connect` → подпись
  «ПОДКЛЮЧЕН», `xray` поднят, порты 10808/10809 слушают, адреса снова разные.
  WARP установлен, но не зарегистрирован (`Status update: Unable / Reason:
  Registration Missing`, `warp=off`).

## 7. Память и обучение

### 7.1. Хранилище

- SQLCipher (`bundled-sqlcipher-vendored-openssl`), WAL, `synchronous=NORMAL`,
  `busy_timeout` 5 с; ключ — 32 случайных байта, обёрнутых DPAPI
  (`secure/db.key`). `MemoryDb::open` остаётся открытым для тестов,
  `open_with_key` — явный ключ, `open_secure` — продуктовый путь.
- Миграции версионируются; текущая схема — v44.
- Незавершённая миграция не ломает базу: пустая таблица `schema_migrations`
  читается как версия 0 (`COALESCE(MAX(version), 0)` — без этого `NULL`
  превращался бы в ошибку типа и база не открывалась бы вовсе), миграции
  применяются заново, перед этим снимается зашифрованная копия.
- `PRAGMA integrity_check` при открытии.
- Открытая база мигрирует один раз: `sqlcipher_export` во временный файл,
  проверка целостности, затем `rename`; копия перед миграцией сразу шифруется.
- Бэкапы — `ATTACH ... KEY` + `sqlcipher_export` (а не `VACUUM INTO`: на
  шифрованной базе он пишет открытый файл), `MAX_BACKUPS=5`.

Таблицы: `settings`, `memory_entries`, `memory_entry_history`, `notes`,
`task_history`, `tool_results`, `statistics`, `corrections`, `adaptive_rules`,
`rule_evaluations`, `disabled_domains`, `learning_skills`,
`learning_experiments`, `learning_skill_history`, `learning_sources`,
`learning_chunks`, `memory_fts`, `journal`.

### 7.1.1. Журнал (фаза 4)

- Единая цепочка запроса: `journal` — append-only таблица, одна строка —
  одно событие. `correlation_id` связывает события одного запроса, `seq`
  (`AUTOINCREMENT`) задаёт порядок: время двух событий в одну миллисекунду
  одинаковое, порядок задаёт база, а не вызывающий.
- Шаги цепочки (`ixi_core::journal::JournalKind`): `request` → `plan` →
  `decision` → `action` → `verify` → `experience` → `skill`. Поля: `actor`
  (кто), `subject` (о чём), `status` (`ok`/`denied`/`failed`/`skipped`),
  `provenance` (`trusted`/`untrusted`/`user_confirmed` — строкой, без
  зависимости от `ixi-security`), `payload` (JSON-детали).
- **Append-only держится на триггерах**, а не на договорённости: `UPDATE` и
  `DELETE` по журналу отклоняются даже из SQL. Иначе «что произошло» стало бы
  тем, что кому-то удобнее, и разбор инцидента опирался бы на переписанную
  историю. `prune` и импорт снимка памяти журнал не трогают; остановить
  запись можно, отключив домен `journal` в управлении памятью (запись в
  отключённый домен отклоняется — переключатель не существует для вида).
- Чтение — проекция, а не сырые строки: `journal_chain(correlation_id)` →
  `JournalChain` (`of_kind`, `status_of`, `verified`, `was_denied`). Это
  разделение записи и чтения (CQRS): без него журнал превращается в таблицу,
  которую все обязаны понимать.
- До журнала «что произошло» было разбросано: `task_history` — итог задачи,
  `tool_results` — вызовы, `learning_experience` — наблюдения; плана,
  решения и проверки не было вовсе. Эти таблицы остаются на месте; журнал —
  источник истины о ходе запроса, а не замена их данных.

### 7.1.2. Цепочка сквозная: кто пишет шаги

- **Словарь и порт живут в слое 0** (`ixi_core::journal`): `JournalKind`,
  `JournalNote`, порт `JournalSink` и `Chain` (цепочка = идентификатор
  запроса + приёмник). Реализация — в `ixi-memory` (`MemoryDb` реализует
  `JournalSink`). Так `ixi-ai` и `ixi-runtime` пишут в журнал, не зная, что
  под ним база, и не зависят от `ixi-memory` (иначе был бы цикл слоёв).
- **Цепочка одна на просьбу.** Её заводит `Runtime` (`new_chain`) при входе:
  откат с облака на локальную модель цепочку не меняет — иначе одна просьба
  выглядела бы в журнале как две. Идентификатор возвращается в `Answer`
  (`chain_id`), поэтому по нему находится история конкретного запроса.
- **Шаги пишут там, где шаг происходит:**
  | Шаг | Кто пишет |
  | --- | --- |
  | `request` | `Runtime::new_chain` — вход запроса |
  | `plan` | цикл инструментов: модель предложила вызовы |
  | `decision` | мост инструментов: что решила политика (или человек) |
  | `action` | мост инструментов: инструмент вызван |
  | `verify` | мост инструментов: чем закончилось |
  | `experience` | оболочка: из действий выросли паттерны опыта |
  | `skill` | оболочка: навык переведён (`test`/`approve`/`disable`) или откачен |
  | `feedback` | оболочка: человек оценил ответ (`up`/`down`) — в той же цепочке |
- **Отзыв — шаг той же цепочки, а не отдельная запись.** Оценка ответа
  дописывается в цепочку просьбы (`feedback`) и одновременно ложится строкой
  в таблицу `feedback`: по таблице считают, по цепочке понимают «за что».
  Одна без другой бесполезна — счётчик без истории не отвечает на «что было
  не так», история без счётчика не отвечает на «сколько раз».
- **У команды пользователя своя цепочка.** Перевод навыка — не продолжение
  диалога: `correlation_id` из запроса туда не доходит, поэтому цепочка
  заводится на месте (`request` + `skill`). Приписать её к чужой цепочке
  значило бы соврать о причине, а не записать — потерять след: в
  `learning_skills` видно только текущее состояние, предыдущее стирается.
  Промежуточных шагов у неё нет: план и решение — про агента, а навык человек
  переводит кнопкой. Публикуемость пишется отдельно от статуса, потому что
  `tested` у неполного навыка не означает «можно одобрить».
- **Каждый вызов инструмента оставляет все три шага** — решение, действие и
  проверку, — даже когда действие не состоялось. Отсутствие шага читался бы
  как «этого не было», а не как «не дошли»; поэтому отказ в цепочке виден
  явно (`decision` со статусом `denied`).
- **Без приёмника цепочка ничего не пишет и не мешает** (`Chain::detached`):
  журнал — свидетельство, а не условие работы. Ошибка записи не роняет
  ответ пользователю.
- **Чтение — проекцией.** `journal_chain(id)` собирает цепочку с итогом
  (`verified`, `was_denied`), `journal_recent_chains(limit)` — последние
  цепочки (идентификаторы по `MAX(seq)`, потом сами цепочки: один запрос с
  оконной функцией вернул бы строки, а не цепочки, и собирать их всё равно
  пришлось бы на границе выборки). Команды `journal_recent` и
  `journal_chain`; неизвестный идентификатор — ошибка, а не пустая цепочка.
  Панель «Цепочки запросов» на странице «Журнал»: итог, разбор, детали шага.

### 7.2. Поиск

- FTS5-таблица `memory_fts` с триггерами, ранжирование `bm25`.
- Hashing bag-of-words: 256 измерений, L2-нормализация, косинус.
- `semantic_search` — только на hashing-векторах; нейромодель не подключена.
- Бенчмарк: FTS5 0,124 мс против LIKE 1,118 мс (≈ 9,0x), id совпадают.

### 7.3. Память

- Краткосрочная: 24 реплики / 4096 символов; `relevant(query, budget)`.
- Долговременная: категории, история, отключение без удаления.
- Исправления: 7 шагов, активация только без конфликтов, версии не удаляются.
- Статистика: лапласово сглаживание `(успехи+1)/(наблюдения+2)`.
- Обслуживание: `RetentionReport`, `prune_older_than`, экспорт/импорт
  `ixi.memory.snapshot.v1` (Merge/Replace).

### 7.4. Граница `ixi-memory` / `ixi-learning`

- **Что где.** В `ixi-memory` остался SQL: миграции, домены, FTS5, реестр
  источников, таблицы навыков и опыта. В `ixi-learning` — домен: что такое
  навык, когда он пригоден к публикации, когда эксперимент засчитан, как
  режется текст, метрики на контрольных примерах, граф навыков и XP.
- **Почему граница именно здесь.** Она проходит по SQL. Всё, что требует
  запроса к базе, — в памяти; всё, что решается без базы, — в обучении.
  Иначе правило «навык публикуется только после тестов» проверялось бы лишь
  вместе с файлом базы, а смена хранилища тянула бы за собой логику.
- **Направление зависимости — от хранилища к домену.** `ixi-memory` зависит
  от `ixi-learning`, а не наоборот: память хранит навыки, но не решает, что
  такое навык. Поэтому в `invariants.rs` обучение объявлено слоем 0, ниже
  памяти (слой 1).
- **Граница проверяется, а не обещается.** Инвариант
  `sqlite_lives_only_in_allowed_crates` не даст `ixi-learning` обзавестись
  `rusqlite`, а проверка слоёв — зависеть от хранилища. Портов «на будущее»
  нет: объявленный порт без потребителя — место, где граница выглядит
  проведённой, но не проверена. Порты появятся вместе с первой функцией,
  которой понадобится чужая таблица.
- **Проверки домена переехали вместе с правилами.** Тесты «навык публикуется
  только после тестов», «эксперимент требует подтверждённого выигрыша»,
  «гипотеза не идёт в обучение», «нарезка не рвёт UTF-8» теперь в
  `ixi-learning` и не открывают базу вовсе.

### 7.5. Learning Core

- `Trust`: Fact / Hypothesis / Inference.
- `QualityRecord` — качество источника и записи.
- `Experiment` принимается только при выигрыше ≥ `min_gain`.
- `Skill`: `test` → `Tested` → `approve`; `disable`, откат версии.
- `learning_evaluate_rule` проверяет правило на реальных исправлениях и
  откатывает версию при ухудшении.
- Публикация навыка только из `Tested`; «обучено» без измерений не заявляется.
- Реестр источников (этап 19, задел): `LearningSource` — URI, тип, лицензия,
  доверие, контрольная сумма, статус `registered`/`indexing`/`indexed`/`error`.
  Таблица `learning_sources` (схема v5, `uri` уникален); команды
  `learning_sources`, `learning_source_add`, `learning_source_remove`,
  `learning_source_set_status`.
- Ручная индексация (схема v6, `learning_chunks`): `index_source` читает
  локальный UTF-8 файл (≤ 8 МиБ), режет на фрагменты ≤ 1200 символов по
  строкам/абзацам и атомарно заменяет старый индекс; команда
  `learning_index_source`. Бинарные, не-UTF-8, слишком большие файлы и
  не-`local_file` типы отклоняются. `registered` очищает индекс, `indexed` без
  фрагментов отклоняется. Сеть, планировщик простоя, датасеты и обучение ещё
  не подключены — раздел остаётся «частично».
- Поиск по индексу (схема v7): `search_chunks(query, limit)` — подстрочный
  регистронезависимый поиск по фрагментам `learning_chunks` (пустой запрос и
  лимит > 50 отсекаются); команда `learning_search`; метод `bridge.learningSearch`
  и поле поиска в панели «Источники данных» (`LearningPage`).
- Подтягивание обучения в диалог: `agent::augment_with_learning` (RAG) —
  в `run_request` открывает локальную память, ищет релевантные фрагменты по
  тексту просьбы (`search_chunks`, лимит 5) и дописывает их к первому системному
  сообщению; опционально (при ошибке/пустом результате запрос не меняется).
- Обучение на опыте (схема v8, `learning_experience`): `record_experience` —
  upsert с инкрементом счётчика при повторении паттерна `(kind, key)`;
  `experience_summary` (топ по частоте) и `experience_stats` (итого, разбивка
  по классам); команда `learning_experience`; панель «Опыт» в «Обучении».
- Планировщик простоя: `learn_from_task_history` — переносит повторяющиеся
  задачи (`task_history`, встречаются ≥ 2 раз) в опыт (kind `task`); команда
  `learning_idle_maintenance`; кнопка «Анализировать историю» в «Опыте».
- **Вывод навыка из повторённой последовательности.** Тот же проход
  обслуживания вызывает `derive_skills`: берёт паттерны `task_sequence` из
  опыта и делает из них черновики через `Skill::from_sequence`
  (`MIN_SEQUENCE_REPEATS = 3`). Шаги — имена инструментов по порядку,
  разрешения — `tool:<имя>`, проверка — «последний шаг вернул успех».
  Навык выходит `draft`: наблюдение говорит, что делали, но не говорит, что
  это правильно; публикует человек (`Тест` → `Одобрить`).
  Шаг, не похожий на имя инструмента (`ui.click по (12, 34)`), отменяет весь
  навык, а не выпадает из него: усечённая последовательность — уже другая
  последовательность.
- **Существующие навыки не переписываются.** `save_skill` пишет поверх, и
  повторный вывод молча вернул бы одобренный навык в `draft` — то есть отменил
  бы решение человека. Поэтому `derive_skills` сначала собирает план, потом
  пишет, и пропускает всё, что уже есть.
- **Одно правило имени инструмента.** `knowledge::action_tools` — имя до
  первого пробела, повтор подряд схлопнут, порядок сохранён. Им пользуются
  граф знаний, опыт (`task_sequence`) и вывод навыка. Пока правил было два,
  опыт брал строку до двоеточия, и `ui.click по (12, 34)` попадал в ключ
  вместе с координатами: каждый клик давал свой паттерн, и повторяемость не
  набиралась никогда.
- **`requires` в графе.** `knowledge::requires_of_skill` даёт узел навыка и
  связи «навык требует инструмент» (Tier `exact` — имена из реестра). Связь
  идёт от навыка к инструменту: обратное читалось бы как «инструмент
  существует ради навыка».
- **Отзыв человека (схема v11, таблица `feedback`).** Команды
  `feedback_record` (`chainId`, `verdict` = `up`/`down`, необязательный
  `comment`) и `feedback_recent`. Одна оценка на цепочку: человек может
  передумать, и текущей становится последняя — поэтому первичный ключ по
  `chain_id`, а не счётчик нажатий. Ответ без цепочки оценить нельзя: у
  неудачной просьбы `chainId` пуст (runtime не отдаёт идентификатор вместе с
  ошибкой), и отзыв не к чему было бы привязать.
- **Что значит оценка.** `Verdict::confirms` (`ixi_learning::feedback`) —
  единственное место, где сказано, что «так» подтверждает, а «не так» нет.
  Обратное превратило бы отказ в пример «как надо» и закрепило бы ошибку.
  В обучение пока идёт только счёт: связь «отзыв → правка поведения» требует
  поштучной привязки к цепочке, которой у счётчиков опыта нет.

### 7.6. Методика XP и её версия

`ixi_learning::xp::XpModel` — единственное место, где живут числа, из которых
получаются выводы: пороги мастерства, веса общей оценки, награды и шаг уровня
(`LEVEL_STEP = 200`). Версия методики — `CURRENT_VERSION` (сейчас **2**).

- **Сырьё не переписывается, выводы пересчитываются.** В базе лежат только
  факты: сколько было попыток и сколько успешных (`evolution_skill_nodes`),
  замеры направлений (`evolution_profile_samples`). Уровень мастерства и
  общая оценка из них считаются — поэтому смена формулы не портит историю.
- **Версия записывается в `settings`** (`xp_model_version`). При сборке
  снимка (`evolution_query::snapshot`) она сверяется с текущей:
  - записи нет — ставится текущая;
  - записана старая — выводы пересчитываются, в снимок попадает
    `migrated_from`, версия обновляется;
  - записана **новее** этой сборки — ошибка, а не пересчёт: читать базу новой
    методики старыми формулами значило бы выдать старое за новое.
- **Формулы старых версий остаются в коде.** Без них нельзя показать, что
  изменилось: `migrate_from` считает и «было», и «стало»
  (`MigrationReport`: общая оценка до/после, список навыков, сменивших
  уровень).
- **Что изменила версия 2:**
  1. общая оценка взвешена по объёму доказательств (испытания × уверенность
     замера) — раньше простое среднее ставило замер по одному испытанию
     наравне с замером по пятидесяти, а поле `uncertainty` писалось в базу и
     не читалось никем;
  2. «пробовали и ни разу не вышло» — это `Mastery::Attempted`, а не `Novice`
     («единичные успехи» без единого успеха);
  3. «последний замер» выбирается по времени, а не по позиции в списке или по
     числу испытаний. Прежняя реализация в хранилище сортировала замеры по
     `trials` и показывала значение самого «тяжёлого» замера вместо свежего.
- **Счёт очков тоже здесь** (`XpModel::tally`): опыт, очки исследования и
  развития, уровень. Оболочка больше не повторяет числа наград у себя —
  иначе начисление и итог разошлись бы молча.
- **Версия 3 (2026-10-30): подтверждённое улучшение начало приносить очки.**
  Вид награды `ReliabilityConfirmed` был объявлен, но писателя у него не было:
  очки за надёжность начисляться было некому. Теперь их даёт подтверждение
  человека — «исправление помогло» после применённого действия (`error_confirm`).
  Поиск решения и сам факт попытки очков не дают. Формула счёта изменилась,
  поэтому версия поднята, а пересчёт старой базы — отдельный отчёт о миграции.
  Подтверждения считаются **отдельно** от наблюдений опыта: иначе одно
  начисление получило бы и очко за след, и очки за достижение.

### 7.7. Граф знаний

- **Таблицы (схема v10).** `knowledge_entities` (идентификатор, вид, имя,
  алиасы, число упоминаний, первое и последнее появление),
  `knowledge_relations` (откуда, куда, вид, вес, уровень добычи, когда),
  `knowledge_mentions` (сущность, источник, время; уникально по паре
  «сущность + источник»).
- **Идентификатор вместо строки.** `tool:ui.type` — одна сущность, как бы её
  ни записали: регистр и лишние пробелы нормализуются, а точки и
  подчёркивания — нет, потому что `ui.type` и `uitype` разные инструменты.
- **Уровень добычи** (`Tier`): `exact` — имя из реестра, `normalized` — по
  алиасу, `inferred` — догадка. Порядок `exact < normalized < inferred`, и
  при слиянии побеждает лучший: ранг считается числом, потому что по
  алфавиту `inferred` раньше `normalized` и сравнение строк понизило бы
  точное знание до догадки.
- **Упоминание — не связь.** Оно говорит, где сущность встретилась
  (`chain:<id>`), и из одного источника считается один раз: иначе повторное
  чтение той же цепочки делало бы сущность «важнее» без нового знания.
- **Кто производит.** `knowledge::from_actions` — Tier 1: имена инструментов
  из выполненных действий, порядок сохранён (связь «одно шло следом» без
  порядка потеряла бы смысл), повтор подряд связи не даёт. Прозаические
  записи вроде «заголовок окна изменился» узлом не становятся: идентификатор
  инструмента — первое слово вида `слово.слово`. Имя берётся до первого
  пробела (`action_tools`), поэтому `ui.click по (12, 34)` — это `ui.click`,
  а не новый инструмент с координатами в названии.
- **Виды связи: `followed_by` и `requires`.** Первый пишет `from_actions`
  (порядок действий), второй — `requires_of_skill` (навык и инструменты, без
  которых его шаги не выполнить). Новый вид заводится только вместе с
  писателем: объявленный вид без единого писателя — словарь, который выглядит
  полным, но ничего не значит.
- **Ответ на отношения.** `KnowledgeGraph::multi_hop(start, depth)` — обход в
  ширину: ближние раньше дальних, без зацикливания (циклы в графе — норма,
  он растёт из повторов); `path(from, to, depth)` возвращает сам путь, а не
  «да/нет». Хранилище обход не делает: правила обхода живут в домене, SQL
  только отдаёт узлы и связи.
- **Команды.** `knowledge_graph` (узлы и связи), `knowledge_path` (путь,
  глубина по умолчанию 3, в ответе — соседи начала, чтобы отказ был полезен).
  Панель «Граф знаний» в «Обучении» показывает вес и уровень рядом со связью:
  догадка не должна выглядеть как факт.

## 8. Sentinel

| Модуль | Назначение |
|---|---|
| `EventStore` | SQLite, append-only; квота `max_events` + retention `max_age_ms`; `recent`, `by_kind`, `count`, `clear`, `stats` |
| `Correlator` | Окно корреляции, кольцевой буфер, `Finding`/`Severity`; давление → отказ, ≥ 3 отказов задачи |
| `IntegrityMonitor` | Эталоны FNV-1a 64-бит; `Ok`/`Changed`/`Missing`; не криптоподпись |
| `Guard` | Повторяющиеся ошибки приложения, изменения служб/автозагрузки, ошибки драйверов; `missing_info` |
| `ReactionLevel` | 1 Log, 2 Notify, 3 CollectDiagnostics, 4 ProposeFix, 5 ExecuteApproved, 6 AskConfirm; 6 не автоматически |
| `normalize` | Канонический `NormalizedObservation`; неизвестный тип — ошибка |

Интеграция в desktop: `runtime/sentinel/sentinel.db`, `integrity.json`,
манифест для `ui-state.txt` и `config/ixi.toml`, событие
`configuration_changed` при нарушениях, `tts_failed` → `module_failed`.

Defender: `sentinel_defender` вызывает PowerShell `Get-MpComputerStatus` в
`spawn_blocking`; при недоступности возвращает честную причину.

## 9. Ресурсы и метрики

- `SystemSnapshot`: sysinfo + `nvidia-smi` (`detect_gpu`, `parse_nvidia_smi`);
  нет утилиты/ответа — `gpu = None`.
- `ComponentBudget`: RAM/VRAM, доля CPU, cold-start, response-time;
  `Measured`/`Approximate`.
- Профили: Eco / Balanced / Performance / Adaptive; лимит тяжёлых 1/2/4/2,
  фоновых 0/1/2/2.
- `ResourceManager`: оценка → минимумы → выбор лёгкой модели → выгрузка →
  запуск → измерение → статистика.
- `pressure::is_pressure` — порог 15 % доступной RAM; `pressure::mitigation` —
  состав мер деградации по снимку. Свободные функции, а не методы
  `PressureController`: состояния у регулятора нет, а пустой тип с `new()`,
  которого никто не создаёт, делал вид объекта.
- `WorkerSupervisor` (`ixi-resources/src/supervisor.rs`, Фаза 6): пауза перед
  повторным запуском воркера — `base * 2^(attempt-1)`, клампится на `max_delay`
  (1 → 60 с), после `ATTEMPTS_BEFORE_CAP` пауза перестаёт расти. Жёсткого
  предела попыток нет: сбой драйвера не должен отключать модель до перезапуска
  приложения. Успех стирает историю, а не уменьшает её. Время передаётся
  параметром (`Instant now`), поэтому проверки не спят. Считается по именам
  воркеров: падение модели не блокирует распознавание.
  Потребитель — `Runtime::resident_model_for`: пауза спрашивается перед каждым
  запуском, имя — по цели (`worker_name`), чтобы откат на лёгкую модель не
  упирался в паузу тяжёлой. Сдвиг считается через `checked_shl`/`checked_mul`:
  молчаливое переполнение превратило бы политику в свою противоположность.
- Admission control в `synthesize_speech`: лиза `Voice` (`ixi-voice`) с
  приоритетом, а не «бюджет TTS + свободная VRAM (общая − занятая)» и не
  `mark_running`/`mark_stopped`: удержание памяти — через лизу арбитра,
  второй контроллер допуска снят (см. §9).
- `MetricsLedger`: до 512 точек, категории startup/idle/voice/model/multi-task.
- `VramArbiter` (`ixi-resources/src/arbiter.rs`, Фаза 2): RAII-лизы поверх
  собственных держателей VRAM, отдельно от `external_used` (чужие процессы).
  Приоритеты `Background < Voice < Interactive`; вытесняется только строго
  низший приоритет, порядок — низший приоритет, затем самый старый. Отказ не
  вытесняет никого; чужие процессы не убиваются, их имена возвращаются в
  `Lease::evicted()`.
- **Приоритет — это текущая нужда, а не класс компонента.** `Lease::set_priority`
  опускает держателя до `Background`, когда он перестаёт обслуживать запрос;
  `LlamaServer::mark_serving` / `mark_idle` делают это вокруг каждого ответа.
  Без этого резидентная 9B навсегда оставалась «интерактивной» и синтез речи
  не мог получить память обратно: инверсия `Voice` ↛ `Interactive` была
  следствием того, что простой выдавал себя за спрос, а не ошибки в порядке
  перечисления.
- **Вытеснение останавливает процесс.** `LeaseRequest::on_evict` регистрирует
  хук; `acquire` снимает записи, ставит новую лизу **под той же блокировкой**
  (иначе между «освободили» и «заняли» память успел бы забрать другой запрос)
  и только потом вызывает хуки — вне блокировки, потому что убийство процесса
  занимает сотни миллисекунд. `LlamaServer` регистрирует убийство по pid:
  лизу берут до `spawn`, поэтому pid передаётся через общую ячейку, а окно
  «лиза есть, процесса ещё нет» закрывается проверкой `is_evicted()`
  сразу после запуска.
- `arbiter::shared()` — журнал VRAM, общий на процесс. Ёмкость и занятое
  чужими процессами берутся из снимка системы при первом обращении (IXI к
  этому моменту ничего не загрузила, поэтому `used_vram` целиком чужой).
  Возвращается `&'static`: лиза занимает арбитра, значит он обязан жить дольше
  любого держателя.
- `LlamaServer` держит **лизу**, а не только проверку: `start` считает объём
  по `plan_offload` (`vram_for`), берёт `Interactive`-лизу и `mark_loaded()`
  после ответа `/health`; `stop()` освобождает её после смерти процесса.
  `vram_state()` отдаёт `Cold/Warming/Loaded`, `is_evicted()` — признак того,
  что журнал отдал эту память другому (процесс жив, памяти у него уже нет):
  `Runtime::resident_model_for` такую модель останавливает и поднимает заново.
- Дублирование убрано: `budget_for` больше не объявляет VRAM (`vram_bytes = 0`),
  поэтому `decide_launch` проверяет только RAM, профиль и диск, а VRAM целиком
  у арбитра. До этого «свободно» считалось дважды и по-разному — диспетчер не
  знал про резерв под синтез речи, а `plan_offload` знал.
- **Бюджет VRAM считает арбитр, а не драйвер.** `plan_offload` больше не
  вычитает резерв под синтез речи из «свободно по драйверу»: когда модель
  синтеза резидентна, драйвер её уже видит, и резерв вычитался второй раз —
  на эталонной машине 9B получала ≈0,8 ГиБ вместо ≈5,6 ГиБ и уходила на CPU.
  Теперь бюджет даёт `local::vram_budget`: `arbiter.available_for(снимок
  драйвера)` — ёмкость минус всё занятое минус лизы на стадии прогрева
  (резидентные в снимке уже есть), и сверху резерв под синтез — но только если
  лизы синтеза ещё нет. Вклад синтеза учитывается ровно один раз в любом
  состоянии, поэтому цифра не зависит от того, загрузился голос или нет.
  `plan_offload` на этом остаётся чистой функцией: получает готовый бюджет и
  раскладывает модель по слоям. Тот же дефект был и в `routing::Router::plan`
  (свой арбитр + снимок драйвера + лиза «tts») — исправлен тем же правилом:
  своя резидентная память вычитается из снимка драйвера, чтобы не считаться
  дважды.

### 9.1. KV-кэш: тип квантования и оценка VRAM (Фаза 2)

`ixi-ai/src/kv_cache.rs` — политика типа KV-кэша и арифметика памяти.

- Типы: `f16` (64 Б на 32 элемента), `q8_0` (34 Б), `q4_0` (18 Б). Размеры
  блоков — из `ggml-common.h` (`block_q8_0` = `ggml_half` + `QK8_0`,
  `block_q4_0` = `ggml_half` + `QK4_0 / 2`, `QK8_0 = QK4_0 = 32`).
- Геометрия читается из GGUF: `{arch}.attention.head_count_kv`,
  `{arch}.attention.head_count`, `{arch}.embedding_length`,
  `{arch}.attention.key_length` (иначе `embedding_length / head_count`).
  Нет данных — `kv_geometry = None`, оценка равна нулю, а не «среднему».
- Оценка: `2 × слоёв × row_bytes(kv_heads × head_dim) × контекст`. Сверена с
  внешним замером Qwen3-8B на 32k: 4,50 / 2,39 / 1,27 ГиБ — совпадение до
  второго знака.
- Политика: `IXI_LLM_KV_CACHE` (строгий разбор, неизвестное значение —
  ошибка) → `q8_0` для моделей от 7 млрд → `f16`. `q4_0` только явно.
- Три ограничения llama.cpp, которые политика соблюдает: квантованный V-кэш
  требует `--flash-attn on`; `head_dim` должен делиться на 32 (иначе явная
  просьба — ошибка, а значение по умолчанию откатывается на `f16`); типы K и V
  всегда одинаковы (MLA-модели иных не допускают).
- **Флага `--kv-cache-dtype` в llama.cpp не существует** — проверены ~50
  тегов от b1317 до b9999 и master. Передаются `--cache-type-k` /
  `--cache-type-v`.
- Проверка вживую — `services/voice/bench_kv_cache.py`: сверяет
  `KV buffer size = N MiB` из лога llama-server с аналитической оценкой и
  печатает расхождение в процентах. Без запуска модели оценку показывает
  `cargo run -p ixi-ai --example gguf_probe -- --context 4096 <файл.gguf>`.

### 9.2. Маршрутизация запроса между моделями (Фаза 2)

`ixi-ai/src/routing.rs` — когда короткую реплику обслуживает малая модель,
а когда основная.

- `Tier` — два значения (`Main` / `Fast`): в автономном режиме ровно два
  возможных действия, третьего нет.
- `Shape` — что видит классификатор: текст последней реплики, оценка размера
  запроса в токенах (то же отношение «символов на токен» 2,5, что в
  `ContextBudget`) и признак внешних данных в контексте.
- `classify` — правила, а не обученная модель. На основную модель уходят:
  глаголы действия (закрывает измеренный отказ 4B — пустой браузер вместо
  сайта), признаки анализа и кода, длина больше 60 символов, поправка
  предыдущего ответа, контекст больше 1024 токенов, **любые** внешние данные
  в контексте (малая модель хуже отличает инструкцию от данных). Сработавшие
  причины возвращаются списком, поэтому решение объяснимо.
- `fast_candidates` — малая модель не «любая меньше основной»: не крупнее
  половины основной (7B рядом с 9B не быстрее), с надёжным вызовом
  инструментов (`tool_calls >= Good`), сначала своё семейство (общий словарь).
- `Router::plan` — помещается ли малая модель **рядом** с основной, по
  `VramArbiter`: резерв под TTS — невытесняемая лиза `Voice`, основная модель —
  `Interactive`, малая — `Background` (вытесняется первой). Итог: `Resident`
  (обе в памяти), `Switch` (малая только вместо основной) или `Off` с причиной
  из отказа арбитра.
- `Router::decide` — сначала сложность, потом доступность. Холодная малая
  модель по умолчанию не используется: одна загрузка дороже экономии одного
  хода. `IXI_AI_ROUTING`: `off` / `auto` (по умолчанию) / `warm`.
- Классификация вынесена из `ixi-runtime` (там она была приватной
  функцией с двумя списками слов без тестов) в `ixi-ai`; runtime оставляет
  только отображение в имя профиля ресурсов. Профилей было четыре имени на
  три исхода, а `Balanced` и `Performance` дают одну и ту же модель — третье
  имя убрано, потому что смена подписи без смены модели перезапускала сервер.
- **Резидентность сравнивается по модели, а не по подписи профиля.**
  `ixi-runtime::Resident` хранит поднятую модель и список профилей,
  выбирающих её же. Список считается один раз при подъёме модели — тем же
  снимком ресурсов, по которому выбрана сама модель — сравнением
  `selection.chosen.id` каждого профиля с идентификатором поднятой модели.
  Смена подписи без смены модели (`Balanced` ↔ `Performance`) сервер больше не
  перезапускает. Прежний `current_tier` (строка с именем профиля) удалён;
  вторым сигналом осталась вытесненная лиза (`is_evicted`): вытесненную модель
  переиспользовать нельзя.
- **Честно о границе:** сам `routing::Router` (планировщик с двумя воротами) в
  runtime **не подключён** — он живёт в `ixi-ai`, покрыт тестами и используется
  в `route_probe`. Runtime спрашивает только первое ворота (сложность) и
  работает с одним резидентным слотом. Вторые ворота (малая модель резидентна?)
  в рантайме не спрашиваются, поэтому при чередовании простой и сложной реплики
  модель перезагружается. Подключение требует общего слота на две резидентные
  модели — это отдельная задача, а не один вызов.
- Замер скорости (не качества) — `services/voice/bench_routing.py`: холодный
  старт малой модели, TTFT и точка окупаемости в репликах. Без запуска
  моделей решение показывает
  `cargo run -p ixi-ai --example route_probe` — режим, причина и куда уйдут
  конкретные реплики.

### 9.3. Выбор модели: профиль, точное имя, готовый снимок (Фаза 2)

`ixi-ai/src/selection.rs` — какая модель отвечает.

- `select_available` — выбор по профилю: `Eco`/`Adaptive` дают самую лёгкую
  подходящую модель, `Balanced`/`Performance` — самую крупную. Отказ — не
  тишина: `AiError::NoModel` с причиной по каждой отклонённой модели.
- `select_exact` / `select_exact_available` — выбор по точному идентификатору.
  Профиль для этого не годится: он умеет только «поменьше» и «побольше», а
  голосовому ходу нужна конкретная модель (4B), которая поместится рядом с
  синтезом речи. На 12 ГиБ профиль выбрал бы 9B, и рядом с TTS она не влезает.
- `eligible` — общие правила отказа (инструменты, зрение, контекст, русский
  язык, память) одинаковы для обоих путей; различается только то, какую из
  оставшихся моделей берут.
- `LocalAi` — выбор и запуск разделены: `select_in` / `select_exact_in`
  принимают готовый снимок ресурсов (снимок `nvidia-smi` стоит десятки
  миллисекунд, и решение о модели не должно зависеть от того, снят снимок или
  нет), `start` запускает сервер для уже выбранной модели. Вызывающему нужно
  знать идентификатор модели **до** запуска, чтобы сравнить его с уже
  работающей и не перезапускать сервер зря.
- `LocalAi::model_for` — выбор под произвольный профиль по тому же снимку:
  runtime перебирает все профили (`Profile::ALL`), чтобы узнать, какие из них
  выбирают уже поднятую модель.

### 9.4. Голосовая модель: 4B, а не профиль (Фаза 2)

`Runtime::ask_voice_with` поднимает **заданную** модель, а не профиль:
`ixi_ai::VOICE_MODEL_ID` = Qwen3-4B abliterated (3,0 ГиБ VRAM).

- **Почему не профиль.** Профиль выбирает модель по доступной памяти: самую
  лёгкую или самую крупную. Для голоса модель задана требованием — поместиться
  рядом с синтезом речи, — и профиль выразить это не может. В `ixi-runtime`
  для этого заведён `Target`: `Profile(Profile)` (модель выбирает профиль) и
  `Exact(&'static str)` (модель названа явно).
- **Почему именно 4B.** Синтез речи занимает ≈4,8 ГиБ. 9B (6,2 ГиБ) рядом с ним
  на карте 12 ГиБ не помещается: 9B + TTS = 11,0 ГиБ, а на рабочем столе занято
  ещё 1,6 ГиБ. Частичная выгрузка слоёв на CPU умеет ужать 9B до свободного
  места — но тогда модель считает на процессоре, TTFT вместо 0,96 с уходит в
  секунды, и голосовой ход не укладывается в порог p50 ≤ 6 с. 4B + TTS + чужие
  = 9,4 ГиБ — помещается целиком, и 4B отвечает втрое быстрее 9B (963 мс против
  2868 мс TTFT — замер для Qwen3.5-4B, см. ниже).
- **Почему Qwen3-4B abliterated, а не Qwen3.5-4B.** В каталоге две 4B.
  Qwen3.5-4B объявлена draft-моделью (`ModelRole::Draft`) и в выбор диалога не
  попадает: она предсказывает токены, а не отвечает. Кроме того, у неё включён
  reasoning — в голосе это секунды молчания перед ответом. У Qwen3-4B abliterated
  роль диалоговая, `tool_calls: Excellent`, reasoning выключен.
- **Число «2,9 ГиБ» в прежней редакции плана** относилось к другой модели —
  Qwen3.5-4B (draft). Для голоса взята 3,0 ГиБ; арифметика запаса честно
  пересчитана в `docs/MASTER_PLAN.md` §14.1.
- **Отказоустойчивость.** Если 4B не поднялась (не установлена или не
  помещается) — откат на самый лёгкий профиль: откат на тяжёлую модель рядом с
  синтезом ничего бы не дал. Отсутствующая модель называется в ошибке вместе с
  файлом (`scripts\fetch_model.ps1 -Model qwen3-4b-abliterated`).
- **Цена решения.** Голос и текст делят один резидентный слот: после
  голосового хода поднята 4B, и текстовый запрос (профиль `Performance` → 9B)
  перезапустит сервер, а следующий голосовой вернёт 4B. Каждое переключение
  стоит загрузки модели с диска. Общий слот на две резидентные модели — это
  подключение `ixi_ai::routing::Router`, отдельная задача.
- **Чего замера нет.** TTFT 963 мс измерен для Qwen3.5-4B (`bench_routing.py`,
  `--fast`), а не для выбранной модели: для Qwen3-4B abliterated замеров на
  эталонной машине пока нет. Вывод «4B втрое быстрее 9B» переносится на любую
  4B, конкретная цифра — нет.


### 9.5. Тяжёлая модель: передача на сложный запрос (Фаза 2, расширение)

`ixi_ai::HEAVY_MODEL_ID` = Qwen3.8-27B-UD-Q2_K_XL (9,83 ГиБ, `ModelRole::Handoff`).
Замер на RTX 3060 (см. `docs/MODELS.md`): качество 18/18 задач с точным ответом
против 16/18 у 9B; по токену медленнее втрое, но на решённую задачу быстрее
(прогон комплекта 8:49 против 13:11 у зеркала).

- **Механизм.** Классификатор `ixi_ai::routing::wants_heavy` — узкое правило
  «маркер многошаговой работы И просьба не короткая» — переводит текстовый
  запрос в `Target::Exact(HEAVY_MODEL_ID)`. Резидентная модель гасится, 27B
  поднимается, первый же обычный запрос возвращает профильную: `serves()`
  сравнивает идентификатор модели, и 27B профильным выбором не достигается.
- **Срыв передачи** (модель не установлена или не поместилась) откатывается на
  **настроенный профиль** — основную модель, а не на самую лёгкую: сложный
  вопрос, отвеченный 0.5B, хуже вопроса, отвеченного 9B. Голос при срыве
  остаётся на лёгкой: рядом с синтезом речи помещается только она.
- **Роль `Handoff`.** Профильная выборка её не видит (`eligible` с
  `include_handoff: false`): она крупнейшая в каталоге, и без этого `Performance`
  поднимал бы 27B «повседневно», уронив отклик каждой реплики до 11,5 ток/с.
- **Контекст 8192** — измеренный потолок: 16384 не помещается (запас 400 МиБ,
  первый запуск упал). KV-кеш 64 КиБ/токен (16 full-attention слоёв из 64).
- **tool_calls** — одна проверка (корректный вызов get_weather), рейтинг `Good`.

### 9.6. Состояния VRAM наружу: `system_state.vram` (Фаза 2)

Журнал арбитра был доступен только внутри процесса: `LlamaServer::vram_state()`
знал про `Cold/Warming/Loaded`, но `system_state` показывал «Модель запускается
при первом запросе» даже когда модель уже держала память. Интерфейс не мог
отличить загруженную модель от вытесненной.

- **Что отдаётся.** `VramArbiter::snapshot()` собирает снимок одной блокировкой:
  `capacity`, `external_used`, `reserved`, `available` и `holders` — имя,
  приоритет, размер и состояние каждой лизы. `system_state` переводит байты в
  МиБ и отдаёт как `vram`; `ai.model`, `ai.vramState`, `ai.vramMb` берутся из
  того же снимка.
- **Почему одной блокировкой.** Снимок, собранный двумя вызовами, может
  показать держателя, которого через строку уже вытеснили: сумма лиз не сойдётся
  с `reserved`. Для экрана «Модели» это не косметика — он показал бы модель,
  которой нет.
- **Почему не через runtime.** `Runtime` держит мьютекс модели всё время ответа
  (модель помечена `Interactive`, пока генерирует). Опрос состояния через
  runtime ждал бы конца генерации; журнал отвечает сразу и знает и про модель,
  и про синтез речи.
- **Имя модели не угадывается.** Держатель называется `llm:<id>`
  (`ixi_ai::llm_owner`), и `system_state` разбирает его обратно
  (`ixi_ai::llm_model_id`). Префикс объявлен в одном месте: иначе формат,
  который пишет `llama-server`, разошёлся бы с тем, что читает интерфейс.
- **Единицы.** Журнал считает байтами, снимок отдаёт МиБ. Это то же число,
  что у бюджета TTS (4898 МиБ): «МБ» в десятичном смысле уже приводил к гейту,
  который одобрял загрузку, не помещавшуюся на карту.
- **Интерфейс.** Страница «Модели» показывает состояние лизы и VRAM модели, а
  панель «Память видеокарты» — ёмкость, чужие процессы, лизи IXI, свободное и
  список держателей. Пустой журнал отображается честно: «никто не держит VRAM».

## 10. Безопасность

- `PermissionEngine` — единая точка: `allowed_permissions` → `preflight` →
  `ToolBridge`/OPAV. Модель и содержимое страниц не могут обойти проверку.
- Разрешения: `fs.read`, `fs.write`, `fs.paths`, `proc.list`, `proc.launch`,
  `process.read`, `process.terminate`, `service.read`, `service.control`,
  `sys.info`, `sys.volume`, `sys.network`, `memory.read`, `memory.write`,
  `config.write`; CAE: `screen.capture`, `uia.read`/`ui.inspect`,
  `input.control`, `clipboard.read/write`, `browser.control`,
  `software.install`, `sys.admin`, `dev.execute`.
- Классы действий: безопасные/обратимые — без лишних подтверждений; значимые —
  политика/подтверждение; опасные — явное подтверждение, аудит, минимальные
  права.
- `DangerousUnconfirmed` — план-уровневый гейт для High risk.
- UAC secure desktop не автоматизируется; CAPTCHA/MFA не обходятся; секреты не
  логируются.

### 10.1. Окружение дочерних процессов

`ixi_platform::env` применяет allowlist к `llama-server`, Python-воркерам
(UIA, Vosk, Silero, Qwen3-TTS, web), служебным процессам (Tesseract, Piper,
PowerShell-синтез, проверка Defender) и инструментам, запускаемым IXI
(удалённые операции через `exec`, `winget`, `cargo`/`git`, зарегистрированные
приложения). Ребёнок получает только системные пути, локаль, временные
каталоги, переменные GPU, графическую сессию и `PYTHONPATH`; `IXI_GITHUB_TOKEN`,
ключи провайдеров и прочие секреты в него не попадают. Список разрешённых, а не
запрещённых: новая переменная с секретом не утечёт по забывчивости.

Явно заданные при вызове значения (секрет удалённого узла, аргументы) добавляются
поверх и не фильтруются: их пишет программист, а не окружение.

### 10.2. Происхождение инструкции (PDP)

`ixi_security::Provenance` различает три источника действия: `trusted` (просьба
пользователя или правило ядра), `untrusted` (данные извне: снимок экрана,
страница, файл) и `user_confirmed` (человек подтвердил действие лично).

- Происхождение помечается на границе: инструмент с `external_output = true`
  отдаёт результат как недоверенные данные, RAG-фрагменты обучения и текст
  с экрана — тоже.
- `PermissionPolicy::decide` проверяет порядок: разрешения (fail closed) →
  запреты политики → происхождение → подтверждение. Отказ не «размывается»
  более поздним правилом.
- Действие из недоверенного источника: опасное — отказ; значимое — обязательное
  подтверждение человека; безопасное (чтение) — разрешено.
- Подтверждение человека меняет происхождение на `user_confirmed`: действие
  становится осознанным, а не выросшим из чужого текста.
- Права на «запомнить разрешение на сеанс» выдаются только для доверенного
  контекста: согласие на конкретный клик не превращается в молчаливое
  разрешение на все следующие.

### 10.3. Опасные цели ввода

`ixi_autonomy::guard` закрывает цели, где ввод приводит к необратимым
последствиям: поле пароля, окно терминала или PowerShell, окно повышения
привилегий (UAC). Правило — deny-by-default: запрет действует, пока его явно не
отменили настройкой; проверка идёт до действия, модель получает причину и может
уточнить запрос. Совпадения ищутся как отдельные слова, а безобидные контексты
(игры, справка, редактор) снимаются до проверки — ложный запрет мешает работе и
подрывает доверие к защите.

### 10.4. Подтверждение пользователем

`ixi_desktop_core::confirm::Confirmations` — очередь между ядром и
интерфейсом: ядро кладёт запрос, человек отвечает через `permission_pending` /
`permission_answer`, действие выполняется только после ответа. Очередь
ограничена по размеру и по времени ожидания (120 с): не ответил — действие не
выполняется. Интерфейс показывает происхождение действия явно, чтобы человек
подтверждал не чужой текст, а своё намерение.

### 10.5. Подписанные обновления

- Манифест `ixi-update.json` и подпись `ixi-update.json.minisig` —
  вложения релиза. SHA-256 артефакта берётся из манифеста, а не из
  `digest`/ответа GitHub.
- Подпись проверяется minisign (Ed25519, режимы `Ed` и `ED`) ключом, вшитым
  в release-сборку через `scripts/build.ps1`: `IXI_UPDATE_PUBLIC_KEY` — содержимое `secure/ixi-update.pub`
  (`untrusted comment:` и строка base64). В рантайме ключ не читается, иначе
  подмена переменной окружения отключила бы проверку. Без ключа сборка
  отклоняет установку: «проверить нечем» — не повод доверять.
- Неподписанный релиз, несовпавшая подпись, чужая версия в манифесте и
  недопустимое имя файла — отказ `error` с причиной. Скачивание начинается
  только после проверки подписи.
- `update_check` показывает состояние подписи (`verified`, `unsigned`,
  `invalid`, `unconfigured`, `unavailable`), чтобы отказ был виден до
  скачивания.

### 10.6. Манифест моделей

Код и модели обновляются разными путями: код — по подписи minisign, модели —
по манифесту `models.json` в том же релизе. Подпись кода здесь не подменяется:
манифест меняет файлы моделей, а не исполняемый код.

- Источник — последний GitHub-релиз; команда `models_update` (проверка по
  кнопке, не фоновый опрос) сопоставляет манифест с диском.
- Обязательны `sizeBytes` и `sha256` (64 hex), ссылка только `https://`;
  имя файла — без каталогов, `..` и `:`. Иначе манифест отвергается целиком.
- Статусы: `current`, `missing`, `different` (размер не совпал), `broken`
  (файл не GGUF), `unknown` (модели нет в каталоге этой сборки). Итог отчёта:
  `current`, `updates`, `unavailable`.
- Нет релиза, сети или `models.json` — `unavailable` с причиной, а не
  «всё актуально»: честность важнее зелёной строки.
- Скачивание по манифесту само не запускается: отчёт показывает, что
  отличается, решение остаётся за человеком.

Пример подписи релиза:

```powershell
minisign -G -p ixi-update.pub -s ixi-update.key
minisign -S -s ixi-update.key -m ixi-update.json
# сборка: IXI_UPDATE_PUBLIC_KEY = содержимое ixi-update.pub
```

## 11. Данные и конфигурация

| Путь | Содержимое |
|---|---|
| `%LOCALAPPDATA%\IXI\memory.sqlite` | Память, статистика, правила, learning; SQLCipher (AES-256) |
| `%LOCALAPPDATA%\IXI\secure\db.key` | Ключ базы в обёртке DPAPI (привязан к учётной записи Windows) |
| `%LOCALAPPDATA%\IXI\memory.sqlite.backups\` | Согласованные шифрованные копии базы |
| `%LOCALAPPDATA%\IXI\ui-state.txt` | Настройки интерфейса и голоса |
| `%LOCALAPPDATA%\IXI\runtime\` | Модели, `llama-server`, Vosk, Tesseract, Qwen3-TTS |
| `%LOCALAPPDATA%\IXI\runtime\sentinel\sentinel.db` | События Sentinel |
| `%LOCALAPPDATA%\IXI\runtime\sentinel\integrity.json` | Эталоны целостности |
| `config/ixi.example.toml` | Пример конфигурации |
| `config/ixi.toml` | Пользовательская конфигурация (не перезаписывается установщиком) |

Слои конфигурации: `default → пользовательская → машинная → настройка модуля`
(ADR-0007). Секреты — отдельный `secrets.toml`; `AppConfig` структурно не может
содержать секреты.

**Каталог данных — один на всё.** Путь считает `ixi_platform::data_dir`
(`crates/ixi-platform/src/data_dir.rs`): `%LOCALAPPDATA%\IXI` на Windows,
`$XDG_DATA_HOME/ixi` (или `~/.local/share/ixi`) на Linux. До этого путь
собирали одиннадцать подсистем, и каждая по-своему: одна искала
`%LOCALAPPDATA%\IXI`, другая — `…\IXI\runtime`, третья складывала строку
руками. Разночтение всплыло при переименовании проекта: каталог переехал
вместе с названием, а память и модели остались позади, и приложение начинало
с нуля, не спрашивая.

**Переезд старого каталога.** Прежний `%LOCALAPPDATA%\ALICE` переносится в
`IXI` переименованием каталога, а не копированием: моделей там десятки
гигабайт, копия заняла бы место вдвое и минуты. Выполняется один раз за
процесс, при первом обращении к каталогу. Правила:

- прежнего каталога нет — переносить нечего (обычное состояние свежей установки);
- новый каталог уже есть — не трогаем ни тот, ни другой: данные в новом,
  прежний пользователь удаляет сам;
- переименование не вышло (файлы держит воркер синтеза) — работаем с прежним
  каталогом: потеря данных недопустима, неудобный путь допустим. Следующая
  попытка — при следующем запуске.

### 11.1. Удалённый провайдер: `[modules.remote]`

Текстовые запросы можно отдать облаку вместо локальной модели: секция
`[modules.remote]` в `ixi.toml` описывает один OpenAI-совместимый endpoint
(`base_url`, `model`), а ключ — секрет `remote_api_key` в `secrets.toml`
(единственный способ достать его — `CoreRuntime::secret`). Подходят OpenRouter
(бесплатные модели с суффиксом `:free`), OpenCode Zen, Ollama на другой машине.

Порядок ответа: удалённый провайдер первый; при любой ошибке (сеть, ключ,
лимит бесплатного тарифа) — предупреждение в журнал и откат на локальную
резидентную модель, ход не теряется. Голос всегда локален: задержка сети в
живом диалоге не приемлема. Без секции поведение прежнее — только локально.
Запрос в облако — передача текста третьей стороне, поэтому секция включается
только явно.

## 12. Проверки

CI разделён на уровни (`.github/workflows/ci.yml`), потому что проверка,
которая никогда не была зелёной, ничего не значит:

| Уровень | Что проверяет | Когда |
|---|---|---|
| `hermetic` | форматирование, clippy `-D warnings`, `--lib` всех крейтов, интеграционные тесты крейтов без внешних зависимостей | каждый push и PR |
| `contract` | реестр, doc-lint, инварианты, `generate --check`, паритет через живой процесс ядра, типы Electron, сборка и тесты UI | после `hermetic` |
| `e2e` | рабочий стол Windows и Python-воркеры (`uiautomation`), дымовой прогон Electron | после `hermetic` |
| `live` | модель, Vosk, `#[ignore]`-тесты | только `workflow_dispatch` |
| `secrets` | gitleaks | каждый push и PR |

Локально те же уровни запускаются так:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --lib
cargo test -p ixi-contract                       # реестр, doc-lint, инварианты
cargo run -p ixi-contract --bin generate -- --check
cargo test -p ixi-core-daemon --test parity
npm --prefix ui run build
npm --prefix ui run test
npm --prefix apps/electron run typecheck
```

Внешние зависимости отдельных уровней:

```powershell
cargo test -p ixi-memory --test reliability      # нагрузка
cargo test -p ixi-memory search_benchmark -- --ignored --nocapture
cargo test -p ixi-ai --test ai_criteria          # llama-server + GGUF
cargo test -p ixi-voice --test voice_criteria    # libvosk + модель
cargo test -p ixi-platform --test uia_criteria   # Python + uiautomation
```

- Полный `cargo test --workspace` — 949 passed, 0 failed (2026-10-25); запускать
  одиночно, без параллельных `cargo` на том же `target`.
- `cargo clippy --workspace --all-targets -- -D warnings` зелёный с 2026-10-26
  (до Фазы 1 давал 109 ошибок — см. `docs/PLAN.md`, Фаза 1).
- Бенчмарк FTS5 и нагрузочный тест `EventStore` помечены `#[ignore]`.
- `ixi-platform network::tests::unreachable_address_is_not_reported_as_connected`
  недетерминирован из-за прокси/VPN и помечен `#[ignore]`.
- Python-тесты воркера Qwen3-TTS: 7/7.

## 13. Осознанные ограничения реализации

## 14. Срез реализации незавершённых команд (2026-11-01)

Этот раздел фиксирует код, внесённый после предыдущего документированного среза.
Наличие команды/UI не означает, что полный пользовательский сценарий прошёл
платформенную проверку; сведения о текущей проверке указаны отдельно.

### Реализовано в коде

- **Личная история:** включена по умолчанию (локально, в шифрованной базе),
  выключается из интерфейса; FTS-поиск с временными границами, очистка,
  persisted retention 1–3650 дней и запись пары user/assistant одним
  SQLite-транзакционным turn. На voice/chat используется правильная метка
  источника. Подозрительные строки с ключами и токенами не записываются.
- **Личный граф фактов:** отдельная схема сущностей/отношений поверх schema
  v12, provenance, alias, bounded traversal глубиной до 3, Tier-1 паттерны и
  переиндексация явных записей. Поиск по отношению применяется к результатам,
  но не обрезает многошаговый обход.
- **Wiki:** схема v43: явные локальные страницы, FTS5, стабильные slug,
  `[[slug]]` ссылки/backlinks и source provenance; create/update/search/read/delete
  доступны через реестр IPC и память UI. Wiki не создаёт вымышленных страниц
  для ссылок и не удаляет memory/facts при удалении страницы.
- **Буфер обмена:** opt-in история, ограничения размера/срока, поиск, pin,
  очистка, исключения приложений и фоновый опрос. Парольные окна и текст,
  похожий на секрет, отсекаются; отключение не удаляет закреплённые фрагменты.
- **Файловый индекс и перемещение:** только явные каталоги, обычные файлы,
  запрет symlink, имена/FTS и preview. Commit сначала атомарно гасит token,
  создаёт durable intent до каждого `rename`, затем завершает журнал; recovery
  разбирает намерение, в том числе после падения процесса.
- **Процессы/окна:** `proc.top`/`proc.info` читают процессы и объясняют их,
  `proc.terminate` требует confirm и защищает сам IXI, родителей и основу
  системы; `service.list`/`service.status` работают read-only, `service.control`
  (`start`/`stop`/`restart`) требует confirm и прав администратора, критичные
  службы защищены. Windows использует штатный `sc.exe`, разбор — чистые функции
  в `ixi-platform/src/service_parse.rs`. Сохранение известных окон и
  восстановление фокуса не обещает отсутствующее у платформенного контракта tiling.
- **Расписания:** worker (`ixi-desktop-core/src/scheduler.rs`) выполняет
  `notify`, `tool` из `SAFE_AUTOMATION_TOOLS` и `macro`; триггеры `at`/`every`/
  `daily`/`weekly`, `file_changed` и `startup`, политики `missed`, журнал
  запусков, повторы и автопауза. Включение явно выполняет пользователь, каждое
  срабатывание журналируется в event feed и Electron показывает его системным
  уведомлением; позднее более чем на 60 секунд помечается `missed`. Не
  подтверждённое уведомление повторно выдаётся после рестарта (at-least-once).
  Отказ базы не убивает worker: соединение переоткрывается с паузой 1 с → 60 с.
  Power actions и `resume` не исполняются. Legacy-команда `power_schedule_add`
  закрыта fail-closed: не создаёт вводящую в заблуждение запись, если
  автоматического исполнителя нет; устаревшие строки `power_schedule`
  не выдаются как активные.
- **Медиа:** локальная library/queue; play-next проверяет путь под разрешённым
  корнем и передаёт его зарегистрированному Windows system handler. Очередь
  удаляется только после удачного запуска. Состояние воспроизведения/cast не
  симулируется; доступность зарегистрированного обработчика требует проверки
  на целевой Windows-сборке.
- **Макросы:** `macro_save` пишет план выключенным, `macro_set_enabled(true)` —
  согласие человека, `macro_preview` показывает план, `macro_run(confirm=true)`
  выполняет шаги исполнителем `ixi-desktop-core/src/macros.rs`: allowlist
  проверяется при запуске, каждый шаг идёт через мост и PDP, первый сбой
  останавливает запуск, отчёт содержит итог каждого шага, файловые шаги
  отменяются `file.undo`. Автоматического отката остальных шагов нет.
- **UI интеграции и автоматизации:** панели фактов/истории/буфера, процессов,
  файлов, окон, расписаний, температурных показаний и локальных email drafts;
  UI для wiki размещён на странице памяти. Пользовательский
  визуальный ориентир зафиксирован отдельно: чёрная основа, компактные панели,
  фиолетовые акценты/свечение, сохранение оригинального логотипа IXI.
- **Терминальный интерфейс:** `apps/ixi-tui` — полноэкранный клиент ядра на
  `ratatui`/`crossterm`. Запускает `ixi-core-daemon`, говорит по тому же
  JSON-RPC через stdio и не имеет своего доступа к памяти, файлам и
  разрешениям. Показывает шапку с версией/моделью/профилем/состоянием ядра,
  ленту с переносом и прокруткой, ввод с историей. Панели (`/status`,
  `/events`, `/memory`, `/files`, `/proc`, `/windows`, `/services`,
  `/schedule`, `/macros`, `/permissions`, `/guard`, `/voice` и другие) —
  тонкие обёртки над реестром, `/run` даёт доступ к остальным командам.
  Обычный текст уходит `send_command`; пока модель работает, подтягиваются
  события шагов и очередь подтверждений (`/allow`/`/deny`). `Esc`/`/cancel`
  прерывает запрос через транспортный `core_cancel` (не команда реестра).
  `core_status` даёт клиенту метаданные реестра: `Tab` дополняет команды,
  `/commands` показывает каталог, `/help <команда>` — аргументы. Есть и
  неинтерактивный режим `--prompt` (ответ в stdout, пояснения в stderr; запрос
  подтверждения завершает работу кодом 2, а не подтверждается молча). Потоковой
  выдачи токенов, голосового ввода и озвучки в терминале пока нет —
  это прямо написано в `/help` и `docs/TUI.md`. `--check` проверяет связь без
  экрана. В релизный установщик клиент не входит: направление после 1.0.
- Схема БД — версия **44**; команда генератора обновляет
  `apps/electron/src/core-contract.ts` и `docs/contract/schema.json`.

- **Температурные датчики:** `Platform::temperatures` возвращает только
  правдоподобные конечные значения из NVIDIA `nvidia-smi` на Windows/Linux и
  thermal zones Linux sysfs. Renderer показывает датчик, источник и °C;
  отсутствие сенсора — пустой список с причиной, а не ноль градусов. Windows
  CPU sensors без доступного драйвера/WMI не заявляются.
- **Напоминания:** Electron раз в 5 с читает event feed ядра и показывает
  системный toast только для нового `schedule_notification`; старые события
  при старте не воспроизводятся, polling прекращается при закрытии приложения.
  Smoke-режим не порождает уведомления.

### Честно не поддержано в этом срезе

- Запись RPA-макросов (воспроизведение готового плана работает), DAG с конкуррентностью/cancel/retry, plan self-critique,
  реальные model A/B runs, Wasmtime sandbox, Vulkan/AMD/Intel inference.
- IMAP/CalDAV/MQTT протокольные клиенты, credential flow, mobile pairing,
  smart-home actions, календарные чтения и отправка почты.
- Power scheduler для сна/гибернации. Команды/таблицы, если присутствуют,
  не считаются подтверждением реального выполнения. Температура читается у
  NVIDIA через `nvidia-smi` и на Linux из sysfs thermal zones; остальные
  датчики Windows без WMI/драйверного адаптера недоступны.
- Streaming voice остаётся частичным ASR fast-path; гипотеза не запускает
  действия. Проверка микрофона и поведения на реальных RU/EN аудиозаписях
  отдельно не проводилась.

### Статус локальной проверки этого среза

- `cargo check --workspace --offline` завершился успешно после последнего
  Rust-редактирования; это не заменяет полный locked CI gate.
- `cargo test -p ixi-memory --lib --offline`: **106 passed, 0 failed,
  1 ignored** на момент прогона до последних небольших правок media/IPC.
- `npm.cmd --prefix ui run typecheck`: успешно после восстановления UI state,
  до последних изменений очереди медиа и документации.
- Последняя запись состояния тестов: полные workspace tests, clippy, UI lint,
  Electron package smoke и Windows E2E ещё не запускались для этого дерева.

- TTS и LLM не работают одновременно: на 12 ГиБ они не помещаются вместе с
  чем-либо ещё, а одна видеокарта всё равно делит SM между CUDA-контекстами.
  Критерий этапа 15 переписан на последовательный режим с измеренной
  деградацией (`docs/MASTER_PLAN.md` §14.1).
- Нет потокового TTS: воркер возвращает полный WAV (`non_streaming_mode=True`);
  время до первого звука равно времени синтеза.
- Остановка TTS убивает процесс; следующая фраза снова грузит модель.
- OCR доминирует в снимке экрана: на кадре 1000×300 — p50 381 мс, на настоящем
  столе 2560×1440 — 2,6–5,0 с, и это всё ещё отдельный процесс (ONNX Runtime в
  Python). Цена растёт от количества текста, а не от пикселей, поэтому
  понижение разрешения её не снимает.
- Exact-frame кэш OCR не даёт выигрыша на анимированном рабочем столе; на
  неподвижном он и есть причина, по которой кольцо держит 3 Гц.
- Нейроэмбеддинги не подключены; синонимы hashing-поиском не понимаются.
- Sentinel не читает журнал Windows/ETW; Defender только отображается.
- `ixi-desktop-core/src/lib.rs` остаётся крупным модулем (состояние + команды).
- Установщик собирает легаси egui-версию; упаковка Electron+daemon — этап 14.
- Linux-адаптеры компилируются, но живого прогона нет.

- Установщик компонентов (`scripts/fetch_runtime.ps1`) берёт llama.cpp из
  **ночных сборок** (`b####`): последний «релиз» (v0.8.0) содержит один файл
  `nightly-tag.txt` и никаких бинарников, поэтому поиск в `releases/latest`
  находил пустоту и честно сообщал «не найден архив» там, где архив есть
  (проверено 2026-10-30). CUDA-сборка скачивается только при наличии
  `nvidia-smi`: на машине без NVIDIA это полтора гигабайта, которые не
  запустятся ни разу.
