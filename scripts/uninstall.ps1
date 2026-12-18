param(
    [string]$Dir = (Join-Path $env:USERPROFILE ".config"),
    [switch]$Silent,
    [switch]$PurgeConfigs
)

$ErrorActionPreference = "SilentlyContinue"
$Uninstaller = Join-Path $Dir "caelestia-uninstall.exe"

if (Test-Path $Uninstaller) {
    $ArgList = @("--dir", $Dir)
    if ($Silent) {
        $ArgList += @("--uninstall", "--silent")
    } else {
        $ArgList += "--gui-uninstall"
    }
    if ($PurgeConfigs) { $ArgList += "--purge-configs" }
    Write-Host "==> Launching Caelestia WM Uninstaller ($Uninstaller)..."
    if ($Silent) {
        $p = Start-Process -FilePath $Uninstaller -ArgumentList $ArgList -Wait -PassThru
        exit $p.ExitCode
    } else {
        Start-Process -FilePath $Uninstaller -ArgumentList $ArgList
        exit 0
    }
}

Write-Host "==> Fallback cleanup (uninstaller binary not found at $Dir)..."
Get-Process -Name "caelestia", "caelestia-wm" | Stop-Process -Force

$RestoreScript = Join-Path $Dir "restore-taskbar.ps1"
if (Test-Path $RestoreScript) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $RestoreScript
}
$TaskbarCtl = Join-Path $Dir "taskbar-ctl.exe"
if (Test-Path $TaskbarCtl) {
    & $TaskbarCtl restore
}

schtasks.exe /Delete /TN "Caelestia-WM" /F | Out-Null
schtasks.exe /Delete /TN "Caelestia-HideTaskbar" /F | Out-Null

$StartMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Caelestia WM"
if (Test-Path $StartMenuDir) {
    Remove-Item $StartMenuDir -Recurse -Force
}

Remove-Item "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\CaelestiaWM" -Recurse -Force

$Files = @(
    "caelestia.exe",
    "taskbar-ctl.exe",
    "hide-taskbar.ps1",
    "restore-taskbar.ps1",
    "set-custom-shell.ps1",
    "enable-admin-wm.ps1",
    "sync-theme.ps1",
    "alacritty-init.cmd",
    "taskbar-ctl.rs"
)
foreach ($f in $Files) {
    $p = Join-Path $Dir $f
    if (Test-Path $p) { Remove-Item $p -Force }
}

if ($PurgeConfigs) {
    @("caelestia-bar.json", "caelestia-palette.json") | ForEach-Object {
        $p = Join-Path $Dir $_
        if (Test-Path $p) { Remove-Item $p -Force }
    }
}

Write-Host "==> Caelestia WM removed and native Windows taskbar restored."
