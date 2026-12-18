[CmdletBinding()]
param(
    [switch]$RestartYasb
)

$ErrorActionPreference = 'Stop'

function Resolve-ToolPath {
    param([string]$Name, [string[]]$Fallbacks)
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($fb in $Fallbacks) {
        if (Test-Path $fb) { return $fb }
    }
    throw "Required tool '$Name' was not found in PATH or fallback locations."
}

function Get-MatugenColor {
    param($ColorsObj, [string]$Token, [string]$DefaultHex)
    if ($null -ne $ColorsObj.$Token -and $null -ne $ColorsObj.$Token.dark -and $ColorsObj.$Token.dark.color) {
        return [string]$ColorsObj.$Token.dark.color
    }
    if ($null -ne $ColorsObj.dark -and $null -ne $ColorsObj.dark.$Token) {
        return [string]$ColorsObj.dark.$Token
    }
    return $DefaultHex
}

function ConvertTo-Rgba {
    param([string]$Hex, [double]$Alpha)
    $clean = $Hex.TrimStart('#')
    if ($clean.Length -ne 6) { return "rgba(69, 71, 90, $Alpha)" }
    $r = [Convert]::ToInt32($clean.Substring(0, 2), 16)
    $g = [Convert]::ToInt32($clean.Substring(2, 2), 16)
    $b = [Convert]::ToInt32($clean.Substring(4, 2), 16)
    return ("rgba({0}, {1}, {2}, {3})" -f $r, $g, $b, $Alpha.ToString([System.Globalization.CultureInfo]::InvariantCulture))
}

function Write-Utf8NoBom {
    param([string]$Path, [string]$Content)
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

$matugenExe = Resolve-ToolPath -Name 'matugen' -Fallbacks @("$env:USERPROFILE\.cargo\bin\matugen.exe")

# 1. Read current Windows wallpaper path
$wallpaper = (Get-ItemProperty -Path 'HKCU:\Control Panel\Desktop' -Name 'WallPaper' -ErrorAction SilentlyContinue).WallPaper
if ([string]::IsNullOrWhiteSpace($wallpaper) -or -not (Test-Path $wallpaper)) {
    $transcoded = Join-Path $env:APPDATA 'Microsoft\Windows\Themes\TranscodedWallpaper'
    if (Test-Path $transcoded) {
        $wallpaper = $transcoded
    } else {
        throw "Could not resolve an existing Windows wallpaper path (WallPaper='$wallpaper')."
    }
}

# 2. Extract Material You dark palette via matugen
$rawJson = & $matugenExe image $wallpaper -j hex --source-color-index 0 --quiet --dry-run
if ($LASTEXITCODE -ne 0) {
    throw "matugen failed for '$wallpaper' with exit code $LASTEXITCODE"
}
$palette = ($rawJson | Out-String) | ConvertFrom-Json
$c = $palette.colors

$primary        = Get-MatugenColor $c 'primary'                '#cba6f7'
$onPrimary      = Get-MatugenColor $c 'on_primary'             '#181825'
$primaryCont    = Get-MatugenColor $c 'primary_container'      '#334479'
$secondary      = Get-MatugenColor $c 'secondary'              '#b4befe'
$tertiary       = Get-MatugenColor $c 'tertiary'               '#f5c2e7'
$outlineVariant = Get-MatugenColor $c 'outline_variant'        '#45475a'
$surfaceHigh    = Get-MatugenColor $c 'surface_container_high' '#313244'
$onSurface      = Get-MatugenColor $c 'on_surface'             '#cdd6f4'
$onSurfaceVar   = Get-MatugenColor $c 'on_surface_variant'     '#a6adc8'
$surfaceAltRgba = ConvertTo-Rgba $surfaceHigh 0.58

# Save compact palette cache for bar, sidedock, and PowerShell prompt
$palCachePath = Join-Path $env:USERPROFILE '.config\caelestia-palette.json'
$palCache = [PSCustomObject]@{
    primary   = $primary
    onPrimary = $onPrimary
    secondary = $secondary
    tertiary  = $tertiary
    muted     = $outlineVariant
    fg        = $onSurface
}
Write-Utf8NoBom -Path $palCachePath -Content (($palCache | ConvertTo-Json) + "`n")

# 4. Update Alacritty fast-CMD prompt colors (live prompt matches wallpaper)
$cmdInitPath = Join-Path $env:USERPROFILE '.config\alacritty-init.cmd'
if (Test-Path $cmdInitPath) {
    try {
        $hc = $primary.TrimStart('#'); $pr = [Convert]::ToInt32($hc.Substring(0,2),16); $pg = [Convert]::ToInt32($hc.Substring(2,2),16); $pb = [Convert]::ToInt32($hc.Substring(4,2),16)
        $sc = $secondary.TrimStart('#'); $sr = [Convert]::ToInt32($sc.Substring(0,2),16); $sg = [Convert]::ToInt32($sc.Substring(2,2),16); $sb = [Convert]::ToInt32($sc.Substring(4,2),16)
        $cmdTxt = [System.IO.File]::ReadAllText($cmdInitPath)
        $newPrompt = ("prompt `$E[38;2;127;132;156m{0}{1} `$E[38;2;$pr;$pg;${pb}m%USERNAME% `$E[38;2;$sr;$sg;${sb}m`$P `$E[38;2;127;132;156m[`$T`$H`$H`$H`$H`$H`$H]`$_`$E[38;2;127;132;156m{2}{1}`$E[38;2;$pr;$pg;${pb}m{3}`$E[0m " -f [char]0x256D, [char]0x2500, [char]0x2570, [char]0x276F)
        $cmdTxt = [regex]::Replace($cmdTxt, '(?m)^prompt .*$', { param($m) $newPrompt })
        Write-Utf8NoBom -Path $cmdInitPath -Content ($cmdTxt -replace "`r?`n", "`r`n")
    } catch {}
}

# 5. Update Alacritty Material You colors (live hot-reload)
$alaPath = Join-Path $env:APPDATA 'alacritty\alacritty.toml'
if (Test-Path $alaPath) {
    try {
        $alaTxt = [System.IO.File]::ReadAllText($alaPath)
        $alaMap = @{
            'foreground' = $onSurface
            'cursor'     = $primary
            'background' = $primaryCont
            'blue'       = $primary
            'magenta'    = $tertiary
            'cyan'       = $secondary
        }
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.primary\][^\[]*?foreground\s*=\s*")[^"]+(")', "`${1}$onSurface`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.cursor\][^\[]*?cursor\s*=\s*")[^"]+(")', "`${1}$primary`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.selection\][^\[]*?background\s*=\s*")[^"]+(")', "`${1}$primaryCont`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.normal\][^\[]*?blue\s*=\s*")[^"]+(")', "`${1}$primary`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.normal\][^\[]*?magenta\s*=\s*")[^"]+(")', "`${1}$tertiary`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.bright\][^\[]*?blue\s*=\s*")[^"]+(")', "`${1}$primary`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.bright\][^\[]*?magenta\s*=\s*")[^"]+(")', "`${1}$tertiary`$2")
        $alaTxt = [regex]::Replace($alaTxt, '(?ms)(\[colors\.bright\][^\[]*?cyan\s*=\s*")[^"]+(")', "`${1}$secondary`$2")
        Write-Utf8NoBom -Path $alaPath -Content $alaTxt
    } catch {}
}

# 6. Update Fastfetch config colors
$ffPath = Join-Path $env:USERPROFILE '.config\fastfetch\config.jsonc'
if (Test-Path $ffPath) {
    try {
        $ff = ([System.IO.File]::ReadAllText($ffPath)) | ConvertFrom-Json
        $ff.logo.color.'1'       = $outlineVariant
        $ff.logo.color.'2'       = $primary
        $ff.logo.color.'3'       = $tertiary
        $ff.display.color.keys   = $primary
        $ff.display.color.title  = $tertiary
        $ff.display.color.separator = $outlineVariant
        $ff.modules[0].color.user = $primary
        $ff.modules[0].color.at   = $secondary
        $ff.modules[0].color.host = $tertiary
        Write-Utf8NoBom -Path $ffPath -Content (($ff | ConvertTo-Json -Depth 10) + "`n")
    } catch {}
}

# 7. Notify unified caelestia.exe live (WM + Bar + SideDock + Borders)
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class CaelestiaIpc {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindowEx(IntPtr parent, IntPtr childAfter, string cls, IntPtr name);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
}
"@ -ErrorAction SilentlyContinue
$mainHwnd = [CaelestiaIpc]::FindWindowEx([IntPtr](-3), [IntPtr]::Zero, 'CaelestiaMainMsgWnd', [IntPtr]::Zero)
if ($mainHwnd -ne [IntPtr]::Zero) { [void][CaelestiaIpc]::PostMessage($mainHwnd, 0x8024, [IntPtr]::Zero, [IntPtr]::Zero) }

Write-Host "Synced Material You theme from: $wallpaper"
Write-Host "  primary=$primary secondary=$secondary tertiary=$tertiary unfocused=$outlineVariant"
