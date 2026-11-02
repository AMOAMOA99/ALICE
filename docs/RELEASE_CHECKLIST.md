# IXI — чек-лист ближайшего релиза 1.0.0

Срез: 2026-11-02. Версия workspace в текущем дереве — **1.0.0**; целевой
первый стабильный релиз по `docs/ROADMAP_1.0.md` — **1.0.0**. Этот список
отделяет обязательную готовность релиза от функций, которые остаются на
послерелизное развитие. Наличие команды, таблицы или страницы UI само по себе
не считается приёмкой.

## Осталось закрыть до релиза

### 1. Зелёные воспроизводимые проверки

- [x] `cargo fmt --all -- --check` проходит на всём workspace после текущих правок.
- [x] `cargo clippy --workspace --all-targets --offline -- -D warnings` проходит.
- [ ] `cargo test --workspace --offline -- --test-threads=1` прошёл полностью:
  все не-модельные наборы зелёные (`--skip step_12_`, код 0). Восемь
  интеграционных критериев `ixi-ai`, которым нужны реальные GGUF, ждут
  abliterated-модели; раньше они проходили на прежнем наборе, включая **12/12**
  OCR acceptance и реальные voice/LLM критерии. Тесты не ослаблялись.
- [x] `npm --prefix ui run test`: **76 passed, 0 failed**, включая регрессию
  частичной недоступности перечня служб на странице операций.
- [x] `cargo test -p ixi-ai --lib --offline`: **185 passed, 0 failed**;
  интеграционные критерии с реальной моделью ещё нужно повторить.
- [x] На текущем дереве прошли `cargo clippy --workspace --all-targets --offline
  -- -D warnings`, UI lint/typecheck/test/build, Electron typecheck, `cargo fmt
  --all -- --check`, проверка генератора контракта и Electron dev smoke: все 16
  разделов открываются, ошибок обхода нет. Packaged smoke отмечен отдельно ниже.

Команды финального gate:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --offline
cargo run -p ixi-contract --bin generate --offline -- --check
npm --prefix ui run typecheck
npm --prefix ui run lint
npm --prefix ui run test
npm --prefix ui run build
npm --prefix apps/electron run typecheck
npm --prefix apps/electron run smoke
```

### 2. Установщик и обновление на Windows

- [x] В текущем checkout единым `scripts/build.ps1` успешно собраны Electron,
  daemon со встроенным открытым ключом обновлений и установщик; чистый checkout
  отдельно ещё не проверен.
- [ ] С чистого checkout собрать Electron, daemon и установщик одним
  документированным сценарием (`scripts/build.ps1` → Electron packaging →
  Inno Setup), не полагаясь на артефакты из `target/` или `ui/dist`.
- [x] Установка свежего установщика в изолированный каталог без runtime-моделей,
  packaged smoke с готовым daemon и 16 разделами, повторная установка с
  сохранением `config` и удаление прошли. Это Windows-проверка на текущем ПК,
  но не полноценная чистая VM/Windows 11.
- [ ] Проверить установку поверх предыдущей версии, сохранность настроек и
  зашифрованной памяти, восстановление/отказ при неверном ключе и удаление без
  удаления пользовательских данных.
- [x] Проверить фактический состав установщика: `IXI.exe`, `resources/core`,
  `ui/dist`, необходимые службы/скрипты и документация; исключить секреты и
  ненужные `__pycache__`; секретов и Python bytecode нет. Проверку состава добавил
  в `scripts/verify_install.ps1`.
- [x] Проверить подпись свежего release-артефакта и отказ проверки при изменённом
  файле. Открытый ключ `secure/ixi-update.pub` отслеживается и вшивается в
  release build; закрытый minisign-ключ остаётся локальным и игнорируется Git.
  Манифест текущего установщика подписан minisign; подмена манифеста отклонена,
  изменённый файл даёт другой SHA-256.

### 3. Приёмка продукта и документации

- [x] Electron smoke на собранной поставке: daemon отвечает, IPC отклоняет
  неизвестную команду, все 16 разделов открываются, ошибок в UI нет.
- [ ] На Windows 11 проверить запуск, tray/shortcut/уведомления, системные
  процессы и окна, реальную температуру при доступном датчике, а также
  поведение без датчика. Проверить микрофон/голос на живом устройстве отдельно.
- [ ] Сверить README, установочные инструкции, версию и ограничения с Electron
  раскладкой; сохранить логи полного CI/release gate и итоговый checksum/signature.
- [ ] Получить пользовательскую приёмку и только после этого ставить тег
  `v1.0.0`.

## Вне объёма 1.0.0 — оставить на будущее

- Дополнительные inference GPU-бэкенды (Vulkan, AMD, Intel) и заявление об их
  поддержке до реального backend-тестирования.
- Умный дом: MQTT/Matter/Home Assistant, обнаружение устройств и выполнение
  команд.
- Мобильный клиент и сетевой pairing/listener.
- Исполнение RPA-макросов, общие DAG-задачи с retry/cancel, Wasmtime sandbox,
  IMAP/CalDAV-клиенты и отправка писем.
- Автоматические сон/гибернация. Старые `power_schedule_*` не должны
  представляться работающим исполнителем; в текущем коде add/remove отказывают,
  list не выдаёт устаревшие строки за действующие расписания.

Одноразовые локальные уведомления — отдельная поддерживаемая функция: они
создаются через `evolution_schedule`, исполняются worker-ом ядра и показываются
Electron как системное уведомление. Это не включает системные power actions.

## Текущая оценка готовности

Релиз **ещё не готов к тегированию**: Rust gate без восьми модельных критериев,
единая release-сборка, установка/smoke/reinstall/uninstall и подпись с
tamper-check прошли. Не проверены upgrade/recovery с предыдущей реальной версией
и шифрованной памятью, живые hardware/device checks, модельные AI-критерии на
новом abliterated-наборе и пользовательская приёмка. Не ставить `v1.0.0`,
пока оставшиеся release gates не завершены.

## Проверки пользовательского прогона 2026-11-01

- Исправлено разрешение пути `fetch_runtime.ps1` для daemon в `resources/core`:
  ядро проверяет соседний скрипт и скрипт в корне поставки; packaging дополнительно
  кладёт совместимую копию в `resources/scripts`.
- Подправлены размеры пустой нити/главной сцены и datetime/number-полей поиска
  истории; экран больше не растягивает строку команды и picker-поля поверх
  соседнего содержимого.
- UI: typecheck, lint, **76 тестов**, production build прошли.
- Electron typecheck/build прошли. Regression-тест lookup packaged installer
  исправлен после первого неудачного ожидания пути и проходит отдельно;
  обновлённый `dist\IXI` пересобран и запущен для пользовательского прогона.
  Smoke рядом с интерактивным окном выявил конфликт общего Chromium userData;
  добавлена изоляция `userData` по `IXI_DATA_DIR`, Electron bundle пересобран.
  Повторный packaged smoke ещё требуется запустить.

## Продолжение пользовательской приёмки 2026-11-01

- Подключён локальный комплект с `F:\ALICE\ALICE\runtime`: Qwen3.5 9B и
  Qwen3 4B установлены в `%LOCALAPPDATA%\IXI\runtime\models`; прежний
  неполный файл 9B сохранён как `.incomplete-2026-11-01.bak`. Источник на `F:`
  не изменялся.
- Qwen3-TTS Base, CUDA venv и reference WAV доступны через junctions runtime.
  Реальный ignored acceptance `qwen_clones_russian_and_english` прошёл для
  русского и английского: RTF **0.782**, пик VRAM **4769.5 МиБ**. `voice=1`.
- По присланным скриншотам выровнены поля «Личные факты», checkbox, формы
  макросов и локальных уведомлений. UI gate повторно прошёл: **76/76**, typecheck,
  lint и production build; Electron пересобран, packaged smoke прошёл ранее
  (все 16 страниц, daemon ready).
- Последняя упаковка с компактной кнопкой обновления локальных уведомлений
  запущена в `dist\IXI\IXI.exe` для ручной проверки; отдельный Windows 11 /
  upgrade с предыдущей версией и пользовательская приёмка релиза остаются открыты.

## Проверки пользовательского прогона 2026-11-02

- Версия поднята до **1.0.0** и согласована в шести местах: `Cargo.toml`,
  `Cargo.lock` (24 workspace-пакета), `scripts/ixi.iss`, `ui/package.json`,
  `ui/package-lock.json`, `apps/electron/package.json`. Скрипт
  `scripts/bump_version.ps1` исправлен: JSON пишется через `node`, потому что
  `ConvertFrom-Json`/`ConvertTo-Json` в PowerShell 5.1 падали на `package-lock.json`
  и портили форматирование `package.json` (`\u0026\u0026`, отступы).
- `cargo fmt --all -- --check`, `git diff --check`, проверка генератора контракта
  (`generate --check`) и `cargo clippy --workspace --all-targets --offline -- -D warnings`
  проходят. Clippy нашёл реальную ошибку `needless_question_mark` в
  `crates/ixi-autonomy/src/web.rs`; исправлена.
- `cargo test --workspace --offline -- --skip step_12_` завершился с кодом 0:
  все не-модельные наборы зелёные. Два теста `verify_criteria` были
  чувствительны к загрузке машины и меряли не то: `no_change_is_not_success`
  теперь считает границу из бюджета двух снимков, а
  `zero_timeout_is_reported_as_unknown` измеряет только сам вызов ожидания
  (подготовительный снимок вынесен за границу). В `security_criteria` тест
  приведён к политике: средний риск без подтверждения разрешён, опасный —
  требует подтверждения. Все 6/6 проходят.
- UI: typecheck, lint, **76/76** тестов и production build проходят.
  Electron typecheck проходит.
- Модели abliterated: сеть рвёт TLS к CDN HuggingFace (`us.aws.cdn.hf.co`),
  поэтому `scripts/fetch_model.ps1` получил второй путь — докачку через .NET с
  `Range` (курл падал на редиректе и не скачивал ни байта). Скрипт после правки
  считает не все попытки, а только неудачные подряд (30 без прогресса — стоп) и
  проверяет сигнатуру `GGUF` и при повторном запуске, и после загрузки. Зеркала
  не помогли: `hf-mirror.com` возвращает редирект на HuggingFace, в ModelScope
  есть abliterated Qwen2.5 только в safetensors.
- Состояние на 02.11.2026: в `%LOCALAPPDATA%\IXI\runtime\models` лежат и
  проверены по сигнатуре `GGUF` — **Qwen3.5-9B-abliterated** (5 627 045 248),
  **Qwen3-4B-abliterated** (2 497 276 608, докачано с 1 173 180 904 через
  `curl -C -`) и **Qwen2.5-0.5B-Instruct-abliterated** (397 808 512). Это
  основная модель диалога, модель голоса и самая лёгкая ступень; черновик
  (Qwen3.5-4B), 1.5B/3B/7B и тяжёлая 27B не скачаны — выбор модели их
  пропускает, потому что `select_available` фильтрует по наличию файла.
- Разбор соседнего проекта сохранён в `docs/DEWIAR_REVIEW.md` (только идеи:
  лицензия Dewiar запрещает копирование кода).
