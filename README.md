# ALICE

Автономная, локальная, открытая персональная ИИ-система для Windows.

Всё считается на вашей машине: модель, распознавание речи, синтез голоса
и OCR. Никаких облачных вызовов и передачи данных наружу.

- Техзадание: [`Promt.txt`](./Promt.txt)
- Документация: [`docs/`](./docs)
  - [Требования](docs/REQUIREMENTS.md) · [Архитектура](docs/ARCHITECTURE.md) · [Компоненты](docs/COMPONENTS.md)
  - [Безопасность](docs/SECURITY_MODEL.md) · [Модель отказа](docs/FAILURE_MODEL.md) · [Бюджеты ресурсов](docs/RESOURCE_BUDGETS.md)
  - [Тестирование](docs/TEST_STRATEGY.md) · [Правила репозитория](docs/CONTRIBUTING.md)
  - [Решения (ADR)](docs/DECISIONS) · [Статус разработки](docs/DEVELOPMENT_STATUS.md)
  - [Аудит проекта](docs/PROJECT_AUDIT.md) · [Прогресс](docs/PROJECT_PROGRESS.md) · [Дорожная карта](docs/ROADMAP.md)

## Что умеет

- **Локальная модель**: llama.cpp + GGUF. По умолчанию
  Qwen3-4B-Instruct-2507 (Q4_K_M, 32k контекста), резерв — Qwen3-1.7B
  и Qwen2.5-1.5B. Модель выбирается под доступную память.
- **Нативное окно**: Rust + egui, без браузера. Три колонки, объёмное
  ядро-реактор с эквалайзером на реальном микрофоне, панели состояния
  и медиа.
- **Голос**: синтез Silero (xenia / kseniya / baya), распознавание Vosk,
  перебивание — ALICE замолкает, когда вы начинаете говорить.
- **Компьютерная автономия**: снимок экрана, UIA + OCR (Tesseract),
  ввод (SendInput), Permission Engine и OPAV.
- **Работа в уже открытом окне**: ALICE находит окно по части заголовка,
  поднимает его на передний план (с подтверждением, что окно действительно
  стало передним), разворачивает на весь экран и только потом вводит текст
  или нажимает клавиши. Вкладка «Зрение» показывает кадр экрана, распознанный
  текст и список окон.
- **Память, плагины, задачи, ресурсы, отказоустойчивость** — отдельные
  крейты с тестами и критериями приёмки.

### Быстрые команды

Их ALICE выполняет сама, не дожидаясь модели:

- время и дата: «который час», «какая сегодня дата», what time is it;
- программы: «открой блокнот», «запусти калькулятор», open notepad;
- папки и ссылки: «открой загрузки», «открой сайт youtube.com»;
- музыка и звук: «пауза», «дальше», «тише», «громче», «выключи звук»;
- файл по имени: «открой файл отчёт» — поиск в личных папках пользователя;
- буфер обмена: «что в буфере»;
- скриншот: «сделай скриншот» — PNG кладётся в Изображения\ALICE;
- напоминания: «напомни через 5 минут позвонить маме»;
- погода: «какая погода» — ALICE откроет страницу в браузере и прочитает
  её зрением (OCR).

Настройки (голос, профиль модели, качество анимации, вкладка) сохраняются в
%LOCALAPPDATA%\ALICE\ui-state.txt и восстанавливаются при следующем запуске.

Linux отложен: проект развивается Windows-first и не заявляет поддержку
Linux, пока нет реального прогона.

## Установка

### Готовый установщик

Скачайте `ALICE-Setup-*.exe` из раздела
[Releases](https://github.com/fapinoalbert-pixel/ALICE/releases) и запустите.

При установке отметьте **«Скачать компоненты ИИ»** — установщик заберёт
модель и движки (около 4 ГБ) и положит их в
`%LOCALAPPDATA%\ALICE\runtime`. Программа ставится отдельно, в
`%LOCALAPPDATA%\Programs\ALICE`, поэтому обновления не задевают модели.

Если пропустили этот пункт, компоненты можно докачать позже:
меню «Пуск» → **ALICE** → **Загрузить компоненты ИИ**.

### Из исходников

Требуется Rust ≥ 1.85 (см. `rust-version`).

```
cargo build --workspace          # сборка
cargo test --workspace           # тесты
cargo run -p alice-ui            # нативное окно
cargo run -p alice-cli -- --self-check --config config/alice.toml
cargo run -p alice-cli -- ask "который час?"   # ответ без окна
```

Компоненты ИИ (модель, Vosk, Silero, Tesseract) в репозиторий не входят:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1
powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -Check  # только проверить
```

Скрипт докачивает при обрыве связи и умеет выбрать модель:
`-Model qwen3-4b | qwen3-1.7b | qwen2.5-1.5b`, а также русскую модель Vosk:
`-VoskModel small-ru-0.22 | ru-0.22 | ru-0.42`.

### Сборка установщика

```
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

Нужен [Inno Setup 6](https://jrsoftware.org/isinfo.php). Результат —
`dist\ALICE-Setup-<версия>.exe`.

### Проверка установщика

Установщик проверяется одной командой: она ставит его во временный каталог,
проверяет состав, запускает установленное окно и `--self-check`, убеждается,
что повторная установка не затирает `config\alice.toml`, и удаляет всё за
собой. Компоненты ИИ (4 ГБ) при этом не скачиваются.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1
```

## Требования

| Что | Объём |
|---|---|
| Приложение | ~11 МБ |
| Модель Qwen3-4B | 2.4 ГБ |
| Vosk + русская модель | 210 МБ |
| Silero | 139 МБ |
| llama.cpp (CPU + Vulkan) | 135 МБ |
| Tesseract + tessdata | 18 МБ |
| **Итого с компонентами** | **~4 ГБ** |

RAM: 8 ГБ минимум, 16 ГБ рекомендуется (Qwen3-4B в Q4_K_M занимает
около 3 ГБ плюс контекст). GPU не обязателен: Vulkan-сборка используется
при наличии, иначе CPU.

Для синтеза Silero нужен Python с `torch`, `scipy`, `numpy`:

```
pip install torch scipy numpy
```

## Структура

```
crates/
  alice-core        ядро: конфиг, состояния, отмена, ошибки
  alice-ui          нативное окно (eframe/egui)
  alice-runtime     composition root: сборка runtime без интерфейса
  alice-cli         диагностика, self-check и `ask` без окна
  alice-ai          локальные модели (llama.cpp), выбор под ресурсы
  alice-platform    Windows: ввод, экран, UIA, OCR, речь, окна
  alice-voice       VAD, Vosk, синтез, перебивание
  alice-autonomy    Computer Autonomy Engine, Dev Agent, recovery
  alice-memory      память и опыт
  alice-security    Permission Engine, OPAV
  alice-resources   профили и бюджеты ресурсов
  alice-tasks       задачи и планировщик
  alice-tools       инструменты
  alice-plugins     плагины
  alice-events      шина событий
  alice-fault       отказоустойчивость
  alice-intent      предсказание намерений
  alice-modules     реестр модулей
  alice-services    DI-контейнер
services/           Python-воркеры (Vosk, Silero, UIA, браузер, документы)
scripts/            сборка, установщик, загрузка компонентов, замеры
docs/               требования, архитектура, ADR
```

## Лицензия

См. [`LICENSE`](./LICENSE). Сторонние компоненты сохраняют свои лицензии:
Qwen3 — Apache-2.0, llama.cpp — MIT, Vosk — Apache-2.0, Silero — CC BY-NC 4.0,
Tesseract — Apache-2.0.
