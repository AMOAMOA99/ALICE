# A.L.I.C.E. — Qwen3-TTS: клонированный голос

Дата: 2026-10-21 · Версия: 0.12.0 · Решение: ADR-0019

## 1. Зачем

A.L.I.C.E. говорит **только клонированным голосом** — записи-референсом,
которую владелец предоставил сам. VoiceDesign (голос по текстовому описанию)
и резервная озвучка Silero/WinRT из синтеза речи удалены.

Причина — измеренная нестабильность VoiceDesign: при seed 12 одна и та же
инструкция дала F0 217.6 Гц на эталонной фразе, 204.2 Гц на длинной и
**156.5 Гц** на короткой (срыв в другой голос). Скан seed 1/4/5/7/9/10 показал,
что дело в seed, а не в temperature. Клон держит тембр референса на всех
длинах: 287.9 / 316.7 / 269.4 Гц.

Права: клонировать можно только собственный голос, голос с письменным
согласием диктора или голос под свободной лицензией. Голоса третьих лиц,
включая актёров озвучивания персонажей, не клонируются. Движок этого не
проверяет — ответственность лежит на владельце записи и вызывающем коде.

Если Base-модель или файл референса недоступны, синтез возвращает **явную
ошибку**. Другой голос не подставляется.

## 2. Архитектура

```
React «Голос»
   │ Tauri: voice_settings / set_voice_setting / synthesize_speech
   ▼
apps/desktop (Rust)
   ├─ qwen_engine(): единственный движок, без Silero-резерва
   ├─ clone_reference_for(): путь + транскрипт + x-vector из ui-state.txt
   └─ QwenSpeechService (alice-platform)
         ├─ ленивый запуск Python-воркера
         ├─ таймауты, отмена через taskkill, метрики
         └─ base64 → WAV, проверка RIFF/WAVE
   ▼
services/voice/qwen_worker.py (venv qwen3tts, CUDA)
   ├─ Qwen3TTSModel.from_pretrained(Base, bf16, sdpa, cuda:0)
   ├─ create_voice_clone_prompt(ref_audio, ref_text, x_vector_only)
   ├─ generate_voice_clone(voice_clone_prompt=…)
   ├─ кэш WAV по отпечатку модели и референса
   └─ VRAM budget, OOM, состояние, метрики
```

Ключевые файлы:

- `services/voice/qwen_worker.py` — воркер и JSON-протокол;
- `services/voice/qwen_smoke.py` — реальный прогон RU/EN с сохранением WAV;
- `services/voice/test_qwen_worker.py` — быстрые тесты без загрузки torch;
- `crates/alice-platform/src/windows/qwen_tts.rs` — Rust-адаптер;
- `crates/alice-platform/src/traits.rs` — `SpeechRequest.clone` / `VoiceReference`;
- `apps/desktop/src/main.rs` — выбор движка, настройки, команды;
- `ui/src/pages/SystemPages.tsx` — панель «Голос»;
- `ui/src/lib/types.ts` — контракты.

### Режим ICL и x-vector

- **ICL** (`x_vector_only=false`, по умолчанию): промпт несёт тембр и манеру
  речи референса; нужен точный `ref_text`.
- **x-vector** (`x_vector_only=true`): только эмбеддинг говорящего; текст
  референса не нужен, манера речи не переносится.

Промпт говорящего создаётся один раз и переиспользуется между фразами и
чанками. `instruct` и `seed` в режиме клона не используются.

### Кэш

Ключ WAV: отпечаток модели, отпечаток референса (путь + размер + mtime), флаг
x-vector, язык, temperature, лимит токенов, громкость, порог чанкинга
`MAX_QWEN_CHARS` и текст. Подмена референса или транскрипта инвалидирует кэш;
ответ `cached` не выдаётся за новый синтез.

### Отмена

Rust синтезирует фразы последовательно. Отмена убивает Python-процесс
(`taskkill /PID … /T /F`): CUDA-инференс нельзя прервать иначе. Следующий
синтез лениво загружает модель заново.

## 3. Установка

Системный Python и системный CPU-`torch` не используются. Нужен отдельный venv
с CUDA-сборкой:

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
& $py -m pip install --no-deps --no-build-isolation <путь-к-qwen3tts_src>
```

Проверка CUDA:

```powershell
& $py -c "import torch; print(torch.__version__, torch.cuda.is_available(), torch.cuda.get_device_name(0))"
```

Ожидаемо: `2.11.0+cu130 True NVIDIA GeForce RTX 3060`.

Веса Base можно скачать с ModelScope (13 файлов, ~4.5 ГБ):

```powershell
$api = 'https://modelscope.cn/api/v1/models/Qwen/Qwen3-TTS-12Hz-1.7B-Base/repo?Revision=master&FilePath='
$root = Join-Path $runtime 'qwen3tts\Qwen3-TTS-12Hz-1.7B-Base'
New-Item -ItemType Directory -Force -Path "$root\speech_tokenizer" | Out-Null
curl.exe -L -C - --fail --retry 8 -o "$root\model.safetensors" `
    ($api + [uri]::EscapeDataString('model.safetensors'))
curl.exe -L -C - --fail --retry 8 -o "$root\speech_tokenizer\model.safetensors" `
    ($api + [uri]::EscapeDataString('speech_tokenizer/model.safetensors'))
```

`config.json` должен содержать `tts_model_type: "base"`. Остальные конфиги и
`speech_tokenizer/*` лежат рядом.

### Референс

`%LOCALAPPDATA%\ALICE\runtime\qwen3tts\voice-clone\`:

- `reference.wav` — чистая речь 5–20 с, без музыки и эха; лучше нормализовать
  (тихая запись −35 dBFS клонируется хуже);
- `reference.txt` — точный транскрипт (ICL). Если его нет, используйте
  x-vector или укажите транскрипт в UI.

## 4. Настройки

`%LOCALAPPDATA%\ALICE\ui-state.txt`:

| Ключ | Смысл |
|---|---|
| `voice_language` | `auto`, `ru`, `en` |
| `voice_clone_reference` | путь к записи-референсу |
| `voice_clone_text` | точный транскрипт референса для ICL; пусто — x-vector |
| `voice_clone_x_vector` | `1` — только тембр; `0` — ICL |
| `volume` | громкость 0.0–1.0 |
| `voice` | автоозвучка ответов: `1`/`0` |
| `speed`, `pitch` | только границы разбиения фраз; Qwen их не применяет |

Старые ключи VoiceDesign/Silero (`voice_profile`, `voice_instruct*`,
`voice_seed`, `voice_mode`, `tts_engine`, `voice_name`) игнорируются; файл не
переписывается.

Переменные окружения воркера:

| Переменная | По умолчанию | Назначение |
|---|---|---|
| `ALICE_QWEN3_TTS_CLONE` | `…\qwen3tts\Qwen3-TTS-12Hz-1.7B-Base` | каталог Base |
| `ALICE_QWEN3_TTS` | — | общий fallback-путь, если `_CLONE` не задан |
| `ALICE_QWEN_PYTHON` | `…\venvs\qwen3tts\Scripts\python.exe` | Python с CUDA |
| `ALICE_QWEN3_VRAM_GB` | `8.0` | бюджет VRAM, ГБ |
| `ALICE_QWEN3_CACHE` | `%LOCALAPPDATA%\ALICE\cache\tts\qwen3` | кэш WAV |
| `ALICE_QWEN3_MAX_CHARS` | `240` | порог чанкинга |
| `ALICE_QWEN3_DISABLE` | — | отключить Qwen |
| `ALICE_QWEN3_DEBUG` | — | traceback в stderr |

## 5. Проверка

Быстрые тесты (без torch и модели):

```powershell
python -m unittest discover -s services\voice -p "test_*.py" -v
```

Реальный прогон RU/EN (загружает Base, пишет WAV и метрики):

```powershell
$py = Join-Path $env:LOCALAPPDATA 'ALICE\runtime\venvs\qwen3tts\Scripts\python.exe'
& $py services\voice\qwen_smoke.py --out docs\audit\voice
```

`--x-vector` отключает ICL, `--reference` задаёт другой файл.

Rust E2E (по умолчанию пропускается, чтобы `cargo test` не ждал CUDA):

```powershell
cargo test -p alice-platform qwen_clones_russian_and_english -- --ignored --nocapture
```

Проверка интерфейса:

```powershell
npm.cmd --prefix ui run build
cargo build -p alice-desktop
```

В панели «Голос» показываются реальные модель, язык, VRAM, задержка, RTF,
источник, путь к референсу и его наличие.

## 6. Измерения

Клон собственной записи владельца (16.2 с, 44.1 кГц, моно → очищенный
референс 15.8 с; ICL, temperature 0.7; загрузка Base 3.5 с):

| Фраза | Аудио | F0, Гц | Vosk | VRAM пик | RTF |
|---|---:|---:|---|---:|---:|
| короткая | 4.80 с | 287.9 | полный | 4655.6 МБ | 3.394 |
| эталонная | 8.56 с | 316.7 | полный | 4755.6 МБ | 3.147 |
| длинная | 19.12 с | 269.4 | полный | 4756.2 МБ | 3.096 |

Протокольный прогон 0.12.0: `say` с референсом вернул 4.16 с при RTF 3.171,
`model = Qwen3-TTS-12Hz-1.7B-Base`; Vosk распознал фразу полностью. Синтез без
референса возвращает ошибку, а не другой голос.

Для сравнения, VoiceDesign seed 12 на тех же фразах давал 217.6 / 204.2 /
156.5 Гц. Это историческая причина отказа от VoiceDesign, а не действующий
режим.

## 7. Ограничения

1. **Клон не меняет тембр.** Высота и манера следуют за референсом (~292 Гц);
   понизить голос до «бархатного» профиля нельзя без другого референса или
   обработки высоты (она снижает естественность).
2. **Нет резервного голоса.** При сбое Qwen, OOM или отсутствии референса
   озвучки нет — только явная ошибка. Это осознанное требование владельца.
3. **Нет истинного streaming.** `non_streaming_mode=True`, возвращается полный
   WAV; RTF 3.0–3.4, цель ≤ 800 мс до первого звука не достигнута.
   `qwen_tts==0.1.1` не умеет потоковую генерацию: флаг лишь симулирует
   потоковый текстовый ввод.
4. **Первый синтез** грузит ~4.5 ГБ весов; `load_ms` отделён от `synth_ms`.
5. **Отмена** убивает процесс; следующий синтез снова грузит модель.
6. **Транскрипт должен совпадать с записью.** Ошибочный `ref_text` переносит
   чужую интонацию; ASR-догадку использовать нельзя.
7. **Права** на запись проверяет пользователь, а не движок.
8. **Linux не проверен** на этом хосте (CUDA/PyTorch и Tauri/WebKitGTK).

## 8. Соответствие low-latency спецификации

| Требование | Факт |
|---|---|
| Отдельный Python-сервис, JSON, таймауты, отмена | есть |
| Ленивая загрузка, VRAM budget, OOM, offline | есть |
| Единый `TTSProvider` с `stream_audio` | **нет**; есть `SpeechService::synthesize/stop` |
| Настоящий streaming | **нет**; полный WAV |
| Barge-in | отмена убивает воркер; потокового прерывания нет |
| Очередь/backpressure | последовательная очередь Rust; без bounded audio queue |
| TTSHealthMonitor | метрики VRAM/RTF/латентности есть; P95/утечек нет |
| Fallback голоса | **нет по решению владельца** |
| UI: модель, VRAM, задержка, RTF, источник | есть |
| Цель P95 first audio ≤ 800 мс | **не достигнута** (секунды) |

Текущий движок нельзя выдавать за потоковый. Следующий шаг — либо подтвердить
потоковый API у runtime и реализовать `stream_audio`, либо официально оставить
Qwen не-streaming движком.

## 9. Linux (план, без выдачи за проверенное)

1. Собрать CUDA/PyTorch-окружение под Linux и проверить `torch.cuda`.
2. Проверить пути (`~/.local/share` вместо `%LOCALAPPDATA%`) и запуск воркера.
3. Прогнать `qwen_smoke.py` и Rust E2E на реальном аудио.
4. Проверить TTS в Tauri/WebKitGTK.
5. Только после этого заявлять поддержку Linux.
