# ALICE — текущая архитектура (фактическая карта)

Дата: 2026-10-19 · Версия: 0.4.0

Документ описывает **то, что реально собрано в коде**, а не замысел.
Замысел и принципы — `docs/ARCHITECTURE.md` (обновлён под текущие крейты);
компоненты по слоям — `docs/COMPONENTS.md`. Здесь — карта крейтов,
направление зависимостей и найденные дубликаты.

## 1. Слои и крейты

```
Слой 4  интерфейсы      alice-ui (eframe/egui) · alice-cli (ask, диагностика)
Слой 3  сборка          alice-runtime  (composition root, ADR-0015)
Слой 2  домен           alice-autonomy · alice-intent · alice-tools ·
                        alice-tasks · alice-security · alice-plugins
Слой 1  сервисы         alice-ai · alice-voice · alice-memory ·
                        alice-events · alice-modules · alice-resources
Слой 0  фундамент       alice-core · alice-fault
Слой A  адаптеры        alice-platform (Windows / Linux), services/*.py
```

Правило: зависимость идёт только «вниз» по слоям; циклов нет
(проверяется тестами). Второго планировщика, второй шины событий и второго
Action Engine в проекте нет и не создаётся (§3 `global_dop.txt`).

## 2. Направления зависимостей (проверено по `Cargo.toml`)

```
alice-ui        ──► alice-runtime, alice-platform, alice-voice,
                    alice-autonomy, alice-memory, alice-ai, alice-core
alice-cli       ──► alice-runtime, alice-core
alice-runtime   ──► alice-ai, alice-autonomy, alice-tools, alice-memory,
                    alice-resources, alice-core, alice-platform
alice-autonomy  ──► alice-platform, alice-tasks, alice-tools, alice-security,
                    alice-memory, alice-resources, alice-events, alice-fault
alice-ai        ──► alice-core, alice-resources, alice-tools, alice-fault
alice-voice     ──► alice-platform, alice-core
alice-platform  ──► alice-core (внешних зависимостей от домена нет)
```

Ключевое свойство: `alice-platform` ничего не знает о домене, а
`alice-ui` не собирает runtime сам — это делает `alice-runtime`.

## 3. Единая точка сборки

`alice-runtime::Runtime::prepare` собирает: конфигурацию и журнал, память,
профиль ресурсов, инструменты (базовые + зрение + автономия) и агента.
`alice-ui` и `alice-cli` получают уже собранный runtime, а не строят свой.

## 4. Найденные архитектурные дубликаты и расхождения

| Что | Где | Класс | Решение |
|---|---|---|---|
| Путь к `memory.sqlite` | было в `alice-ui` и в `alice-cli` | дубликат | устранён в `alice-runtime` (ADR-0015) |
| Разбор профиля ресурсов (`quality`) | было в два места | дубликат | устранён в `alice-runtime` |
| Агентская логика (`SYSTEM_PROMPT`, цикл инструментов) | был в `alice-ui` | дубликат по слою | перенесён в `alice-runtime` |
| DPI-awareness процесса | вызывается только в захвате экрана | расхождение | **исправлено** (этап 20): `prepare_process()` в начале `main`, состояние читается из системы |
| Формат списка окон в `screen.see` | «Заголовок [активно]» | расхождение | **исправлено** (этап 20): одна функция `window_lines` |
| Permission Engine | распределён между `alice-security`, `ToolContext` и preflight | дубликат логики | этап B/C: единая матрица |

## 5. Платформенные адаптеры

- Windows: полноценно (`win32.rs` — единственный модуль с `unsafe`).
- Linux: `linux/mod.rs` отдаёт честные `Unavailable` для окон, ввода,
  захвата, UIA, OCR и речи.
- Парность Windows/Linux не проверена — это требование §6.5 и этапа L.

## 6. Внешние процессы

- `llama-server` (llama.cpp) — задание Windows с `KILL_ON_JOB_CLOSE`
  (`alice-ai/src/job.rs`) плюс уборка зависших экземпляров.
- Python-воркеры (`services/`): UIA, браузер, ASR; запускаются по запросу
  и не должны показывать окна консоли.
