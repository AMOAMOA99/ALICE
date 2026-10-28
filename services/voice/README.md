# Голосовой ASR-воркер IXI

Локальное распознавание речи без облака и оплаты: [Vosk](https://alphacephei.com/vosk/)
(лицензия Apache-2.0) + русская модель `vosk-model-small-ru-0.22` (Apache-2.0).

Ядро (`ixi-voice`) запускает этот скрипт как отдельный процесс и общается с
ним по stdin/stdout. Версия скрипта встраивается в бинарник при сборке, поэтому
раскладка ниже нужна только для библиотеки и модели.

## Что установить (вне репозитория)

Каталог по умолчанию: `%LOCALAPPDATA%\IXI\runtime\vosk`.

1. **Python 3.10+** в `PATH` (или `IXI_PYTHON`).
2. **libvosk**: скачать wheel `vosk-*-py3-none-win_amd64.whl` с PyPI,
   распаковать как zip и положить содержимое каталога `vosk/` (минимум
   `libvosk.dll` и зависимые DLL) в `...\runtime\vosk\wheel\vosk`.
3. **Модель**: скачать `vosk-model-small-ru-0.22.zip` с
   `https://alphacephei.com/vosk/models/` и распаковать в
   `...\runtime\vosk\vosk-model-small-ru-0.22`
   (внутри должны быть `am`, `conf`, `graph`, `ivector`).

Проверка без ядра:

```powershell
python -u services\voice\asr_worker.py `
  --lib "$env:LOCALAPPDATA\IXI\runtime\vosk\wheel\vosk" `
  --model "$env:LOCALAPPDATA\IXI\runtime\vosk\vosk-model-small-ru-0.22"
```

Воркер ждёт в stdin сырой PCM (signed 16-bit little-endian, моно, 16 кГц) и
пишет в stdout строки JSON.

## Переменные окружения

| Переменная | Значение |
|---|---|
| `IXI_PYTHON` | интерпретатор (по умолчанию `python` / `python3`) |
| `IXI_VOSK_LIB` | каталог с `libvosk` |
| `IXI_VOSK_MODEL` | каталог модели |
| `IXI_ASR_WORKER` | свой скрипт вместо встроенного |
| `IXI_DATA_DIR` | корень данных (тогда Vosk ищется в `<корень>/vosk`) |

## Протокол

| Строка | Смысл |
|---|---|
| `{"type":"ready","sample_rate":16000,"model":"…"}` | движок готов |
| `{"type":"partial","text":"…"}` | частичная транскрипция |
| `{"type":"final","text":"…"}` | итоговая транскрипция |
| `{"type":"error","message":"…"}` | ошибка, процесс завершается |

EOF в stdin означает конец фразы: воркер отдаёт `final` и выходит. Если речи не
было, приходит `{"type":"final","text":""}` — ядро не гадает.

## Ограничения

- Модель маленькая: в шуме и на именах собственных возможны ошибки.
- Запуск воркера занимает около 1–2 секунд (загрузка модели).
- Постоянного фонового прослушивания имени нет: одна фраза на сессию.
