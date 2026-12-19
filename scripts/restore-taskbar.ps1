[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$configDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ctlExe = Join-Path $configDir 'taskbar-ctl.exe'
$winlogonKey = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon'

# 1. Stop unified Caelestia WM cleanly before restoring native taskbar (unhides any workspace windows first!)
Get-Process -Name 'caelestia', 'caelestia-bar' -ErrorAction SilentlyContinue | ForEach-Object { $_.CloseMainWindow() | Out-Null }
Start-Sleep -Milliseconds 200
Stop-Process -Name 'caelestia', 'caelestia-keyhook', 'caelestia-sidedock', 'caelestia-bar' -Force -ErrorAction SilentlyContinue

# 2. Revert Winlogon\Shell override back to explorer.exe (matches RustyFiles registry cleanup)
if (Test-Path $winlogonKey) {
    $cur = (Get-ItemProperty -Path $winlogonKey -Name 'Shell' -ErrorAction SilentlyContinue).Shell
    if ($null -ne $cur -and $cur -notmatch '(?i)^"?(C:\\Windows\\)?explorer\.exe"?$') {
        Remove-ItemProperty -Path $winlogonKey -Name 'Shell' -ErrorAction Stop
        Write-Host "Removed custom HKCU Winlogon\Shell override (reverted to explorer.exe)."
    }
}

# 2. Restore Windows Aero Snap / edge arrangement defaults cleanly
$deskKey = 'HKCU:\Control Panel\Desktop'
if (Test-Path $deskKey) {
    Set-ItemProperty -Path $deskKey -Name 'WindowArrangementActive' -Value '1' -ErrorAction SilentlyContinue
}
$advKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced'
if (Test-Path $advKey) {
    foreach ($n in @('SnapAssist','EnableSnapBar','EnableSnapAssistFlyout','SnapFill','JointResize')) {
        Set-ItemProperty -Path $advKey -Name $n -Value 1 -Type DWord -ErrorAction SilentlyContinue
    }
}

# 3. Ensure explorer.exe is running if the session had no Explorer shell
$explorerProcs = Get-Process -Name 'explorer' -ErrorAction SilentlyContinue
if (-not $explorerProcs) {
    Start-Process -FilePath "$env:SystemRoot\explorer.exe"
    Start-Sleep -Milliseconds 1500
}

# 3. Revert ABS_AUTOHIDE, show Shell_TrayWnd / Shell_SecondaryTrayWnd, and restore work area
if (Test-Path $ctlExe) {
    & $ctlExe restore
    if ($LASTEXITCODE -ne 0) { throw "taskbar-ctl.exe restore failed with exit code $LASTEXITCODE" }
}
Write-Host "Windows taskbar and desktop work area restored."
