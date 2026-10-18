# ALICE — Архитектура (Шаг 0.3–0.4)

Версия: 1.0 · Дата: 2026-10-17 · Стек: ADR-0001, IPC: ADR-0002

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
│   ├── alice-voice/          # микрофон, VAD, распознавание, имя, горячая клавиша (12.4)
│   ├── alice-security/       # политика разрешений, аудит
│   └── alice-cli/            # точка входа v1 (текстовый интерфейс)
├── services/                 # Python-сервисы ИИ и голоса
│   └── voice/asr_worker.py   # локальный Vosk: PCM → частичный/итоговый текст
├── plugins/                  # (Релиз 3) манифесты и заготовки
├── docs/
│   ├── DECISIONS/            # ADR
│   └── DEVELOPMENT_STATUS.md
├── tests/                    # интеграционные и E2E
├── scripts/                  # установка, диагностика
└── .github/workflows/        # CI: fmt, clippy, test, build, secret-scan
```

Правило из спеки: не создавать пустые модули только ради структуры; крэйт добавляется по мере реальной необходимости (см. DEVELOPMENT_STATUS.md).

## Модель межпроцессного взаимодействия (Релиз 2)

- Ядро запускает Python-сервисы как дочерние процессы с JSON-RPC over stdio (ADR-0002).
- Каждый внешних сервис управляется как вспомогательный модуль ядра: health-контракт, тайм-аут, перезапуск с ограничением попыток (шаг 2.2).
- Протокол схематизирован и версионирован; schema-version в каждом сообщении (шаг 2.4).
