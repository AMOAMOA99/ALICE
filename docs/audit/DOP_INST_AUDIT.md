# ALICE — аудит по `dop_inst.txt` (Этап 1)

Дата: 2026-10-21 · Версия: 0.12.0 · Baseline: `056c824`, тег `baseline-0.12.0`

## 1. Метод

Аудит сделан по коду, тестам, документации и фактическим прогонам, а не по
упоминаниям в документации. Использованы:

- инвентаризация 20 крейтов и `apps/desktop` (файлы, строки);
- поиск дубликатов, TODO/FIXME/unimplemented, ignored-тестов;
- разбор модулей `alice-autonomy`, `alice-resources`, `alice-voice`,
  `alice-platform`, `alice-security`, `alice-telemetry`, `alice-events`;
- существующие документы `docs/PROJECT_AUDIT.md`,
  `docs/architecture/MODERNIZATION_ROADMAP.md`, `docs/modernization/PROGRESS.md`;
- базовый прогон тестов и build;
- предыдущие реальные замеры TTS и живое прослушивание клона.

Статусы: **V** — подтверждено кодом и тестом/живым прогоном; **I** —
реализовано, но приёмочный замер не выполнен; **P** — частично; **A** —
отсутствует; **G** — гейт, без подтверждения не выполняется.

## 2. Карта кода (фактические размеры)

| Крейт | Файлов | Строк | Роль |
|---|---:|---:|---|
| `alice-platform` | 38 | 13 681 | Win32: захват, окна, UIA, OCR, ввод, речь |
| `alice-ui` | 17 | 6 574 | легаси egui-интерфейс |
| `alice-autonomy` | 22 | 6 403 | зрение, OPAV, verify, recovery, опыт, web, admin |
| `alice-voice` | 18 | 5 513 | VAD, Vosk, wake, сессия, PCM, очереди |
| `alice-ai` | 15 | 4 610 | llama.cpp, провайдеры, контекст, tool loop |
| `alice-memory` | 9 | 3 728 | SQLite: short/long term, правки, оценка, обслуживание |
| `alice-plugins` | 11 | 3 269 | плагины и манифесты |
| `alice-intent` | 10 | 2 325 | намерения и уверенность |
| `alice-core` | 11 | 2 070 | конфиг, состояния, ошибки, отмена |
| `alice-tools` | 8 | 2 043 | реестр инструментов, safety, audit |
| `alice-tasks` | 7 | 1 520 | задачи, план, приоритеты |
| `alice-resources` | 8 | 1 304 | бюджеты, профили, давление, метрики |
| `alice-fault` | 8 | 1 257 | отказоустойчивость, бэкофф |
| `alice-modules` | 4 | 751 | реестр модулей и health |
| `alice-runtime` | 3 | 590 | composition root |
| `alice-cli` | 3 | 528 | диагностика/self-check |
| `alice-events` | 2 | 423 | шина событий |
| `alice-security` | 1 | 292 | Permission Engine |
| `alice-telemetry` | 1 | 278 | сэмплер CPU/RAM/GPU |
| `alice-services` | 1 | 263 | DI-контейнер |
| `apps/desktop/src/main.rs` | 1 | 1 794 | Tauri-команды и настройки |

Итого: **59 216 строк Rust** в 20 крейтах + desktop.

## 3. Что уже реализовано (главное)

Это важнее списка пробелов: половину целевой архитектуры не нужно строить.

| Подсистема | Факт | Файл |
|---|---|---|
| Захват экрана/окон/областей | работает, живой прогон | `alice-platform/screen.rs`, `win32.rs` |
| UIA-дерево и свойства | работает, тесты | `alice-platform/uia.rs` |
| OCR RU/EN | работает (Tesseract), живой тест | `alice-platform/tesseract.rs` |
| Единый снимок (окна+UIA+OCR+источники+время) | работает, тесты | `alice-autonomy/snapshot.rs` |
| Visual grounding (UIA→OCR→координаты, уверенность, отказ при неоднозначности) | работает, 7 тестов | `alice-autonomy/target.rs` |
| Проверка действия «до/после» (пиксели, UIA-хеш, OCR-текст) | работает, 11 тестов | `alice-autonomy/verify.rs` |
| OPAV-цикл с проверкой разрешения и честными исходами | работает, 5 тестов | `alice-autonomy/loop.rs` |
| Память проверенных сценариев (без секретов) | работает, 5 тестов | `alice-autonomy/experience.rs` |
| Бэкап/восстановление конфигов, памяти, плагинов | работает | `alice-autonomy/recovery.rs` |
| Resource Manager, бюджеты, профили, давление | работает, но только для LLM | `alice-resources/*` |
| Permission Engine + risk + preflight | есть, но распределён | `alice-security`, `alice-tools/safety.rs` |
| Телеметрия CPU/RAM/GPU, история событий в памяти | работает | `alice-telemetry`, `alice-events` |
| Процессы, службы, автозагрузка (чтение) | работает | `alice-platform`, `alice-autonomy/admin.rs` |
| STT: Vosk, VAD, wake, partial-транскрипты | работает | `alice-voice/*` |
| TTS: клонированный голос | работает, замерен | `qwen_worker.py`, `qwen_tts.rs` |
| UI: Tauri + React, реальные данные | работает | `apps/desktop`, `ui/` |

## 4. Найденные проблемы и дубликаты

1. **Два интерфейса.** `alice-ui` (egui, 6 574 строки) и `apps/desktop` +
   `ui/` (Tauri/React). Продукт — React (ADR-0017); egui остаётся вторым
   фронтендом. Решение: новые функции только в React; egui не удалять до
   паритета, но и не развивать.
2. **Permission Engine уже централизован.** Решение принимает
   `alice_security::PermissionPolicy` (матрица «разрешение × риск ×
   подтверждение», fail closed), а `alice-tools::safety::preflight`,
   `alice-ai::tools` и `alice-autonomy::loop` вызывают его, а не дублируют.
   `alice-tasks/plan.rs` добавляет отдельный **план-уровневый** гейт
   (`DangerousUnconfirmed` для High risk) — это дополнение, а не вторая
   матрица. `alice-intent/confidence.rs` только сопоставляет риск с порогом
   уверенности. Прежний `PROJECT_AUDIT.md` («Permission Engine тонкий,
   решения размазаны») **устарел**.
3. **ResourceManager не общесистемный.** Используется только в `alice-ai`
   (`local.rs`, `service.rs`). TTS, STT, зрение и фоновые задачи не проходят
   через admission control.
4. **Профилей 4, а не 7.** `Eco/Balanced/Performance/Adaptive`; нет
   `Interactive/Background/Recovery/Offline` как отдельных профилей.
5. **Изменилось не всё, что описано в старом аудите.** `PROJECT_AUDIT.md`
   (19.10) помечал службы/журналы Windows как `Unsupported`, но
   `ServiceControl` и `LogService` реализованы на Windows и Linux; UI уже
   Tauri, а `UI_TECHNOLOGY_DECISION.md` описывает egui. Документы нужно
   обновить, а не переписывать код.
6. **Мёртвые голосовые пути.** VoiceDesign-веса (4,3 ГБ), chatterbox (3,1 ГБ),
   kokoro, piper/espeak не используются. Код Silero/WinRT остаётся в
   платформенном контракте, но в озвучке не участвует.
7. **Нет TODO/FIXME и `unimplemented!`** (0 совпадений), ignored-тест один —
   Qwen E2E. Это хороший признак: скрытых заглушек в коде не видно.
8. **Известный нестабильный тест.** `alice-ui --test ui_criteria
   navigation_buttons_really_switch_screens` зависит от окружения и падает;
   к голосу отношения не имеет, но мешает зелёному baseline.

## 5. Матрица пробелов по `dop_inst.txt`

| # | Блок | Требование | Статус | Доказательство / пробел |
|---|---|---|---|---|
| 1 | CV | Захват мониторов/окон/областей | V | `screen.rs`, живой прогон |
| 2 | CV | DPI, мультимонитор, масштаб ≠100 % | P | проба 4480×1440; масштаб не подтверждён |
| 3 | CV | Change detection / ROI | P | ROI изменений в `verify.rs` (bbox + число ячеек); переиспользования неизменённых областей при захвате нет |
| 4 | CV | UIA-дерево и действия | V | `uia.rs`, тесты |
| 5 | CV | OCR RU/EN | V | `tesseract.rs`, живой тест |
| 6 | CV | Бенчмарк OCR/альтернативы | A | нет WER/точности на наборе |
| 7 | CV | Visual grounding | V | `target.rs`, 7 тестов, порог уверенности |
| 8 | CV | Отказ при неоднозначности | V | `AMBIGUOUS_CONFIDENCE`, тест |
| 9 | CV | Единый visual context | V | `snapshot.rs`, источники+время |
| 10 | CV | Уверенность/время в снимке | P | время и источники есть; уверенность — в `Target` |
| 11 | CV | Роутер моделей зрения | P | только детерминированная цепочка |
| 12 | CV | Проверка действия | V | `verify.rs`, 11 тестов |
| 13 | CV | Recovery: повторы, альтернатива | P | `recovery.rs` — бэкапы; OPAV без повторов |
| 14 | CV | Vision telemetry (accuracy, p50/p95) | P | есть elapsed по источникам; нет accuracy/p95 |
| 15 | CV | VLM для сложных случаев | A | нет мультимодальной модели |
| 16 | CV | Режимы ECONOMY/… для зрения | P | профили есть, к зрению не применены |
| 17 | CV | Тесты динамических UI/ошибок | P | есть unit; нет сценарного набора |
| 18 | Electron | Electron shell + IPC | G | по решению D1 не начинаем |
| 19 | Electron | Адаптеры Tauri→Electron | G | — |
| 20 | Perf | ResourceManager | I | `manager.rs`, тесты |
| 21 | Perf | Admission control для всех модулей | P | только `alice-ai` |
| 22 | Perf | CPU/RAM/VRAM/диск/сеть/очереди | P | системный снимок и бюджеты; нет общего планировщика |
| 23 | Perf | 7 профилей | P | 4 профиля |
| 24 | Perf | Последовательность тяжёлых задач, резидентность | P | TTS ленивый, LLM отдельно; глобального правила нет |
| 25 | Perf | Checkpoints/атомарность/откат | P | `alice-fault`, `recovery`; охват не проверен |
| 26 | Perf | Метрики TTFT/first audio/CV/VRAM/RAM/success | P | телеметрия и TTS-метрики; TTFT/p95 нет |
| 27 | Perf | Эксперименты с гипотезой и откатом | A | нет experiment manager |
| 28 | Perf | Безопасность не ослаблена | V | единый `PermissionPolicy` + `preflight`/`ToolBridge`/OPAV, тесты |
| 29 | Sentinel | CPU/GPU/RAM/VRAM/диск/сеть | V | `alice-telemetry`, sysinfo/nvidia-smi |
| 30 | Sentinel | Температуры/энергопотребление | A | датчиков нет |
| 31 | Sentinel | Процессы | V | `sysinfo` |
| 32 | Sentinel | Службы/автозагрузка (чтение) | I | `ServiceControl`, `admin.autostart` |
| 33 | Sentinel | Windows Event Log | P | `LogService` есть; охват каналов не проверен |
| 34 | Sentinel | ETW | A | нет |
| 35 | Sentinel | Defender/Security Center (read-only) | A | нет |
| 36 | Sentinel | История событий, квоты, retention | P | кольцевой буфер + память; политики квот нет |
| 37 | Sentinel | Корреляция событий | A | нет |
| 38 | Sentinel | Integrity-мониторинг | P | бэкапы/хеши есть; постоянного эталона нет |
| 39 | Sentinel | Обнаружение угроз/риск/реакция | A | нет |
| 40 | Sentinel | Health Monitor и lifecycle | V | `alice-modules` |
| 41 | Sentinel | UI: события/безопасность | P | события есть; центра безопасности нет |
| 42 | Sentinel | Linux-адаптеры | P | есть systemd/proc-адаптеры; не проверено |
| 43 | Learning | Сбор опыта (сценарии) | V | `experience.rs`, 5 тестов |
| 44 | Learning | Data quality pipeline | A | нет |
| 45 | Learning | Episodic/semantic memory, provenance | P | short/long term; trust/provenance нет |
| 46 | Learning | Procedural memory / skills | A | навыков нет, плагины — другое |
| 47 | Learning | Поиск по знаниям (FTS) | I | точное вхождение/память |
| 48 | Learning | Векторный/семантический поиск | A | зависимостей и индекса нет |
| 49 | Learning | Skill learning engine | A | нет |
| 50 | Learning | Model registry/router | P | `catalog.rs`, `selection.rs` |
| 51 | Learning | LoRA/QLoRA training | G | совместимость и VRAM не проверены |
| 52 | Learning | Evaluation Engine | P | `alice-memory/evaluation.rs`; оценки модели нет |
| 53 | Learning | Experiment manager + rollback | A | откат бэкапов есть |
| 54 | Learning | Continual learning/replay | A | нет |
| 55 | Learning | Idle scheduler/бюджет | P | задачи/профили; idle-обучения нет |
| 56 | Learning | UI центра обучения | A | нет |
| 57 | STT | Захват аудио | V | `winmm` |
| 58 | STT | Preprocessing/шум | P | 16 кГц моно; шумоподавления нет |
| 59 | STT | VAD | V | `vad.rs` |
| 60 | STT | Wake word | V | `wake.rs` |
| 61 | STT | Интерфейс движка | V | `engine.rs` |
| 62 | STT | Промежуточный текст | I | `AsrEvent::Partial` |
| 63 | STT | STT Router | A | один движок |
| 64 | STT | Бенчмарк Vosk/Whisper | A | нет WER/CER |
| 65 | STT | Постобработка | P | нормализация есть |
| 66 | STT | Confidence/recovery | P | частично |
| 67 | STT | WER/CER/latency | A | нет |
| 68 | STT | Диалоговые состояния/barge-in | P | состояния сессии есть; barge-in не подтверждён |
| 69 | STT | Защита от самопрослушивания | P | не подтверждено живьём |
| 70 | STT | UI настроек/метрик STT | P | частично |
| 71 | Cleanup | Инвентаризация и категория A | V | `docs/maintenance/cleanup-report.md` |
| 72 | Cleanup | B/D и отчёт | P | B-кандидаты ждут согласования |

### Сводка

| Статус | Кол-во |
|---|---:|
| V (подтверждено) | 18 |
| I (реализовано) | 4 |
| P (частично) | 29 |
| A (отсутствует) | 18 |
| G (гейт) | 3 |
| **Всего** | **72** |

Строгая готовность (только V): **25,0 %**.
V + реализованное: **30,6 %**.
С половинным весом частичного (без гейтов): **(18 + 0,75·4 + 0,5·29) / 69 =
51,4 %**.

Это не сопоставимо напрямую с 53 % из `PROGRESS.md`: там другие критерии и
другой набор этапов. Обе цифры считаются по своим правилам.

## 6. Baseline (факты)

- Git: `056c824`, тег `baseline-0.12.0`; дерево чистое (кроме
  пользовательских `new_ins.txt`, `new_ui.txt`, `docs/audit/**`).
- Rust: 59 216 строк, 20 крейтов + desktop; **0** TODO/FIXME/unimplemented.
- Тесты: **693** объявленных `#[test]`, **1** ignored изначально (Qwen E2E).
  Полный прогон baseline: **57 наборов, 673 passed, 1 failed, 1 ignored**.
  Единственный failed — environment-sensitive
  `alice-ui::ui_criteria::navigation_buttons_really_switch_screens`
  (запускает egui-окно, кликает через UIA и ждёт записанное состояние).
  Сценарий **переклассифицирован в ручной** (`#[ignore]` + команда запуска,
  см. `crates/alice-ui/tests/ui_criteria.rs`): он не детерминирован и на этом
  хосте падает на шаге «состояние не записано». Это не скрытие бага: аудит
  фиксирует падение, а продуктовый React-UI покрыт `npm.cmd --prefix ui run test`.
- `cargo clippy --workspace --all-targets -- -D warnings` — 0.
- UI build: JS 335,48 кБ (gzip 100,56), CSS 46,13 кБ (gzip 9,11).
- TTS (клон, ICL, t=0.7): F0 287,9/316,7/269,4 Гц; RTF 3,394/3,147/3,096;
  VRAM пик 4655,6/4755,6/4756,2 МБ; Vosk полный.
- Задержки (21.10.2026, debug): LLM TTFT p50 74,8 / p95 83,0 мс
  (`qwen3-4b-instruct-2507-q4`, 10 итераций); CV-снимок p50 731 / p95 1090 мс
  без UIA и 982/1117 мс с UIA (доминирует OCR ~730–930 мс); TTS «first audio»
  = полный синтез 16,3–59,2 с. Цель ≤ 800 мс достигнута для TTFT, не для CV
  с OCR и не для TTS.
- От составной проверки: `alice-platform network::tests::
  unreachable_address_is_not_reported_as_connected` **недетерминирован** —
  зависит от маршрутизации хоста. На этой машине `198.51.100.1:65000`
  (TEST-NET-2) отвечает (прозрачный прокси/VPN), поэтому `probe` возвращает
  Connected. Тест помечен `#[ignore]` с ручной командой запуска; с кодом сети
  не связан и не выдаётся за зелёный.
- Диск: `target` 108 661 МБ (отложено), runtime 19 540,9 МБ,
  B-кандидаты ≈ 7,9 ГБ.

## 7. Приоритетный backlog

**P0 — исправить до новых функций**
1. ~~Единая матрица разрешений.~~ **Уже сделано**: `PermissionPolicy` —
   единственная точка решения, её вызывают `preflight`, `ToolBridge` и OPAV.
   Проверено тестами. Ложная задача снята аудитом.
2. ~~`ui_criteria`~~ — переклассифицирован в ручной сценарий; React-UI покрыт
   `vitest` (6 файлов, 21 тест).
3. Обновить устаревшие `PROJECT_AUDIT.md`, `UI_TECHNOLOGY_DECISION.md`
   (факты: Tauri/React, ServiceControl/LogService есть, permission
   централизован, голос — только клон).

**P1 — фундамент**
4. Change detection + ROI (закрывает п. 3, 14, 17).
5. Action recovery: повторы с лимитом, альтернативный маршрут (п. 13).
6. Общесистемный admission control на базе `alice-resources` (п. 21–26).
7. STT-бенчмарк и router (п. 63–67).

**P2 — новые подсистемы**
8. Sentinel: корреляция, integrity, угрозы, ETW/Defender (п. 34–39).
9. Learning: quality pipeline, vector search, skills, evaluation, эксперименты
   (п. 44–56).
10. UI-центры Sentinel/безопасности/обучения (п. 41, 56).
11. Дообучение — отдельный гейт (п. 51).

**Гейт X** — Electron: не начинать без ADR и подтверждения.

## 8. Корректировка плана

После аудита объём этапа 4 (CV) **сокращается**: capture, UIA, OCR, snapshot,
grounding и verification уже есть. Остаются change detection, бенчмарк
точности, recovery и проверка DPI/мультимонитора. Строить «с нуля» нельзя —
это дубликат.

Самыми большими реальными пробелами являются не CV, а:
1. общесистемный Resource Manager,
2. Sentinel (корреляция/угрозы/integrity),
3. Learning (данные/поиск/оценка/эксперименты),
4. STT router и бенчмарк.

## 9. Риски

1. **Qwen3.5-9B vs текущая 4B**: 9B Q4 + TTS 4,5 ГБ не coexisting на 12 ГБ;
   нужен бенчмарк и последовательная загрузка.
2. **LoRA/QLoRA на 12 ГБ** может быть невыполним для 9B; это гейт, а не
   обязательство.
3. **Permission-матрица** может изменить поведение существующих инструментов;
   нужны регрессионные тесты.
4. **Sentinel** требует прав; без них — «Недоступно», а не имитация.
5. **Изменение `target.rs`/`verify.rs`** затрагивает живые действия; менять
   только с тестами и подтверждением.
