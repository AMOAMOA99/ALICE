<#
.SYNOPSIS
    Собирает приложение IXI для установки: оболочка Electron + интерфейс + ядро.

.DESCRIPTION
    Раньше установщик клал `ixi-ui.exe` — бинарник удалённого egui-интерфейса.
    Собирать было нечего: такого крейта в проекте нет уже несколько версий.

    Скрипт кладёт в `dist\IXI`:
      * Electron (из node_modules) с именем `IXI.exe`;
      * `resources\app` — код оболочки (`apps\electron\dist`) и её package.json;
      * `resources\core\ixi-core-daemon.exe` — ядро;
      * `ui\dist` — интерфейс (его ищет оболочка по корню установки);
      * `assets\ixi.ico` — значок.

    Раскладка не выдумана: `apps/electron/src/main.ts` считает корень
    приложением на три уровня выше `dist`, поэтому `resources\app\dist`
    разворачивается ровно в корень установки.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\package_electron.ps1
    powershell -ExecutionPolicy Bypass -File scripts\package_electron.ps1 -SkipBuild
    powershell -ExecutionPolicy Bypass -File scripts\package_electron.ps1 -SkipBuild -Smoke
    powershell -ExecutionPolicy Bypass -File scripts\package_electron.ps1 -SkipBuild -Smoke -DataDir "$env:TEMP\ixi-fresh"
#>
[CmdletBinding()]
param(
    # Собирать ли заново (иначе берутся уже собранные артефакты).
    [switch]$SkipBuild,
    # Профиль cargo для ядра.
    [string]$CargoProfile = "release",
    # Прогнать упакованное приложение и проверить, что оно поднимается.
    [switch]$Smoke,
    # Каталог данных для прогона: пустой путь проверяет установку «с нуля»,
    # не трогая настоящую память пользователя.
    [string]$DataDir
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Dist = Join-Path $Root "dist"
$Out = Join-Path $Dist "IXI"

function Say([string]$Text) {
    Write-Host "[package] $Text"
}

function Require([string]$Path, [string]$What) {
    if (-not (Test-Path $Path)) {
        throw "$What не найден: $Path"
    }
}

if (-not $SkipBuild) {
    Say "собираю интерфейс (vite)"
    & npm.cmd --prefix (Join-Path $Root "ui") run build
    if ($LASTEXITCODE -ne 0) { throw "сборка интерфейса не удалась" }

    Say "собираю оболочку (tsc)"
    & npm.cmd --prefix (Join-Path $Root "apps\electron") run build
    if ($LASTEXITCODE -ne 0) { throw "сборка оболочки не удалась" }

    Say "собираю ядро (cargo, профиль $CargoProfile)"
    & cargo build -p ixi-core-daemon --$CargoProfile --manifest-path (Join-Path $Root "Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "сборка ядра не удалась" }
}

$ElectronDist = Join-Path $Root "apps\electron\node_modules\electron\dist"
Require $ElectronDist "бинарник Electron (запустите `npm --prefix apps/electron install`, чтобы он скачался)"
Require (Join-Path $Root "apps\electron\dist\main.js") "собранная оболочка"
Require (Join-Path $Root "ui\dist\index.html") "собранный интерфейс"

$CoreExe = Join-Path $Root "target\$CargoProfile\ixi-core-daemon.exe"
if (-not (Test-Path $CoreExe)) {
    $CoreExe = Join-Path $Root "target\debug\ixi-core-daemon.exe"
}
Require $CoreExe "ядро ixi-core-daemon"
Require (Join-Path $Root "scripts\fetch_runtime.ps1") "скрипт загрузки компонентов"
Require (Join-Path $Root "services\browser\extension\manifest.json") "расширение Chrome для IXI"

# Проверка перед очисткой dist: исключает упаковку не той архитектуры,
# отсутствующих renderer/assets и пустой daemon.
if ((Get-Item $CoreExe).Length -lt 1MB) { throw "daemon подозрительно мал: $CoreExe" }
Require (Join-Path $Root "assets\ixi.ico") "иконка IXI"
Require (Join-Path $Root "ui\dist\assets") "production assets renderer-а"

if (Test-Path $Out) {
    Say "очищаю предыдущую сборку"
    Remove-Item -Recurse -Force $Out
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null

Say "копирую Electron"
Copy-Item -Recurse -Force (Join-Path $ElectronDist "*") $Out
$ElectronExe = Join-Path $Out "electron.exe"
if (Test-Path $ElectronExe) {
    Rename-Item $ElectronExe (Join-Path $Out "IXI.exe")
}

Say "копирую оболочку"
$AppDir = Join-Path $Out "resources\app"
New-Item -ItemType Directory -Force -Path $AppDir | Out-Null
Copy-Item -Recurse -Force (Join-Path $Root "apps\electron\dist") (Join-Path $AppDir "dist")
Copy-Item -Force (Join-Path $Root "apps\electron\package.json") (Join-Path $AppDir "package.json")

Say "копирую ядро"
$CoreDir = Join-Path $Out "resources\core"
New-Item -ItemType Directory -Force -Path $CoreDir | Out-Null
Copy-Item -Force $CoreExe (Join-Path $CoreDir "ixi-core-daemon.exe")
# The daemon resolves `scripts/fetch_runtime.ps1` relative to its own exe.
# Install the loader at `resources/scripts` as well as the app-root copy
# supplied by Inno Setup, so onboarding works from the packaged daemon.
$CoreScripts = Join-Path $Out "resources\scripts"
New-Item -ItemType Directory -Force -Path $CoreScripts | Out-Null
Copy-Item -Force (Join-Path $Root "scripts\fetch_runtime.ps1") $CoreScripts

Say "копирую мост расширения Chrome"
$BrowserExtension = Join-Path $Out "resources\browser-extension"
New-Item -ItemType Directory -Force -Path $BrowserExtension | Out-Null
Copy-Item -Recurse -Force (Join-Path $Root "services\browser\extension\*") $BrowserExtension

Say "копирую интерфейс и значок"
New-Item -ItemType Directory -Force -Path (Join-Path $Out "ui") | Out-Null
Copy-Item -Recurse -Force (Join-Path $Root "ui\dist") (Join-Path $Out "ui\dist")
New-Item -ItemType Directory -Force -Path (Join-Path $Out "assets") | Out-Null
Copy-Item -Force (Join-Path $Root "assets\ixi.ico") (Join-Path $Out "assets\ixi.ico")

Say "готово: $Out"
Say "проверка: запустите $Out\IXI.exe — ядро лежит в resources\core"

if ($Smoke) {
    Say "дымовой прогон упакованного приложения"
    # Переменная ELECTRON_RUN_AS_NODE заставляет бинарник работать как обычный
    # Node: ключ `--smoke` тогда не понимается, и процесс падает с кодом 9.
    # Для проверки окружение должно быть чистым.
    $savedRunAsNode = $env:ELECTRON_RUN_AS_NODE
    $savedNodeOptions = $env:NODE_OPTIONS
    $savedDataDir = $env:IXI_DATA_DIR
    $savedLocalAppData = $env:LOCALAPPDATA
    $env:ELECTRON_RUN_AS_NODE = $null
    $env:NODE_OPTIONS = $null
    if ($DataDir) {
        # Изолировать secure DB, runtime и конфиг smoke от профиля разработчика.
        $env:LOCALAPPDATA = $DataDir
        New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    }
    if ($DataDir) {
        $env:IXI_DATA_DIR = $DataDir
        Say "каталог данных для прогона: $DataDir"
    }
    # Electron — приложение без консоли: PowerShell не ждёт его и не заполняет
    # $LASTEXITCODE. Start-Process тоже не годится — он копирует окружение и
    # спотыкается о ключи, различающиеся только регистром (HTTP_PROXY /
    # http_proxy). Поэтому запускаем процесс напрямую.
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $Out "IXI.exe"
    $psi.Arguments = "--smoke"
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $psi
    try {
        $null = $process.Start()
        $stdout = $process.StandardOutput.ReadToEnd()
        $null = $process.StandardError.ReadToEnd()
        $process.WaitForExit()
        $code = $process.ExitCode

        $line = ($stdout -split "`r?`n" | Where-Object { $_.Trim().StartsWith("{") } | Select-Object -Last 1)
        $data = $null
        if ($line) {
            $data = $line | ConvertFrom-Json
            $pages = @($data.extra.walk.pages).Count
            $failures = @($data.extra.walk.failures)
            Say ("отчёт: smoke={0}, страниц={1}, ошибок={2}, ядро={3}" -f $data.smoke, $pages, $failures.Count, $data.core.state)
            foreach ($failure in $failures) { Write-Host "  $failure" }
        }
        elseif ($stdout) {
            Write-Host $stdout
        }
        if ($code -ne 0) {
            throw "дымовой прогон не прошёл: код выхода $code"
        }
        if (-not $data -or $data.smoke -ne "ok") {
            throw "дымовой прогон завершился с кодом 0 без JSON smoke=ok"
        }
        if (@($data.extra.walk.failures).Count -ne 0) {
            throw "в обходе интерфейса есть ошибки; см. отчёт smoke"
        }
        Say "дымовой прогон пройден"
    }
    finally {
        $env:ELECTRON_RUN_AS_NODE = $savedRunAsNode
        $env:NODE_OPTIONS = $savedNodeOptions
        $env:IXI_DATA_DIR = $savedDataDir
        $env:LOCALAPPDATA = $savedLocalAppData
    }
}
