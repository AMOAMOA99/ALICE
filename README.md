# IXI

Автономная, локальная, персональная ИИ-система для Windows.

Модель, распознавание речи, синтез голоса, OCR и управление компьютером
работают на вашей машине. Облачные вызовы не обязательны. Если функция
недоступна, IXI сообщает об этом, а не имитирует успех.

- Документация:
  - [Мастер-план v2](docs/MASTER_PLAN.md) — единый согласованный план (заменяет старые MASTER_PLAN/PLAN/STATUS/DECISIONS)
  - [Архитектурный аудит](docs/AUDIT.md) — вердикт, риски, противоречия, диагностика ядра
  - [Архитектура](docs/ARCHITECTURE.md) — целевые крейты, инварианты, runtime view
  - [Правки](docs/FIXES.md), [Оптимизации](docs/OPTIMIZATIONS.md)
  - [Модели и цензура](docs/MODELS.md), [Аналоги и практики](docs/BENCHMARKING.md)
  - [Продукт и интерфейс](docs/PRODUCT.md), [Новые идеи и граф знаний](docs/IDEAS.md)
  - [Концепт интерфейса](docs/UI_CONCEPT.md) — сцена, нить, состояние; приёмы Cloud и Hermes AI; пульт для телефона
  - [Спецификации](docs/SPECS.md), [План внедрения](docs/PLAN.md)
  - [Проект и архитектура](docs/PROJECT.md), [Реализация](docs/IMPLEMENTATION.md)
  - [Файловый менеджер](docs/FILES.md), [Планировщик](docs/SCHEDULER.md)
  - [Макросы](docs/MACROS.md), [Процессы и службы](docs/PROCESSES.md)
  - [Терминальный интерфейс (план после 1.0)](docs/TUI.md)
  - [Чек-лист релиза 1.0.0](docs/RELEASE_CHECKLIST.md) — обязательные проверки, установщик и отложенные функции
  - [Интерактивная версия аудита](docs/audit-v2/index.html)

Версия: **1.0.0**.

## Что умеет

- **Локальная модель**: `llama-server` + GGUF, по умолчанию
  Huihui-Qwen3.5-9B-abliterated Q4_K_M (CUDA, основная диалоговая; проверена по
  качеству, ADR-0020). Huihui-Qwen3.5-4B-abliterated и huihui-ai Qwen3-4B-abliterated
  остаются как draft для speculative decoding (выключен по умолчанию). В каталоге
  также Qwen3-1.7B-abliterated и Qwen2.5 0.5B/1.5B/3B/7B abliterated; модель
  выбирается под доступную память. Тяжёлая Qwen3.8-27B-UD-Q2_K_XL оставлена без
  изменений.
- **Command Center**: Electron + React 19 + TypeScript. Страницы «Командный
  центр», «Диалог», «Память», «Обучение», «Операции», «Голос», «Настройки»; данные из
  реальных API, недоступное помечено честно.
- **Голос**: распознавание Vosk (16 кГц, VAD, активация по имени) и синтез
  **только клонированным голосом** Qwen3-TTS-12Hz-1.7B-Base по записи владельца
  (ADR-0019). Резервного TTS нет: без модели или референса — явная ошибка.
- **Компьютерная автономия**: снимок экрана, UI Automation, OCR Tesseract,
  ввод `SendInput`, Permission Engine, проверка «до/после» и OPAV-цикл.
- **Память и обучение**: SQLite + FTS5, история изменений, навыки с версиями,
  эксперименты и откат; hashing-поиск без нейромодели.
- **Автономное обучение (этап 19)**: реестр локальных источников и их
  индексация (`learning_sources`/`learning_index_source`), подстрочный поиск по
  фрагментам (`learning_search`), подтягивание релевантных фрагментов в диалог
  (`augment_with_learning`, RAG), обучение на опыте
  (`learning_experience`), планировщик простоя (`learning_idle_maintenance`),
  динамические специализации и квест-движок; эволюция навыков с RPG-экономикой
  (уровень, опыт, очки).
- **Sentinel**: история событий с квотами, корреляция, целостность файлов,
  уровни реакции; Defender отображается read-only.
- **Ресурсы**: профили Eco / Balanced / Performance / Adaptive, бюджеты VRAM,
  admission control для LLM и TTS, журнал метрик.

Легаси-интерфейсы (Tauri-оболочка `apps/desktop` и egui-окно `crates/ixi-ui`)
удалены после завершения миграции на Electron (ADR-0021/0022). Продуктовый
интерфейс — Electron + React.

Linux не заявлен: проект Windows-first, реального прогона на Linux нет.

## Установка

### Готовый установщик

В [Releases](https://github.com/fapinoalbert-pixel/IXI/releases) публикуются
`IXI-Setup-*.exe`. Установщик Electron + daemon собирается скриптами
`scripts/build.ps1`, `scripts/package_electron.ps1` и Inno Setup; перед
публикацией проверяйте состав/установку командой `scripts/verify_install.ps1`.
Версия релиза определяется workspace в `Cargo.toml` и должна совпадать с
`scripts/ixi.iss` и package metadata.

При установке можно отметить «Скачать компоненты ИИ»: модели и движки кладутся
в `%LOCALAPPDATA%\IXI\runtime`. Electron-приложение ставится в
`%LOCALAPPDATA%\Programs\IXI`; daemon находится в `resources\core`, UI — в
`ui\dist`. Настройки и память остаются в профиле пользователя и не должны
удаляться при обновлении или деинсталляции.

Если компоненты не скачаны: меню «Пуск» → **IXI** → **Загрузить компоненты
ИИ** или `scripts\fetch_runtime.ps1`.

### Из исходников

```powershell
cargo build --workspace
npm --prefix ui run build

cargo run -p ixi-cli -- --self-check --config config/ixi.toml
cargo run -p ixi-cli -- ask "который час?"   # ответ без окна
```

Electron-оболочка (этап 13; ядро — отдельный процесс `ixi-core-daemon`):

```powershell
npm --prefix apps/electron install
npm --prefix apps/electron run start   # собирает daemon и открывает окно
npm --prefix apps/electron run smoke   # дымовой прогон без показа окна
```

Ядро — отдельный процесс `ixi-core-daemon` (JSON-RPC по stdio); окно не
запускает Rust внутри себя. Внешние ссылки и браузерные разрешения в окне
запрещены. Трей: открыть/свернуть окно и выход; `Ctrl+Alt+A` — показать/скрыть
окно (голосовая клавиша `Ctrl+Alt+Space` остаётся за ядром).

`npm --prefix apps/electron run smoke` не только проверяет мост, но и обходит
все разделы интерфейса; пустая страница или `.notice--error` считаются
провалом. Полные инструкции запуска, сборки и восстановления — `docs/IMPLEMENTATION.md` §4.2.

Полный release gate и его актуальное состояние записаны в
[`docs/RELEASE_CHECKLIST.md`](docs/RELEASE_CHECKLIST.md). Перед релизом прогоняйте
`cargo test --workspace --offline` и UI/Electron проверки; исторические числа
тестов не считаются подтверждением текущего дерева.

```powershell
cargo test -p ixi-memory --lib
cargo test -p ixi-events --lib
cargo test -p ixi-resources --lib
npm --prefix ui run test
```

Компоненты ИИ (модель, Vosk, Tesseract, Qwen3-TTS, llama.cpp) в репозиторий не
входят:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -Check
```

Скрипт умеет выбрать модель: `-Model qwen3.5-9b-abliterated | qwen3.5-4b-abliterated | qwen3-4b-abliterated | qwen3-1.7b-abliterated | qwen2.5-1.5b-abliterated`,
а также русскую модель Vosk:
`-VoskModel small-ru-0.22 | ru-0.22 | ru-0.42`.

Модель голоса качается отдельно от основной (`-VoiceModel`, по умолчанию
`qwen3-4b-abliterated`): синтез речи занимает ≈4,8 ГиБ, и 9B рядом с ним на карте 12 ГиБ не
помещается — голосовой ход идёт на 4B. Без неё голос откатывается на самую
лёгкую модель: `-VoiceModel none` качает только то, что нужно.

Для синтеза нужен отдельный Python-venv с CUDA-сборкой PyTorch и пакетом
`qwen_tts`; точные пути и переменные — в `docs/IMPLEMENTATION.md`.

### Сборка установщика

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

Нужен [Inno Setup 6](https://jrsoftware.org/isinfo.php). Результат —
`dist\IXI-Setup-<версия>.exe`; собираются Electron + daemon и проверяется
согласованность версий.

### Проверка установщика

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1
```

Скрипт ставит установщик во временный каталог, проверяет Electron-раскладку,
`--self-check`, packaged smoke, повторную установку и сохранение конфигурации,
затем удаляет тестовую установку. Каталог LOCALAPPDATA изолирован.

## Требования

| Что | Объём |
|---|---|
| Приложение (Electron) | ~10–20 МБ |
| Модель Qwen3.5-9B Q4_K_M | ≈ 6,5 ГБ VRAM |
| Vosk + русская модель | 210 МБ |
| llama.cpp (CUDA; Vulkan — запасной) | 135 МБ |
| Tesseract + tessdata | 18 МБ |
| Qwen3-TTS Base | ≈ 4,5 ГБ |
| Python + CUDA PyTorch | зависит от сборки |

Итоговый размер runtime зависит от установленной CUDA-сборки PyTorch; точное
число не заявляется. Модели скачиваются отдельно и в установщик не входят.

RAM: 8 ГБ минимум, 16 ГБ рекомендуется. Для LLM основной бэкенд — CUDA
(llama.cpp); Vulkan используется как запасной на машинах без CUDA, CPU — при
`-ngl 0`. Для TTS нужна CUDA-совместимая карта; измеренный пик Qwen3-TTS —
4,66–4,76 ГБ VRAM при бюджете 8 ГБ.

## Структура

```
crates/            20 крейтов: ядро, ИИ, голос, зрение, память, ресурсы
apps/core-daemon/  Процесс ядра: JSON-RPC по stdio (общий dispatch)
apps/electron/     Electron: окно Command Center
ui/                React + TypeScript Command Center (renderer Electron)
services/          Python-воркеры: Vosk, Qwen3-TTS, UIA, браузер
scripts/           сборка, версия, загрузка runtime, установщик
docs/              MASTER_PLAN, PROJECT, IMPLEMENTATION, STATUS, DECISIONS
```

Ключевые крейты: `ixi-core`, `ixi-runtime`, `ixi-ai`, `ixi-voice`,
`ixi-platform`, `ixi-autonomy`, `ixi-memory`, `ixi-security`,
`ixi-resources`, `ixi-events`, `ixi-tasks`, `ixi-tools`, `ixi-fault`,
`ixi-intent`, `ixi-plugins`, `ixi-modules`, `ixi-services`,
`ixi-telemetry`, `ixi-cli`, `ixi-desktop-core`.

## Ограничения

- Нет потокового TTS: синтез возвращает полный WAV; цель «первый звук ≤ 800 мс»
  не достигнута.
- Остановка TTS убивает CUDA-воркер; следующая фраза снова загружает модель.
- Нейроэмбеддинги не подключены — только hashing-поиск.
- Sentinel не читает журнал Windows/ETW; Defender только отображается.
- Linux и многочасовой соак не выполнялись; финальные проверки и стресс-тесты —
  после заморозки кода (ADR-0022).
- Electron-оболочка реализована (этап 13); остаётся упаковка установщика
  Electron + daemon (этап 14, нужен Inno Setup 6) и визуальная приёмка UI по
  эталонному скриншоту и DPI (этап 18).

Подробности и точные цифры — в `docs/STATUS.md`; планы — в `docs/PLAN.md`.

## Лицензия

См. [`LICENSE`](./LICENSE). Сторонние компоненты сохраняют свои лицензии:
Qwen3 — Apache-2.0, Qwen3-TTS — Apache-2.0, llama.cpp — MIT, Vosk — Apache-2.0,
Tesseract — Apache-2.0. Клонировать можно только собственный голос, голос с
письменным согласием диктора или голос под свободной лицензией.
