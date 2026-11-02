# IXI — чистка проекта перед сборкой установщика.
#
# Удаляет только сборочный мусор и временные файлы. Не трогает:
# крейты, тесты, документацию, фикстуры, пользовательские черновики
# (mod1.txt, mod2.txt, global_mod.txt) и runtime-модели.
#
# Запуск: powershell -ExecutionPolicy Bypass -File scripts\clean.ps1

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "Удаление target/ (сборочный мусор)"
if (Test-Path "target") { Remove-Item "target" -Recurse -Force }

Write-Host "Удаление временных воркеров"
$temp = [IO.Path]::GetTempPath()
foreach ($pattern in @("ixi-workers", "ixi-voice", "ixi-uia", "ixi-tts", "ixi-ocr-*")) {
    Get-ChildItem $temp -Filter $pattern -ErrorAction SilentlyContinue |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "Удаление dist/"
if (Test-Path "dist") { Remove-Item "dist" -Recurse -Force }

Write-Host "Проверка обязательных файлов"
$required = @(
    "Cargo.toml",
    "crates/ixi-platform/src/lib.rs",
    "crates/ixi-desktop-core/src/lib.rs",
    "config/ixi.example.toml",
    "docs/RELEASE_CHECKLIST.md",
    "apps/electron/src/main.ts",
    "apps/core-daemon/src/main.rs",
    "scripts/package_electron.ps1"
)
foreach ($file in $required) {
    if (-not (Test-Path $file)) { throw "Отсутствует обязательный файл: $file" }
}

Write-Host "Чистка завершена. Проект готов к сборке установщика."
