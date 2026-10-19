# ALICE — проверка чистой установки.
#
# Берёт готовый установщик `dist\ALICE-Setup-<версия>.exe`, ставит его во
# временный каталог, проверяет состав, запускает установленное окно и
# `--self-check`, затем удаляет. Система после проверки остаётся чистой:
# компоненты ИИ (4 ГБ) не скачиваются, ярлыки не создаются.
#
# Запуск:
#   powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\verify_install.ps1 -Setup dist\ALICE-Setup-0.5.0.exe
#
# Сначала соберите установщик: scripts\build.ps1.

param(
    [string]$Setup,
    [string]$Dir = (Join-Path $env:TEMP "alice-install-test")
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
    $Setup = Join-Path $root "dist\ALICE-Setup-$version.exe"
}
if (-not (Test-Path $Setup)) { Fail "нет установщика: $Setup (сначала scripts\build.ps1)" }
$Setup = (Resolve-Path $Setup).Path
$log = Join-Path $env:TEMP "alice-install.log"

Write-Host "1/6 удаление прошлой попытки"
if (Test-Path $Dir) { Remove-Item $Dir -Recurse -Force }

Write-Host "2/6 тихая установка: $Setup"
$install = Start-Process -FilePath $Setup -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=$Dir", "/TASKS=", "/LOG=$log"
) -Wait -PassThru
if ($install.ExitCode -ne 0) { Fail "установщик вернул $($install.ExitCode), журнал: $log" }

Write-Host "3/6 состав установки"
$required = @(
    "alice-ui.exe",
    "alice-cli.exe",
    "config\alice.toml",
    "LICENSE",
    "README.md",
    "scripts\fetch_runtime.ps1",
    "unins000.exe"
)
foreach ($item in $required) {
    if (-not (Test-Path (Join-Path $Dir $item))) { Fail "нет $item" }
}
$size = [math]::Round((Get-ChildItem $Dir -Recurse -File | Measure-Object Length -Sum).Sum / 1MB, 1)
Write-Host "   всё на месте, $size МБ"

Write-Host "4/6 запуск из установленного каталога"
Push-Location $Dir
try {
    # `Start-Process` с перенаправлением потоков: PowerShell 5.1 иначе считает
    # любую строку в stderr (а CLI пишет туда «завершена штатно») ошибкой и
    # обрывает проверку, хотя код возврата 0.
    $out = Join-Path $env:TEMP "alice-self-check.out"
    $err = Join-Path $env:TEMP "alice-self-check.err"
    $cli = Join-Path $Dir "alice-cli.exe"
    $check = Start-Process -FilePath $cli -ArgumentList @("--self-check") `
        -WorkingDirectory $Dir -Wait -PassThru `
        -RedirectStandardOutput $out -RedirectStandardError $err -WindowStyle Hidden
    if ($check.ExitCode -ne 0) { Fail "self-check вернул $($check.ExitCode)" }
    $text = (Get-Content $out -Raw) + (Get-Content $err -Raw)
    if ($text -notmatch "READY") { Fail "self-check без READY:`n$text" }
    Write-Host "   self-check: READY"

    $ui = Start-Process -FilePath ".\alice-ui.exe" -PassThru
    Start-Sleep -Seconds 12
    $ui.Refresh()
    if ($ui.HasExited) { Fail "окно закрылось само (код $($ui.ExitCode))" }
    if ($ui.MainWindowTitle -ne "ALICE") { Fail "заголовок окна '$($ui.MainWindowTitle)'" }
    Write-Host "   окно: $($ui.MainWindowTitle), $([math]::Round($ui.WorkingSet64 / 1MB, 1)) МБ"
    Stop-Process -Id $ui.Id -Force
} finally {
    Pop-Location
}

Write-Host "5/6 повторная установка сохраняет настройки"
$config = Join-Path $Dir "config\alice.toml"
Add-Content -Path $config -Value "# marker: settings survive upgrade"
$again = Start-Process -FilePath $Setup -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=$Dir", "/TASKS=", "/LOG=$log"
) -Wait -PassThru
if ($again.ExitCode -ne 0) { Fail "повторная установка вернула $($again.ExitCode)" }
if (-not (Select-String -Path $config -Pattern "settings survive upgrade" -Quiet)) {
    Fail "повторная установка затёрла config\alice.toml"
}
Write-Host "   config\alice.toml не затёрт, код 0"

Write-Host "6/6 удаление"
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

# Компоненты ИИ и память живут отдельно и переживают удаление — это не мусор,
# а данные пользователя.
$runtime = Join-Path $env:LOCALAPPDATA "ALICE\runtime"
$kept = if (Test-Path $runtime) { "да" } else { "нет (компоненты не ставились)" }
Write-Host "   каталог удалён; runtime оставлен: $kept"
Write-Host "ГОТОВО: чистая установка проверена"
