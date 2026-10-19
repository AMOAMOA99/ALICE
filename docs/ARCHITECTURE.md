# ALICE — Архитектура (Шаг 0.3–0.4)

Версия: 1.1 · Дата: 2026-10-18 · Стек: ADR-0001, IPC: ADR-0002

## Общая модель

ALICE — многослойная система из изолированных процессов:

```
┌──────────────────────────────────────────────────────────┐
│  UI-слой (Релиз 3): CLI сейчас, GUI позже                │
└──────────────────────┬───────────────────────────────────┘
                       │ (только публичные API ядра + события)
┌──────────────────────▼───────────────────────────────────┐
│  ЯДРО (Rust, один процесс «core»)                        │
│  Core Runtime · Модульный реестр · Event Bus ·           │
│  Service Registry · Task Manager · Tool Registry ·       │
│  Config Manager · Resource Manager · Fault Manager ·     │
│  Memory Store (SQLite) · Permission Engine · Audit       │
└──┬───────────────┬───────────────────┬───────────────────┘
   │ IPC (JSON-RPC │                   │ IPC
   │ over stdio)   │                   │
┌──▼──────────┐ ┌──▼───────────┐ ┌─────▼──────────────────┐
│ AI-сервис   │ │ Голос-сервис │ │ Плагины (Релиз 3)      │
│ (Python)    │ │ (Python)     │ │ (недоверенные, свои    │
│ изолирован  │ │ изолирован   │ │ процессы, минимум прав)│
└─────────────┘ └──────────────┘ └────────────────────────┘
```

## Принципы

1. **Ядро не знает про ИИ.** Оно управляет жизненным циклом, задачами, разрешениями, событиями и восстановлением. Реализация инструментов — вне ядра (шаг 2 спеки).
2. **Каждый процесс — граница сбоя.** Падение Python-сервиса или плагина → DEGRADED, не FAILED (ч. X спеки).
3. **Никаких циклических зависимостей** между основными модулями (шаг 0.4). Зависимости только в сторону ядра.
4. **Один язык ядра.** Границы между Rust и Python проходят по процессам и IPC-контракту; внутри ядра второй язык не допускается (ADR-0001).

## Конечный автомат приложения (шаг 2.1)

```
STOPPED → INITIALIZING → READY ⇄ DEGRADED → SHUTTING_DOWN → STOPPED
                 │            │
                 └── FAILED ◄─┘ (критические отказы ядра)
```

| Состояние | Значение | Возможные переходы |
|---|---|---|
| STOPPED | процесс не работает | INITIALIZING |
| INITIALIZING | загрузка модулей | READY, DEGRADED, FAILED |
| READY | полное функционирование | DEGRADED, SHUTTING_DOWN |
| DEGRADED | часть функций недоступна (fallback-режим) | READY, SHUTTING_DOWN, FAILED |
| SHUTTING_DOWN | штатное завершение (8 шагов) | STOPPED |
| FAILED | критический сбой ядра | STOPPED (после дампинга диагностики) |

- Только Core Runtime меняет глобальное состояние (шаг 2.1 спеки).
- Переход в DEGRADED рассматривается как штатный.

## Слои внутри ядра и направление зависимостей

```
Слой 0 (фундамент):    Result-модель (REQ-CORE-05), отмена, типы событий, конфигурация
Слой 1 (сервисы):      Event Bus · Service Registry · Module Registry · Memory Store
Слой 2 (домен):        Task Manager · Tool Registry · Permission Engine · Audit
Слой 3 (политика):     Resource Manager · Fault Manager
Слой 4 (адаптеры):     CLI · Platform Adapters (Windows/Linux) · AI-провайдеры
                       (локальный llama.cpp / совместимые API, этап 12) ·
                       voice/gateway (внешние процессы)
Слой 2.5 (автономия):  Computer Autonomy Engine — OPAV-цикл поверх Task Manager,
                       Tool Registry, Permission Engine, Resource Manager
                       (шаг 12.6.1)
```

Правила:
- модуль может зависеть только от слоёв с меньшим номером;
- подписки на события — вверх через шину, а не прямые вызовы вниз между слоями 2–3;
- все операции слоя 2 идут через Result-модель и токены отмены.

## Карта зависимостей компонентов (направленная, без циклов)

```
core-runtime ──► config-manager, service-registry, event-bus, audit
task-manager ──► tool-registry, event-bus, memory-store, fault-manager, permission-engine
tool-registry ─► service-registry, permission-engine, audit, result-model
resource-manager ► config-manager, event-bus
fault-manager ──► event-bus, module-registry
memory-store ──► config-manager
platform-adapters ► result-model (внешних зависимостей от крейтов ядра нет)
ai-provider ─────► result-model, resources, fault-manager, tool-contracts
voice-input ─────► platform (микрофон, горячие клавиши), result-model (отмена)
voice-output ────► platform (синтез речи), result-model (отмена)
desktop ─────────► platform (экран, ввод, UIA, буфер), result-model
autonomy ────────► platform (экран, ввод, UIA, буфер), tasks, tools, security, memory, resources, events, fault
runtime ─────────► ai, autonomy, core, memory, resources, tools
ui ──────────────► runtime, platform, voice, autonomy, memory (рисует и озвучивает, не собирает runtime)
security ────────► result-model, tasks (риск/подтверждение)
ai/voice-gateway ► (опционально) event-bus, permission-engine — через IPC-адаптер
```

Циклы запрещены; проверка циклов — автоматическая (Тесты этапа 2).

## Предлагаемая структура репозитория (шаг 1.2, Релиз 1)

```
alice/
├── Cargo.toml                # рабочее пространство (workspace)
├── crates/
│   ├── alice-core/           # Core Runtime, состояния, конфигурация
│   ├── alice-modules/        # жизненный цикл и граф зависимости модулей
│   ├── alice-events/         # шина событий
│   ├── alice-tasks/          # Task Manager + планировщик
│   ├── alice-tools/          # реестр инструментов + базовые инструменты
│   ├── alice-resources/      # профили железа и бюджеты
│   ├── alice-fault/          # Fault Tolerance Manager
│   ├── alice-memory/         # SQLite-хранилище, миграции, бэкапы
│   ├── alice-intent/         # Predictive Intent Engine (предсказание намерений)
│   ├── alice-plugins/        # плагины: манифест, жизненный цикл, изоляция
│   ├── alice-platform/       # системные адаптеры Windows/Linux (этап 11)
│   ├── alice-ai/             # ИИ-провайдеры, локальная модель, резерв (этап 12)
│   ├── alice-voice/          # микрофон, VAD, распознавание, синтез, горячая клавиша (12.4–12.5)
│   ├── alice-security/       # Permission Engine: матрица разрешений и риска (план 12.6.1)
│   ├── alice-platform/       # восприятие экрана, UIA/OCR, ввод, окна, речь (этап 11)
│   ├── alice-autonomy/       # OPAV, инструменты зрения, браузер, установка, разработка (план 12.6.1)
│   ├── alice-runtime/        # composition root: сборка runtime без интерфейса (ADR-0015)
│   ├── alice-ui/             # нативное окно (eframe/egui): чат, зрение, настройки
│   └── alice-cli/            # точка входа v1: диагностика и `ask` без окна
├── services/                 # Python-сервисы ИИ и голоса
│   ├── voice/asr_worker.py   # локальный Vosk: PCM → частичный/итоговый текст
│   ├── desktop/uia_worker.py # Windows UI Automation: дерево/поиск/действия (план 12.6.1)
│   └── browser/browser_worker.py # Playwright/CDP: навигация, DOM, формы (план 12.6.1)
├── plugins/                  # (Релиз 3) манифесты и заготовки
├── docs/
│   ├── DECISIONS/            # ADR
│   └── DEVELOPMENT_STATUS.md
├── tests/                    # интеграционные и E2E
├── scripts/                  # установка, диагностика
└── .github/workflows/        # CI: fmt, clippy, test, build, secret-scan
```

Правило из спеки: не создавать пустые модули только ради структуры; крэйт добавляется по мере реальной необходимости (см. DEVELOPMENT_STATUS.md).

## Контур Computer Autonomy Engine (шаг 12.6.1)

```
CLI / UI
  │  публичные API + события
  ▼
alice-autonomy ──► alice-tasks (Plan/ActionStep, подтверждения, отмена)
  │                 alice-tools (контракты, preflight, аудит)
  │                 alice-security (PermissionEngine)
  │                 alice-memory (опыт сценариев)
  │                 alice-resources / alice-fault / alice-events
  ├── alice-desktop ──► alice-platform (экран, ввод, UIA, clipboard)
  │                     services/desktop/uia_worker.py
  └── services/browser/browser_worker.py (Playwright/CDP)
```

CAE не создаёт второй планировщик и не обходит разрешения: каждый шаг —
`ActionStep`, каждое действие — инструмент, каждое решение о риске — за
`PermissionEngine`. Восприятие идёт по приоритету API → UIA → адаптер → OCR →
vision → координаты; захват экрана — по запросу. Подробности и порядок этапов
— `docs/COMPUTER_AUTONOMY_PLAN.md`, решения — ADR-0011.

**Состояние (2026-10-18):** 12.6.1.1 (захват экрана, мониторы, активное окно)
и 12.6.1.2 (UIA + OCR) реализованы и подтверждены критериями; 12.5 (синтез
речи) — 9 критериев; 12.6.1.3–12.6.1.12 — план. Захват: GDI
`BitBlt`/`PrintWindow`, DPI `PerMonitorV2`, BGRA в памяти. UIA — Python-воркер
`uiautomation`; OCR — локальный Tesseract (`rus+eng`), WinRT-OCR снят с
основной роли после проверки (путал кириллицу). Linux — честный
`Unavailable`.

## Модель межпроцессного взаимодействия (Релиз 2)

- Ядро запускает Python-сервисы как дочерние процессы с JSON-RPC over stdio (ADR-0002).
- Каждый внешних сервис управляется как вспомогательный модуль ядра: health-контракт, тайм-аут, перезапуск с ограничением попыток (шаг 2.2).
- Протокол схематизирован и версионирован; schema-version в каждом сообщении (шаг 2.4).
