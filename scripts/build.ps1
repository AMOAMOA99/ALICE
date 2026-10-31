# IXI — чистая сборка и установщик.
#
# Запуск: powershell -ExecutionPolicy Bypass -File scripts\build.ps1
# Требования: Rust, Inno Setup 6 (ISCC.exe) — только для установщика.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "1/5 формат"
cargo fmt --all
if ($LASTEXITCODE -ne 0) { throw "fmt" }

Write-Host "2/5 clippy"
cargo clippy --workspace --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "clippy" }

Write-Host "3/5 тесты"
# Живые проверки двигают настоящий рабочий стол: параллельный запуск ломает
# фокус и OCR, поэтому тесты идут по одному.
cargo test --workspace -- --test-threads=1
if ($LASTEXITCODE -ne 0) { throw "tests" }

Write-Host "4/5 release"
cargo build --release -p ixi-cli
if ($LASTEXITCODE -ne 0) { throw "release" }

Write-Host "5/5 установщик"
$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    Write-Host "Inno Setup 6 не найден. Установите его или соберите установщик вручную:"
    Write-Host "  winget install JRSoftware.InnoSetup"
    exit 2
}

& $iscc "scripts\ixi.iss"
if ($LASTEXITCODE -ne 0) { throw "iscc" }
$version = ([regex]::Match((Get-Content "Cargo.toml" -Raw), '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"')).Groups[1].Value
# Версия установщика и версия сборки расходятся молча: .iss уже отставал
# (0.7.0 против 0.12.0), и установщик назвал бы себя старой версией.
$issVersion = ([regex]::Match((Get-Content "scripts\ixi.iss" -Raw), '#define AppVersion "([^"]+)"')).Groups[1].Value
if ($issVersion -ne $version) {
    throw "версия установщика ($issVersion) не совпадает с версией сборки ($version): поправьте scripts\ixi.iss"
}
$setup = "dist\IXI-Setup-$version.exe"
if (-not (Test-Path $setup)) { throw "установщик не появился: $setup" }
Write-Host "Готово: $setup"
