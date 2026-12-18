[CmdletBinding()]
param(
    [switch]$Disable,
    [switch]$Status
)

$ErrorActionPreference = 'Stop'
$configDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$winlogonKey = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon'
$shellExe = Join-Path $configDir 'caelestia-shell.exe'
$shellSrc = Join-Path $configDir 'caelestia-shell.rs'

if ($Status) {
    $hkcu = (Get-ItemProperty -Path $winlogonKey -Name 'Shell' -ErrorAction SilentlyContinue).Shell
    $hklm = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' -Name 'Shell' -ErrorAction SilentlyContinue).Shell
    Write-Host "HKCU Winlogon\Shell : $(if ($hkcu) { $hkcu } else { '<not set (defaults to HKLM)>' })"
    Write-Host "HKLM Winlogon\Shell : $hklm"
    return
}

if ($Disable) {
    if (Test-Path $winlogonKey) {
        $cur = (Get-ItemProperty -Path $winlogonKey -Name 'Shell' -ErrorAction SilentlyContinue).Shell
        if ($null -ne $cur) {
            Remove-ItemProperty -Path $winlogonKey -Name 'Shell' -ErrorAction Stop
        }
    }
    Write-Host "Removed HKCU Winlogon\Shell override. Windows will use explorer.exe at next logon."
    return
}

if (-not (Test-Path $shellExe)) {
    if (Test-Path $shellSrc) {
        & rustc -O $shellSrc -o $shellExe
        if ($LASTEXITCODE -ne 0) { throw "Failed to compile $shellSrc" }
    } else {
        throw "Missing shell launcher: $shellExe"
    }
}

if (-not (Test-Path $winlogonKey)) {
    New-Item -Path $winlogonKey -Force | Out-Null
}
Set-ItemProperty -Path $winlogonKey -Name 'Shell' -Value "`"$shellExe`"" -Type String
Write-Host "Set HKCU Winlogon\Shell to `"$shellExe`" (takes effect on next sign-in)."
Write-Host "Hold Shift at sign-in or run restore-taskbar.ps1 to revert to explorer.exe."
