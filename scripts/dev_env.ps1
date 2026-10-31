# IXI — окружение разработки из каталога проекта.
#
# Зачем: модели, движок и venv раньше лежали в %TEMP% и в %LOCALAPPDATA%, и
# временный каталог однажды вычистился вместе с гигабайтом модели и venv с
# playwright (проверено 2026-10-31). Теперь всё, что скачивается для
# разработки, живёт в проекте: runtime\ и .tools\.
#
# Использование (в текущей сессии PowerShell):
#   . .\scripts\dev_env.ps1
#   cargo test -p ixi-runtime --test reference_criteria
#
# Живые тесты без этих переменных честно пропускаются: они не должны падать на
# машине без модели.

$projectRoot = Split-Path -Parent $PSScriptRoot
$runtime = Join-Path $projectRoot "runtime"
$tools = Join-Path $projectRoot ".tools"

# Данные приложения (память, настройки, обновления) — рядом с проектом, а не в
# профиле пользователя: на C от проекта ничего не остаётся.
$local = Join-Path $projectRoot "local"
New-Item -ItemType Directory -Force -Path $local | Out-Null
$env:IXI_DATA_DIR = $local

# Браузеры Playwright — тоже в проекте (719 МБ на C были бы лишними).
$browsers = Join-Path $tools "ms-playwright"
if (Test-Path $browsers) {
    $env:PLAYWRIGHT_BROWSERS_PATH = $browsers
}

if (Test-Path (Join-Path $runtime "cpu\llama-server.exe")) {
    $env:IXI_LLAMA_SERVER = Join-Path $runtime "cpu\llama-server.exe"
}
if (Test-Path (Join-Path $runtime "models")) {
    $env:IXI_MODEL_DIR = Join-Path $runtime "models"
}
$venvPython = Join-Path $runtime "venv\Scripts\python.exe"
if (Test-Path $venvPython) {
    # Воркеры (поиск, чтение страниц) — через venv проекта, а не через тот
    # python, который случайно первый в PATH.
    $env:IXI_PYTHON = $venvPython
}

# Сборка SQLCipher (фаза 7) требует полный Perl и nasm: Git-овский perl урезан,
# OpenSSL на нём не конфигурируется.
$perlBin = Join-Path $tools "perl\bin"
$nasmBin = Join-Path $tools "nasm-2.16.03"
foreach ($dir in @($perlBin, $nasmBin)) {
    if ((Test-Path $dir) -and ($env:PATH -notlike "*$dir*")) {
        $env:PATH = "$dir;$env:PATH"
    }
}

Write-Host "IXI окружение:" -ForegroundColor Cyan
foreach ($name in @("IXI_LLAMA_SERVER", "IXI_MODEL_DIR", "IXI_PYTHON", "IXI_DATA_DIR", "PLAYWRIGHT_BROWSERS_PATH")) {
    $value = [Environment]::GetEnvironmentVariable($name)
    $mark = if ($value) { "OK  " } else { "НЕТ " }
    $color = if ($value) { "Green" } else { "Yellow" }
    Write-Host "  [$mark] $name = $value" -ForegroundColor $color
}
