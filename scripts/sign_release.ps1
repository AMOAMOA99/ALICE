# IXI — подпись release-артефакта и проверка отказа.
#
# Запуск: powershell -ExecutionPolicy Bypass -File scripts\sign_release.ps1 -Setup dist\IXI-Setup-0.12.0.exe
#
# Что делает:
#   1. считает SHA-256 и размер установщика;
#   2. пишет манифест dist\ixi-update.json (единственный источник хеша);
#   3. подписывает манифест закрытым ключом secure\ixi-update.key;
#   4. проверяет подпись открытым ключом secure\ixi-update.pub;
#   5. проверяет, что изменённый манифест НЕ проходит проверку;
#   6. проверяет, что изменённый установщик не совпадает с хешем манифеста.
#
# Закрытый ключ остаётся локальным (secure/* в .gitignore, кроме .pub).

param(
    [Parameter(Mandatory = $true)]
    [string]$Setup,
    [string]$Root
)

$ErrorActionPreference = "Stop"
if (-not $Root) { $Root = Split-Path -Parent $PSScriptRoot }
Set-Location $Root

if (-not (Test-Path $Setup)) { throw "нет артефакта: $Setup" }
$artifact = (Get-Item $Setup).FullName
$artifactName = Split-Path -Leaf $artifact

$privateKey = Join-Path $Root "secure\ixi-update.key"
$publicKey = Join-Path $Root "secure\ixi-update.pub"
if (-not (Test-Path $privateKey)) { throw "нет закрытого ключа: $privateKey" }
if (-not (Test-Path $publicKey)) { throw "нет открытого ключа: $publicKey" }

# minisign из winget: в WinGet\Links лежит сборка под ARM и не запускается,
# рабочий exe — x86_64 внутри пакета.
$minisign = @(
    (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages\jedisct1.minisign_Microsoft.Winget.Source_8wekyb3d8bbwe\minisign-win64\x86_64\minisign.exe")
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $minisign) {
    $minisign = (Get-Command minisign.exe -ErrorAction SilentlyContinue).Source
}
if (-not $minisign) { throw "minisign не найден: winget install jedisct1.minisign" }

Write-Host "== манифест" -ForegroundColor Cyan
$hash = (Get-FileHash -Algorithm SHA256 -Path $artifact).Hash.ToLowerInvariant()
$size = (Get-Item $artifact).Length
$version = ([regex]::Match((Get-Content "Cargo.toml" -Raw), '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"')).Groups[1].Value
if (-not $version) { throw "не прочитать версию из Cargo.toml" }

$dist = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$manifestPath = Join-Path $dist "ixi-update.json"
$manifest = [ordered]@{
    version  = $version
    artifact = [ordered]@{
        name   = $artifactName
        sha256 = $hash
        size   = $size
    }
}
# UTF-8 без BOM: подписываются ровно те байты, что лежат в файле.
$json = $manifest | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($manifestPath, $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Host "  $artifactName"
Write-Host "  sha256 $hash"
Write-Host "  размер $size байт"
Write-Host "  версия $version"

Write-Host "== подпись" -ForegroundColor Cyan
$signaturePath = "$manifestPath.minisig"
if (Test-Path $signaturePath) { Remove-Item -Force $signaturePath }
& $minisign -S -W -s $privateKey -m $manifestPath -x $signaturePath -t "IXI $version $artifactName"
if ($LASTEXITCODE -ne 0) { throw "minisign -S завершился с кодом $LASTEXITCODE" }
if (-not (Test-Path $signaturePath)) { throw "подпись не создана: $signaturePath" }
Write-Host "  подпись: $signaturePath"

Write-Host "== проверка подписи" -ForegroundColor Cyan
& $minisign -V -p $publicKey -m $manifestPath
if ($LASTEXITCODE -ne 0) { throw "подпись не принята открытым ключом" }
Write-Host "  подпись принята" -ForegroundColor Green

Write-Host "== отказ при изменённом манифесте" -ForegroundColor Cyan
$tamperedManifest = Join-Path $dist "ixi-update.json.tampered"
$text = [System.IO.File]::ReadAllText($manifestPath)
# Подменяем версию: содержимое меняется, подпись остаётся прежней.
$forged = [regex]::Replace(
    $text,
    '"version"\s*:\s*"' + [regex]::Escape($version) + '"',
    '"version": "9.9.9"',
    [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
)
if ($forged -eq $text) { throw "не удалось изменить манифест для проверки отказа" }
[System.IO.File]::WriteAllText($tamperedManifest, $forged, (New-Object System.Text.UTF8Encoding($false)))
$refused = $false
try {
    & $minisign -V -p $publicKey -m $tamperedManifest 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { $refused = $true }
}
catch {
    $refused = $true
}
Remove-Item -Force $tamperedManifest -ErrorAction SilentlyContinue
if (-not $refused) { throw "изменённый манифест прошёл проверку — это дыра, а не успех" }
Write-Host "  изменённый манифест отклонён" -ForegroundColor Green

Write-Host "== отказ при изменённом артефакте" -ForegroundColor Cyan
# Копия установщика с дописанным байтом: хеш обязан разойтись с манифестом.
$copy = Join-Path $dist "tamper-check.bin"
Copy-Item -Force $artifact $copy
$stream = [System.IO.File]::Open($copy, [System.IO.FileMode]::Append)
$stream.WriteByte(0)
$stream.Dispose()
$copyHash = (Get-FileHash -Algorithm SHA256 -Path $copy).Hash.ToLowerInvariant()
Remove-Item -Force $copy -ErrorAction SilentlyContinue
if ($copyHash -eq $hash) { throw "изменённый артефакт сохранил хеш — проверка хеша не работает" }
Write-Host "  изменённый артефакт даёт другой SHA-256" -ForegroundColor Green

Write-Host ""
Write-Host "Готово. Артефакт: $artifactName"
Write-Host "  sha256:  $hash"
Write-Host "  размер:  $size"
Write-Host "  манифест: dist\ixi-update.json"
Write-Host "  подпись:  dist\ixi-update.json.minisig"
