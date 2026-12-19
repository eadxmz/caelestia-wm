use crate::ffi::*;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

pub mod payloads {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/payloads.rs"));
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

pub const APP_NAME: &str = "Caelestia WM";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_PUBLISHER: &str = "eadxmz";
pub const APP_URL: &str = "https://github.com/eadxmz/caelestia-wm";
pub const UNINSTALL_REG_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\CaelestiaWM";
pub const TASK_NAME: &str = "Caelestia-WM";

pub trait ProgressSink {
    fn step(&mut self, percent: u32, message: &str);
}

#[derive(Clone)]
pub struct InstallOptions {
    pub target_dir: PathBuf,
    pub install_winget_deps: bool,
    pub install_matugen: bool,
    pub autostart: bool,
    pub hide_taskbar: bool,
    pub launch_after: bool,
    pub create_shortcuts: bool,
    pub register_uninstall: bool,
    pub write_alacritty_cfg: bool,
    pub write_fastfetch_cfg: bool,
    pub portable: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            target_dir: default_install_dir(),
            install_winget_deps: true,
            install_matugen: true,
            autostart: true,
            hide_taskbar: true,
            launch_after: true,
            create_shortcuts: true,
            register_uninstall: true,
            write_alacritty_cfg: true,
            write_fastfetch_cfg: true,
            portable: false,
        }
    }
}

#[derive(Clone)]
pub struct UninstallOptions {
    pub target_dir: PathBuf,
    pub restore_taskbar: bool,
    pub remove_autostart: bool,
    pub remove_shortcuts: bool,
    pub remove_registry: bool,
    pub purge_configs: bool,
    pub self_delete: bool,
}

impl Default for UninstallOptions {
    fn default() -> Self {
        Self {
            target_dir: default_install_dir(),
            restore_taskbar: true,
            remove_autostart: true,
            remove_shortcuts: true,
            remove_registry: true,
            purge_configs: false,
            self_delete: true,
        }
    }
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(up) = env::var("USERPROFILE") {
        return PathBuf::from(up).join(".config");
    }
    PathBuf::from("C:\\Users\\Public\\.config")
}

pub fn start_menu_dir() -> Option<PathBuf> {
    env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("Microsoft\\Windows\\Start Menu\\Programs\\Caelestia WM"))
}

pub fn alacritty_config_path() -> Option<PathBuf> {
    env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("alacritty\\alacritty.toml"))
}

pub fn is_installed_at(dir: &Path) -> bool {
    dir.join("caelestia.exe").is_file()
}

pub fn is_running_as_uninstaller() -> bool {
    if let Ok(exe) = env::current_exe() {
        if let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) {
            return stem.to_ascii_lowercase().contains("uninstall");
        }
    }
    false
}

fn norm_path_lower(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub fn stop_running_caelestia(filter_dir: Option<&Path>) {
    unsafe {
        let cls = to_wide("CaelestiaMainMsgWnd");
        let hwnd = FindWindowW(cls.as_ptr(), null());
        if hwnd.is_null() {
            return;
        }
        let mut pid: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return;
        }

        let proc_h = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE,
            FALSE,
            pid,
        );
        if proc_h.is_null() {
            return;
        }

        let mut should_stop = true;
        if let Some(dir) = filter_dir {
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as DWORD;
            if QueryFullProcessImageNameW(proc_h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                let exe_path = PathBuf::from(from_wide(&buf[..len as usize]));
                let exe_norm = norm_path_lower(&exe_path);
                let dir_norm = norm_path_lower(dir);
                if !exe_norm.starts_with(&format!("{}\\", dir_norm)) {
                    should_stop = false;
                }
            } else {
                should_stop = false;
            }
        }

        if should_stop {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            let wait_res = WaitForSingleObject(proc_h, 3500);
            if wait_res != WAIT_OBJECT_0 {
                TerminateProcess(proc_h, 0);
                WaitForSingleObject(proc_h, 1500);
            }
        }
        CloseHandle(proc_h);
    }
    thread::sleep(Duration::from_millis(150));
}

fn find_sibling_binary(names: &[&str]) -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let parent = exe.parent()?;
    for n in names {
        let p = parent.join(n);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn write_binary(target: &Path, embedded: &[u8], fallback_names: &[&str], label: &str) -> Result<(), String> {
    if payloads::EMBEDDED_BINS && !embedded.is_empty() {
        fs::write(target, embedded)
            .map_err(|e| format!("Failed writing {}: {}", target.display(), e))?;
        return Ok(());
    }
    if let Some(src) = find_sibling_binary(fallback_names) {
        fs::copy(&src, target)
            .map_err(|e| format!("Failed copying {} to {}: {}", src.display(), target.display(), e))?;
        return Ok(());
    }
    Err(format!(
        "Missing {} payload (build caelestia-setup with CAELESTIA_DIST_DIR or place {} beside setup)",
        label, fallback_names[0]
    ))
}

fn default_bar_json() -> &'static str {
    "{\n  \"position\": \"top\",\n  \"thickness\": 34,\n  \"outer_margin\": 5,\n  \"pill_radius\": 14,\n  \"enable_animations\": true\n}\n"
}

fn default_palette_json() -> &'static str {
    "{\n  \"primary\": \"#cba6f7\",\n  \"onPrimary\": \"#11111b\",\n  \"secondary\": \"#f5c2e7\",\n  \"tertiary\": \"#f9e2af\",\n  \"muted\": \"#45475a\",\n  \"fg\": \"#cdd6f4\"\n}\n"
}

fn default_fastfetch_jsonc() -> &'static str {
    r##"{
    "$schema": "https://github.com/fastfetch-cli/fastfetch/raw/dev/doc/json_schema.json",
    "logo": {
        "type": "data",
        "source": "$1      ╭───────────╮\n$1    ╭─╯   $3✦       $1╰─╮\n$1   ╭╯  $2▄█████▄    $1╰╮\n$1   │  $2██▀   ▀██    $1│\n$1   │  $2██     ▀     $1│\n$1   │  $2██▄   ▄██    $1│\n$1   ╰╮  $2▀█████▀    $1╭╯\n$1    ╰─╮       $3✦   $1╭─╯\n$1      ╰───────────╯",
        "color": {
            "1": "#45475a",
            "2": "#cba6f7",
            "3": "#f5c2e7"
        },
        "padding": {
            "top": 1,
            "left": 1,
            "right": 2
        }
    },
    "display": {
        "separator": " │ ",
        "color": {
            "keys": "#cba6f7",
            "title": "#f5c2e7",
            "separator": "#45475a"
        },
        "size": {
            "ndigits": 1,
            "maxPrefix": "GB"
        },
        "key": {
            "width": 0
        }
    },
    "modules": [
        {
            "type": "title",
            "color": {
                "user": "#cba6f7",
                "at": "#d0c1da",
                "host": "#f5c2e7"
            }
        },
        {
            "type": "separator",
            "string": "─"
        },
        { "type": "os", "key": "󰍲 OS     ", "format": "{pretty-name}" },
        { "type": "kernel", "key": " Kernel " },
        { "type": "wm", "key": " WM     ", "format": "caelestia-wm" },
        { "type": "terminal", "key": " Term   " },
        { "type": "shell", "key": " Shell  " },
        { "type": "cpu", "key": " CPU    " },
        { "type": "gpu", "key": "󰢮 GPU    ", "format": "{name} ({dedicated-total})" },
        { "type": "memory", "key": " RAM    " },
        { "type": "disk", "key": "󰋊 Disk   ", "folders": "C:\\" },
        { "type": "battery", "key": " Battery" },
        { "type": "uptime", "key": " Uptime " },
        { "type": "separator", "string": "─" },
        { "type": "colors", "symbol": "circle", "paddingLeft": 1 }
    ]
}
"##
}

fn default_alacritty_toml(target_dir: &Path) -> String {
    let init_path = target_dir
        .join("alacritty-init.cmd")
        .to_string_lossy()
        .replace('\\', "\\\\");
    format!(
        r##"# Caelestia-shell inspired Alacritty config (ultra-low RAM GPU-accelerated terminal)

[general]
live_config_reload = true

[terminal.shell]
program = "C:\\Windows\\System32\\cmd.exe"
args = ["/D", "/Q", "/K", "{init_path}"]

[window]
decorations = "None"
opacity = 0.80
blur = true
dynamic_title = true
title = "Alacritty"

[window.padding]
x = 14
y = 14

[scrolling]
history = 5000
multiplier = 3

[font]
size = 10.0

[font.normal]
family = "JetBrainsMono NFM"
style = "Regular"

[font.bold]
family = "JetBrainsMono NFM"
style = "Bold"

[font.italic]
family = "JetBrainsMono NFM"
style = "Italic"

[cursor]
style = {{ shape = "Beam", blinking = "Off" }}

[selection]
save_to_clipboard = true

[colors.primary]
background = "#13141F"
foreground = "#e8e0e8"

[colors.cursor]
text = "#13141F"
cursor = "#cba6f7"

[colors.selection]
text = "CellForeground"
background = "#45475a"

[colors.normal]
black = "#181825"
red = "#F38BA8"
green = "#A6E3A1"
yellow = "#F9E2AF"
blue = "#cba6f7"
magenta = "#f5c2e7"
cyan = "#94E2D5"
white = "#CDD6F4"

[colors.bright]
black = "#585B70"
red = "#F38BA8"
green = "#A6E3A1"
yellow = "#F9E2AF"
blue = "#cba6f7"
magenta = "#f5c2e7"
cyan = "#d0c1da"
white = "#FFFFFF"

[keyboard]
bindings = [
  {{ key = "V", mods = "Control", action = "Paste" }},
  {{ key = "N", mods = "Control|Shift", action = "SpawnNewInstance" }},
]
"##
    )
}

fn command_exists(exe_name: &str) -> bool {
    Command::new("where.exe")
        .arg(exe_name)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn has_jetbrains_mono_nf() -> bool {
    let local_fonts = env::var("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("Microsoft\\Windows\\Fonts"))
        .ok();
    let check_dir = |dir: &Path| -> bool {
        fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("jetbrainsmono")
            })
    };
    if let Some(d) = local_fonts {
        if check_dir(&d) {
            return true;
        }
    }
    check_dir(Path::new("C:\\Windows\\Fonts"))
}

fn run_hidden(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn install_winget_dependencies(sink: &mut dyn ProgressSink) {
    if !command_exists("winget.exe") {
        sink.step(48, "winget not found — skipping optional packages.");
        return;
    }

    if !command_exists("alacritty.exe") {
        sink.step(42, "Installing Alacritty terminal via winget...");
        let _ = run_hidden(
            "winget.exe",
            &[
                "install",
                "--id",
                "Alacritty.Alacritty",
                "-e",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ],
        );
    }

    if !command_exists("fastfetch.exe") {
        sink.step(48, "Installing Fastfetch via winget...");
        let _ = run_hidden(
            "winget.exe",
            &[
                "install",
                "--id",
                "Fastfetch-cli.Fastfetch",
                "-e",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ],
        );
    }

    if !has_jetbrains_mono_nf() {
        sink.step(54, "Installing JetBrainsMono Nerd Font via winget...");
        let _ = run_hidden(
            "winget.exe",
            &[
                "install",
                "--id",
                "DEVCOM.JetBrainsMonoNerdFont",
                "-e",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ],
        );
    }
}

fn install_matugen_binary(target_dir: &Path, sink: &mut dyn ProgressSink) {
    let bin_dir = target_dir.join("bin");
    let target_exe = bin_dir.join("matugen.exe");
    if target_exe.is_file() || command_exists("matugen.exe") {
        return;
    }
    sink.step(60, "Downloading latest matugen release from GitHub...");
    let _ = fs::create_dir_all(&bin_dir);
    let bin_esc = bin_dir.to_string_lossy().replace('\'', "''");
    let ps_script = format!(
        "$ErrorActionPreference='SilentlyContinue'; \
         [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; \
         $rel=Invoke-RestMethod 'https://api.github.com/repos/InioX/matugen/releases/latest'; \
         $asset=$rel.assets | Where-Object {{ $_.name -match 'windows.*\\.zip$' }} | Select-Object -First 1; \
         if($asset){{ \
           $zip=Join-Path $env:TEMP 'matugen-dl.zip'; \
           Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -UseBasicParsing; \
           $ext=Join-Path $env:TEMP 'matugen-ext'; \
           Remove-Item $ext -Recurse -Force; \
           Expand-Archive -Path $zip -DestinationPath $ext -Force; \
           $exe=Get-ChildItem $ext -Filter 'matugen.exe' -Recurse | Select-Object -First 1; \
           if($exe){{ New-Item -ItemType Directory -Path '{0}' -Force | Out-Null; Copy-Item $exe.FullName '{0}\\matugen.exe' -Force }}; \
           Remove-Item $zip,$ext -Recurse -Force \
         }}",
        bin_esc
    );
    let _ = run_hidden(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps_script],
    );
    if target_exe.is_file() {
        ensure_user_path_contains(&bin_dir);
    }
}

fn ensure_user_path_contains(dir: &Path) {
    let dir_str = dir.to_string_lossy().to_string();
    let dir_low = norm_path_lower(dir);
    unsafe {
        let subkey = to_wide("Environment");
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut hkey)
            != 0
        {
            return;
        }
        let val_name = to_wide("Path");
        let mut ty: DWORD = 0;
        let mut needed: DWORD = 0;
        let mut existing = String::new();
        if RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            &mut ty,
            null_mut(),
            &mut needed,
        ) == 0
            && needed > 2
        {
            let mut buf = vec![0u16; (needed as usize / 2) + 2];
            let mut cb = (buf.len() * 2) as DWORD;
            if RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) == 0
            {
                existing = from_wide(&buf);
            }
        }
        let already = existing
            .split(';')
            .any(|seg| norm_path_lower(Path::new(seg.trim())) == dir_low);
        if !already {
            let updated = if existing.trim().is_empty() {
                dir_str
            } else {
                format!("{};{}", existing.trim_end_matches(';'), dir_str)
            };
            let w = to_wide(&updated);
            let _ = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_EXPAND_SZ,
                w.as_ptr() as *const u8,
                (w.len() * 2) as DWORD,
            );
        }
        RegCloseKey(hkey);
    }
}

unsafe fn create_shortcut(
    lnk_path: &Path,
    target: &Path,
    args: &str,
    work_dir: &Path,
    desc: &str,
    icon_path: &Path,
) -> Result<(), String> {
    let hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
    let need_uninit = hr >= 0;

    let mut shell_link: *mut c_void = null_mut();
    let hr_ci = CoCreateInstance(
        &CLSID_SHELL_LINK,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_I_SHELL_LINK_W,
        &mut shell_link,
    );
    if hr_ci < 0 || shell_link.is_null() {
        if need_uninit {
            CoUninitialize();
        }
        return Err(format!("CoCreateInstance IShellLinkW failed: 0x{:08x}", hr_ci));
    }

    let vt = *(shell_link as *const *const *const c_void);
    let release_link: unsafe extern "system" fn(*mut c_void) -> u32 =
        core::mem::transmute(*vt.add(2));
    let query_iface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
        core::mem::transmute(*vt.add(0));
    let set_desc: unsafe extern "system" fn(*mut c_void, LPCWSTR) -> HRESULT =
        core::mem::transmute(*vt.add(7));
    let set_workdir: unsafe extern "system" fn(*mut c_void, LPCWSTR) -> HRESULT =
        core::mem::transmute(*vt.add(9));
    let set_args: unsafe extern "system" fn(*mut c_void, LPCWSTR) -> HRESULT =
        core::mem::transmute(*vt.add(11));
    let set_icon: unsafe extern "system" fn(*mut c_void, LPCWSTR, i32) -> HRESULT =
        core::mem::transmute(*vt.add(17));
    let set_path: unsafe extern "system" fn(*mut c_void, LPCWSTR) -> HRESULT =
        core::mem::transmute(*vt.add(20));

    let _ = set_path(shell_link, to_wide(&target.to_string_lossy()).as_ptr());
    if !args.is_empty() {
        let _ = set_args(shell_link, to_wide(args).as_ptr());
    }
    let _ = set_workdir(shell_link, to_wide(&work_dir.to_string_lossy()).as_ptr());
    let _ = set_desc(shell_link, to_wide(desc).as_ptr());
    let _ = set_icon(shell_link, to_wide(&icon_path.to_string_lossy()).as_ptr(), 0);

    let mut persist_file: *mut c_void = null_mut();
    let hr_qi = query_iface(shell_link, &IID_I_PERSIST_FILE, &mut persist_file);
    let mut save_res = Ok(());
    if hr_qi >= 0 && !persist_file.is_null() {
        let pvt = *(persist_file as *const *const *const c_void);
        let release_pf: unsafe extern "system" fn(*mut c_void) -> u32 =
            core::mem::transmute(*pvt.add(2));
        let save_pf: unsafe extern "system" fn(*mut c_void, LPCWSTR, BOOL) -> HRESULT =
            core::mem::transmute(*pvt.add(6));
        let hr_save = save_pf(
            persist_file,
            to_wide(&lnk_path.to_string_lossy()).as_ptr(),
            TRUE,
        );
        if hr_save < 0 {
            save_res = Err(format!("IPersistFile::Save failed: 0x{:08x}", hr_save));
        }
        release_pf(persist_file);
    } else {
        save_res = Err(format!("QueryInterface IPersistFile failed: 0x{:08x}", hr_qi));
    }

    release_link(shell_link);
    if need_uninit {
        CoUninitialize();
    }
    save_res
}

fn reg_set_sz(hkey: HKEY, name: &str, value: &str) {
    let wname = to_wide(name);
    let wval = to_wide(value);
    unsafe {
        let _ = RegSetValueExW(
            hkey,
            wname.as_ptr(),
            0,
            REG_SZ,
            wval.as_ptr() as *const u8,
            (wval.len() * 2) as DWORD,
        );
    }
}

fn reg_set_dword(hkey: HKEY, name: &str, value: u32) {
    let wname = to_wide(name);
    let bytes = value.to_le_bytes();
    unsafe {
        let _ = RegSetValueExW(hkey, wname.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
    }
}

fn register_uninstall_entry(target_dir: &Path) -> Result<(), String> {
    let caelestia_exe = target_dir.join("caelestia.exe");
    let uninst_exe = target_dir.join("caelestia-uninstall.exe");
    let mut approx_kb = fs::metadata(&caelestia_exe).map(|m| m.len() / 1024).unwrap_or(1500);
    approx_kb += fs::metadata(&uninst_exe).map(|m| m.len() / 1024).unwrap_or(500);

    unsafe {
        let sub = to_wide(UNINSTALL_REG_SUBKEY);
        let mut hkey: HKEY = null_mut();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            null_mut(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null_mut(),
            &mut hkey,
            null_mut(),
        );
        if rc != 0 {
            return Err(format!("RegCreateKeyExW failed with code {}", rc));
        }

        reg_set_sz(hkey, "DisplayName", APP_NAME);
        reg_set_sz(hkey, "DisplayVersion", APP_VERSION);
        reg_set_sz(hkey, "Publisher", APP_PUBLISHER);
        reg_set_sz(hkey, "URLInfoAbout", APP_URL);
        reg_set_sz(hkey, "InstallLocation", &target_dir.to_string_lossy());
        reg_set_sz(hkey, "DisplayIcon", &caelestia_exe.to_string_lossy());
        reg_set_sz(
            hkey,
            "UninstallString",
            &format!("\"{}\" --gui-uninstall", uninst_exe.to_string_lossy()),
        );
        reg_set_sz(
            hkey,
            "QuietUninstallString",
            &format!("\"{}\" --uninstall --silent", uninst_exe.to_string_lossy()),
        );
        reg_set_dword(hkey, "EstimatedSize", approx_kb as u32);
        reg_set_dword(hkey, "NoModify", 1);
        reg_set_dword(hkey, "NoRepair", 1);
        RegCloseKey(hkey);
    }
    Ok(())
}

pub fn restore_taskbar_native(target_dir: Option<&Path>) -> Result<(), String> {
    if let Some(dir) = target_dir {
        let ctl = dir.join("taskbar-ctl.exe");
        if ctl.is_file() {
            let _ = run_hidden(&ctl.to_string_lossy(), &["restore"]);
        }
    }

    unsafe {
        let cls_main = to_wide("Shell_TrayWnd");
        let tray = FindWindowW(cls_main.as_ptr(), null());
        if !tray.is_null() {
            let mut abd = APPBARDATA {
                cbSize: core::mem::size_of::<APPBARDATA>() as DWORD,
                hWnd: tray,
                uCallbackMessage: 0,
                uEdge: 0,
                rc: RECT::default(),
                lParam: ABS_NORMAL,
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
            ShowWindow(tray, SW_SHOW);
        }

        let cls_sec = to_wide("Shell_SecondaryTrayWnd");
        let mut sec = FindWindowExW(null_mut(), null_mut(), cls_sec.as_ptr(), null());
        while !sec.is_null() {
            ShowWindow(sec, SW_SHOW);
            sec = FindWindowExW(null_mut(), sec, cls_sec.as_ptr(), null());
        }

        // Revert Winlogon\Shell back to explorer.exe only if it was customized.
        let winlogon_sub = to_wide("Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon");
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            winlogon_sub.as_ptr(),
            0,
            KEY_READ | KEY_WRITE,
            &mut hkey,
        ) == 0
        {
            let sh_name = to_wide("Shell");
            let mut ty: DWORD = 0;
            let mut buf = vec![0u16; 512];
            let mut cb = (buf.len() * 2) as DWORD;
            if RegQueryValueExW(
                hkey,
                sh_name.as_ptr(),
                null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) == 0
            {
                let cur = from_wide(&buf).trim().to_ascii_lowercase();
                if !cur.is_empty() && cur != "explorer.exe" {
                    let exp = to_wide("explorer.exe");
                    let _ = RegSetValueExW(
                        hkey,
                        sh_name.as_ptr(),
                        0,
                        REG_SZ,
                        exp.as_ptr() as *const u8,
                        (exp.len() * 2) as DWORD,
                    );
                }
            }
            RegCloseKey(hkey);
        }

        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let desk_sub = to_wide("Control Panel\\Desktop");
        let mut hdesk: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, desk_sub.as_ptr(), 0, KEY_WRITE, &mut hdesk) == 0 {
            let one = to_wide("1");
            let _ = RegSetValueExW(hdesk, to_wide("WindowArrangementActive").as_ptr(), 0, REG_SZ, one.as_ptr() as *const u8, (one.len() * 2) as DWORD);
            RegCloseKey(hdesk);
        }
        let adv_sub = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
        let mut hadv: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, adv_sub.as_ptr(), 0, KEY_WRITE, &mut hadv) == 0 {
            let one_dw: DWORD = 1;
            for k in ["SnapAssist", "EnableSnapBar", "EnableSnapAssistFlyout", "SnapFill", "JointResize"] {
                let _ = RegSetValueExW(hadv, to_wide(k).as_ptr(), 0, REG_DWORD, &one_dw as *const DWORD as *const u8, 4);
            }
            RegCloseKey(hadv);
        }
        SystemParametersInfoW(SPI_SETWINARRANGING, 1, null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        SystemParametersInfoW(SPI_SETSNAPSIZING, 1, null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);

        if !hmon.is_null() {
            let mut mi = MONITORINFO {
                cbSize: core::mem::size_of::<MONITORINFO>() as DWORD,
                rcMonitor: RECT::default(),
                rcWork: RECT::default(),
                dwFlags: 0,
            };
            if GetMonitorInfoW(hmon, &mut mi) != 0
                && mi.rcWork.left == mi.rcMonitor.left
                && mi.rcWork.top == mi.rcMonitor.top
                && mi.rcWork.right == mi.rcMonitor.right
                && mi.rcWork.bottom == mi.rcMonitor.bottom
            {
                let mut wa = mi.rcMonitor;
                wa.bottom = (wa.bottom - 48).max(wa.top + 200);
                SystemParametersInfoW(
                    SPI_SETWORKAREA,
                    0,
                    &mut wa as *mut RECT as LPVOID,
                    SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                );
            }
        }
    }

    Ok(())
}

pub fn install_all(opts: &InstallOptions, sink: &mut dyn ProgressSink) -> Result<(), String> {
    sink.step(5, &format!("Preparing {}...", opts.target_dir.display()));
    fs::create_dir_all(&opts.target_dir)
        .map_err(|e| format!("Failed creating {}: {}", opts.target_dir.display(), e))?;

    sink.step(12, "Stopping any existing Caelestia instance...");
    stop_running_caelestia(if opts.portable {
        Some(&opts.target_dir)
    } else {
        None
    });

    sink.step(20, "Installing caelestia.exe and taskbar-ctl.exe...");
    let caelestia_dst = opts.target_dir.join("caelestia.exe");
    let taskbar_dst = opts.target_dir.join("taskbar-ctl.exe");
    write_binary(
        &caelestia_dst,
        payloads::CAELESTIA_EXE,
        &["caelestia.exe", "caelestia-wm.exe"],
        "caelestia.exe",
    )?;
    write_binary(
        &taskbar_dst,
        payloads::TASKBAR_CTL_EXE,
        &["taskbar-ctl.exe"],
        "taskbar-ctl.exe",
    )?;

    sink.step(28, "Installing helper scripts & uninstaller...");
    for (name, bytes) in payloads::SCRIPTS {
        fs::write(opts.target_dir.join(name), bytes)
            .map_err(|e| format!("Failed writing {}: {}", name, e))?;
    }

    if let Ok(self_exe) = env::current_exe() {
        let uninst_dst = opts.target_dir.join("caelestia-uninstall.exe");
        if norm_path_lower(&self_exe) != norm_path_lower(&uninst_dst) {
            let _ = fs::copy(&self_exe, &uninst_dst);
        }
    }

    sink.step(35, "Configuring bar, palette, terminal & fastfetch defaults...");
    let bar_cfg = opts.target_dir.join("caelestia-bar.json");
    if !bar_cfg.exists() {
        fs::write(&bar_cfg, default_bar_json())
            .map_err(|e| format!("Failed writing {}: {}", bar_cfg.display(), e))?;
    }

    let palette_cfg = opts.target_dir.join("caelestia-palette.json");
    if !palette_cfg.exists() {
        fs::write(&palette_cfg, default_palette_json())
            .map_err(|e| format!("Failed writing {}: {}", palette_cfg.display(), e))?;
    }

    if !opts.portable {
        crate::probe::ensure_hardware_keys_in_yaml(&opts.target_dir);
    }

    if opts.write_fastfetch_cfg {
        let ff_dir = opts.target_dir.join("fastfetch");
        let _ = fs::create_dir_all(&ff_dir);
        let ff_cfg = ff_dir.join("config.jsonc");
        if !ff_cfg.exists() {
            let _ = fs::write(&ff_cfg, default_fastfetch_jsonc());
        }
    }

    if opts.write_alacritty_cfg && !opts.portable {
        if let Some(ala_cfg) = alacritty_config_path() {
            if !ala_cfg.exists() {
                if let Some(parent) = ala_cfg.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(&ala_cfg, default_alacritty_toml(&opts.target_dir));
            }
        }
    }

    if opts.install_winget_deps {
        install_winget_dependencies(sink);
    }
    if opts.install_matugen {
        install_matugen_binary(&opts.target_dir, sink);
    }

    if opts.autostart {
        sink.step(70, "Registering Task Scheduler auto-start (Caelestia-WM)...");
        let tr = format!("\"{}\"", caelestia_dst.to_string_lossy());
        let ok = run_hidden(
            "schtasks.exe",
            &["/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "ONLOGON", "/F"],
        );
        if !ok {
            sink.step(72, "Task Scheduler fallback skipped (insufficient permissions); continuing...");
        }
    }

    if opts.create_shortcuts {
        sink.step(78, "Creating Start Menu shortcuts...");
        if let Some(sm_dir) = start_menu_dir() {
            let _ = fs::create_dir_all(&sm_dir);
            let uninst_exe = opts.target_dir.join("caelestia-uninstall.exe");
            unsafe {
                let _ = create_shortcut(
                    &sm_dir.join("Caelestia WM.lnk"),
                    &caelestia_dst,
                    "",
                    &opts.target_dir,
                    "Start Caelestia WM & Caelestia Shell",
                    &caelestia_dst,
                );
                let _ = create_shortcut(
                    &sm_dir.join("Restore Windows Taskbar.lnk"),
                    &taskbar_dst,
                    "restore",
                    &opts.target_dir,
                    "Restore native Windows taskbar and screen work area",
                    &taskbar_dst,
                );
                let _ = create_shortcut(
                    &sm_dir.join("Uninstall Caelestia WM.lnk"),
                    &uninst_exe,
                    "--gui-uninstall",
                    &opts.target_dir,
                    "Uninstall Caelestia WM cleanly",
                    &uninst_exe,
                );
            }
        }
    }

    if opts.register_uninstall {
        sink.step(85, "Registering Windows Apps & Features uninstaller...");
        register_uninstall_entry(&opts.target_dir)?;
    }

    if opts.hide_taskbar {
        sink.step(92, "Hiding Windows taskbar & reclaiming work area...");
        let _ = run_hidden(&taskbar_dst.to_string_lossy(), &["hide"]);
    }

    if opts.launch_after {
        sink.step(96, "Launching Caelestia WM...");
        let launched_via_task = opts.autostart
            && run_hidden("schtasks.exe", &["/Run", "/TN", TASK_NAME]);
        if !launched_via_task {
            let launched_via_explorer = Command::new("explorer.exe")
                .arg(&caelestia_dst)
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok();
            if !launched_via_explorer {
                let detached = Command::new(&caelestia_dst)
                    .current_dir(&opts.target_dir)
                    .creation_flags(
                        CREATE_NO_WINDOW
                            | DETACHED_PROCESS
                            | CREATE_NEW_PROCESS_GROUP
                            | CREATE_BREAKAWAY_FROM_JOB,
                    )
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                if detached.is_err() {
                    let _ = Command::new(&caelestia_dst)
                        .current_dir(&opts.target_dir)
                        .creation_flags(
                            CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
                        )
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
            }
        }
    }

    sink.step(100, "Caelestia WM installed cleanly!");
    Ok(())
}

pub fn uninstall_all(opts: &UninstallOptions, sink: &mut dyn ProgressSink) -> Result<(), String> {
    sink.step(10, "Stopping Caelestia WM cleanly...");
    stop_running_caelestia(Some(&opts.target_dir));

    if opts.restore_taskbar {
        sink.step(28, "Restoring native Windows taskbar and work area...");
        restore_taskbar_native(Some(&opts.target_dir))?;
    }

    if opts.remove_autostart {
        sink.step(45, "Removing Task Scheduler entries...");
        let _ = run_hidden("schtasks.exe", &["/Delete", "/TN", TASK_NAME, "/F"]);
        let _ = run_hidden(
            "schtasks.exe",
            &["/Delete", "/TN", "Caelestia-HideTaskbar", "/F"],
        );
    }

    if opts.remove_shortcuts {
        sink.step(60, "Removing Start Menu shortcuts...");
        if let Some(sm_dir) = start_menu_dir() {
            if sm_dir.exists() {
                let _ = fs::remove_dir_all(&sm_dir);
            }
        }
    }

    if opts.remove_registry {
        sink.step(72, "Unregistering Apps & Features entry...");
        unsafe {
            let sub = to_wide(UNINSTALL_REG_SUBKEY);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, sub.as_ptr());
        }
    }

    sink.step(85, "Removing installed binaries and helper scripts...");
    let _ = fs::remove_file(opts.target_dir.join("caelestia.exe"));
    let _ = fs::remove_file(opts.target_dir.join("taskbar-ctl.exe"));
    for (name, _) in payloads::SCRIPTS {
        let _ = fs::remove_file(opts.target_dir.join(name));
    }

    if opts.purge_configs {
        let _ = fs::remove_file(opts.target_dir.join("config.yaml"));
        let _ = fs::remove_file(opts.target_dir.join("doskey.mac"));
        let _ = fs::remove_file(opts.target_dir.join("caelestia-bar.json"));
        let _ = fs::remove_file(opts.target_dir.join("caelestia-palette.json"));
        let _ = fs::remove_file(opts.target_dir.join("fastfetch\\config.jsonc"));
        let _ = fs::remove_dir(opts.target_dir.join("fastfetch"));
        let _ = fs::remove_file(opts.target_dir.join("bin\\matugen.exe"));
        let _ = fs::remove_dir(opts.target_dir.join("bin"));
    }

    let uninst_exe = opts.target_dir.join("caelestia-uninstall.exe");
    let mut self_delete_path: Option<PathBuf> = None;
    if uninst_exe.exists() {
        let running_same = env::current_exe()
            .map(|e| norm_path_lower(&e) == norm_path_lower(&uninst_exe))
            .unwrap_or(false);
        if running_same {
            if opts.self_delete {
                self_delete_path = Some(uninst_exe);
            }
        } else {
            let _ = fs::remove_file(&uninst_exe);
        }
    }

    let default_cfg_low = norm_path_lower(&default_install_dir());
    let target_low = norm_path_lower(&opts.target_dir);
    if target_low != default_cfg_low {
        if let Ok(mut rd) = fs::read_dir(&opts.target_dir) {
            if rd.next().is_none() {
                let _ = fs::remove_dir(&opts.target_dir);
            }
        }
    }

    if let Some(p) = self_delete_path {
        let dir_clean = if target_low != default_cfg_low {
            format!(" & rmdir \"{}\" 2>nul", opts.target_dir.display())
        } else {
            String::new()
        };
        let cmdline = format!(
            "ping 127.0.0.1 -n 3 > nul & del /F /Q \"{}\"{}",
            p.display(),
            dir_clean
        );
        let _ = Command::new("cmd.exe")
            .args(["/C", &cmdline])
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    sink.step(100, "Caelestia WM uninstalled and Windows taskbar restored.");
    Ok(())
}

pub fn pick_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
        let need_uninit = hr >= 0;

        let mut dlg: *mut c_void = null_mut();
        let hr_ci = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_I_FILE_OPEN_DIALOG,
            &mut dlg,
        );
        if hr_ci < 0 || dlg.is_null() {
            if need_uninit {
                CoUninitialize();
            }
            return None;
        }

        let vt = *(dlg as *const *const *const c_void);
        let release_dlg: unsafe extern "system" fn(*mut c_void) -> u32 =
            core::mem::transmute(*vt.add(2));
        let show_dlg: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT =
            core::mem::transmute(*vt.add(3));
        let set_opts: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT =
            core::mem::transmute(*vt.add(9));
        let get_opts: unsafe extern "system" fn(*mut c_void, *mut DWORD) -> HRESULT =
            core::mem::transmute(*vt.add(10));
        let get_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            core::mem::transmute(*vt.add(20));

        let mut fos: DWORD = 0;
        if get_opts(dlg, &mut fos) >= 0 {
            let _ = set_opts(dlg, fos | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }

        let mut out = None;
        if show_dlg(dlg, owner) >= 0 {
            let mut item: *mut c_void = null_mut();
            if get_res(dlg, &mut item) >= 0 && !item.is_null() {
                let ivt = *(item as *const *const *const c_void);
                let rel_item: unsafe extern "system" fn(*mut c_void) -> u32 =
                    core::mem::transmute(*ivt.add(2));
                let get_name: unsafe extern "system" fn(*mut c_void, DWORD, *mut LPWSTR) -> HRESULT =
                    core::mem::transmute(*ivt.add(5));
                let mut psz: LPWSTR = null_mut();
                if get_name(item, SIGDN_FILESYSPATH, &mut psz) >= 0 && !psz.is_null() {
                    let mut len = 0usize;
                    while *psz.add(len) != 0 {
                        len += 1;
                    }
                    let slice = core::slice::from_raw_parts(psz, len);
                    out = Some(PathBuf::from(String::from_utf16_lossy(slice)));
                    CoTaskMemFree(psz as LPVOID);
                }
                rel_item(item);
            }
        }

        release_dlg(dlg);
        if need_uninit {
            CoUninitialize();
        }
        out
    }
}
