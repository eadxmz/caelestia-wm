[CmdletBinding()]
param(
    [switch]$FullShell,
    [Alias('WaitForYasbSeconds')]
    [int]$WaitForBarSeconds = 0,
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ExtraArgs
)

$ErrorActionPreference = 'Stop'
$configDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ctlExe = Join-Path $configDir 'taskbar-ctl.exe'
$ctlSrc = Join-Path $configDir 'taskbar-ctl.rs'

if (-not (Test-Path $ctlExe)) {
    if (Test-Path $ctlSrc) {
        & rustc -O -C strip=symbols $ctlSrc -o $ctlExe
        if ($LASTEXITCODE -ne 0) { throw "Failed to compile $ctlSrc" }
    } else {
        throw "Missing Win32 helper: $ctlExe"
    }
}

# Primary tier: hide Shell_TrayWnd / Shell_SecondaryTrayWnd (SW_HIDE), set ABS_AUTOHIDE, and reclaim SPI_SETWORKAREA
& $ctlExe hide
if ($LASTEXITCODE -ne 0) { throw "taskbar-ctl.exe hide failed with exit code $LASTEXITCODE" }

# At user logon, caelestia-bar registers its AppBar which may prompt Explorer to unhide Shell_TrayWnd.
# Waiting briefly and re-hiding once preserves our custom bar work area while keeping Shell_TrayWnd hidden.
if ($WaitForBarSeconds -gt 0) {
    $deadline = (Get-Date).AddSeconds($WaitForBarSeconds)
    while ((Get-Date) -lt $deadline) {
        if (Get-Process -Name 'caelestia', 'caelestia-bar' -ErrorAction SilentlyContinue) {
            Start-Sleep -Seconds 2
            break
        }
        Start-Sleep -Milliseconds 500
    }
    & $ctlExe hide
    if ($LASTEXITCODE -ne 0) { throw "taskbar-ctl.exe post-bar hide failed with exit code $LASTEXITCODE" }
}

# Optional tier: RustyFiles-style Winlogon\Shell replacement when --full-shell is passed
$wantFullShell = $FullShell.IsPresent -or ($ExtraArgs -contains '--full-shell') -or ($ExtraArgs -contains '-full-shell')
if ($wantFullShell) {
    $customShellScript = Join-Path $configDir 'set-custom-shell.ps1'
    if (-not (Test-Path $customShellScript)) {
        throw "Missing custom shell script: $customShellScript"
    }
    & $customShellScript
}
