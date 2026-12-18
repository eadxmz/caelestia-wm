# caelestia-wm

[![CI Build](https://github.com/eadxmz/caelestia-wm/actions/workflows/ci.yml/badge.svg)](https://github.com/eadxmz/caelestia-wm/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/eadxmz/caelestia-wm?label=Release&color=cba6f7)](https://github.com/eadxmz/caelestia-wm/releases/latest)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-f5c2e7)](LICENSE)

A native, ultra-low-memory **Caelestia-shell** desktop environment and **Hyprland-style BSP tiling window manager** for Windows 11 built with **Rust**, **Win32**, **Direct2D/DirectWrite**, and **DirectComposition**.

![Caelestia WM Desktop with Fastfetch & SideDock](assets/desktop-terminal.png)

## Showcase

| Control Center & SMTC Media | Smart Auto-Float & Overflow | Argus Resource Telemetry |
| :---: | :---: | :---: |
| ![Control Center](assets/control-center.png) | ![Smart Auto-Float Layout](assets/auto-float-layout.png) | ![Argus System Metrics](assets/argus-metrics.jpg) |

## Quick Install

### Option 1: Standalone Windows Installer (Recommended)

Download **`Caelestia-Setup.exe`** from the [**Latest GitHub Release**](https://github.com/eadxmz/caelestia-wm/releases/latest) and double-click to launch the dark-themed setup wizard.

Or install straight from PowerShell:

```powershell
irm https://raw.githubusercontent.com/eadxmz/caelestia-wm/main/scripts/install.ps1 | iex
```

What the installer configures for you automatically:
- Installs `caelestia.exe`, `taskbar-ctl.exe`, `caelestia-uninstall.exe`, and helper scripts to `%USERPROFILE%\.config\` (configurable)
- Creates non-clobbering starter configs (`caelestia-bar.json`, `caelestia-palette.json`, `fastfetch\config.jsonc`, `%APPDATA%\alacritty\alacritty.toml`)
- Optionally installs **Alacritty**, **JetBrainsMono Nerd Font**, **Fastfetch** via `winget`, plus **matugen** from `InioX/matugen`
- Registers **Start Menu** shortcuts, **Installed Apps (`UninstallString`)** entry, and **Task Scheduler (`Caelestia-WM`)** auto-start
- Hides the native Windows taskbar cleanly (`taskbar-ctl.exe hide`) and launches Caelestia WM

Unattended CLI flags supported by `Caelestia-Setup.exe`:

```powershell
.\Caelestia-Setup.exe --install --silent                  # Default unattended setup
.\Caelestia-Setup.exe --install --portable --dir C:\WM    # Extract portable binaries/configs only
.\Caelestia-Setup.exe --restore-taskbar                   # Emergency native taskbar restore
.\Caelestia-Setup.exe --uninstall --silent                # Clean unattended uninstall & revert
```

### Option 2: Portable Zip Archive

Download `caelestia-wm-<tag>-windows-x86_64.zip` from [**Releases**](https://github.com/eadxmz/caelestia-wm/releases/latest), extract anywhere, and run `caelestia.exe` (or run `Caelestia-Setup.exe` inside the archive).

## Features

- **Unified Single-Process Shell (`caelestia.exe`):** Tiling WM + global hotkey hook + floating top/bottom/left/right status bar + SideDock drawer + rounded focus borders + OSD + `Alt+Tab` workspace switcher in ~22–40 MB RAM and `< 1%` idle CPU.
- **VSync DirectComposition GPU UI & Window Morphing:** Hardware-composited popups, drawer slide-ins, sliding workspace pill indicator, window extend/tile morphing, and 5 shader-free GPU wallpaper transitions (`Radial Iris`, `Diagonal Blades`, `Center Aperture`, `Diamond Starburst`, `Cinema Zoom`).
- **Smart BSP Tiling & Overflow Handling:**
  - Enforces readable minimum tile bounds (`240x170`) and caps active workspace grids cleanly (`8` tiles max), parking surplus rapid-burst tabs into per-workspace overflow storage (`Alt+Tab` / SideDock accessible) and auto-promoting them when space frees up.
  - Auto-floats incompatible large-minimum packed windows cleanly centered without overlap.
  - Automatically locks workspace switching while fullscreen media/video or screen clipping is active.
- **Native System Controls:**
  - **Wi-Fi & Bluetooth:** Native WinRT `Windows.Devices.Radios.Radio` toggles, `wlanapi` scanning/disconnect, profile-aware connecting, and `BluetoothSetServiceState` paired device toggles.
  - **Media (SMTC):** Live track metadata, album cover art thumbnails, and inline transport controls (`Prev`, `Play/Pause`, `Next`).
  - **System Tray Proxy (`Shell_TrayWnd`):** Captures background app tray icons while filtering duplicate Windows shell status clutter.
  - **Material You Theme Sync (`matugen`):** Extracts accent palettes from your current wallpaper and updates borders, bar, SideDock, Alacritty, and Fastfetch live.
- **Two-Tier Windows Taskbar Elimination (`scripts/`):** Win32 `Shell_TrayWnd` hide + `ABM_SETSTATE` + `SPI_SETWORKAREA` work-area reclaim (`hide-taskbar.ps1`, `taskbar-ctl.rs`), optional `Winlogon\Shell` replacement (`set-custom-shell.ps1`), and instant one-command revert (`restore-taskbar.ps1`).

## Keybindings

| Shortcut | Action |
| :--- | :--- |
| `Win + 1..5` | Focus workspace 1–5 (locked during fullscreen media) |
| `Win + Shift + 1..5` | Move focused window to workspace 1–5 |
| `Win + H / J / K / L` or `Arrows` | Focus neighboring pane (`+ Shift` swaps/moves pane) |
| `Win + Return` or `Ctrl + Return` | Launch Alacritty terminal (`+ Shift` for Administrator) |
| `Win` | Toggle Home menu (`Start Menu` suppressed cleanly) |
| `Alt + Return` | App launcher & quick calculator |
| `Win + W` | Interactive GPU wallpaper switcher & Material You theme sync |
| `Win + E` | Open File Manager |
| `Win + F` / `Win + M` / `Win + Q` | Toggle Float / Monocle / Close window |
| `Alt + Tab` | Workspace-scoped GPU window switcher (`Win + Tab` suppressed) |

## Build from Source

Supports both **MSVC (`x86_64-pc-windows-msvc` + Visual Studio C++ Build Tools)** and **MinGW-W64 GNU (`x86_64-pc-windows-gnu` + UCRT `g++`)**:

```powershell
# Build main WM + taskbar-ctl.exe + embedded Caelestia-Setup.exe + portable zip into dist\
.\scripts\build-release.ps1
```

Or compile just the core WM binary:

```powershell
cargo build --release
```

## Uninstall

You can cleanly uninstall at any time and restore your native Windows taskbar via:
- Windows **Settings → Apps → Installed apps → Caelestia WM → Uninstall**
- **Start Menu → Caelestia WM → Uninstall Caelestia WM** (or **Restore Windows Taskbar**)
- Or from PowerShell:
  ```powershell
  .\scripts\uninstall.ps1
  ```

## License

Licensed under the **GNU Affero General Public License v3.0** — see [LICENSE](LICENSE).
