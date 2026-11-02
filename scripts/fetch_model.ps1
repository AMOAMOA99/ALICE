# IXI - загрузка локальной модели (Qwen3).
#
# Модели не входят в установщик: они большие и лицензируются отдельно.
# Скрипт кладёт GGUF в runtime-каталог IXI и проверяет размер.
#
# Использование:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch_model.ps1 -Model qwen3-1.7b-abliterated

param(
    [ValidateSet("qwen3.5-9b-abliterated", "qwen3.5-4b-abliterated", "qwen3-4b-abliterated", "qwen3-1.7b-abliterated", "qwen2.5-0.5b-abliterated", "qwen2.5-1.5b-abliterated", "qwen2.5-3b-abliterated", "qwen2.5-7b-abliterated")]
    [string]$Model = "qwen3.5-9b-abliterated",
    [string]$Destination
)

$ErrorActionPreference = "Stop"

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
}
if (-not $Destination) {
    $Destination = Join-Path $env:LOCALAPPDATA "IXI\runtime\models"
}
$spec = $models[$Model]
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
$target = Join-Path $Destination $spec.File
# Качаем в .part и переименовываем только после проверки размера и сигнатуры.
# Иначе недокачанный GGUF выглядит для выбора модели как установленный:
# eco-профиль берёт самый маленький подходящий файл и падает на обрезанном.
$part = "$target.part"

# GGUF начинается с ASCII "GGUF". Обрезанный или подменённый файл не должен
# выдаваться за рабочую модель — иначе llama-server упадёт уже при запуске.
function Test-GgufFile {
    param([string]$Path)
    try {
        $fs = [IO.File]::OpenRead($Path)
        try {
            $magic = New-Object byte[] 4
            $read = $fs.Read($magic, 0, 4)
        } finally {
            $fs.Dispose()
        }
    } catch {
        return $false
    }
    return $read -eq 4 -and [Text.Encoding]::ASCII.GetString($magic) -eq "GGUF"
}

if ((Test-Path $target) -and $spec.Size -gt 0) {
    $actual = (Get-Item $target).Length
    if ($actual -eq $spec.Size) {
        if (-not (Test-GgufFile $target)) {
            throw "Файл $target совпадает по размеру, но не является GGUF — удалите его и повторите загрузку."
        }
        Write-Host "Модель уже на месте: $target ($([math]::Round($actual/1GB,2)) ГиБ)"
        exit 0
    }
    # Файл от старой версии скрипта, качавшей прямо в target: сохраняем
    # прогресс, перенося его в .part, а не начиная с нуля.
    if (-not (Test-Path $part)) {
        Move-Item -Force $target $part
        Write-Host "Недокачанный файл перенесён в $part — продолжу с места обрыва."
    } else {
        Write-Host "Размер не совпадает ($actual вместо $($spec.Size)); продолжаю $part."
    }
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

# Часть сетей рвёт TLS-соединение на редиректе HuggingFace → CDN: curl тогда
# получает «Connection was reset» и не скачивает ни байта. .NET-клиент тот же
# редирект проходит, поэтому второй путь — докачка через HttpWebRequest:
# Range продолжает файл с места обрыва, а не начинает заново.
function Get-RemoteFile {
    param([string]$Url, [string]$Path, [long]$Expected)

    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    # Считаем не все попытки, а только неудачные подряд. Иначе большой файл
    # (5+ ГиБ) упирается в лимит попыток, хотя каждая докачка приносит байты.
    # Останавливаемся, когда 30 попыток подряд не сдвинули файл.
    $bestSeen = -1
    $stalled = 0
    while ($true) {
        $have = 0
        if (Test-Path $Path) { $have = (Get-Item $Path).Length }
        if ($Expected -gt 0 -and $have -ge $Expected) { return $true }
        if ($have -gt $bestSeen) {
            $bestSeen = $have
            $stalled = 0
        } else {
            $stalled++
        }
        if ($stalled -gt 30) {
            Write-Host "Докачка остановлена: 30 попыток без прогресса (скачано $have байт)."
            return $false
        }

        $request = [Net.HttpWebRequest]::Create($Url)
        $request.Timeout = 60000
        $request.ReadWriteTimeout = 60000
        $request.AllowAutoRedirect = $true
        $request.UserAgent = "IXI-model-fetch/1.0"
        if ($have -gt 0) { $request.AddRange([long]$have) }

        try {
            $response = $request.GetResponse()
            $partial = ($response.StatusCode -eq [Net.HttpStatusCode]::PartialContent)
            # Сервер без поддержки Range отвечает 200 и всем файлом: тогда
            # продолжение невозможно, и файл нужно перезаписать целиком.
            $mode = if ($partial) { [IO.FileMode]::Append } else { [IO.FileMode]::Create }
            $stream = $response.GetResponseStream()
            $file = [IO.File]::Open($Path, $mode, [IO.FileAccess]::Write)
            try {
                $buffer = New-Object byte[] 1048576
                while (($read = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                    $file.Write($buffer, 0, $read)
                }
                $file.Flush()
            } finally {
                $file.Dispose()
                $stream.Dispose()
                $response.Dispose()
            }
        } catch {
            Write-Host "Обрыв ($($_.Exception.Message)); продолжаю с $have байт."
            Start-Sleep -Seconds 2
        }
    }
}

$downloaded = $false
foreach ($url in $urls) {
    if (-not $url) { continue }
    Write-Host "Источник: $url"
    # --retry-all-errors + -C -: обрыв соединения не теряет уже скачанное.
    curl.exe -L --fail --retry 3 --retry-delay 5 --retry-all-errors --max-time 5400 -C - -o $part $url
    if ($LASTEXITCODE -eq 0) { $downloaded = $true; break }
    $actual = 0
    if (Test-Path $part) { $actual = (Get-Item $part).Length }
    Write-Host "curl не справился (код $LASTEXITCODE, скачано $actual байт) — докачиваю через .NET."
    if (Get-RemoteFile -Url $url -Path $part -Expected $spec.Size) { $downloaded = $true; break }
    Write-Host "Источник не отдал файл — пробуем следующий."
}

if (-not $downloaded) {
    throw "Не удалось скачать модель: все источники недоступны"
}

$actual = (Get-Item $part).Length
if ($spec.Size -gt 0 -and $actual -ne $spec.Size) {
    throw "Размер файла $actual не совпадает с ожидаемым $($spec.Size)"
}
# Сигнатуру проверяем и здесь: скачивание могло оборваться ровно на границе
# ожидаемого размера, а такой файл llama-server не примет.
if (-not (Test-GgufFile $part)) {
    throw "Файл $part не похож на GGUF — удалите его и повторите загрузку."
}
# Только теперь файл становится видимым для выбора модели.
Move-Item -Force $part $target
Write-Host "Готово: $target ($([math]::Round($actual/1GB,2)) ГиБ)"
Write-Host "Укажите путь при необходимости: `$env:IXI_MODEL_DIR = '$Destination'"
