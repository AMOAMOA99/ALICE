# ALICE — реальные замеры интерфейса.
#
# Запуск: powershell -ExecutionPolicy Bypass -File scripts\measure_ui.ps1
# Требует собранный target\release\alice-ui.exe.
#
# Печатает: время до окна, RAM сразу и через 30/60 с, CPU-время за 10 с,
# число потоков и дескрипторов. Никаких выдуманных чисел: только замеры.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root "target\release\alice-ui.exe"
if (-not (Test-Path $exe)) {
    throw "Не найден $exe. Соберите: cargo build --release -p alice-ui"
}

$start = Get-Date
$process = Start-Process -FilePath $exe -PassThru
$windowMs = $null
for ($i = 0; $i -lt 200; $i++) {
    Start-Sleep -Milliseconds 50
    $process.Refresh()
    if ($process.MainWindowTitle -like "*ALICE*") {
        $windowMs = [int]((Get-Date) - $start).TotalMilliseconds
        break
    }
    if ($process.HasExited) { throw "Процесс завершился с кодом $($process.ExitCode)" }
}
if ($null -eq $windowMs) { throw "Окно не появилось за 10 с" }

$process.Refresh()
$ramStart = [math]::Round($process.WorkingSet64 / 1MB, 1)
$threads = $process.Threads.Count

Start-Sleep -Seconds 30
$process.Refresh()
$ram30 = [math]::Round($process.WorkingSet64 / 1MB, 1)

$cpuBefore = $process.TotalProcessorTime.TotalMilliseconds
Start-Sleep -Seconds 10
$process.Refresh()
$cpuAfter = $process.TotalProcessorTime.TotalMilliseconds
$cpuIdle = [math]::Round((($cpuAfter - $cpuBefore) / 10000.0), 2)

Start-Sleep -Seconds 20
$process.Refresh()
$ram60 = [math]::Round($process.WorkingSet64 / 1MB, 1)

Write-Host "=== ALICE UI: замеры ==="
Write-Host "окно, мс:            $windowMs"
Write-Host "RAM старт, МБ:       $ramStart"
Write-Host "RAM +30 с, МБ:       $ram30"
Write-Host "RAM +60 с, МБ:       $ram60"
Write-Host "CPU idle за 10 с, с: $cpuIdle"
Write-Host "потоков:             $threads"
Write-Host "PID:                 $($process.Id)"

Stop-Process -Id $process.Id -Force
