param(
    [string]$Version = "v1.0.0",
    [switch]$SkipMainBuild
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Dist = Join-Path $Root "dist"
$ZipStage = Join-Path $Dist "portable_stage"

Write-Host "==> Building Caelestia WM release artifacts ($Version)"
if (Test-Path $Dist) {
    Remove-Item $Dist -Recurse -Force
}
New-Item -ItemType Directory -Path $Dist -Force | Out-Null
New-Item -ItemType Directory -Path $ZipStage -Force | Out-Null

Push-Location $Root
try {
    if (-not $SkipMainBuild) {
        Write-Host "==> Compiling caelestia-wm (release)..."
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed for caelestia-wm" }
    }

    $WmBin = Join-Path $Root "target\release\caelestia-wm.exe"
    if (-not (Test-Path $WmBin)) { throw "Missing compiled binary: $WmBin" }
    Copy-Item $WmBin (Join-Path $Dist "caelestia.exe") -Force

    Write-Host "==> Compiling taskbar-ctl.exe..."
    $TaskbarOut = Join-Path $Dist "taskbar-ctl.exe"
    & rustc --edition 2021 -O -C strip=symbols (Join-Path $Root "scripts\taskbar-ctl.rs") -o $TaskbarOut
    if ($LASTEXITCODE -ne 0) { throw "rustc failed for taskbar-ctl.rs" }

    Write-Host "==> Compiling standalone Caelestia-Setup.exe (embedded binaries + scripts)..."
    $env:CAELESTIA_DIST_DIR = $Dist
    & cargo build --release --manifest-path (Join-Path $Root "installer\Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed for caelestia-setup" }

    $SetupBin = Join-Path $Root "installer\target\release\caelestia-setup.exe"
    if (-not (Test-Path $SetupBin)) { throw "Missing compiled installer: $SetupBin" }
    Copy-Item $SetupBin (Join-Path $Dist "Caelestia-Setup.exe") -Force

    Write-Host "==> Packaging portable zip archive..."
    Copy-Item (Join-Path $Dist "caelestia.exe") $ZipStage -Force
    Copy-Item (Join-Path $Dist "taskbar-ctl.exe") $ZipStage -Force
    Copy-Item (Join-Path $Dist "Caelestia-Setup.exe") $ZipStage -Force
    Copy-Item (Join-Path $Root "README.md") $ZipStage -Force
    Copy-Item (Join-Path $Root "LICENSE") $ZipStage -Force

    $ScriptsStage = Join-Path $ZipStage "scripts"
    New-Item -ItemType Directory -Path $ScriptsStage -Force | Out-Null
    Copy-Item (Join-Path $Root "scripts\*") $ScriptsStage -Force

    $ZipPath = Join-Path $Dist "caelestia-wm-$Version-windows-x86_64.zip"
    Compress-Archive -Path (Join-Path $ZipStage "*") -DestinationPath $ZipPath -CompressionLevel Optimal -Force
    Remove-Item $ZipStage -Recurse -Force

    Write-Host "==> Release artifacts ready in ${Dist}:"
    Get-ChildItem $Dist | ForEach-Object {
        $mb = [math]::Round($_.Length / 1MB, 2)
        Write-Host ("    {0,-42} {1,6} MB" -f $_.Name, $mb)
    }
}
finally {
    Remove-Item Env:CAELESTIA_DIST_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
