# Версионирование ALICE

Правило: **любое изменение, которое пользователь увидит, поднимает версию
и попадает в git вместе с ней.** Версия — не украшение коммита, а точка,
к которой можно вернуться.

## Где живёт версия

| Место | Что задаёт |
|---|---|
| `Cargo.toml` → `[workspace.package] version` | версия всех крейтов, `--version`, ресурсы exe |
| `scripts/alice.iss` → `#define AppVersion` | имя установщика и запись в «Программы и компоненты» |

Обе правятся одним скриптом, чтобы не разъехались.

## Как поднять версию

```powershell
powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Part patch
powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Part minor
powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Version 0.2.0
```

Скрипт меняет `Cargo.toml`, `scripts/alice.iss`, обновляет `Cargo.lock` и
делает коммит `chore(release): vX.Y.Z`.

## Когда какую часть поднимать

| Изменение | Часть | Пример |
|---|---|---|
| Исправление, которое заметит пользователь | `patch` | микрофон не детектился |
| Новая возможность | `minor` | распознавание речи |
| Несовместимое изменение (конфиг, API, формат данных) | `major` | смена формата памяти |

Внутренние правки без видимого эффекта (рефакторинг, тесты, документация)
версию не требуют — для них обычный коммит.

## Порядок выпуска

1. Поднять версию: `scripts\bump_version.ps1`.
2. Прогнать контур: `cargo fmt --all`, `cargo test --workspace`,
   `cargo clippy --workspace --all-targets -- -D warnings`.
3. Собрать установщик: `scripts\build.ps1`.
4. Загрузить: `git push`, затем
   `gh release create vX.Y.Z dist\ALICE-Setup-X.Y.Z.exe`.

## Как это видит пользователь

- Панель задач и проводник показывают иконку из `.exe` (встроена через
  `build.rs`, не зависит от ярлыка).
- Свойства файла → «Подробно»: `ALICE`, описание, версия.
- «Программы и компоненты»: `ALICE, версия X.Y.Z`.
- Имя установщика: `ALICE-Setup-X.Y.Z.exe`.
