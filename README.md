# caelestia-wm

A native, ultra-low-memory Caelestia-shell-inspired desktop environment and Hyprland-style BSP tiling window manager for Windows 11 built with **Rust**, **Win32**, **Direct2D/DirectWrite**, and **DirectComposition**.

## Features

- **Unified Single-Process Shell (`caelestia.exe`):** Tiling WM + global hotkey hook + floating top/bottom/left/right status bar + SideDock drawer + rounded focus borders + OSD + `Alt+Tab` workspace switcher in ~22–40 MB RAM and `< 1%` idle CPU.
- **VSync DirectComposition GPU UI & Window Morphing:** Smooth hardware-composited popups, drawer slide-ins, sliding workspace pill indicator, window extend/tile morphing, and 5 shader-free GPU wallpaper transitions (`Radial Iris`, `Diagonal Blades`, `Center Aperture`, `Diamond Starburst`, `Cinema Zoom`).
- **Smart BSP Tiling & Overflow Handling:**
  - Enforces readable minimum tile bounds (`240x170`) and caps active workspace grids cleanly (`8` tiles max), parking surplus rapid-burst tabs into per-workspace overflow storage (`Alt+Tab` / SideDock accessible) and auto-promoting them when space frees up.
  - Auto-floats incompatible large-minimum packed windows (`Calculator + Settings + Paint`) cleanly centered without overlap.
  - Automatically locks workspace switching while fullscreen media/video or screen clipping is active.
- **Native System Controls:**
  - **Wi-Fi & Bluetooth:** Native WinRT `Windows.Devices.Radios.Radio` radio toggles, `wlanapi` scanning/disconnect, profile-aware connecting, and `BluetoothSetServiceState` paired device toggles.
  - **Media (SMTC):** Live track metadata, album cover art thumbnails, and inline transport controls (`Prev`, `Play/Pause`, `Next`).
  - **System Tray Proxy (`Shell_TrayWnd`):** Captures background app tray icons while filtering duplicate Windows shell status clutter.
  - **Material You Theme Sync (`matugen`):** Automatically extracts accent palettes from the current wallpaper and updates borders, bar, SideDock, Alacritty, and Fastfetch live.
- **Two-Tier Windows Taskbar Elimination (`scripts/`):** Win32 `Shell_TrayWnd` hide + `ABM_SETSTATE` + `SPI_SETWORKAREA` work-area reclaim (`hide-taskbar.ps1`, `taskbar-ctl.rs`), optional `Winlogon\Shell` replacement (`set-custom-shell.ps1`), and instant one-command revert (`restore-taskbar.ps1`).

## Keybindings

- `Win + 1..5` / `Win + Shift + 1..5`: Focus workspace / move focused window to workspace (locked during fullscreen video/apps)
- `Win + h/j/k/l` / Arrows: Focus neighboring pane; `+ Shift`: move/swap pane
- `Win + Return` or `Ctrl + Return`: Launch Alacritty terminal (`+ Shift` for Administrator)
- `Win`: Toggle Home menu; `Alt + Return`: App & math launcher
- `Win + W`: Interactive wallpaper switcher; `Win + E`: File manager
- `Win + F` / `Win + M` / `Win + Q`: Toggle float / Monocle / Close window
- `Alt + Tab`: Workspace-scoped GPU window switcher (`Win + Tab` suppressed)

## Requirements

- Windows 11
- Rust toolchain (`rustc` / `cargo`, `x86_64-pc-windows-gnu` or matching MinGW-W64 UCRT `g++` for `src/gpu_bridge.cpp`)
- Optional integrations: [`Alacritty`](https://alacritty.org/), [`matugen`](https://github.com/InioX/matugen), `JetBrainsMono Nerd Font`, `Fastfetch`, [`RustyFiles`](https://github.com/gelenmedya/rustyfiles)

## Build & Install

```powershell
cargo build --release
Copy-Item target\release\caelestia-wm.exe "$env:USERPROFILE\.config\caelestia.exe" -Force
```

Copy helper scripts from `scripts/` into `$env:USERPROFILE\.config\` if using taskbar hiding, Material You wallpaper sync (`sync-theme.ps1`), or Alacritty shell init (`alacritty-init.cmd`).

## License

Licensed under the **GNU Affero General Public License v3.0** — see [LICENSE](LICENSE).
