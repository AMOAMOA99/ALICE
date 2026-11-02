# IXI - поднять версию и зафиксировать в git.
#
# Версия живёт в Cargo.toml, UI и Electron package metadata, и installer-е.
# Скрипт меняет их согласованно; по умолчанию создаёт release-коммит.
#
# Использование:
#   powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Part patch
#   powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Version 0.2.0 -NoCommit
#   powershell -ExecutionPolicy Bypass -File scripts\bump_version.ps1 -Part minor

param(
    [ValidateSet("patch", "minor", "major")]
    [string]$Part = "patch",
    [string]$Version,
    [switch]$NoCommit,
    [string]$Message
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Read-CurrentVersion {
    $cargo = Get-Content "Cargo.toml" -Raw -Encoding utf8
    if ($cargo -match '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw "не нашёл version в [workspace.package] Cargo.toml"
}

function Next-Version([string]$current, [string]$part) {
    $pieces = $current.Split(".")
    if ($pieces.Count -lt 3) { throw "версия '$current' не в формате X.Y.Z" }
    $major = [int]$pieces[0]
    $minor = [int]$pieces[1]
    $patch = [int]$pieces[2]
    switch ($part) {
        "major" { $major++; $minor = 0; $patch = 0 }
        "minor" { $minor++; $patch = 0 }
        default { $patch++ }
    }
    return "$major.$minor.$patch"
}

$current = Read-CurrentVersion
if (-not $Version) {
    $Version = Next-Version $current $Part
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "версия должна быть X.Y.Z, получено '$Version'"
}
if ($Version -eq $current) {
    Write-Host "версия уже $Version — менять нечего"
    exit 0
}

Write-Host "версия: $current -> $Version"

# 1. Cargo.toml (workspace.package.version).
$cargo = Get-Content "Cargo.toml" -Raw -Encoding utf8
$cargo = [regex]::Replace(
    $cargo,
    '(?m)^(\[workspace\.package\][\s\S]*?^version\s*=\s*")[^"]+(")',
    "`${1}$Version`${2}"
)
[IO.File]::WriteAllText("$root\Cargo.toml", $cargo, (New-Object Text.UTF8Encoding($false)))

$issChanged = $false
# 2. Установщик. Файл обязан оставаться в UTF-8 **с BOM**: Inno Setup читает
#    .iss без BOM как ANSI, и русские строки мастера превращаются в кракозябры.
$issPath = Join-Path $root "scripts\ixi.iss"
$iss = Get-Content $issPath -Raw -Encoding utf8
$iss = [regex]::Replace($iss, '(?m)^#define AppVersion "[^"]+"', "#define AppVersion `"$Version`"")
[IO.File]::WriteAllText($issPath, $iss, (New-Object Text.UTF8Encoding($true)))
$issChanged = $true

# 3. npm metadata: Cargo, UI, Electron и installer должны показывать одну версию.
#    Пишем через node, а не ConvertTo-Json: PowerShell 5.1 меняет отступы и
#    экранирует символы вроде "&&" как "\u0026\u0026", засоряя diff.
$jsonScript = @'
const fs = require("fs");
const [file, version] = process.argv.slice(2);
const pkg = JSON.parse(fs.readFileSync(file, "utf8"));
pkg.version = version;
fs.writeFileSync(file, JSON.stringify(pkg, null, 2) + "\n");
'@
$nodeTool = Get-Command node -ErrorAction SilentlyContinue
if (-not $nodeTool) { throw "для обновления package.json нужен node" }
foreach ($packagePath in @("ui\package.json", "apps\electron\package.json")) {
    $fullPath = Join-Path $root $packagePath
    $jsonScript | & $nodeTool.Source - $fullPath $Version
    if ($LASTEXITCODE -ne 0) { throw "не удалось обновить версию в $packagePath" }
}

# package-lock.json version fields follow npm's lockfile format.
# ConvertFrom-Json в PowerShell 5.1 сравнивает имена свойств без учёта
# регистра и падает на lockfile, где есть пакеты с почти одинаковыми именами.
# Поэтому правим корневые поля тем же JSON-парсером, что и npm (node).
$lockScript = @'
const fs = require("fs");
const [file, version] = process.argv.slice(2);
const lock = JSON.parse(fs.readFileSync(file, "utf8"));
lock.version = version;
if (lock.packages && lock.packages[""]) { lock.packages[""].version = version; }
fs.writeFileSync(file, JSON.stringify(lock, null, 2) + "\n");
'@
foreach ($lockName in @("ui\package-lock.json", "apps\electron\package-lock.json")) {
    $lockFile = Join-Path $root $lockName
    if (-not (Test-Path $lockFile)) { continue }
    $lockScript | & $nodeTool.Source - $lockFile $Version
    if ($LASTEXITCODE -ne 0) { throw "не удалось обновить версию в $lockName" }
}

# 4. Cargo.lock обновится при сборке, но зафиксируем сразу.
#    cargo пишет прогресс в stderr, поэтому `$ErrorActionPreference = Stop`
#    не должен на это реагировать: перенаправляем и смотрим только код.
$previous = $ErrorActionPreference
$ErrorActionPreference = "Continue"
& cargo update --workspace --offline *> $null
if ($LASTEXITCODE -ne 0) {
    & cargo update --workspace *> $null
}
$ErrorActionPreference = $previous

# 5. Проверка согласованности версий до коммита.
$checks = @{
    "Cargo.toml" = ([regex]::Match((Get-Content "Cargo.toml" -Raw), '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"')).Groups[1].Value
    "scripts/ixi.iss" = ([regex]::Match((Get-Content "scripts\ixi.iss" -Raw), '#define AppVersion "([^"]+)"')).Groups[1].Value
    "ui/package.json" = (Get-Content "ui\package.json" -Raw | ConvertFrom-Json).version
    "apps/electron/package.json" = (Get-Content "apps\electron\package.json" -Raw | ConvertFrom-Json).version
}
foreach ($entry in $checks.GetEnumerator()) {
    if ($entry.Value -ne $Version) { throw "$($entry.Key): версия '$($entry.Value)' != '$Version'" }
}

# 6. Коммит с версией в сообщении.
if (-not $NoCommit) {
    $env:Path = "C:\Program Files\Git\cmd;" + $env:Path
    git add Cargo.toml Cargo.lock scripts/ixi.iss ui/package.json ui/package-lock.json apps/electron/package.json
    if ($Message) {
        $text = "$Message`n`nВерсия: $Version"
    } else {
        $text = "chore(release): v$Version"
    }
    git commit -m $text | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "git commit не удался" }
    Write-Host "коммит: chore(release): v$Version"
}

Write-Host "готово: $Version"
