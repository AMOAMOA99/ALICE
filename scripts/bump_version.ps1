# ALICE - поднять версию и зафиксировать в git.
#
# Версия живёт в Cargo.toml (workspace.package.version) и в installer-е
# (AppVersion в scripts\alice.iss). Скрипт меняет обе и создаёт коммит
# "chore(release): vX.Y.Z" — чтобы версия всегда была в истории git.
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

# 2. Установщик. Файл обязан оставаться в UTF-8 **с BOM**: Inno Setup читает
#    .iss без BOM как ANSI, и русские строки мастера превращаются в кракозябры.
$iss = Get-Content "scripts\alice.iss" -Raw -Encoding utf8
$iss = [regex]::Replace($iss, '(?m)^#define AppVersion "[^"]+"', "#define AppVersion `"$Version`"")
[IO.File]::WriteAllText("$root\scripts\alice.iss", $iss, (New-Object Text.UTF8Encoding($true)))

# 3. Cargo.lock обновится при сборке, но зафиксируем сразу.
#    cargo пишет прогресс в stderr, поэтому `$ErrorActionPreference = Stop`
#    не должен на это реагировать: перенаправляем и смотрим только код.
$previous = $ErrorActionPreference
$ErrorActionPreference = "Continue"
& cargo update --workspace --offline *> $null
if ($LASTEXITCODE -ne 0) {
    & cargo update --workspace *> $null
}
$ErrorActionPreference = $previous

# 4. Коммит с версией в сообщении.
if (-not $NoCommit) {
    $env:Path = "C:\Program Files\Git\cmd;" + $env:Path
    git add Cargo.toml Cargo.lock scripts/alice.iss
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
