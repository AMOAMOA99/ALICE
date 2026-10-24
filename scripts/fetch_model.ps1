# ALICE - загрузка локальной модели (Qwen3).
#
# Модели не входят в установщик: они большие и лицензируются отдельно.
# Скрипт кладёт GGUF в runtime-каталог ALICE и проверяет размер.
#
# Использование:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1 -Model qwen3-1.7b

param(
    [ValidateSet("qwen3-8b", "qwen3-4b", "qwen3-1.7b", "qwen2.5-1.5b")]
    [string]$Model = "qwen3-8b",
    [string]$Destination
)

$ErrorActionPreference = "Stop"

$models = @{
    "qwen3-8b"     = @{
        File = "Qwen3-8B-Q4_K_M.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3-8B-GGUF/resolve/master/Qwen3-8B-Q4_K_M.gguf"
        Size = 5027784512
    }
    "qwen3-4b"     = @{
        File = "Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/master/Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
        Size = 2497281120
    }
    "qwen3-1.7b"   = @{
        File = "Qwen3-1.7B-Q4_K_M.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3-1.7B-GGUF/resolve/master/Qwen3-1.7B-Q4_K_M.gguf"
        Size = 0
    }
    "qwen2.5-1.5b" = @{
        File = "qwen2.5-1.5b-instruct-q4_k_m.gguf"
        Url  = ""
        Size = 0
    }}

$spec = $models[$Model]
if (-not $Destination) {
    $Destination = Join-Path $env:LOCALAPPDATA "ALICE\runtime\models"
}
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
$target = Join-Path $Destination $spec.File

if ((Test-Path $target) -and $spec.Size -gt 0) {
    $actual = (Get-Item $target).Length
    if ($actual -eq $spec.Size) {
        Write-Host "Модель уже на месте: $target ($([math]::Round($actual/1GB,2)) ГиБ)"
        exit 0
    }
    Write-Host "Размер не совпадает ($actual вместо $($spec.Size)), докачиваю."
}

if (-not $spec.Url) {
    Write-Host "Для модели '$Model' нет прямой ссылки: положите GGUF вручную в $Destination"
    exit 1
}

Write-Host "Загрузка $Model → $target"
# -C - продолжает недокачанное: сеть до HuggingFace/ModelScope бывает нестабильной.
curl.exe -L --fail --retry 10 --retry-delay 3 --retry-all-errors --max-time 5400 -C - -o $target $spec.Url
if ($LASTEXITCODE -ne 0) {
    throw "curl завершился с кодом $LASTEXITCODE"
}

$actual = (Get-Item $target).Length
if ($spec.Size -gt 0 -and $actual -ne $spec.Size) {
    throw "Размер файла $actual не совпадает с ожидаемым $($spec.Size)"
}
Write-Host "Готово: $target ($([math]::Round($actual/1GB,2)) ГиБ)"
Write-Host "Укажите путь при необходимости: `$env:ALICE_MODEL_DIR = '$Destination'"
