# IXI — проверка чистой установки.
#
# Берёт готовый установщик `dist\IXI-Setup-<версия>.exe`, ставит во временный
# каталог и проверяет Electron-раскладку, daemon, packaged smoke, повторную
# установку, сохранность пользовательских данных и uninstall. Ничего не
# удаляется из пользовательского `%LOCALAPPDATA%`.
#
# Запуск:
#   powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1 -Setup dist\IXI-Setup-0.5.0.exe
#
# Сначала соберите установщик: scripts\build.ps1.

param(
    [string]$Setup,
    [string]$Dir = (Join-Path $env:TEMP "ixi-install-test")
)

$ErrorActionPreference = "Stop"

function Fail([string]$message) {
    Write-Host "ПРОВАЛ: $message"
    exit 1
}

if (-not $Setup) {
    $root = Split-Path -Parent $PSScriptRoot
    $cargo = Get-Content (Join-Path $root "Cargo.toml") -Raw
    $version = ([regex]::Match($cargo, '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"')).Groups[1].Value
    if (-not $version) { Fail "не прочитал версию из Cargo.toml" }
    $Setup = Join-Path $root "dist\IXI-Setup-$version.exe"
}
if (-not (Test-Path $Setup)) { Fail "нет установщика: $Setup (сначала scripts\build.ps1)" }
$Setup = (Resolve-Path $Setup).Path
$log = Join-Path $env:TEMP "ixi-install.log"
$savedLocalAppData = $env:LOCALAPPDATA
$testData = Join-Path $env:TEMP ("ixi-install-data-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $testData | Out-Null
$env:LOCALAPPDATA = $testData

Write-Host "1/7 подготовка тестового каталога"
if (Test-Path $Dir) { Remove-Item $Dir -Recurse -Force }

Write-Host "2/7 тихая установка: $Setup"
$install = Start-Process -FilePath $Setup -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=$Dir", "/TASKS=", "/LOG=$log"
) -Wait -PassThru
if ($install.ExitCode -ne 0) { Fail "установщик вернул $($install.ExitCode), журнал: $log" }

Write-Host "3/7 состав установки"
$required = @(
    "IXI.exe",
    "resources\core\ixi-core-daemon.exe",
    "resources\scripts\fetch_runtime.ps1",
    "resources\browser-extension\manifest.json",
    "resources\browser-extension\service_worker.js",
    "resources\app\dist\main.js",
    "ui\dist\index.html",
    "assets\ixi.ico",
    "config\ixi.toml",
    "LICENSE",
    "README.md",
    "scripts\fetch_runtime.ps1",
    "scripts\fetch_model.ps1",
    "unins000.exe"
)
foreach ($item in $required) {
    if (-not (Test-Path (Join-Path $Dir $item))) { Fail "нет $item" }
}
$unexpected = Get-ChildItem $Dir -Recurse -Force | Where-Object {
    $_.FullName -match "\\secure\\|ixi-update\.key|__pycache__|\.pyc$"
}
if ($unexpected) {
    $paths = ($unexpected | Select-Object -First 5 -ExpandProperty FullName) -join ", "
    Fail "в установке обнаружен секрет или Python bytecode: $paths"
}
$size = [math]::Round((Get-ChildItem $Dir -Recurse -File | Measure-Object Length -Sum).Sum / 1MB, 1)
Write-Host "   всё на месте, $size МБ"

Write-Host "4/7 smoke упакованного Electron"
Push-Location $Dir
try {
    $out = Join-Path $env:TEMP "ixi-self-check.out"
    $err = Join-Path $env:TEMP "ixi-self-check.err"
    $smoke = Start-Process -FilePath (Join-Path $Dir "IXI.exe") -ArgumentList @("--smoke") `
        -WorkingDirectory $Dir -Wait -PassThru -RedirectStandardOutput $out `
        -RedirectStandardError $err -WindowStyle Hidden
    if ($smoke.ExitCode -ne 0) { Fail "Electron packaged smoke вернул $($smoke.ExitCode): $(Get-Content $err -Raw)" }
    $smokeText = Get-Content $out -Raw
    if ($smokeText -notmatch '"smoke"\s*:\s*"ok"') { Fail "smoke не подтвердил успешный обход UI: $smokeText" }
    if ($smokeText -notmatch '"failures"\s*:\s*\[\s*\]') { Fail "smoke сообщает ошибки страниц: $smokeText" }
    Write-Host "   packaged smoke: OK"
} finally {
    Pop-Location
}

Write-Host "5/7 повторная установка сохраняет config"
$config = Join-Path $Dir "config\ixi.toml"
Add-Content -Path $config -Value "# marker: settings survive upgrade"
$again = Start-Process -FilePath $Setup -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=$Dir", "/TASKS=", "/LOG=$log"
) -Wait -PassThru
if ($again.ExitCode -ne 0) { Fail "повторная установка вернула $($again.ExitCode)" }
if (-not (Select-String -Path $config -Pattern "settings survive upgrade" -Quiet)) {
    Fail "повторная установка затёрла config\ixi.toml"
}
Write-Host "   config\ixi.toml не затёрт, код 0"

Write-Host "6/7 удаление"
$uninstaller = Join-Path $Dir "unins000.exe"
$remove = Start-Process -FilePath $uninstaller -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"
) -Wait -PassThru
if ($remove.ExitCode -ne 0) { Fail "деинсталлятор вернул $($remove.ExitCode)" }
Start-Sleep -Seconds 3
if (Test-Path $Dir) {
    $left = Get-ChildItem $Dir -Recurse -File -ErrorAction SilentlyContinue |
        Select-Object -First 5 -ExpandProperty Name
    Fail "каталог остался: $($left -join ', ')"
}

# Деинсталлятор не должен удалять пользовательские данные, даже если тестовые
# данные отделены от профиля запускаемой машины.
Write-Host "7/7 очистка изолированных тестовых данных"
if (Test-Path $testData) { Remove-Item $testData -Recurse -Force }
$env:LOCALAPPDATA = $savedLocalAppData
Write-Host "ГОТОВО: чистая установка проверена"
