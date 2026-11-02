# IXI - загрузка компонентов ИИ (runtime).
#
# Что скачивается:
#   llama.cpp (CPU + Vulkan)  - движок локальной модели
#   Qwen3 GGUF                - сама модель
#   Vosk + русская модель     - распознавание речи (см. -VoskModel)
#   Silero                    - синтез речи (xenia/kseniya/baya)
#   Piper                     - резервный синтез речи
#   Tesseract                 - OCR (rus+eng)
#
# Модели весят около 4 ГБ, поэтому в установщик они не входят: скрипт
# качает их при установке и докачивает при обрыве связи.
#
# Использование:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -Model qwen3-1.7b-abliterated
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -SkipOptional
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_runtime.ps1 -VoskModel ru-0.42

param(
    [ValidateSet("qwen3.5-9b-abliterated", "qwen3.8-27b", "qwen3.5-4b-abliterated", "qwen3-4b-abliterated", "qwen3-1.7b-abliterated", "qwen2.5-0.5b-abliterated", "qwen2.5-1.5b-abliterated", "qwen2.5-3b-abliterated", "qwen2.5-7b-abliterated")]
    [string]$Model = "qwen3.5-9b-abliterated",
    # Модель голоса. Отдельная от основной: синтез речи занимает ~4,8 ГиБ, и
    # 9B рядом с ним на карте 12 ГиБ не помещается — голос идёт на 4B.
    # "none" — не качать (тогда голос откатится на самую лёгкую модель).
    [ValidateSet("qwen3-4b-abliterated", "qwen3.5-4b-abliterated", "none")]
    [string]$VoiceModel = "qwen3-4b-abliterated",
    # Русская модель Vosk: крупные точнее, но весят больше (см. $voskSpecs).
    [ValidateSet("small-ru-0.22", "ru-0.22", "ru-0.42")]
    [string]$VoskModel = "small-ru-0.22",
    # Пропустить необязательное (Piper, Tesseract).
    [switch]$SkipOptional,
    # Только проверить, что уже лежит на месте.
    [switch]$Check,
    [string]$Root
)

$ErrorActionPreference = "Stop"

if (-not $Root) {
    $Root = Join-Path $env:LOCALAPPDATA "IXI\runtime"
}
New-Item -ItemType Directory -Force -Path $Root | Out-Null

# Файл состояния для оболочки. Скрипт запускается отдельным процессом без
# окна, и без этого файла панель не знает, идёт ли загрузка, сколько уже
# скачано и не оборвалась ли она.
$statusFile = Join-Path $Root "install-status.json"
$script:stage = "Подготовка"
# До проверки окружения писать нечего: -Check ничего не качает, и «идёт
# загрузка» на пустом месте — это ложь, которую видно в панели.
$script:report = $false

$python = "python"
$models = @{
    "qwen3.5-9b-abliterated" = @{
        File = "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf"
        Url  = "https://huggingface.co/interimlabs/InterimLabs-Huihui-Qwen3.5-9B-abliterated-GGUF-Q4_K_M/resolve/main/model.gguf"
        Size = 5627045248
    }
    "qwen3.5-4b-abliterated" = @{
        File = "Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf"
        Url  = "https://huggingface.co/mradermacher/Huihui-Qwen3.5-4B-abliterated-GGUF/resolve/main/Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf"
        Size = 2707514688
    }
    "qwen3-4b-abliterated" = @{
        File = "huihui-ai.Qwen3-4B-abliterated.Q4_K_M.gguf"
        Url  = "https://huggingface.co/DevQuasar/huihui-ai.Qwen3-4B-abliterated-GGUF/resolve/main/huihui-ai.Qwen3-4B-abliterated.Q4_K_M.gguf"
        Size = 2497276608
    }
    "qwen3-1.7b-abliterated" = @{
        File = "Qwen3-1.7B-abliterated.Q4_K_M.gguf"
        Url  = "https://huggingface.co/mradermacher/Qwen3-1.7B-abliterated-GGUF/resolve/main/Qwen3-1.7B-abliterated.Q4_K_M.gguf"
        Size = 1107409024
    }
    "qwen2.5-0.5b-abliterated" = @{
        File = "Qwen2.5-0.5B-Instruct-abliterated.Q4_K_M.gguf"
        Url = "https://huggingface.co/mradermacher/Qwen2.5-0.5B-Instruct-abliterated-GGUF/resolve/main/Qwen2.5-0.5B-Instruct-abliterated.Q4_K_M.gguf"
        Size = 397808512
    }
    "qwen2.5-1.5b-abliterated" = @{
        File = "Qwen2.5-1.5B-Instruct-abliterated.Q4_K_M.gguf"
        Url = "https://huggingface.co/mradermacher/Qwen2.5-1.5B-Instruct-abliterated-GGUF/resolve/main/Qwen2.5-1.5B-Instruct-abliterated.Q4_K_M.gguf"
        Size = 986049088
    }
    "qwen2.5-3b-abliterated" = @{
        File = "Qwen2.5-3B-Instruct-abliterated.Q4_K_M.gguf"
        Url = "https://huggingface.co/mradermacher/Qwen2.5-3B-Instruct-abliterated-GGUF/resolve/main/Qwen2.5-3B-Instruct-abliterated.Q4_K_M.gguf"
        Size = 1929903520
    }
    "qwen2.5-7b-abliterated" = @{
        File = "Qwen2.5-7B-Instruct-abliterated.Q4_K_M.gguf"
        Url = "https://huggingface.co/mradermacher/Qwen2.5-7B-Instruct-abliterated-GGUF/resolve/main/Qwen2.5-7B-Instruct-abliterated.Q4_K_M.gguf"
        Size = 4683074560
    }
    # Heavy handoff model (27B), kept unchanged.
    "qwen3.8-27b" = @{
        File = "Qwen3.8-27B-UD-Q2_K_XL.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3.8-27B-GGUF/resolve/master/Qwen3.8-27B-UD-Q2_K_XL.gguf"
        Size = 9828981664
    }
}

# Русские модели Vosk: small — 46 МБ, но на живой речи ошибается заметно чаще.
# ru-0.22 и ru-0.42 — 1.5–1.8 ГБ и точнее. Приложение само берёт самую
# крупную из установленных, поэтому достаточно перезапустить скрипт с
# -VoskModel, чтобы распознавание стало лучше.
$voskSpecs = @{
    "small-ru-0.22" = @{
        Dir = "vosk-model-small-ru-0.22"
        Url = "https://alphacephei.com/vosk/models/vosk-model-small-ru-0.22.zip"
    }
    "ru-0.22"       = @{
        Dir = "vosk-model-ru-0.22"
        Url = "https://alphacephei.com/vosk/models/vosk-model-ru-0.22.zip"
    }
    "ru-0.42"       = @{
        Dir = "vosk-model-ru-0.42"
        Url = "https://alphacephei.com/vosk/models/vosk-model-ru-0.42.zip"
    }
}
$voskSpec = $voskSpecs[$VoskModel]

# Записать состояние загрузки для оболочки.
#
# Пишется атомарно — временный файл и переименование: ядро читает этот файл
# в любой момент, а половина JSON выглядит как «загрузка сломалась», хотя
# она идёт.
function Write-Status($state, $file, $downloaded, $total, $message) {
    if (-not $script:report) { return }
    $payload = [ordered]@{
        state      = $state
        stage      = $script:stage
        file       = $file
        downloaded = [int64]$downloaded
        total      = [int64]$total
        updated    = [int64][DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
        message    = $message
    } | ConvertTo-Json -Compress
    $temp = "$statusFile.tmp"
    try {
        [System.IO.File]::WriteAllText($temp, $payload, (New-Object System.Text.UTF8Encoding($false)))
        Move-Item -Force $temp $statusFile
    } catch {
        # Состояние — удобство, а не сама работа: не записалось, значит панель
        # покажет меньше. Бросать из-за этого загрузку нельзя.
    }
}

function Write-Step($text) {
    Write-Host ""
    Write-Host "== $text" -ForegroundColor Cyan
    $script:stage = $text
    Write-Status "running" "" 0 0 ""
}

function Get-Remote($url, $target, $expected, $label) {
    # Этап уже назван Write-Step перед загрузкой, и он же — лучшая подпись:
    # «Модель qwen3.5-9b» человеку понятнее, чем имя файла.
    if (-not $label) { $label = $script:stage }
    $leaf = Split-Path -Leaf $target
    if (-not $url) {
        Write-Host "  нет ссылки: положите файл вручную в $target" -ForegroundColor Yellow
        return $false
    }
    if ((Test-Path $target) -and $expected -gt 0) {
        if ((Get-Item $target).Length -eq $expected) {
            Write-Host "  уже на месте: $leaf"
            return $true
        }
    } elseif (Test-Path $target) {
        Write-Host "  уже на месте: $leaf"
        return $true
    }

    # Докачка: curl дописывает в существующий файл, поэтому его размер и есть
    # «сколько уже скачано».
    $have = 0
    if (Test-Path $target) { $have = (Get-Item $target).Length }
    Write-Host "  загрузка $leaf…"
    Write-Status "running" $leaf $have $expected "загрузка"

    # Запуск через .NET, а не через Start-Process: у Start-Process есть ошибка
    # с окружением, где заведены и HTTPS_PROXY, и https_proxy — переменные
    # Windows регистронезависимы, а словарь cmdlet регистрозависим, и запуск
    # падает на «элемент уже добавлен». curl тогда не стартует вовсе.
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "curl.exe"
    $psi.Arguments = "-L --fail --retry 10 --retry-delay 3 --retry-all-errors " +
        "--max-time 5400 -C - -o `"$target`" `"$url`""
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $proc = [System.Diagnostics.Process]::Start($psi)

    # Пока curl работает, раз в секунду пишем, сколько скачано. Чаще незачем,
    # реже — прогресс выглядит замершим.
    while (-not $proc.HasExited) {
        Start-Sleep -Milliseconds 900
        if (Test-Path $target) { $have = (Get-Item $target).Length }
        Write-Status "running" $leaf $have $expected ""
    }
    $code = $proc.ExitCode
    $proc.Dispose()

    if ($code -ne 0) {
        Write-Host "  ОШИБКА загрузки (код $code)" -ForegroundColor Red
        Write-Status "failed" $leaf $have $expected "curl завершился с кодом $code"
        return $false
    }
    if (Test-Path $target) { $have = (Get-Item $target).Length }
    if ($expected -gt 0 -and $have -ne $expected) {
        Write-Host "  размер не совпал: $have вместо $expected" -ForegroundColor Red
        Write-Status "failed" $leaf $have $expected "размер не совпал"
        return $false
    }
    Write-Status "running" $leaf $have $expected "скачано"
    return $true
}

# ---------------------------------------------------------------------------
Write-Step "Проверка окружения"

$checks = [ordered]@{}
$checks["llama-server"] = Test-Path (Join-Path $Root "cpu\llama-server.exe")
# CUDA-бэкенд: на NVIDIA он в разы быстрее Vulkan (замерено 2026-10-25:
# 212 tok/s против 9,7 tok/s на prompt processing для Qwen3.5-9B).
$checks["llama-server CUDA"] = Test-Path (Join-Path $Root "cuda\llama-server.exe")
$checks["модель $Model"] = Test-Path (Join-Path $Root "models\$($models[$Model].File)")
if ($VoiceModel -ne "none") {
    $checks["модель голоса $VoiceModel"] = Test-Path (Join-Path $Root "models\$($models[$VoiceModel].File)")
}
$checks["Vosk libvosk"] = Test-Path (Join-Path $Root "vosk\wheel\vosk\libvosk.dll")
$checks["Vosk модель $VoskModel"] = Test-Path (Join-Path $Root "vosk\$($voskSpec.Dir)")
$checks["Silero v5_5"] = Test-Path (Join-Path $Root "silero\v5_5_ru.pt")
# venv для воркеров: поиск и чтение страниц идут через playwright, и он должен
# жить рядом с runtime, а не в том Python, который случайно первый в PATH.
$checks["venv воркеров"] = Test-Path (Join-Path $Root "venv\Scripts\python.exe")
$checks["Piper"] = Test-Path (Join-Path $Root "piper\piper\piper.exe")
# Tesseract обычно ставится системно, а tessdata лежит в runtime.
$tessExe = @(
    (Join-Path $Root "tesseract\tesseract.exe"),
    "C:\Program Files\Tesseract-OCR\tesseract.exe",
    "C:\Program Files (x86)\Tesseract-OCR\tesseract.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
$checks["Tesseract"] = $tessExe -and (Test-Path (Join-Path $Root "tesseract\tessdata\rus.traineddata"))

foreach ($key in $checks.Keys) {
    $mark = if ($checks[$key]) { "OK  " } else { "НЕТ " }
    $color = if ($checks[$key]) { "Green" } else { "Yellow" }
    Write-Host "  [$mark] $key" -ForegroundColor $color
}

$pythonOk = $false
try {
    & $python -c "import sys" 2>$null
    $pythonOk = ($LASTEXITCODE -eq 0)
} catch {
    $pythonOk = $false
}
Write-Host "  [$(if ($pythonOk) { 'OK  ' } else { 'НЕТ ' })] Python ($python)" -ForegroundColor $(if ($pythonOk) { "Green" } else { "Yellow" })

if ($Check) {
    $missing = @($checks.Keys | Where-Object { -not $checks[$_] })
    if ($missing.Count -eq 0 -and $pythonOk) {
        Write-Host ""
        Write-Host "Всё на месте." -ForegroundColor Green
        exit 0
    }
    Write-Host ""
    Write-Host "Отсутствует: $($missing -join ', ')" -ForegroundColor Yellow
    exit 1
}

# Дальше скрипт действительно качает — с этого места панель может показывать
# состояние загрузки.
$script:report = $true

# ---------------------------------------------------------------------------
# Готовые сборки llama.cpp лежат только в ночных сборках: последний «релиз»
# (v0.8.0) содержит один файл nightly-tag.txt и никаких бинарников. Раньше
# здесь брался releases/latest, и установщик честно сообщал «не найден архив»,
# хотя архив есть — в ночной сборке. Проверено 2026-10-30.
$nightlies = @()
try {
    $nightlies = Invoke-RestMethod -Uri "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=8" -TimeoutSec 60 |
        Where-Object { $_.tag_name -match '^b\d+$' }
} catch {
    Write-Host "  не удалось получить список сборок: $($_.Exception.Message)" -ForegroundColor Yellow
}
$nightly = $nightlies | Select-Object -First 1

if (-not $checks["llama-server"]) {
    Write-Step "llama.cpp (CPU)"
    $asset = $null
    if ($nightly) {
        $asset = $nightly.assets | Where-Object { $_.name -match 'win-cpu-x64.*\.zip$' } | Select-Object -First 1
    }
    if (-not $asset) {
        Write-Host "  не найден архив для Windows x64; скачайте llama.cpp вручную в $Root\cpu" -ForegroundColor Red
    } else {
        $zip = Join-Path $Root "llama-cpu.zip"
        Get-Remote $asset.browser_download_url $zip 0 | Out-Null
        if (Test-Path $zip) {
            Expand-Archive -Path $zip -DestinationPath (Join-Path $Root "cpu") -Force
            Remove-Item -Force $zip -ErrorAction SilentlyContinue
            Write-Host "  распаковано в cpu\" -ForegroundColor Green
        }
    }
}

# CUDA-сборка нужна только там, где есть NVIDIA: на машине без неё это
# полтора гигабайта, которые не запустятся ни разу. Проверка — по наличию
# nvidia-smi, того же признака, которым пользуется ядро.
$hasNvidia = $null -ne (Get-Command "nvidia-smi" -ErrorAction SilentlyContinue)
if (-not $checks["llama-server CUDA"] -and $hasNvidia) {
    Write-Step "llama.cpp (CUDA)"
    # CUDA-сборка лежит только в ночных сборках: релиз содержит исходники.
    # На ночной сборке prompt processing в ~22 раза быстрее, чем на Vulkan.
    if (-not $nightly) {
        Write-Host "  ночная сборка не найдена; поставьте llama.cpp CUDA вручную в $Root\cuda" -ForegroundColor Yellow
    } else {
        $base = "https://github.com/ggml-org/llama.cpp/releases/download/$($nightly.tag_name)"
        $cudaDir = Join-Path $Root "cuda"
        New-Item -ItemType Directory -Force -Path $cudaDir | Out-Null
        # Основная сборка и cudart (cublas) — два разных архива.
        $binAsset = $nightly.assets | Where-Object { $_.name -match 'win-cuda-12\.4-x64\.zip$' -and $_.name -notmatch 'cudart' } | Select-Object -First 1
        $cudartAsset = $nightly.assets | Where-Object { $_.name -match 'cudart.*win-cuda-12\.4-x64\.zip$' } | Select-Object -First 1
        if ($binAsset) {
            $zip = Join-Path $Root "llama-cuda.zip"
            if (Get-Remote $binAsset.browser_download_url $zip 0) {
                Expand-Archive -Path $zip -DestinationPath $cudaDir -Force
                Write-Host "  распаковано в cuda\" -ForegroundColor Green
            }
        } else {
            Write-Host "  архив CUDA не найден в $($nightly.tag_name)" -ForegroundColor Yellow
        }
        if ($cudartAsset) {
            $zip = Join-Path $Root "cudart-cuda.zip"
            if (Get-Remote $cudartAsset.browser_download_url $zip 0) {
                Expand-Archive -Path $zip -DestinationPath $cudaDir -Force
                Write-Host "  cudart (cublas) распакован в cuda\" -ForegroundColor Green
            }
        }
    }
}

if (-not $checks["модель $Model"]) {
    Write-Step "Модель $Model"
    $spec = $models[$Model]
    $target = Join-Path $Root "models\$($spec.File)"
    New-Item -ItemType Directory -Force -Path (Split-Path $target) | Out-Null
    Get-Remote $spec.Url $target $spec.Size | Out-Null
}

# Модель голоса: отдельная от основной. Без неё голосовой ход откатывается
# на самую лёгкую модель — она помещается рядом с синтезом, но отвечает слабо.
if ($VoiceModel -ne "none" -and -not $checks["модель голоса $VoiceModel"]) {
    Write-Step "Модель голоса $VoiceModel"
    $spec = $models[$VoiceModel]
    $target = Join-Path $Root "models\$($spec.File)"
    New-Item -ItemType Directory -Force -Path (Split-Path $target) | Out-Null
    Get-Remote $spec.Url $target $spec.Size | Out-Null
}

if (-not $checks["Vosk libvosk"]) {
    Write-Step "Vosk (распознавание речи)"
    $vosk = Join-Path $Root "vosk"
    New-Item -ItemType Directory -Force -Path $vosk | Out-Null
    # Колесо Vosk содержит libvosk.dll и обёртку.
    # Ссылка на PyPI содержит хеш от пути и меняется при каждой пересборке
    # пакета: зашитая ссылка однажды устарела, скачался пустой файл — и голос
    # молчал, а установщик рапортовал об успехе. Поэтому адрес и размер
    # берёмся из официального API PyPI; запасной вариант — закреплённая
    # ссылка, если API недоступен.
    $voskWheelUrl = "https://files.pythonhosted.org/packages/c0/4c/deb0861f7da9696f8a255f1731bb73e9412cca29c4b3888a3fcb2a930a59/vosk-0.3.45-py3-none-win_amd64.whl"
    $voskWheelSize = 13997596
    try {
        $pypi = Invoke-RestMethod -Uri "https://pypi.org/pypi/vosk/json" -TimeoutSec 60
        $wheel = $pypi.urls | Where-Object { $_.filename -like "*win_amd64.whl" } | Select-Object -First 1
        if ($wheel) {
            $voskWheelUrl = [string]$wheel.url
            $voskWheelSize = [int64]$wheel.size
        }
    } catch {
        Write-Host "  PyPI недоступен: берём закреплённую ссылку на колесо Vosk" -ForegroundColor Yellow
    }
    $ok = Get-Remote $voskWheelUrl (Join-Path $vosk "vosk.whl") $voskWheelSize
    if ($ok) {
        Expand-Archive -Path (Join-Path $vosk "vosk.whl") -DestinationPath (Join-Path $vosk "wheel") -Force
    }
    # Распакованное колесо — единственный признак, что распознавание в
    # принципе заработает. Без проверки пустой архив считался успехом.
    if (-not (Test-Path (Join-Path $vosk "wheel\vosk\libvosk.dll"))) {
        Write-Host "  колесо Vosk распаковано не полностью: нет libvosk.dll" -ForegroundColor Red
        Write-Status "failed" "vosk.whl" 0 $voskWheelSize "нет libvosk.dll после распаковки"
    }
}

if (-not $checks["Vosk модель $VoskModel"]) {
    Write-Step "Русская модель Vosk ($VoskModel)"
    $vosk = Join-Path $Root "vosk"
    New-Item -ItemType Directory -Force -Path $vosk | Out-Null
    if (-not (Test-Path (Join-Path $vosk $voskSpec.Dir))) {
        # Имя архива своё для каждой модели, чтобы смена модели не подхватила
        # уже скачанный архив другой модели.
        $modelZip = Join-Path $vosk "$($voskSpec.Dir).zip"
        Get-Remote $voskSpec.Url $modelZip 0 | Out-Null
        if (Test-Path $modelZip) {
            Expand-Archive -Path $modelZip -DestinationPath $vosk -Force
        }
    }
}

if (-not $checks["Silero v5_5"]) {
    Write-Step "Silero v5_5 (синтез речи, SSML)"
    $silero = Join-Path $Root "silero"
    New-Item -ItemType Directory -Force -Path $silero | Out-Null
    $model = Join-Path $silero "v5_5_ru.pt"
    # Новая модель понимает SSML: паузы, темп и тон задаются без растяжения
    # и не портят тембр. Старая v5_ru.pt, если она уже есть, остаётся
    # запасным вариантом.
    $ok = Get-Remote -url "https://models.silero.ai/models/tts/ru/v5_5_ru.pt" -target $model -expected 145420684
    if (-not $ok) {
        Write-Host "  положите v5_5_ru.pt вручную в $silero" -ForegroundColor Yellow
        if (Test-Path (Join-Path $silero "v5_ru.pt")) {
            Write-Host "  найдена старая v5_ru.pt: речь будет без SSML" -ForegroundColor Yellow
        }
    }
    if ($pythonOk) {
        Write-Host "  проверка пакетов Python…"
        & $python -c "import torch, scipy, numpy" 2>$null
        if ($LASTEXITCODE -ne 0) {
            Write-Host "  установите: pip install torch scipy numpy" -ForegroundColor Yellow
        }
    }
}

if (-not $SkipOptional) {
    if (-not $checks["Piper"]) {
        Write-Step "Piper (резервный синтез)"
        Write-Host "  скачайте piper_windows_amd64.zip и ru_RU-irina-medium.onnx с github.com/rhasspy/piper" -ForegroundColor Yellow
    }
    if (-not $checks["Tesseract"]) {
        Write-Step "Tesseract (OCR)"
        Write-Host "  winget install UB-Mannheim.TesseractOCR" -ForegroundColor Yellow
        Write-Host "  затем положите rus.traineddata в runtime\tesseract\tessdata" -ForegroundColor Yellow
    }
}

# ---------------------------------------------------------------------------
# Воркеры (поиск, чтение страниц, документы) работают на Python с playwright.
# Ставим зависимости в venv рядом с runtime: приложение не должно зависеть от
# того, какой python первым оказался в PATH. Именно так поиск и ломался —
# «playwright недоступен» при рабочем Python на машине (2026-10-31).
$venvDir = Join-Path $Root "venv"
$venvPython = Join-Path $venvDir "Scripts\python.exe"
if (-not $checks["venv воркеров"]) {
    if (-not $pythonOk) {
        Write-Step "Python-зависимости воркеров"
        Write-Host "  Python не найден: установите python.org 3.12+ и повторите" -ForegroundColor Yellow
    } else {
        Write-Step "Python-зависимости воркеров (playwright)"
        & $python -m venv $venvDir 2>&1 | Out-Null
        if (Test-Path $venvPython) {
            & $venvPython -m pip install --disable-pip-version-check --quiet --upgrade pip 2>&1 | Out-Null
            & $venvPython -m pip install --disable-pip-version-check --quiet playwright greenlet 2>&1 | Out-Null
            # Проверяем не импорт, а драйвер: импорт проходит и на сломанном
            # greenlet, а падал бы первый же поиск.
            & $venvPython -c "from playwright.sync_api import sync_playwright; p = sync_playwright().start(); p.stop()" 2>&1 | Out-Null
            if ($LASTEXITCODE -eq 0) {
                Write-Host "  готово: $venvPython" -ForegroundColor Green
            } else {
                Write-Host "  зависимости не заработали: $venvPython -m pip install playwright greenlet" -ForegroundColor Yellow
            }
        } else {
            Write-Host "  venv не создан; проверьте python -m venv" -ForegroundColor Yellow
        }
    }
}

# ---------------------------------------------------------------------------
Write-Step "Итог"

$ok = (Test-Path (Join-Path $Root "cpu\llama-server.exe")) -and
      (Test-Path (Join-Path $Root "models\$($models[$Model].File)")) -and
      (Test-Path $venvPython)

if ($ok) {
    Write-Host "Готово. Модель: $($models[$Model].File)" -ForegroundColor Green
    Write-Host "Распознавание речи: $($voskSpec.Dir)"
    Write-Host "Каталог: $Root"
    Write-Status "done" "" 0 0 "Модель: $($models[$Model].File)"
    exit 0
}
Write-Host "Установка неполная: см. сообщения выше." -ForegroundColor Red
Write-Status "failed" "" 0 0 "Установка неполная: см. сообщения в окне загрузки"
exit 1
