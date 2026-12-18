param(
    [string]$Dir = "",
    [switch]$Silent,
    [switch]$Portable,
    [switch]$SkipWinget,
    [switch]$SkipMatugen,
    [switch]$FromSource
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$RepoRoot = if ($PSScriptRoot) { Split-Path -Parent $PSScriptRoot } else { "" }
$LocalSetup = if ($RepoRoot) { Join-Path $RepoRoot "dist\Caelestia-Setup.exe" } else { "" }
$SetupExe = $null
$TempSetup = Join-Path $env:TEMP "Caelestia-Setup.exe"

if ($FromSource -and $RepoRoot -and (Test-Path (Join-Path $RepoRoot "scripts\build-release.ps1"))) {
    Write-Host "==> Building Caelestia-Setup.exe from local source..."
    & (Join-Path $RepoRoot "scripts\build-release.ps1")
    $SetupExe = $LocalSetup
} elseif ($LocalSetup -and (Test-Path $LocalSetup)) {
    $SetupExe = $LocalSetup
} else {
    $DownloadUrl = "https://github.com/eadxmz/caelestia-wm/releases/latest/download/Caelestia-Setup.exe"
    Write-Host "==> Downloading latest Caelestia-Setup.exe..."
    Invoke-WebRequest -Uri $DownloadUrl -OutFile $TempSetup -UseBasicParsing
    $SetupExe = $TempSetup
}

$ArgList = @()
if ($Silent -or $Portable -or $Dir -ne "" -or $SkipWinget -or $SkipMatugen) {
    $ArgList += "--install"
    if ($Silent) { $ArgList += "--silent" }
    if ($Portable) { $ArgList += "--portable" }
    if ($Dir -ne "") { $ArgList += @("--dir", $Dir) }
    if ($SkipWinget) { $ArgList += "--skip-winget" }
    if ($SkipMatugen) { $ArgList += "--skip-matugen" }
}

Write-Host "==> Launching Caelestia WM Installer..."
if ($ArgList.Count -gt 0) {
    $proc = Start-Process -FilePath $SetupExe -ArgumentList $ArgList -Wait -PassThru
    exit $proc.ExitCode
} else {
    Start-Process -FilePath $SetupExe
}
