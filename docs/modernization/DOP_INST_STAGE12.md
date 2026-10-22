# Этап 12 — регрессия, нагрузка, отказы, утечки, отмена

Дата: 2026-10-22 · Версия: 0.12.0

Статус: **~55 %**. Ниже — только то, что реально проверено, и явно
помеченные пробелы. Полный `cargo test --workspace` не перезапускался по
решению пользователя; общие цифры не подтверждены.

## 1. Регрессия (lib-тесты всех крейтов)

Прогон `cargo test -p <crate> --lib --quiet` по 18 крейтам:

| Крейт | Результат |
|---|---|
| alice-core | 43 passed |
| alice-ai | 58 passed |
| alice-memory | 39 passed, 1 ignored (бенчмарк) |
| alice-events | 28 passed, 1 ignored (нагрузка) |
| alice-resources | 30 passed |
| alice-voice | 66 passed |
| alice-platform | 121 passed, 2 ignored |
| alice-autonomy | 73 passed |
| alice-tasks | 22 passed |
| alice-runtime | 8 passed |
| alice-fault | 13 passed |
| alice-intent | 33 passed |
| alice-modules | 0 тестов (lib) |
| alice-plugins | 21 passed |
| alice-security | 8 passed |
| alice-services | 7 passed |
| alice-telemetry | 3 passed |
| alice-tools | 10 passed |
| **Итого** | **583 passed, 0 failed, 4 ignored** |

Также: `clippy -p alice-memory -p alice-events -p alice-resources --all-targets
-- -D warnings` — чисто; `cargo check -p alice-desktop` — успешно;
`npm --prefix ui run build` — успешно; `vitest` — 6 файлов, 21 passed.

Пробел: `cargo test --workspace` (интеграционные `tests/` всех крейтов,
`alice-ui`, `alice-cli`) не перезапускался; полные цифры не подтверждены.

## 2. Нагрузка

- `search_benchmark_fts_vs_scan` (`#[ignore]`): 5000 записей, 100 итераций,
  FTS5 0,124/0,137 мс против LIKE 1,118/1,231 мс (медиана/p95), ≈9x.
- `EventStore` квота: тест `quota_prunes_oldest` — при превышении `max_events`
  удаляются самые старые записи.
- Нагрузочный `load_quota_keeps_store_bounded` (`#[ignore]`): 20 000 вставок,
  квота 1 000 — **985 мс, ≈20 300 событий/с**, в хранилище осталось ровно
  1 000, `pruned = 19 000`. Запуск:
  `cargo test -p alice-events load_quota -- --ignored --nocapture`.
- `Correlator` ограничен `max_events` (не менее 16), старые события вытесняются.

Пробел: длительная нагрузка (минуты/часы), параллельные TTS+LLM+CV, 10k+
событий в живом приложении не прогонялись.

## 3. Отказы

Проверенные ветки (по коду и unit-тестам):

- ресурсный гейт TTS: `Denied` → явная ошибка, без падения;
- отсутствие Qwen3-TTS Base → явная ошибка «другого голоса нет»;
- пустой текст синтеза → ошибка без запуска модели;
- отключённая категория памяти (`Domain`) → `DbError`, запись не создаётся;
- повреждённый файл БД (`open_rejects_garbage_file`) → ошибка открытия, без
  паники; файл после отказа удаляется;
- откат правила при ухудшении качества (`evaluate_rule_from_corrections`);
- навык нельзя одобрить не из состояния `Tested`.

Пробел: сценарии «диск заполнен», «БД заблокирована другим процессом»,
«внезапное завершение во время записи» не воспроизводились.

## 4. Утечки

- `MetricsLedger::MAX_POINTS = 512`: при переполнении вытесняются самые
  старые точки; тест `ledger_is_bounded_for_long_sessions`.
- `EventStore`: квота `max_events` + retention `max_age`.
- `Correlator`: окно по времени и пределу событий.
- Ресурсные хендлы: `repeated_open_close_releases_file_handles` — 30 циклов
  «открыть → записать → закрыть → удалить файл» на Windows; удаление
  доказывает, что соединение и файловые хендлы освобождены.

Пробел: измерение RSS на длинном прогоне (соак-тест) не выполнялось;
`target/` на диске не удаляется во время разработки (решение пользователя).

## 5. Отмена

- `synthesize_speech`: `spawn_blocking` → при ошибке join возвращается
  «Синтез прерван», слот тяжёлой задачи освобождается
  (`mark_stopped`) независимо от исхода.
- `EventBus`: подписки с ограниченной ёмкостью, при переполнении не растут
  бесконечно.

Пробел: настоящая отмена TTS/LLM по кнопке (abort) не реализована и не
проверялась.

## 6. Платформы

- Windows 11: сборка desktop (`cargo check`), UI (`npm build`) и точечные
  тесты проходят на текущей машине.
- Linux: окружения нет, ничего не проверялось.

## Что нужно для закрытия этапа

1. Полный `cargo test --workspace` (после согласования с пользователем).
2. Соат-тест: 30–60 минут с периодическим TTS/CV/поиском, замер RSS.
3. Воспроизведение отказов диска/БД.
4. Живой сценарий Windows 11 end-to-end; Linux — при наличии окружения.
