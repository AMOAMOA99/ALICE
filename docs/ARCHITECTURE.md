# ALICE — архитектура

## 1. Целевые крейты (17)

| Крейт | Назначение |
|---|---|
| alice-contract | Типы запросов/ответов, реестр команд, генерация JSON Schema + TS. Единственный источник контракта. |
| alice-domain | Чистые модели без зависимостей: Plan, Action, Effect, Observation, Trust, Skill, XP. |
| alice-kernel | Порты (traits): Ai, Memory, Perception, Actuation, Clock, Permissions, Resources. |
| alice-runtime | Только wiring (composition root) без бизнес-логики. |
| alice-ai | Провайдеры llama.cpp / Ollama, роутер. |
| alice-autonomy | OPAV, grounding, verify. |
| alice-tasks | Планировщик, ActionStep, pipeline. |
| alice-memory | SQL + миграции. Ничего про обучение. |
| alice-learning | Навыки, эксперименты, опыт, XP-модели — поверх портов. |
| alice-security | PDP/PEP, зоны доверия, журнал решений. |
| alice-resources | VramArbiter, лизи, профили ресурсов. |
| alice-events | Шина + journal (spine) для проекций. |
| alice-sentinel | Корреляция, guard, integrity. |
| alice-observability | Логи со спанами, метрики p50/p95, трейсы. |
| alice-platform | Traits платформы. |
| alice-win32 | Единственный модуль с allow(unsafe_code). |
| alice-update | Манифест, подпись, staging, откат. |

## 2. Инварианты (проверяемы тестом по cargo metadata)

- **Один планировщик** — idle-maintenance, фоновые задачи и interactive-запросы — классы приоритета одного Scheduler.
- **Один писатель в GPU** — LLM, TTS, OCR — по одному владельцу ресурса; конкуренция только через арбитр.
- **Зависимости только вниз** — Циклы запрещены и проверяются по cargo metadata.
- **unsafe в одной точке** — unsafe_code = deny с ровно одним allow в alice-win32.
- **Без rusqlite вне alice-memory** — SQL только внутри крейта памяти.
- **Без tokio в alice-domain** — Чистые модели не зависят от рантайма.

## 3. Полная архитектура (runtime view)

Архитектура времени выполнения: процессы, потоки данных, хранилище, модель отказов и границы безопасности. Дополняет «Целевую архитектуру» (крейты) — здесь система показана как она работает на машине.

### Принципы
- Один composition root (alice-runtime), одна шина событий, один Action Engine.
- Каждый внешний процесс — граница сбоя: падение переводит в DEGRADED, не роняет ядро.
- 9B — основная модель, загружена всегда (CUDA); остальные — по ролям и лениво.
- Разрешения проверяет ядро (PermissionEngine/PDP), а не LLM.
- Недоверенные данные (экран, файлы, сеть) никогда не являются инструкциями.

### Топология процессов
| Процесс | Роль | Жизненный цикл | Отказ |
|---|---|---|---|
| alice-core-daemon | Ядро: JSON-RPC 2.0 по stdio, диспетчер команд, память, Sentinel, ресурсы, обучение | Поднимается Electron main; живёт до выхода приложения | Падение → Notification + watchdog-рестарт с backoff; ядро-процесс не оставляет сирот |
| Electron main | BrowserWindow, IPC-белый список, трей, глобальная клавиша, уведомления | Жизнь приложения | Падение → renderer закрывается; ядро остановлено явно |
| Electron renderer (React) | Command Center: страницы, панели, диалог, голос | Живёт в BrowserWindow (sandbox) | Краш renderer → перезагрузка окна, ядро не затронуто |
| llama-server (9B) | Основная модель: диалог, планирование, tool-calls | Резидентный, под job-объектом KILL_ON_JOB_CLOSE | Unavailable → CircuitBreaker; рестарт с прогревом |
| asr_worker (Vosk) | STT: waveIn → VAD → partial/final | Резидентный на диалог | MicRecovery + backoff → GiveUp с причиной |
| qwen_worker (TTS) | Клон-голос: синтез WAV, быстрый цикл (StaticCache + CUDA Graphs) | Ленивый; stop_speech убивает воркер | Ошибка синтеза → явная ошибка, не подмена голоса |
| uia_worker | UI Automation: tree/find/probe | По запросу | DEGRADED; fallback на OCR |
| ocr (Tesseract → PaddleOCR) | OCR слов с координатами | По запросу (цель — резидентный) | Unavailable, нет ложных данных |

### Потоки данных
- **Запрос к модели**: React/CLI → alice-runtime → AiRouter → llama-server(SSE) → ToolBridge → ToolExecutor *(TTFT p50 132 мс (9B, без RAG))*
- **Голосовой ввод**: waveIn → VAD → asr_worker → partial_ready → (матчер | 9B) → TTS → WAV → воспроизведение *(цель «первый звук ≤ 800 мс»)*
- **Действие на компьютере**: запрос → Plan/ActionStep → PDP → инструмент (UIA/OCR/ввод) → verify → Partial/Ok *(цикл восприятия ~1 с (цель 150–250 мс))*
- **Память и обучение**: запись → дедуп → FTS5+hashing+граф → опыт → навык → XP *(FTS5 0,124 мс, hashing 41 мс)*
- **Обновления**: update_check → GitHub Releases → SHA-256+подпись → staging → migrate → activate → health_check *(—)*

### Хранилище
| Путь | Содержимое | Безопасность |
|---|---|---|
| %LOCALAPPDATA%\ALICE\memory.sqlite | Память, навыки, опыт, граф, источники (схема v8→v9) | цель — SQLCipher + DPAPI |
| %LOCALAPPDATA%\ALICE\config\ | alice.toml, ui-state, профили | секреты — отдельный secrets.toml (ADR-0007) |
| %LOCALAPPDATA%\ALICE\runtime\ | Модели, TTS, Vosk, Tesseract (~19,5 ГБ) | вне репозитория, качаются отдельно |
| %LOCALAPPDATA%\ALICE\secure\db.key | DPAPI-обёрнутый ключ БД | CryptProtectData, привязка к учётке |
| logs\alice.log.<дата> | Журнал ядра | без секретов; цель — структурные JSON-логи |

### Модель отказов
| Сбой | Детект | Реакция |
|---|---|---|
| Падение Python-воркера | Exit-код / отсутствие heartbeat | Supervisor: backoff-рестарт → бюджет → Unavailable; система DEGRADED, не падает |
| Падение llama-server | HTTP-ошибка / тайм-аут | CircuitBreaker + рестарт; провайдер Unavailable со всеми причинами |
| Падение ядра | stdio закрылся | Electron уведомление + watchdog-дамп; renderer показывает «ядро перезапускается» |
| Нет VRAM под модель | CUDA OOM / бюджет | VramArbiter: вытеснение TTS/драфта; admission control отклоняет запуск с причиной |
| Повреждение БД | integrity_check при старте | Восстановление из последнего VACUUM INTO; честный отказ если нет бэкапа |
| Сеть недоступна | тайм-аут провайдера | Базовые функции работают офлайн (C-01); «не проверить обновление» — не ошибка |

### Границы безопасности (зоны доверия)
| Зона | Доступ | Примечание |
|---|---|---|
| Z0 ядро | полный доступ | unsafe локализован в alice-win32 |
| Z1 проверенные инструменты | разрешения через PDP | ToolBridge проверяет до вызова |
| Z2 собственные Python-сервисы | только контракт IPC | падение — DEGRADED |
| Z3 плагины/MCP | песочница, подпись | планируется |
| Z4 внешние данные | недоверенные, provenance | экран/файлы/сеть — не инструкции |
