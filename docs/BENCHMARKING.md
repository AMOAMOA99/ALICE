# ALICE — аналоги и лучшие практики

| Система | Категория | Что делает | Урок |
|---|---|---|---|
| Open Interpreter | Computer use | Естественный язык → Python-код, локально. | Executor-песочница и режимы auto-run/approve; локальный код дешевле UI-кликов. |
| Self-Operating Computer | Computer use | Мультимодальная модель управляет мышью/клавиатурой (Agent-Computer Interface). | ACI: экран + примитивы click/type/scroll; пиксели — последний рубеж. |
| OpenAdapt | Computer use | Запись и воспроизведение действий, стратегическая память для RPA. | Записанные трассы — готовый источник опыта для обучения. |
| Browser-Use / Skyvern | Computer use | Браузерные агенты с DOM-приоритетом и самовосстановлением. | API/DOM над пикселями; повтор при сбое, а не слепой verify. |
| Mem0 | Memory | Memory layer: extract/update/search, персонализация. | Конвейер памяти: extract→dedup→consolidate→decay→search. |
| Letta (MemGPT) | Memory | Виртуальный контекст, self-editing memory, sleep-time compute. | Фоновая консолидация во время простоя — это и есть «планировщик простоя». |
| Zep | Memory | Temporal knowledge graph memory. | Временной граф знаний поверх плоских фактов. |
| Screenpipe | Memory | Локальный screen+audio memory, поиск, MCP. | Непрерывный захват с поиском = «фотографическая память»; ALICE уже близко. |
| LangGraph | Orchestration | State machine, durable execution, checkpointing. | Персистентное состояние графа, human-in-the-loop, откат по чекпоинту. |
| smolagents | Orchestration | CodeAct: агент пишет код действий. | CodeAct компактнее ReAct для цепочек инструментов. |
| Microsoft Agent Framework | Orchestration | Durable actor runtime (бывший AutoGen). | Долгоживущие агенты с персистентным состоянием. |
| llama.cpp / Ollama / Jan | Runtime | Локальные модели, кванты, сервер. | У ALICE уже есть; держать один клиент с очередью. |

## Лучшие практики

| Практика | Откуда | Суть | Применение в ALICE |
|---|---|---|---|
| Durable execution + checkpointing | LangGraph | Состояние цикла персистентно, восстановление после краха, откат по чекпоинту. | Поверх journal spine: чекпоинты pipeline, восстановление mid-cycle. |
| Sleep-time / idle compute | Letta / MemGPT | Консолидация памяти, оценка навыков, обучение во время простоя. | Превратить «планировщик простоя» этапа 19 в полноценный фоновый цикл. |
| Memory pipeline с recency/decay | Mem0 | extract → dedup → consolidate → decay → search с relevance + recency. | У ALICE есть дедуп и FTS5+hashing; добавить decay/recency и consolidation. |
| Screen memory + локальный поиск | Screenpipe | Непрерывный захват экрана/аудио, индексирование, поиск по содержимому. | Prefetch-кольцо → архив снимков/OCR с retention и поиском. |
| ACI: приоритет UIA/DOM над OCR | Self-Operating Computer / Browser-Use | Дом-дерево/структура первичны, пиксели — резерв. | ALICE уже так; усилить fallback и снять неоднозначность. |
| Guardrails против prompt injection | Claude Computer Use (уроки) | Provenance, human-approval на мутирующие действия, песочница. | PDP + provenance (P0-3) — прямо закрывает RCE-риск. |
| Eval-driven development | smolagents / LangSmith | LLM-as-judge, golden datasets, regression. | Замкнутый цикл эксперимент→приёмка + реальные датасеты. |
| MCP-совместимость | Screenpipe MCP | Инструменты как MCP-серверы, расширяемость. | ADR-0002 уже закладывает MCP; сделать адаптер плагинов. |

## Что взять «самого лучшего»

- **[P0] Checkpointing цикла (durable execution)** (из LangGraph) — Сейчас крах посреди OPAV теряет состояние — нет восстановления.
- **[P1] Sleep-time consolidation** (из Letta) — Планировщик простоя есть, но не консолидирует память/навыки во время бездействия.
- **[P1] Recency/decay в памяти** (из Mem0) — Старые факты не «стареют», поиск не учитывает свежесть.
- **[P1] Архив screen memory с поиском** (из Screenpipe) — Есть только текущий снимок под задачу; нет истории «что было на экране».
- **[P1] Eval-датасеты и regression** (из smolagents) — Эксперименты без золотого набора не дают объективной оценки.
- **[P1] Быстрый STT (faster-whisper резидентный)** (из Whisper-экосистема) — Качество выше, но нужен резидентный режим (гейт D5).
- **[P2] MCP-адаптер для плагинов** (из Screenpipe MCP) — Расширяемость сторонними инструментами без переписывания ядра.
- **[P2] CodeAct для цепочек инструментов** (из smolagents) — Компактнее ReAct, меньше токенов на ту же задачу.
