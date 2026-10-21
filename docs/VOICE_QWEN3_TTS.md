# A.L.I.C.E. — Qwen3-TTS VoiceDesign

Дата: 2026-10-21 · Статус: полный WAV-синтез работает, true streaming и
low-latency цели **не** достигнуты. Связанные документы:
[`VOICE_NATURALNESS_PLAN.md`](VOICE_NATURALNESS_PLAN.md), ADR-0018, ADR-0014.

## 1. Зачем

Silero v5_5 остаётся надёжным русским движком, но его тембр и интонация
ограничены моделью и SSML. Цель — локальный чувственный женский голос,
который создаётся **по текстовому описанию**, а не клонированием чужой
записи. Основной кандидат — `Qwen3-TTS-12Hz-1.7B-VoiceDesign`; Silero
сохраняется как резерв и не удаляется.

Что проверено по файлам модели (не по рекламным обещаниям):

| Параметр | Факт |
|---|---|
| Репозиторий | `Qwen/Qwen3-TTS-12Hz-1.7B-VoiceDesign` (ModelScope) |
| Лицензия | Apache-2.0 (`README.md`, строка `license: apache-2.0`) |
| Языки | 10, включая русский и английский (`config.json`, `codec_language_id`) |
| Режим | `tts_model_type: voice_design` — описание голоса текстом |
| Основные веса | `model.safetensors` — 3 833 402 552 байта |
| Speech tokenizer | `speech_tokenizer/model.safetensors` — 682 293 092 байта |
| Частота | 24 000 Гц (`speech_tokenizer/config.json`) |
| Кадровая частота | 12.5 Гц (`encoder_config._frame_rate`) |

Модель скачана в
`%LOCALAPPDATA%\ALICE\runtime\qwen3tts\Qwen3-TTS-12Hz-1.7B-VoiceDesign`.
HuggingFace CDN на этом хосте нестабилен, поэтому использован ModelScope;
воркер работает офлайн (`HF_HUB_OFFLINE=1` и т. п.).

## 2. Архитектура

```
React «Голос»
   │ Tauri-команды: voice_settings / set_voice_setting / synthesize_speech
   ▼
apps/desktop (Rust)
   ├─ engines_for(): qwen3-tts → silero → winrt/sapi
   ├─ QwenSpeechService (alice-platform)
   │     ├─ ленивый запуск Python-воркера
   │     ├─ таймауты, отмена через taskkill, метрики
   │     └─ base64 → WAV, проверка RIFF/WAVE
   └─ SileroSpeechService / WinRT — резерв
   ▼
services/voice/qwen_worker.py (venv qwen3tts, CUDA)
   ├─ Qwen3TTSModel.from_pretrained(local, bf16, sdpa, cuda:0)
   ├─ generate_voice_design(text, instruct, language)
   ├─ кэш WAV по SHA-256(text, instruct, язык, параметры)
   └─ VRAM budget, OOM, состояние, метрики
```

Ключевые файлы:

- `services/voice/qwen_worker.py` — воркер и JSON-протокол;
- `services/voice/qwen_smoke.py` — реальный прогон RU/EN с сохранением WAV;
- `services/voice/test_qwen_worker.py` — быстрые тесты без загрузки torch;
- `crates/alice-platform/src/windows/qwen_tts.rs` — Rust-адаптер;
- `crates/alice-platform/src/traits.rs` — `SpeechRequest.language/instruct`;
- `apps/desktop/src/main.rs` — выбор движка, настройки, команды;
- `ui/src/pages/SystemPages.tsx` — панель «Голос»;
- `ui/src/lib/types.ts`, `ui/src/lib/bridge.ts` — контракты.

### UTF-8 в JSON-протоколе

Это отдельный дефект, который сначала выглядел как «нестабильная модель»:
Python на Windows по умолчанию читал stdin в `cp1251`, а Rust и пробники
писали UTF-8. Русский текст превращался в мусор, модель отвечала длинным
бредом, Vosk не распознавал ничего. Rust всегда ставил
`PYTHONUTF8=1`/`PYTHONIOENCODING=utf-8`, поэтому приложение было защищено;
пробники — нет. Воркер теперь принудительно вызывает
`reconfigure(encoding="utf-8")` для stdin/stdout/stderr. После фикса те же
фразы дали полный Vosk и нормальную длительность (см. §5). Любой новый
пробник обязан либо задавать эти переменные, либо полагаться на
перенастройку воркера.

### Подготовка текста

Перед моделью воркер делает четыре шага:

1. `_plain_text` убирает SSML/HTML, не меняя смысл.
2. `_normalize_for_tts` заменяет **только известное имя** `A.L.I.C.E.` /
   `Alice` на `Алиса` для русского текста. Остальная латиница не
   транслитерируется: технические термины должны остаться собой.
3. `_split_for_qwen` режет **только длинный** текст (по умолчанию > 240
   символов) по границам предложений и склеивает фрагменты с паузой 100 мс.
   Обычная фраза на ~100 символов остаётся одним запросом. Порог
   настраивается `ALICE_QWEN3_MAX_CHARS`. Чанкинг ≤ 60 символов тоже
   проверен: русский текст 104 символа дал 12.2 с и полный Vosk, но это
   больше запросов и выше риск разного тембра, поэтому дефолт — 240.
4. Русский текст получает **русскую** style-инструкцию чувственного профиля.
   Английская инструкция «Speak English» в пробе провоцировала английскую
   речь/мусор; язык речи задаётся отдельным параметром, но инструкция тоже
   влияет. Русское описание профиля — резерв, если поле RU-инструкции пустое.

Риск чанкинга: VoiceDesign сэмплирует голос на каждый вызов, поэтому тембр
между фрагментами длинного текста может отличаться. Для фразы ≤ 240 символов
этот риск не возникает, потому что запрос один. Склейка длинного текста
проверяется прослушиванием; до проверки нельзя утверждать, что она звучит как
один голос.

### Выбор движка

`tts_engine` в `ui-state.txt`:

| Значение | Поведение |
|---|---|
| `auto` (по умолчанию) | Qwen, если модель и Python-окружение найдены; иначе Silero; иначе WinRT/SAPI |
| `qwen` | Qwen; при ошибке — Silero/WinRT, причина видна в состоянии |
| `silero` | Только Silero → WinRT/SAPI, Qwen не запускается |

Qwen выбирается на **каждый запрос**, поэтому переключение не требует
перезапуска окна. Исключение: если модель установлена после старта Command
Center, экземпляр Qwen создаётся только при следующем запуске.

`available()` проверяет файлы модели и Python, но не CUDA; первый синтез может
упасть и честно переключиться на Silero.

### Отмена и очередь

Rust синтезирует фразы последовательно и владеет очередью. Отмена убивает
Python-процесс (`taskkill /PID … /T /F`), а не ждёт завершения CUDA: иначе
«замолчи» зависело бы от длины генерируемого аудио. Следующий синтез лениво
загружает модель заново — осознанная плата за реальную отмену.

## 3. Установка

Системный Python 3.14 и системный `torch` (CPU) не используются. Нужен
отдельный venv с CUDA-сборкой:

```powershell
$runtime = Join-Path $env:LOCALAPPDATA 'ALICE\runtime'
$venv = Join-Path $runtime 'venvs\qwen3tts'
python -m venv $venv
$py = Join-Path $venv 'Scripts\python.exe'
& $py -m pip install --upgrade pip
& $py -m pip install torch==2.11.0+cu130 torchaudio==2.11.0+cu130 `
    --index-url https://download.pytorch.org/whl/cu130
& $py -m pip install transformers==4.57.3 accelerate==1.12.0 `
    librosa soundfile einops sox onnxruntime
# qwen-tts ставится из официального исходника без gradio:
& $py -m pip install --no-deps --no-build-isolation <путь-к-qwen3tts_src>
```

Проверка CUDA:

```powershell
& $py -c "import torch; print(torch.__version__, torch.cuda.is_available(), torch.cuda.get_device_name(0))"
```

Ожидаемо: `2.11.0+cu130 True NVIDIA GeForce RTX 3060`.

Веса можно скачать с ModelScope:

```powershell
$base = 'https://modelscope.cn/api/v1/models/Qwen/Qwen3-TTS-12Hz-1.7B-VoiceDesign/repo?Revision=master&FilePath='
$root = Join-Path $runtime 'qwen3tts\Qwen3-TTS-12Hz-1.7B-VoiceDesign'
curl.exe -L -C - --fail --retry 8 -o "$root\model.safetensors" `
    ($base + [uri]::EscapeDataString('model.safetensors'))
curl.exe -L -C - --fail --retry 8 -o "$root\speech_tokenizer\model.safetensors" `
    ($base + [uri]::EscapeDataString('speech_tokenizer/model.safetensors'))
```

Конфиги (`config.json`, `generation_config.json`, `tokenizer_config.json`,
`vocab.json`, `merges.txt`, `preprocessor_config.json`,
`speech_tokenizer/config.json` и др.) должны лежать рядом с весами.

### Ограничение по VRAM

По умолчанию воркер резервирует не более **8 ГБ** из 12 ГБ RTX 3060
(`ALICE_QWEN3_VRAM_GB`). Это оставляет память LLM, CV и мониторингу. Бюджет
применяется через `torch.cuda.set_per_process_memory_fraction`; при OOM
воркер выгружает модель и возвращает ошибку `oom`, после чего desktop честно
переключается на Silero.

## 4. Настройки

`%LOCALAPPDATA%\ALICE\ui-state.txt`:

| Ключ | Смысл |
|---|---|
| `voice_profile` | русское описание чувственного голоса; резервная RU-инструкция |
| `voice_instruct` | общая английская инструкция VoiceDesign |
| `voice_instruct_ru` | русская style-инструкция; по умолчанию чувственный профиль |
| `voice_instruct_en` | английская style-инструкция |
| `voice_language` | `auto`, `ru`, `en` |
| `tts_engine` | `auto`, `qwen`, `silero` |
| `speed`, `pitch` | темп и тон Silero (Qwen их не использует) |
| `volume` | громкость 0.0–1.0 (масштабирование сэмплов) |
| `voice` | автоозвучка ответов: `1`/`0` |
| `voice_name` | голос Silero (`xenia`, `kseniya`, `baya`) |

Профиль A.L.I.C.E.: взрослый чувственный женский голос, мягкий бархатистый
средне-низкий тембр, спокойная уверенная плавная манера, лёгкая интимность и
игривость без театральности, без шёпота и металла. Это текст для человека и
резервная инструкция; фактическая RU-инструкция по умолчанию передаёт те же
требования модели.

Кэш WAV ключуется отпечатком модели, языком, температурой, лимитом токенов,
громкостью, **текстом инструкции**, текстом фразы и порогом чанкинга
`MAX_QWEN_CHARS`. Поэтому изменение профиля, инструкции или порога не
возвращает старое аудио, а создаёт новый вариант. Версионирование профиля —
это версионирование его текста в `ui-state.txt`, а не отдельная база.

Переменные окружения воркера:

| Переменная | По умолчанию | Назначение |
|---|---|---|
| `ALICE_QWEN3_TTS` | `%LOCALAPPDATA%\ALICE\runtime\qwen3tts\Qwen3-TTS-12Hz-1.7B-VoiceDesign` | каталог модели |
| `ALICE_QWEN_PYTHON` | `…\venvs\qwen3tts\Scripts\python.exe` | Python с CUDA |
| `ALICE_QWEN3_VRAM_GB` | `8.0` | бюджет VRAM, ГБ |
| `ALICE_QWEN3_CACHE` | `%LOCALAPPDATA%\ALICE\cache\tts\qwen3` | кэш WAV |
| `ALICE_QWEN3_MAX_CHARS` | `240` | порог чанкинга; меньше — больше фрагментов |
| `ALICE_QWEN3_DISABLE` | — | отключить Qwen |
| `ALICE_QWEN3_DEBUG` | — | traceback в stderr |

## 5. Проверка

Быстрые тесты (без torch и модели):

```powershell
python -m unittest discover -s services\voice -p "test_*.py" -v
```

Реальный прогон RU/EN (загружает модель, пишет WAV и метрики):

```powershell
$py = Join-Path $env:LOCALAPPDATA 'ALICE\runtime\venvs\qwen3tts\Scripts\python.exe'
& $py services\voice\qwen_smoke.py --out docs\audit\voice
```

Rust E2E (по умолчанию пропускается, чтобы обычный `cargo test` не ждал
CUDA):

```powershell
cargo test -p alice-platform qwen_synthesizes_russian_and_english -- --ignored --nocapture
```

Проверка интерфейса:

```powershell
npm.cmd --prefix ui run typecheck
npm.cmd --prefix ui run lint
npm.cmd --prefix ui run test
cargo build -p alice-desktop
```

В панели «Голос» показываются реальные движок, модель, профиль, язык,
резерв, пик VRAM, задержка и RTF. Кнопка «Синтезировать и прослушать»
вызывает настоящий движок; при отказе Qwen срабатывает Silero, а причина
остаётся на экране.

### Реальный прогон 21.10.2026 (чувственный профиль, UTF-8)

Один воркер, GPU свободна, температура 0.7, `ALICE_QWEN3_MAX_CHARS=240`.
`synth_ms` не включает загрузку модели (~4 с).

| Текст | Язык | Аудио | Синтез | RTF | Чанки | Vosk |
|---|---|---:|---:|---:|---:|---|
| исходная фраза, 104 символа | RU | 8.48 с | 23.99 с | 2.83 | 1 | полный, дословно |
| UI-фраза, 91 символ | RU | 7.04 с | 19.58 с | 2.78 | 1 | полный |
| короткая фраза, 61 символ | RU | 5.68 с | 15.74 с | 2.77 | 1 | полный |
| три повтора исходной, 314 символов | RU | 25.14 с | 69.62 с | 2.77 | 2 | полный, три повтора |
| английская фраза, 71 символ | EN | 5.76 с | 16.11 с | 2.80 | 1 | нет EN-модели Vosk |

Пик VRAM в предыдущих прогонах — **4.1–4.7 ГБ** при бюджете 8 ГБ. Это
оставляет запас для LLM/CV, но одновременный инференс LLM в этом прогоне не
измерялся.

**Важно:** Vosk подтверждает разборчивость и полноту текста, но **не**
естественность, тембр, «чувственность» и постоянство голоса. Человек эти WAV
пока не прослушивал. Нельзя писать «голос звучит естественно» на основании
Vosk.

## 6. Ограничения

1. **Нет истинного streaming в v1.** `non_streaming_mode=True`: модель
   возвращает готовый WAV, Rust отдаёт его целиком. Это не потоковый синтез,
   а полный файл. Время до первого звука = времени синтеза (15–24 с для
   короткой фразы), цель ≤ 800 мс не достигнута.
2. **RTF ~2.77–2.83.** 5.7–8.5-секундная реплика синтезируется 15.7–24 с.
   Для быстрого диалога недостаточно. `flash-attn` не установлен; путь
   установки на Windows не проверялся, обязательной зависимостью он не
   является.
3. **Qwen не использует `speed`/`pitch` Silero.** Темп и тембр задаются
   инструкцией; ползунки относятся только к Silero.
4. **Отмена убивает процесс.** Следующий синтез снова загружает модель;
   первый звук после отмены будет дольше.
5. **Первый синтез включает загрузку.** Ленивая загрузка экономит VRAM, но
   первая фраза заметно медленнее последующих; `load_ms` и `synth_ms`
   разделены.
6. **Кэш — по тексту и параметрам.** Одинаковая фраза с тем же профилем
   берётся из кэша; это не «живой» повторный синтез. Источник виден в UI.
7. **Чанкинг длинного текста.** Для > 240 символов воркер синтезирует
   фрагменты отдельно и склеивает с паузой 100 мс. Тембр между фрагментами
   может отличаться; для 314-символьного текста это не прослушано.
8. **Качество голоса субъективно.** Модель может дать металл, лишнюю
   сладость или нестабильный тембр; инструкция — запрос, а не гарантия.
9. **Латиница.** Для русского заменяется только известное имя
   `A.L.I.C.E.`/`Alice` → `Алиса`. Другие латинские термины не
   транслитерируются и могут провоцировать переключение языка.
10. **SoX.** `qwen_tts` импортирует 25Hz-токенизатор, который печатает
    предупреждение об отсутствии SoX. VoiceDesign 12Hz его не использует;
    предупреждение идёт в stderr и не ломает JSON.
11. **Linux не проверен на этом хосте.** Rust-код и воркер не зависят от
    Win32, но CUDA/PyTorch и Tauri/WebKitGTK на Linux требуют отдельной
    сборки и реального прогона. Заявлять поддержку без этого нельзя.

## 7. Соответствие low-latency спецификации

Спецификация требует TTSProvider с `initialize/health_check/synthesize/
stream_audio/cancel/shutdown/get_metrics`, типизированные события,
потоковый конвейер, barge-in, health monitor и целевые задержки. Текущее
состояние:

Отдельно проверен установленный runtime `qwen_tts==0.1.1`. В docstring
`generate_voice_design` написано прямо: `non_streaming_mode=False` «only
simulates streaming text input … rather than enabling true streaming input or
streaming generation» (`qwen_tts/inference/qwen3_tts_model.py`, строки
655–657; то же для `generate` — 513–515). То есть переключение флага не даёт
потоковой генерации аудио. Настоящий `stream_audio` для этого движка нельзя
сделать тонкой обёрткой: нужен другой runtime/API (или модель с потоковым
декодером). Текущий v1 поэтому честно возвращает полный WAV и не выдаёт его
за поток.

| Требование | Факт |
|---|---|
| Отдельный Python-сервис, JSON, таймауты, отмена | есть |
| Ленивая загрузка, VRAM budget, OOM, offline | есть |
| Единый `TTSProvider` с `stream_audio` | **нет**; есть `SpeechService::synthesize/stop` |
| Типизированные TTS-события | частично: `speech` event + `VoiceState`, без полного набора |
| Настоящий streaming | **нет**; полный WAV |
| Barge-in | отмена убивает воркер; потокового прерывания нет |
| Очередь/backpressure | последовательная очередь Rust; без bounded audio queue |
| TTSHealthMonitor | метрики VRAM/RTF/латентности есть; P95/утечек нет |
| Fallback Qwen→Silero | есть, с причиной в состоянии |
| Восстановление Qwen после сбоя | ленивое, без контрольной генерации/backoff |
| UI: провайдер, профиль, VRAM, задержка, fallback | есть |
| Цель P95 first audio ≤ 800 мс | **не достигнута** (секунды) |
| 99% успешных синтезов, длительный тест | не доказано |

Это честный статус: нельзя выдавать текущий полный WAV за потоковый движок
или считать low-latency интеграцию завершённой. Следующий шаг — либо
подтвердить наличие потокового API у выбранного runtime и реализовать
`stream_audio`, либо официально оставить Qwen не-streaming движком с
Silero как быстрым резервом.

## 8. Linux (план, без выдачи за проверенное)

1. Собрать CUDA/PyTorch-окружение под Linux и проверить `torch.cuda`.
2. Запустить воркер с теми же JSON-командами; путь Python задаётся
   `ALICE_QWEN_PYTHON`.
3. Собрать Tauri с WebKitGTK; проверить воспроизведение WAV в webview.
4. Повторить реальный прогон и Vosk; только после этого писать «Linux
   поддерживается».
