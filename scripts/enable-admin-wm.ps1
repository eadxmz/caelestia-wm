param(
    [switch]$Disable
)

$ErrorActionPreference = 'Stop'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "Run this script from an Administrator terminal (Ctrl+Shift+Enter) to update the Caelestia-WM scheduled task privilege:" -ForegroundColor Yellow
    Write-Host "  powershell -ExecutionPolicy Bypass -File `"$PSCommandPath`"" -ForegroundColor Cyan
    exit 1
}

$exe = Join-Path $env:USERPROFILE ".config\caelestia.exe"
$level = if ($Disable) { "Limited" } else { "Highest" }

$action = New-ScheduledTaskAction -Execute $exe
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Days 0)
$taskPrincipal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel $level

Register-ScheduledTask -TaskName "Caelestia-WM" -Action $action -Trigger $trigger -Settings $settings -Principal $taskPrincipal -Force | Out-Null

Write-Host "Caelestia-WM scheduled task updated to RunLevel=$level. Restarting Caelestia-WM..." -ForegroundColor Green
Stop-Process -Name caelestia -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300
Start-ScheduledTask -TaskName "Caelestia-WM"
