# ALICE

Автономная, локальная, персональная ИИ-система для Windows.

Модель, распознавание речи, синтез голоса, OCR и управление компьютером
работают на вашей машине. Облачные вызовы не обязательны. Если функция
недоступна, ALICE сообщает об этом, а не имитирует успех.

- Техзадание: [`Promt.txt`](./Promt.txt)
- Документация:
  - [Проект и архитектура](docs/PROJECT.md)
  - [План и критерии](docs/PLAN.md)
  - [Реализация](docs/IMPLEMENTATION.md)
  - [Статус и проверенные метрики](docs/STATUS.md)
  - [Решения (ADR)](docs/DECISIONS.md)

Версия: **0.12.0**.

## Что умеет

- **Локальная модель**: `llama-server` + GGUF, по умолчанию
  Qwen3-4B-Instruct-2507 (Q4_K_M, 32k контекста). В каталоге также Qwen3-1.7B
  и Qwen2.5 0.5B/1.5B/3B/7B; модель выбирается под доступную память.
  Qwen3.5-9B в поставку не входит: проверенная модель — 4B; переход и
  бенчмарк — ADR-0020 (гейт D2).
- **Command Center**: Tauri 2 + React 19 + TypeScript. Страницы «Командный
  центр», «Диалог», «Память», «Обучение», «Голос», «Настройки»; данные из
  реальных API, недоступное помечено честно.
- **Голос**: распознавание Vosk (16 кГц, VAD, активация по имени) и синтез
  **только клонированным голосом** Qwen3-TTS-12Hz-1.7B-Base по записи владельца
  (ADR-0019). Резервного TTS нет: без модели или референса — явная ошибка.
- **Компьютерная автономия**: снимок экрана, UI Automation, OCR Tesseract,
  ввод `SendInput`, Permission Engine, проверка «до/после» и OPAV-цикл.
- **Память и обучение**: SQLite + FTS5, история изменений, навыки с версиями,
  эксперименты и откат; hashing-поиск без нейромодели.
- **Sentinel**: история событий с квотами, корреляция, целостность файлов,
  уровни реакции; Defender отображается read-only.
- **Ресурсы**: профили Eco / Balanced / Performance / Adaptive, бюджеты VRAM,
  admission control для LLM и TTS, журнал метрик.

Легаси-окно на egui (`crates/alice-ui`) остаётся рабочим до паритета, но не
развивается. Продуктовый интерфейс — Tauri + React. После Electron и успешной
финальной приёмки оба старых интерфейса и их код удаляются полностью
(ADR-0021/0022), без сохранения как резерва.

Linux не заявлен: проект Windows-first, реального прогона на Linux нет.

## Установка

### Готовый установщик

В [Releases](https://github.com/fapinoalbert-pixel/ALICE/releases) лежат
`ALICE-Setup-*.exe`. Важно: текущий установщик собирает **легаси egui-версию**
(`alice-ui.exe`, версия в `scripts/alice.iss` — 0.7.0). Tauri-версия пока
запускается из исходников; переключение установщика — после подтверждённого
паритета.

При установке можно отметить «Скачать компоненты ИИ»: модель и движки кладутся
в `%LOCALAPPDATA%\ALICE\runtime`. Программа ставится в
`%LOCALAPPDATA%\Programs\ALICE`, поэтому обновления не задевают модели.
Повторная установка не затирает `config\alice.toml`.

Если компоненты не скачаны: меню «Пуск» → **ALICE** → **Загрузить компоненты
ИИ**.

### Из исходников

```powershell
cargo build --workspace
cargo build --release -p alice-desktop
npm --prefix ui run build

cargo run -p alice-ui                 # легаси-окно egui
cargo run -p alice-cli -- --self-check --config config/alice.toml
cargo run -p alice-cli -- ask "который час?"   # ответ без окна
```

Electron-оболочка (этап 13, миграция идёт; ядро ещё не подключено, поэтому
панели честно показывают «нет связи»):

```powershell
npm --prefix apps/electron install
npm --prefix apps/electron run start   # собирает daemon и открывает окно
npm --prefix apps/electron run smoke   # дымовой прогон без показа окна
```

Ядро — отдельный процесс `alice-core-daemon` (JSON-RPC по stdio); окно не
запускает Rust внутри себя. Внешние ссылки и браузерные разрешения в окне
запрещены. Трей: открыть/свернуть окно и выход; `Ctrl+Alt+A` — показать/скрыть
окно (голосовая клавиша `Ctrl+Alt+Space` остаётся за ядром).

`npm --prefix apps/electron run smoke` не только проверяет мост, но и обходит
все разделы интерфейса; пустая страница или `.notice--error` считаются
провалом. Полные инструкции запуска, сборки и восстановления (включая откат на
Tauri через тег `pre-electron-0.12.0`) — `docs/IMPLEMENTATION.md` §4.2.

Полный набор тестов — `cargo test --workspace --locked`; фактический прогон:
**863 passed, 0 failed, 5 ignored**, `EXIT=0` (см. `docs/STATUS.md`).
Паритет команд Electron/Tauri — `cargo test -p alice-core-daemon --test parity`
(поднимает настоящий daemon с изолированным `LOCALAPPDATA`).
Точечные прогоны:

```powershell
cargo test -p alice-memory --lib
cargo test -p alice-events --lib
cargo test -p alice-resources --lib
npm --prefix ui run test
```

Компоненты ИИ (модель, Vosk, Tesseract, Qwen3-TTS, llama.cpp) в репозиторий не
входят:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -Check
```

Скрипт умеет выбрать модель: `-Model qwen3-4b | qwen3-1.7b | qwen2.5-1.5b`,
а также русскую модель Vosk:
`-VoskModel small-ru-0.22 | ru-0.22 | ru-0.42`.

Для синтеза нужен отдельный Python-venv с CUDA-сборкой PyTorch и пакетом
`qwen_tts`; точные пути и переменные — в `docs/IMPLEMENTATION.md`.

### Сборка установщика

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

Нужен [Inno Setup 6](https://jrsoftware.org/isinfo.php). Результат —
`dist\ALICE-Setup-<версия>.exe`. Сейчас собирается egui-версия.

### Проверка установщика

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1
```

Скрипт ставит установщик во временный каталог, проверяет состав, запускает окно
и `--self-check`, убеждается, что повторная установка не затирает
`config\alice.toml`, и удаляет всё за собой. Компоненты ИИ при этом не
скачиваются.

## Требования

| Что | Объём |
|---|---|
| Приложение (Tauri/egui) | ~10–20 МБ |
| Модель Qwen3-4B Q4_K_M | 2,4 ГБ |
| Vosk + русская модель | 210 МБ |
| llama.cpp (CPU + Vulkan) | 135 МБ |
| Tesseract + tessdata | 18 МБ |
| Qwen3-TTS Base | ≈ 4,5 ГБ |
| Python + CUDA PyTorch | зависит от сборки |

Итоговый размер runtime зависит от установленной CUDA-сборки PyTorch; точное
число не заявляется. Модели скачиваются отдельно и в установщик не входят.

RAM: 8 ГБ минимум, 16 ГБ рекомендуется. GPU не обязателен для LLM (Vulkan/CPU),
но для TTS нужна CUDA-совместимая карта; измеренный пик Qwen3-TTS — 4,66–4,76 ГБ
VRAM при бюджете 8 ГБ.

## Структура

```
crates/            21 крейт: ядро, ИИ, голос, зрение, память, ресурсы
apps/desktop/      Tauri 2: команды и мост к ядру (после Electron удаляется)
apps/core-daemon/  Процесс ядра: JSON-RPC по stdio (общий dispatch)
apps/electron/     Electron: окно Command Center (этап 13)
ui/                React + TypeScript Command Center (после Electron — его renderer)
services/          Python-воркеры: Vosk, Qwen3-TTS, UIA, браузер
scripts/           сборка, версия, загрузка runtime, установщик
docs/              PROJECT, PLAN, IMPLEMENTATION, STATUS, DECISIONS
```

Ключевые крейты: `alice-core`, `alice-runtime`, `alice-ai`, `alice-voice`,
`alice-platform`, `alice-autonomy`, `alice-memory`, `alice-security`,
`alice-resources`, `alice-events`, `alice-tasks`, `alice-tools`, `alice-fault`,
`alice-intent`, `alice-plugins`, `alice-modules`, `alice-services`,
`alice-telemetry`, `alice-cli`, `alice-ui`, `alice-desktop-core`.

## Ограничения

- Нет потокового TTS: синтез возвращает полный WAV; цель «первый звук ≤ 800 мс»
  не достигнута.
- Остановка TTS убивает CUDA-воркер; следующая фраза снова загружает модель.
- Нейроэмбеддинги не подключены — только hashing-поиск.
- Sentinel не читает журнал Windows/ETW; Defender только отображается.
- Координаты при масштабе экрана ≠ 100 % и точность grounding живьём не
  проверены.
- Linux и многочасовой соак не выполнялись; полный workspace-прогон был
  промежуточным. Финальные проверки и стресс-тесты — после всех этапов обоих
  контуров и заморозки кода (ADR-0022).
- Electron не начат: это отдельный гейт после функциональных этапов 1–12.
  После успешной финальной приёмки Tauri- и egui-интерфейсы и их код удаляются
  полностью, без резерва (ADR-0021/0022).

Подробности и точные цифры — в `docs/STATUS.md`; планы — в `docs/PLAN.md`.

## Лицензия

См. [`LICENSE`](./LICENSE). Сторонние компоненты сохраняют свои лицензии:
Qwen3 — Apache-2.0, Qwen3-TTS — Apache-2.0, llama.cpp — MIT, Vosk — Apache-2.0,
Tesseract — Apache-2.0. Клонировать можно только собственный голос, голос с
письменным согласием диктора или голос под свободной лицензией.
