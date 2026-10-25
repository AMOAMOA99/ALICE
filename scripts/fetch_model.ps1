# ALICE - загрузка локальной модели (Qwen3).
#
# Модели не входят в установщик: они большие и лицензируются отдельно.
# Скрипт кладёт GGUF в runtime-каталог ALICE и проверяет размер.
#
# Использование:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1 -Model qwen3-1.7b

param(
    [ValidateSet("qwen3.5-9b", "qwen3.5-4b", "qwen3-8b", "qwen3-4b", "qwen3-1.7b", "qwen2.5-1.5b")]
    [string]$Model = "qwen3.5-9b",
    [string]$Destination
)

$ErrorActionPreference = "Stop"

$models = @{
    # Qwen3.5-9B — целевая модель диалога. 5,29 ГиБ Q4_K_M, архитектура qwen35,
    # контекст 262k (фактически используется 4k — см. context_limit в local.rs).
    "qwen3.5-9b"   = @{
        File = "Qwen3.5-9B-Q4_K_M.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3.5-9B-GGUF/resolve/master/Qwen3.5-9B-Q4_K_M.gguf"
        UrlAlt = "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf"
        Size = 5680522464
    }
    # Draft-модель для speculative decoding: 4B того же семейства, общий словарь.
    # ВАЖНО: общий словарь обязателен — Qwen3-4B не подходит, у него другой
    # токенизатор, и llama.cpp откажется строить draft-дерево.
    "qwen3.5-4b"   = @{
        File = "Qwen3.5-4B-Q4_K_M.gguf"
        Url  = "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-Q4_K_M.gguf"
        UrlAlt = "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf"
        Size = 2740937888
    }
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
# Зеркала перебираются по очереди: одно может резать соединение, второе — нет.
$urls = @($spec.Url)
if ($spec.UrlAlt) { $urls += $spec.UrlAlt }

$downloaded = $false
foreach ($url in $urls) {
    if (-not $url) { continue }
    Write-Host "Источник: $url"
    # --retry-all-errors + -C -: обрыв соединения не теряет уже скачанное.
    curl.exe -L --fail --retry 20 --retry-delay 5 --retry-all-errors --max-time 5400 -C - -o $target $url
    if ($LASTEXITCODE -eq 0) { $downloaded = $true; break }
    $actual = 0
    if (Test-Path $target) { $actual = (Get-Item $target).Length }
    Write-Host "Источник не отдал файл (код $LASTEXITCODE, скачано $actual байт) — пробуем следующий."
}

if (-not $downloaded) {
    throw "Не удалось скачать модель: все источники недоступны"
}

$actual = (Get-Item $target).Length
if ($spec.Size -gt 0 -and $actual -ne $spec.Size) {
    throw "Размер файла $actual не совпадает с ожидаемым $($spec.Size)"
}
Write-Host "Готово: $target ($([math]::Round($actual/1GB,2)) ГиБ)"
Write-Host "Укажите путь при необходимости: `$env:ALICE_MODEL_DIR = '$Destination'"
