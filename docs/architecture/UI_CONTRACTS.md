# Контракты интерфейса: Command Center ↔ ядро

Дата: 2026-10-20. Основание: ADR-0017. Документ фиксирует типы и команды
Tauri-оболочки (`apps/desktop`) для React-интерфейса (`ui/`). Источник данных —
существующие подсистемы Rust; второго runtime и второй шины нет.

## Общие правила

- Только `camelCase` в JSON; Rust-структуры помечены `serde(rename_all = "camelCase")`.
- Время — Unix-миллисекунды.
- Отсутствие данных — `null`, а не выдуманное значение.
- `status` — одно из: `ready`, `degraded`, `initializing`, `paused`, `unavailable`, `failed`.
- Ошибка команды — `{ "ok": false, "error": "..." }`, без паники и без пустого ответа.
- Клиент не получает секретов, ключей и токенов. Пути — только пользовательские
  (память, настройки), без содержимого.
- Контракты версионируются полем `schemaVersion` в `SystemState`.

## Команды

| Команда | Аргументы | Результат |
|---|---|---|
| `system_state` | — | `SystemState` |
| `telemetry` | — | `Telemetry \| null` |
| `events` | `limit?: number` | `AppEvent[]` |
| `tasks` | — | `TasksSnapshot` |
| `send_command` | `{ text: string }` | `CommandResult` |
| `synthesize_speech` | `{ text: string, voice?: string }` | `SpeechAudio` |
| `memory_entries` | `{ query?, category?, includeDisabled?, limit? }` | `MemoryEntry[]` |
| `memory_remember` | `{ category, key, value }` | `MemoryEntry` |
| `memory_forget` | `{ id }` | `boolean` |
| `memory_set_entry_disabled` | `{ id, disabled }` | `boolean` |
| `memory_set_domain` | `{ domain, enabled }` | `boolean` |
| `memory_export_json` | — | `string` (JSON) |

События Tauri (push) не используются в первой версии: интерфейс опрашивает
снимки с разными интервалами (телеметрия 1 с, события 2 с, состояние 5 с).
Это проще и не создаёт вторую шину. При переходе на push-модель контракты
полей не меняются.

## SystemState

```ts
interface SystemState {
  schemaVersion: number;
  version: string;
  profile: string;
  uptimeSecs: number;
  core: {
    status: Status;
    degraded: boolean;
    diagnostics: string | null;
    message: string | null;
  };
  ai: {
    status: Status;
    provider: string | null;   // "llama.cpp" | null
    model: string | null;      // null, пока модель не запущена
    mode: "local" | "remote" | "unavailable";
    note: string | null;
  };
  voice: {
    tts: Status;
    asr: Status;
    speaker: string | null;
    autoSpeak: boolean;       // из общего ui-state.txt
    note: string | null;
    engine: string;           // qwen3-tts | silero | winrt
    model: string | null;
    profile: string | null;
    language: string | null;
    seed: number | null;      // VoiceDesign; null — случайный
    vramMb: number | null;
    latencyMs: number | null;
    rtf: number | null;
    cached: boolean;
    fallback: string | null;
  };
  memory: {
    status: Status;
    domains: number | null;
    entries: number | null;
    sizeBytes: number | null;
    breakdown: Array<{
      domain: string;         // settings, preferences, notes, rules, ...
      count: number;
      disabled: boolean;
    }>;
    note: string | null;
  };
  planner: Status;
  vision: {
    status: Status;
    uia: boolean;
    ocr: boolean;
    note: string | null;
  };
  pcControl: Status;
  network: { status: Status; note: string | null };
  integrations: Array<{
    id: string;
    name: string;
    status: Status;
    note: string;
  }>;
  learning: { status: Status; note: string };
  capturedAt: number;
}
```

Источники: `alice-runtime` (ядро, профиль), `alice-memory` (домены, записи,
размер SQLite, разбивка по доменам), `alice-platform` (TTS/ASR/зрение/сеть),
`ui-state.txt` (профиль и голос).
Почта, календарь, заметки, реестр интеграций и обучение отсутствуют в ядре —
`unavailable` с пояснением.

## Telemetry

```ts
interface Telemetry {
  cpuRatio: number;        // 0..1
  cpuCores: number;
  ramUsedGib: number;
  ramTotalGib: number;
  diskUsedGib: number;
  diskTotalGib: number;
  gpu: string | null;
  vramUsedGib: number | null;
  vramGib: number | null;
  gpuRatio: number;        // 0..1
  processes: number;
  windows: number;
  apps: number;
  memoryDomains: number;
  memoryEntries: number;
  nowPlaying: { title: string; artist: string; app: string } | null;
  capturedAt: number;
}
```

Источник: `alice-telemetry::Sampler` (вынесен из egui-UI, один сборщик на
оба интерфейса). Нет снимка — `null`.

## AppEvent

```ts
interface AppEvent {
  id: number;
  kind: string;          // application_started, core_ready, command_failed, ...
  source: string;        // desktop, runtime, chat
  message: string;
  level: "info" | "warn" | "error";
  timestampMs: number;
}
```

Кольцевой буфер оболочки (256 записей). Хранит только реальные события:
запуск, готовность/отказ ядра, команды и их ошибки. События подсистем
подключаются через `alice-events` на этапе 4 без изменения формы.

## TasksSnapshot

```ts
interface TasksSnapshot {
  items: TaskInfo[];
  note: string | null;
}
interface TaskInfo {
  id: string;
  title: string;
  state: string;            // TaskState как есть
  priority: string;
  progress: number | null;  // только если известен
  startedAt: number | null;
}
```

Источник: `alice-tasks`. Пустая очередь — `items: []` и честное пояснение,
а не демонстрационные задачи.

## CommandResult

```ts
interface CommandResult {
  ok: boolean;
  text: string;
  actions: string[];
  error: string | null;
  durationMs: number;
}
```

`send_command` вызывает `alice_runtime::Runtime::ask` в
`spawn_blocking`; модель запускается при первом запросе. Долгий запрос не
блокирует окно. Отмена запроса — этап 5.

## MemoryEntry

```ts
interface MemoryEntry {
  id: number;
  category: string;       // preferences, projects, abbreviations, rules, apps,
                          // interaction, experience
  key: string;
  value: string;
  source: string;
  createdAtMs: number;
  updatedAtMs: number;
  disabled: boolean;      // скрыта из рабочих выборок, но хранится
}
```

`memory_entries` читает `memory_entries` SQLite, фильтрует по ключу/значению/
источнику без учёта регистра и сортирует по `updatedAtMs` (сначала новые).
Лимит — 1…500, по умолчанию 200. `memory_remember` пишет источник
`command-center`; `memory_forget` удаляет навсегда; `memory_set_entry_disabled`
только скрывает/возвращает запись. `memory_set_domain` не даёт отключать
системный домен `settings`; остальные домены можно выключить, новые записи
перестанут писаться, старые сохранятся. Экспорт возвращает JSON
`alice.memory.snapshot.v1`; импорт из UI не вызывается.

## SpeechAudio

```ts
interface SpeechAudio {
  wavBase64: string;   // настоящий PCM16 WAV
  engine: string;      // Silero / WinRT / SAPI, кто реально синтезировал
  truncated: boolean;  // текст обрезан по лимиту озвучки
  durationMs: number | null;
}
```

`synthesize_speech` берёт настройки из общего `ui-state.txt` (голос, темп,
тон, громкость), режет текст на SSML-фразы, синтезирует через
`alice-platform`, склеивает WAV и возвращает base64. Frontend проигрывает WAV,
а эквалайзер A.L.I.C.E. строит по реальному уровню Web Audio. Ошибка синтеза —
строка с причиной; подмена «тишиной» или заранее нарисованной волной запрещена.

## Визуальные состояния

- Верхняя линейка: `точка + подпись + значение`, без одинаковых пилюль.
- SCP-эмблема: внешняя шестерня вращается; раз в 9 с стрелки расходятся и
  входят в глаз, глаз открывается. Это декоративная анимация, она не означает
  выполнение команды; работа ядра показывается статусом и панелью «Сейчас».
- Клик по панели/плитке открывает расширенный раздел; вложенные кнопки не
  всплывают.
- Память: таблица 7 доменов, доля считается от реального общего числа записей;
  при нуле доля — `—`, а не 0 %.
- Обучение: `unavailable` до этапа 19; критерии 2/4 считаются по реальному
  состоянию памяти и журнала, остальные честно «не реализованы».

## Коды состояния

| Статус | Значение |
|---|---|
| `ready` | подсистема доступна и работает |
| `degraded` | работает с ограничениями, причина в `note`/`message` |
| `initializing` | запускается |
| `paused` | приостановлена пользователем |
| `unavailable` | отсутствует в этой сборке/ОС |
| `failed` | ошибка, текст в `message`/`note` |

## Совместимость

- Новые поля добавляются с значением по умолчанию; удаление и переименование —
  только с повышением `schemaVersion`.
- React не обращается к файлам и процессам напрямую.
- Подтверждения опасных действий — через `ToolBridge` (этап 5), не через
  локальные проверки в UI.
