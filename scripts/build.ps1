# IXI — чистая сборка и установщик.
#
# Запуск: powershell -ExecutionPolicy Bypass -File scripts\build.ps1
# Полный release gate: fmt, clippy, workspace tests, UI, Electron, daemon, Inno.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "1/7 формат"
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { throw "fmt" }

Write-Host "2/7 clippy"
cargo clippy --workspace --all-targets --offline -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "clippy" }

Write-Host "3/7 тесты"
# Живые проверки двигают настоящий рабочий стол: параллельный запуск ломает
# фокус и OCR, поэтому тесты идут по одному.
cargo test --workspace --offline -- --test-threads=1
if ($LASTEXITCODE -ne 0) { throw "tests" }

Write-Host "4/7 контракт"
cargo run -p ixi-contract --bin generate --offline -- --check
if ($LASTEXITCODE -ne 0) { throw "contract" }

Write-Host "5/7 frontend и Electron"
npm.cmd --prefix ui run typecheck
if ($LASTEXITCODE -ne 0) { throw "ui typecheck" }
npm.cmd --prefix ui run lint
if ($LASTEXITCODE -ne 0) { throw "ui lint" }
npm.cmd --prefix ui run test
if ($LASTEXITCODE -ne 0) { throw "ui tests" }
npm.cmd --prefix ui run build
if ($LASTEXITCODE -ne 0) { throw "ui build" }
npm.cmd --prefix apps/electron run typecheck
if ($LASTEXITCODE -ne 0) { throw "electron typecheck" }

Write-Host "6/7 release binaries"
$publicKeyPath = Join-Path $root "secure\ixi-update.pub"
if (-not (Test-Path $publicKeyPath)) {
    throw "Публичный ключ обновлений не найден: $publicKeyPath"
}
$previousUpdateKey = $env:IXI_UPDATE_PUBLIC_KEY
try {
    $env:IXI_UPDATE_PUBLIC_KEY = (Get-Content $publicKeyPath -Raw -Encoding utf8).Trim()
    if (-not $env:IXI_UPDATE_PUBLIC_KEY) { throw "Публичный ключ обновлений пуст" }
    cargo build --release -p ixi-core-daemon
    if ($LASTEXITCODE -ne 0) { throw "daemon release" }
}
finally {
    $env:IXI_UPDATE_PUBLIC_KEY = $previousUpdateKey
}
npm.cmd --prefix apps/electron run build
if ($LASTEXITCODE -ne 0) { throw "electron build" }
powershell -ExecutionPolicy Bypass -File scripts\package_electron.ps1 -SkipBuild
if ($LASTEXITCODE -ne 0) { throw "electron package" }

Write-Host "7/7 установщик"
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
if ((Get-Item $setup).Length -lt 10MB) { throw "установщик подозрительно мал: $setup" }
Write-Host "Готово: $setup"
Write-Host "Следующий обязательный шаг: scripts\verify_install.ps1 -Setup $setup"
