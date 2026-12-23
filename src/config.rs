#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{OnceLock, RwLock};
use std::thread;

use crate::win32::{
    config_dir, wide, BarConfig, BarPos, CreateFileW, PostMessageW, ReadDirectoryChangesW,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, HWND_MESSAGE, MAIN_HWND,
    OPEN_EXISTING, WM_APP_RELOAD_CFG,
};

pub const CONFIG_FILE_NAME: &str = "config.yaml";

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum RuleAction {
    Auto,
    Tile,
    Float,
    Ignore,
}

impl RuleAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            RuleAction::Auto => "auto",
            RuleAction::Tile => "tile",
            RuleAction::Float => "float",
            RuleAction::Ignore => "ignore",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "tile" => RuleAction::Tile,
            "float" => RuleAction::Float,
            "ignore" | "skip" => RuleAction::Ignore,
            _ => RuleAction::Auto,
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum StripMode {
    Auto,
    Always,
    Never,
}

impl StripMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            StripMode::Auto => "auto",
            StripMode::Always => "true",
            StripMode::Never => "false",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" | "always" | "yes" => StripMode::Always,
            "false" | "never" | "no" => StripMode::Never,
            _ => StripMode::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WindowRule {
    pub match_exe: String,
    pub match_class: String,
    pub match_title: String,
    pub action: RuleAction,
    pub strip_titlebar: StripMode,
    pub close_to_tray: bool,
}

impl Default for WindowRule {
    fn default() -> Self {
        Self {
            match_exe: String::new(),
            match_class: String::new(),
            match_title: String::new(),
            action: RuleAction::Auto,
            strip_titlebar: StripMode::Auto,
            close_to_tray: false,
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct KeyCombo {
    pub win: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub vk: u32,
    pub scan: u32, // 0 = any scan code for vk; non-zero matches explicit hardware scan if vk == 0
    pub hid: u16,  // USB HID Consumer Page (0x0C) usage if vk == 0 && scan == 0
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum KeyAction {
    FocusWs(usize),
    MoveToWs(usize),
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    MoveLeft,
    MoveDown,
    MoveUp,
    MoveRight,
    CyclePrev,
    CycleNext,
    Promote,
    FlipSplit,
    SplitHorizontal,
    SplitVertical,
    ResizeHInc,
    ResizeHDec,
    ResizeVInc,
    ResizeVDec,
    ToggleFloat,
    ToggleMonocle,
    Retile,
    CloseWindow,
    MinimizeWindow,
    LaunchTerminal,
    LaunchTerminalAdmin,
    OpenLauncher,
    ToggleHome,
    ToggleWallpapers,
    ToggleControlCenter,
    ToggleDrawer,
    ToggleTray,
    OpenFiles,
    ScreenSnip,
    RunDialog,
    AltTabNext,
    AltTabPrev,
    VolumeUp,
    VolumeDown,
    VolumeMute,
    BrightnessUp,
    BrightnessDown,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    ReloadConfig,
    BlockNative,
}

#[derive(Clone, Debug)]
pub struct KeyBindingEntry {
    pub raw_key: String,
    pub raw_cmd: String,
    pub combo: KeyCombo,
    pub action: KeyAction,
}

#[derive(Clone, Debug)]
pub struct GeneralConfig {
    pub workspaces: usize,
    pub gap_outer: i32,
    pub gap_inner: i32,
    pub focus_follows_mouse: bool,
    pub ffm_delay_ms: u32,
    pub lock_tiled_drag: bool,
    pub suppress_native_snap: bool,
    pub tile_system_apps: bool,
    pub block_win_z: bool,
    pub block_win_a: bool,
    pub pass_win_v_clipboard: bool,
    pub dock_enabled: bool,
    /// Minimum readable pane dimension (px). Splits that would produce a pane
    /// smaller than this are parked/floated instead of collapsing to slivers.
    pub min_pane: i32,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            workspaces: 5,
            gap_outer: 8,
            gap_inner: 8,
            focus_follows_mouse: true,
            ffm_delay_ms: 35,
            lock_tiled_drag: true,
            suppress_native_snap: true,
            tile_system_apps: true,
            block_win_z: true,
            block_win_a: true,
            pass_win_v_clipboard: true,
            dock_enabled: true,
            min_pane: 300,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChannelAnimConfig {
    pub enabled: bool,
    pub style: String,
    pub duration_ms: f64,
    pub bezier: [f32; 4],
}

impl Default for ChannelAnimConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: "smooth".to_string(),
            duration_ms: 200.0,
            bezier: [0.23, 1.0, 0.32, 1.0],
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnimationConfig {
    pub enabled: bool,
    pub fps_cap: u32,
    pub global_speed: f64,
    pub duration_ms: f64,
    pub wallpaper_duration_ms: f64,
    pub theme_transition_ms: f64,
    pub wallpaper_direction: String,
    pub workspace: ChannelAnimConfig,
    pub tiling: ChannelAnimConfig,
    pub wallpaper: ChannelAnimConfig,
    pub popup: ChannelAnimConfig,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            fps_cap: 60,
            global_speed: 1.0,
            duration_ms: 200.0,
            wallpaper_duration_ms: 420.0,
            theme_transition_ms: 260.0,
            wallpaper_direction: "left_to_right".to_string(),
            workspace: ChannelAnimConfig {
                enabled: true,
                style: "slide".to_string(),
                duration_ms: 190.0,
                bezier: [0.23, 1.0, 0.32, 1.0],
            },
            tiling: ChannelAnimConfig {
                enabled: true,
                style: "smooth".to_string(),
                duration_ms: 190.0,
                bezier: [0.23, 1.0, 0.32, 1.0],
            },
            wallpaper: ChannelAnimConfig {
                enabled: true,
                style: "cycle".to_string(),
                duration_ms: 420.0,
                bezier: [0.22, 1.0, 0.36, 1.0],
            },
            popup: ChannelAnimConfig {
                enabled: true,
                style: "fade_slide".to_string(),
                duration_ms: 200.0,
                bezier: [0.23, 1.0, 0.32, 1.0],
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClockConfig {
    pub format: String,
    pub show_seconds: bool,
    pub show_date: bool,
    pub date_format: String,
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self {
            format: "12h".to_string(),
            show_seconds: false,
            show_date: true,
            date_format: "%a %b %d".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeatherConfig {
    pub enabled: bool,
    pub location: String,
    pub units: String,
    pub refresh_minutes: u32,
    pub show_icon: bool,
    pub show_condition: bool,
    pub timeout_ms: u32,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            location: String::new(),
            units: "C".to_string(),
            refresh_minutes: 30,
            show_icon: true,
            show_condition: true,
            timeout_ms: 4000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StatsConfig {
    pub poll_ms: u32,
    pub show_cpu: bool,
    pub show_ram: bool,
    pub show_audio: bool,
    pub show_battery: bool,
    pub show_battery_time: bool,
    pub show_wifi: bool,
    pub show_bluetooth: bool,
}

impl Default for StatsConfig {
    fn default() -> Self {
        Self {
            poll_ms: 3000,
            show_cpu: true,
            show_ram: true,
            show_audio: true,
            show_battery: true,
            show_battery_time: true,
            show_wifi: true,
            show_bluetooth: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrayConfig {
    pub enabled: bool,
    pub custom_menu: bool,
    pub max_visible: usize,
    pub hidden_items: Vec<String>,
    pub refresh_on_open: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            custom_menu: true,
            max_visible: 10,
            hidden_items: Vec::new(),
            refresh_on_open: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ControlCenterConfig {
    pub width: i32,
    pub radius: f32,
    pub opacity: f32,
    pub show_perf_mode: bool,
    pub show_eye_care: bool,
    pub show_caffeine: bool,
    pub status_auto_clear_ms: u32,
}

impl Default for ControlCenterConfig {
    fn default() -> Self {
        Self {
            width: 390,
            radius: 16.0,
            opacity: 0.94,
            show_perf_mode: true,
            show_eye_care: true,
            show_caffeine: true,
            status_auto_clear_ms: 4000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ThemeConfig {
    pub follow_wallpaper: bool,
    pub accent: String,
    pub background: String,
    pub surface: String,
    pub text: String,
    pub muted: String,
    pub danger: String,
    pub font_family: String,
    pub font_size: f32,
    pub popup_opacity: f32,
    pub blur: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            follow_wallpaper: true,
            accent: String::new(),
            background: "#131420".to_string(),
            surface: "#1E2030".to_string(),
            text: "#E6D5D0".to_string(),
            muted: "#8C92AA".to_string(),
            danger: "#F38BA8".to_string(),
            font_family: "JetBrainsMono NFM".to_string(),
            font_size: 11.0,
            popup_opacity: 0.94,
            blur: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DockConfig {
    pub enabled: bool,
    pub width: i32,
    pub auto_hide: bool,
    pub icon_size: i32,
    pub spacing: i32,
    pub opacity: f32,
    pub radius: f32,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 34,
            auto_hide: false,
            icon_size: 18,
            spacing: 28,
            opacity: 0.94,
            radius: 16.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HotkeysConfig {
    pub suppress_windows_shortcuts: Vec<String>,
    pub auto_rehook_ms: u32,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            suppress_windows_shortcuts: vec!["win+x".to_string()],
            auto_rehook_ms: 15000,
        }
    }
}

/// Computes clock timer cadence: 1000ms when `show_seconds` is true, or
/// milliseconds until the next minute boundary when false (major idle wakeup savings).
#[inline]
pub fn clock_timer_delay_ms(show_seconds: bool, cur_second: u16) -> u32 {
    if show_seconds {
        1000
    } else {
        let secs_left = (60u32).saturating_sub((cur_second as u32) % 60).max(1);
        secs_left * 1000 + 20
    }
}

#[derive(Clone, Debug)]
pub struct BorderConfig {
    pub width: f32,
    pub radius: f32,
    pub offset: i32,
    pub corner_radius: i32,
}

impl Default for BorderConfig {
    fn default() -> Self {
        Self {
            width: 2.0,
            radius: 11.0,
            offset: 4,
            corner_radius: 9,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TerminalConfig {
    pub program: String,
    pub fastfetch: bool,
    pub ipc_reuse: bool,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            program: "alacritty.exe".to_string(),
            fastfetch: true,
            ipc_reuse: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HardwareKeysConfig {
    pub fn_lock_detected: bool,
    pub replace_native_osd: bool,
    pub device_model: String,
    pub bindings: Vec<(String, String)>, // (action_name, raw_key_spec)
}

impl Default for HardwareKeysConfig {
    fn default() -> Self {
        Self {
            fn_lock_detected: false,
            replace_native_osd: true,
            device_model: String::new(),
            bindings: vec![
                ("volume_up".into(), "vk:0xAF".into()),
                ("volume_down".into(), "vk:0xAE".into()),
                ("volume_mute".into(), "vk:0xAD".into()),
                ("media_next".into(), "vk:0xB0".into()),
                ("media_prev".into(), "vk:0xB1".into()),
                ("media_play_pause".into(), "vk:0xB3".into()),
                ("brightness_up".into(), "auto".into()),
                ("brightness_down".into(), "auto".into()),
            ],
        }
    }
}

#[derive(Clone, Debug)]
pub struct SelfHealConfig {
    pub enabled: bool,
    pub auto_tier1: bool,
    pub poll_interval_secs: u32,
    pub event_log_watch: bool,
    pub recover_keyboard: bool,
    pub recover_touchpad: bool,
    pub recover_text_input: bool,
    pub recover_audio_bt: bool,
    pub recover_wifi: bool,
    pub max_attempts_per_hour: u32,
    pub cooldown_secs: u32,
    pub notify_on_detect: bool,
}

impl Default for SelfHealConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_tier1: true,
            poll_interval_secs: 45,
            event_log_watch: true,
            recover_keyboard: true,
            recover_touchpad: true,
            recover_text_input: true,
            recover_audio_bt: true,
            recover_wifi: false,
            max_attempts_per_hour: 2,
            cooldown_secs: 300,
            notify_on_detect: true,
        }
    }
}

#[derive(Clone)]
pub struct CaelestiaConfig {
    pub general: GeneralConfig,
    pub animations: AnimationConfig,
    pub bar: BarConfig,
    pub clock: ClockConfig,
    pub weather: WeatherConfig,
    pub stats: StatsConfig,
    pub dock: DockConfig,
    pub tray: TrayConfig,
    pub control_center: ControlCenterConfig,
    pub theme: ThemeConfig,
    pub hotkeys: HotkeysConfig,
    pub self_heal: SelfHealConfig,
    pub border: BorderConfig,
    pub terminal: TerminalConfig,
    pub hardware_keys: HardwareKeysConfig,
    pub keybinds: Vec<KeyBindingEntry>,
    pub raw_keybinds: Vec<(String, String)>,
    pub window_rules: Vec<WindowRule>,
}

impl Default for CaelestiaConfig {
    fn default() -> Self {
        let mut raw_keybinds = default_keybinds();
        let hw = HardwareKeysConfig::default();
        let mut combined = raw_keybinds.clone();
        if hw.replace_native_osd {
            for (act_name, spec) in &hw.bindings {
                if spec != "auto" && !spec.is_empty() && spec != "none" {
                    combined.push((spec.clone(), act_name.clone()));
                }
            }
        }
        let keybinds = compile_keybinds(&combined);
        Self {
            general: GeneralConfig::default(),
            animations: AnimationConfig::default(),
            bar: BarConfig::default(),
            clock: ClockConfig::default(),
            weather: WeatherConfig::default(),
            stats: StatsConfig::default(),
            dock: DockConfig::default(),
            tray: TrayConfig::default(),
            control_center: ControlCenterConfig::default(),
            theme: ThemeConfig::default(),
            hotkeys: HotkeysConfig::default(),
            self_heal: SelfHealConfig::default(),
            border: BorderConfig::default(),
            terminal: TerminalConfig::default(),
            hardware_keys: hw,
            keybinds,
            raw_keybinds: {
                raw_keybinds.shrink_to_fit();
                raw_keybinds
            },
            window_rules: default_window_rules(),
        }
    }
}

pub fn default_window_rules() -> Vec<WindowRule> {
    vec![
        WindowRule {
            match_exe: "dxdiag.exe".into(),
            action: RuleAction::Float,
            strip_titlebar: StripMode::Never,
            ..Default::default()
        },
        WindowRule {
            match_class: "#32770".into(),
            action: RuleAction::Float,
            strip_titlebar: StripMode::Never,
            ..Default::default()
        },
        WindowRule {
            match_exe: "Cloudflare WARP.exe".into(),
            action: RuleAction::Float,
            strip_titlebar: StripMode::Never,
            close_to_tray: true,
            ..Default::default()
        },
        WindowRule {
            match_exe: "Metrolist.exe".into(),
            action: RuleAction::Auto,
            strip_titlebar: StripMode::Never,
            close_to_tray: true,
            ..Default::default()
        },
        WindowRule {
            match_exe: "ApplicationFrameHost.exe".into(),
            action: RuleAction::Tile,
            strip_titlebar: StripMode::Never,
            ..Default::default()
        },
    ]
}

pub fn default_keybinds() -> Vec<(String, String)> {
    let mut v = Vec::new();
    for i in 1..=5 {
        v.push((format!("win+{}", i), format!("focus_ws {}", i)));
        v.push((format!("win+shift+{}", i), format!("move_ws {}", i)));
    }
    v.extend([
        ("win+h".into(), "focus_left".into()),
        ("win+left".into(), "focus_left".into()),
        ("win+j".into(), "focus_down".into()),
        ("win+down".into(), "focus_down".into()),
        ("win+k".into(), "focus_up".into()),
        ("win+up".into(), "focus_up".into()),
        ("win+right".into(), "focus_right".into()),
        ("win+shift+h".into(), "move_left".into()),
        ("win+shift+left".into(), "move_left".into()),
        ("win+shift+j".into(), "move_down".into()),
        ("win+shift+down".into(), "move_down".into()),
        ("win+shift+k".into(), "move_up".into()),
        ("win+shift+up".into(), "move_up".into()),
        ("win+shift+l".into(), "move_right".into()),
        ("win+shift+right".into(), "move_right".into()),
        ("win+enter".into(), "launch_terminal".into()),
        ("win+shift+enter".into(), "launch_terminal_admin".into()),
        ("ctrl+enter".into(), "launch_terminal".into()),
        ("ctrl+shift+enter".into(), "launch_terminal_admin".into()),
        ("alt+space".into(), "open_launcher".into()),
        ("win+space".into(), "open_launcher".into()),
        ("win+s".into(), "open_launcher".into()),
        ("win+shift+s".into(), "screen_snip".into()),
        ("ctrl+esc".into(), "toggle_home".into()),
        ("win+e".into(), "open_files".into()),
        ("win+w".into(), "toggle_wallpapers".into()),
        ("win+c".into(), "toggle_control_center".into()),
        ("win+d".into(), "toggle_drawer".into()),
        ("win+b".into(), "toggle_tray".into()),
        ("win+q".into(), "close_window".into()),
        ("win+f".into(), "toggle_monocle".into()),
        ("win+t".into(), "toggle_float".into()),
        ("win+m".into(), "minimize_window".into()),
        ("win+shift+m".into(), "toggle_monocle".into()),
        ("win+p".into(), "promote".into()),
        ("win+r".into(), "flip_split".into()),
        ("win+shift+r".into(), "retile".into()),
        ("win+ctrl+h".into(), "split_horizontal".into()),
        ("win+ctrl+v".into(), "split_vertical".into()),
        ("win+[".into(), "split_horizontal".into()),
        ("win+]".into(), "split_vertical".into()),
        ("win+alt+h".into(), "split_horizontal".into()),
        ("win+alt+v".into(), "split_vertical".into()),
        ("win+alt+r".into(), "run_dialog".into()),
        ("win+=".into(), "resize_h_inc".into()),
        ("win+-".into(), "resize_h_dec".into()),
        ("win+shift+=".into(), "resize_v_inc".into()),
        ("win+shift+-".into(), "resize_v_dec".into()),
        ("win+tab".into(), "block_native".into()),
        ("alt+tab".into(), "alt_tab_next".into()),
        ("alt+shift+tab".into(), "alt_tab_prev".into()),
        ("win+ctrl+shift+r".into(), "reload_config".into()),
    ]);
    v
}

static LIVE_CFG: OnceLock<RwLock<CaelestiaConfig>> = OnceLock::new();

fn live_cfg_lock() -> &'static RwLock<CaelestiaConfig> {
    LIVE_CFG.get_or_init(|| RwLock::new(load_or_init_full_config()))
}

pub fn get_config_snapshot() -> CaelestiaConfig {
    match live_cfg_lock().read() {
        Ok(g) => g.clone(),
        Err(e) => e.into_inner().clone(),
    }
}

pub fn reload_live_config() -> CaelestiaConfig {
    let loaded = load_or_init_full_config();
    if let Ok(mut g) = live_cfg_lock().write() {
        *g = loaded.clone();
    }
    loaded
}

pub fn save_live_config(cfg: &CaelestiaConfig) {
    let path = config_dir().join(CONFIG_FILE_NAME);
    let _ = fs::create_dir_all(config_dir());
    let _ = fs::write(path, serialize_yaml(cfg));
    if let Ok(mut g) = live_cfg_lock().write() {
        *g = cfg.clone();
    }
}

pub fn parse_key_combo(spec: &str) -> Option<KeyCombo> {
    let clean = spec.trim();
    if clean.is_empty() || clean.eq_ignore_ascii_case("auto") || clean.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut kc = KeyCombo {
        win: false,
        ctrl: false,
        alt: false,
        shift: false,
        vk: 0,
        scan: 0,
        hid: 0,
    };
    let parts: Vec<&str> = clean.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    for (idx, p) in parts.iter().enumerate() {
        let low = p.to_ascii_lowercase();
        let is_last = idx + 1 == parts.len();
        if !is_last {
            match low.as_str() {
                "win" | "super" | "meta" | "mod" => kc.win = true,
                "ctrl" | "control" => kc.ctrl = true,
                "alt" | "menu" => kc.alt = true,
                "shift" => kc.shift = true,
                _ => return None,
            }
            continue;
        }
        if let Some(hex) = low.strip_prefix("vk:") {
            let clean_h = hex.trim().trim_start_matches("0x");
            kc.vk = u32::from_str_radix(clean_h, 16).ok()?;
            return Some(kc);
        }
        if let Some(sc) = low.strip_prefix("scan:") {
            let clean_s = sc.trim().trim_start_matches("0x");
            kc.scan = u32::from_str_radix(clean_s, 16).ok()?;
            return Some(kc);
        }
        if let Some(hd) = low.strip_prefix("hid:") {
            let clean_h = hd.trim().trim_start_matches("0x");
            kc.hid = u16::from_str_radix(clean_h, 16).ok()?;
            return Some(kc);
        }
        if low.len() == 1 {
            let b = low.as_bytes()[0];
            let vk = match b {
                b'a'..=b'z' => (b - b'a' + b'A') as u32,
                b'0'..=b'9' => b as u32,
                b'[' => 0xDB,
                b']' => 0xDD,
                b'\\' => 0xDC,
                b'=' => 0xBB,
                b'-' => 0xBD,
                b';' => 0xBA,
                b',' => 0xBC,
                b'.' => 0xBE,
                b'/' => 0xBF,
                _ => return None,
            };
            kc.vk = vk;
            return Some(kc);
        }
        kc.vk = match low.as_str() {
            "enter" | "return" => 0x0D,
            "esc" | "escape" => 0x1B,
            "space" => 0x20,
            "tab" => 0x09,
            "backspace" => 0x08,
            "left" => 0x25,
            "up" => 0x26,
            "right" => 0x27,
            "down" => 0x28,
            "plus" | "equals" => 0xBB,
            "minus" => 0xBD,
            "lbracket" => 0xDB,
            "rbracket" => 0xDD,
            "backslash" => 0xDC,
            "vol_up" | "volume_up" => 0xAF,
            "vol_down" | "volume_down" => 0xAE,
            "vol_mute" | "volume_mute" => 0xAD,
            "media_next" => 0xB0,
            "media_prev" => 0xB1,
            "media_play_pause" => 0xB3,
            "f1" => 0x70, "f2" => 0x71, "f3" => 0x72, "f4" => 0x73,
            "f5" => 0x74, "f6" => 0x75, "f7" => 0x76, "f8" => 0x77,
            "f9" => 0x78, "f10" => 0x79, "f11" => 0x7A, "f12" => 0x7B,
            _ => return None,
        };
    }
    if kc.vk == 0 && kc.scan == 0 && kc.hid == 0 { None } else { Some(kc) }
}

pub fn parse_key_action(cmd: &str) -> Option<KeyAction> {
    let mut parts = cmd.trim().split_whitespace();
    let head = parts.next()?.to_ascii_lowercase();
    let arg = parts.next().unwrap_or("");
    Some(match head.as_str() {
        "focus_ws" | "workspace" => {
            let n: usize = arg.parse().ok()?;
            if n == 0 { return None; }
            KeyAction::FocusWs(n - 1)
        }
        "move_ws" | "move_to_workspace" => {
            let n: usize = arg.parse().ok()?;
            if n == 0 { return None; }
            KeyAction::MoveToWs(n - 1)
        }
        "focus_left" => KeyAction::FocusLeft,
        "focus_down" => KeyAction::FocusDown,
        "focus_up" => KeyAction::FocusUp,
        "focus_right" => KeyAction::FocusRight,
        "move_left" => KeyAction::MoveLeft,
        "move_down" => KeyAction::MoveDown,
        "move_up" => KeyAction::MoveUp,
        "move_right" => KeyAction::MoveRight,
        "cycle_prev" => KeyAction::CyclePrev,
        "cycle_next" => KeyAction::CycleNext,
        "promote" => KeyAction::Promote,
        "flip_split" | "toggle_split" => KeyAction::FlipSplit,
        "split_horizontal" | "split_h" => KeyAction::SplitHorizontal,
        "split_vertical" | "split_v" => KeyAction::SplitVertical,
        "resize_h_inc" => KeyAction::ResizeHInc,
        "resize_h_dec" => KeyAction::ResizeHDec,
        "resize_v_inc" => KeyAction::ResizeVInc,
        "resize_v_dec" => KeyAction::ResizeVDec,
        "toggle_float" | "float" => KeyAction::ToggleFloat,
        "toggle_monocle" | "monocle" | "fullscreen" => KeyAction::ToggleMonocle,
        "retile" => KeyAction::Retile,
        "close_window" | "close" => KeyAction::CloseWindow,
        "minimize_window" | "minimize" => KeyAction::MinimizeWindow,
        "launch_terminal" | "terminal" => KeyAction::LaunchTerminal,
        "launch_terminal_admin" | "terminal_admin" => KeyAction::LaunchTerminalAdmin,
        "open_launcher" | "launcher" | "search" => KeyAction::OpenLauncher,
        "toggle_home" | "home" => KeyAction::ToggleHome,
        "toggle_wallpapers" | "wallpapers" => KeyAction::ToggleWallpapers,
        "toggle_control_center" | "control_center" => KeyAction::ToggleControlCenter,
        "toggle_drawer" | "drawer" => KeyAction::ToggleDrawer,
        "toggle_tray" | "tray" => KeyAction::ToggleTray,
        "open_files" | "files" => KeyAction::OpenFiles,
        "screen_snip" | "snip" => KeyAction::ScreenSnip,
        "run_dialog" => KeyAction::RunDialog,
        "alt_tab_next" => KeyAction::AltTabNext,
        "alt_tab_prev" => KeyAction::AltTabPrev,
        "volume_up" => KeyAction::VolumeUp,
        "volume_down" => KeyAction::VolumeDown,
        "volume_mute" => KeyAction::VolumeMute,
        "brightness_up" => KeyAction::BrightnessUp,
        "brightness_down" => KeyAction::BrightnessDown,
        "media_play_pause" => KeyAction::MediaPlayPause,
        "media_next" => KeyAction::MediaNext,
        "media_prev" => KeyAction::MediaPrev,
        "reload_config" => KeyAction::ReloadConfig,
        "block_native" | "noop" => KeyAction::BlockNative,
        _ => return None,
    })
}

fn compile_keybinds(raw: &[(String, String)]) -> Vec<KeyBindingEntry> {
    let mut out = Vec::new();
    for (k, c) in raw {
        if let (Some(combo), Some(action)) = (parse_key_combo(k), parse_key_action(c)) {
            out.push(KeyBindingEntry {
                raw_key: k.clone(),
                raw_cmd: c.clone(),
                combo,
                action,
            });
        }
    }
    out
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_sq = false;
    let mut in_dq = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_dq => in_sq = !in_sq,
            '"' if !in_sq => in_dq = !in_dq,
            '#' if !in_sq && !in_dq => {
                if idx == 0 || line[..idx].ends_with(|c: char| c.is_whitespace()) {
                    return &line[..idx];
                }
            }
            _ => {}
        }
    }
    line
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        if t.len() >= 2 {
            return t[1..t.len() - 1].to_string();
        }
    }
    t.to_string()
}

fn parse_bool(s: &str, def: bool) -> bool {
    match unquote(s).to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => true,
        "false" | "no" | "0" | "off" => false,
        _ => def,
    }
}

fn parse_i32(s: &str, def: i32) -> i32 {
    unquote(s).parse::<i32>().unwrap_or(def)
}

fn parse_f64(s: &str, def: f64) -> f64 {
    unquote(s).parse::<f64>().unwrap_or(def)
}

fn split_kv(s: &str) -> Option<(&str, &str)> {
    let col = s.find(':')?;
    let k = s[..col].trim();
    let v = s[col + 1..].trim();
    Some((k, v))
}

fn parse_inline_map_rule(item: &str, cur: &mut WindowRule) {
    let inner = item.trim().trim_start_matches('{').trim_end_matches('}');
    for part in inner.split(',') {
        if let Some((k, v)) = split_kv(part) {
            apply_rule_field(cur, k, v);
        }
    }
}

fn apply_rule_field(rule: &mut WindowRule, k: &str, v: &str) {
    let val = unquote(v);
    match k.trim() {
        "match_exe" | "exe" => rule.match_exe = val,
        "match_class" | "class" => rule.match_class = val,
        "match_title" | "title" => rule.match_title = val,
        "action" => rule.action = RuleAction::from_str(&val),
        "strip_titlebar" => rule.strip_titlebar = StripMode::from_str(&val),
        "close_to_tray" => rule.close_to_tray = parse_bool(&val, false),
        _ => {}
    }
}

fn parse_bezier(s: &str, def: [f32; 4]) -> [f32; 4] {
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    let vals: Vec<f32> = inner
        .split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect();
    if vals.len() == 4 {
        [
            vals[0].clamp(0.0, 1.0),
            vals[1].clamp(-0.5, 1.5),
            vals[2].clamp(0.0, 1.0),
            vals[3].clamp(-0.5, 1.5),
        ]
    } else {
        def
    }
}

fn parse_string_list(s: &str) -> Vec<String> {
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(|p| unquote(p))
        .filter(|p| !p.is_empty())
        .collect()
}

pub fn parse_yaml_config(raw: &str) -> CaelestiaConfig {
    let mut cfg = CaelestiaConfig::default();
    let mut section = String::new();
    let mut sub_section = String::new();
    let mut custom_binds: Vec<(String, String)> = Vec::new();
    let mut custom_rules: Vec<WindowRule> = Vec::new();
    let mut custom_hw: HashMap<String, String> = HashMap::new();
    let mut saw_binds = false;
    let mut saw_rules = false;
    let mut cur_rule: Option<WindowRule> = None;

    for raw_line in raw.lines() {
        let no_cmt = strip_yaml_comment(raw_line);
        let trimmed = no_cmt.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = no_cmt.len() - no_cmt.trim_start().len();

        if indent == 0 && trimmed.ends_with(':') {
            if let Some(r) = cur_rule.take() {
                custom_rules.push(r);
            }
            section = trimmed.trim_end_matches(':').trim().to_ascii_lowercase();
            sub_section.clear();
            continue;
        }
        if section == "animations" && trimmed.ends_with(':') {
            if indent <= 2 {
                sub_section = trimmed.trim_end_matches(':').trim().to_ascii_lowercase();
            }
            continue;
        }
        if section == "animations" && indent <= 2 && !trimmed.ends_with(':') {
            sub_section.clear();
        }

        if section == "window_rules" {
            if let Some(rest) = trimmed.strip_prefix('-') {
                if let Some(r) = cur_rule.take() {
                    custom_rules.push(r);
                }
                saw_rules = true;
                let mut r = WindowRule::default();
                let after = rest.trim();
                if after.starts_with('{') {
                    parse_inline_map_rule(after, &mut r);
                    custom_rules.push(r);
                } else if !after.is_empty() {
                    if let Some((k, v)) = split_kv(after) {
                        apply_rule_field(&mut r, k, v);
                    }
                    cur_rule = Some(r);
                } else {
                    cur_rule = Some(r);
                }
                continue;
            } else if let Some(ref mut r) = cur_rule {
                if let Some((k, v)) = split_kv(trimmed) {
                    apply_rule_field(r, k, v);
                }
                continue;
            }
        }

        if section == "keybinds" {
            if let Some(rest) = trimmed.strip_prefix('-') {
                saw_binds = true;
                let after = rest.trim();
                if let Some((k, v)) = split_kv(after) {
                    let kk = unquote(k);
                    let vv = unquote(v);
                    if !kk.is_empty() && !vv.is_empty() {
                        custom_binds.push((kk, vv));
                    }
                }
                continue;
            }
            if let Some((k, v)) = split_kv(trimmed) {
                saw_binds = true;
                let kk = unquote(k);
                let vv = unquote(v);
                if !kk.is_empty() && !vv.is_empty() {
                    custom_binds.push((kk, vv));
                }
                continue;
            }
        }

        let Some((k, v)) = split_kv(trimmed) else { continue; };
        let key = unquote(k).to_ascii_lowercase();
        let val = unquote(v);

        match section.as_str() {
            "general" => match key.as_str() {
                "workspaces" => cfg.general.workspaces = (parse_i32(&val, 5).clamp(1, 5)) as usize,
                "gap_outer" => cfg.general.gap_outer = parse_i32(&val, 8).clamp(0, 32),
                "gap_inner" => cfg.general.gap_inner = parse_i32(&val, 8).clamp(0, 32),
                "focus_follows_mouse" => cfg.general.focus_follows_mouse = parse_bool(&val, true),
                "ffm_delay_ms" => cfg.general.ffm_delay_ms = (parse_i32(&val, 35).clamp(10, 250)) as u32,
                "lock_tiled_drag" => cfg.general.lock_tiled_drag = parse_bool(&val, true),
                "suppress_native_snap" => cfg.general.suppress_native_snap = parse_bool(&val, true),
                "tile_system_apps" => cfg.general.tile_system_apps = parse_bool(&val, true),
                "block_win_z" => cfg.general.block_win_z = parse_bool(&val, true),
                "block_win_a" => cfg.general.block_win_a = parse_bool(&val, true),
                "pass_win_v_clipboard" => cfg.general.pass_win_v_clipboard = parse_bool(&val, true),
                "dock_enabled" => cfg.general.dock_enabled = parse_bool(&val, true),
                "min_pane" => cfg.general.min_pane = parse_i32(&val, 300).clamp(100, 1000),
                _ => {}
            },
            "animations" => {
                if !sub_section.is_empty() {
                    let ch = match sub_section.as_str() {
                        "workspace" => Some(&mut cfg.animations.workspace),
                        "tiling" => Some(&mut cfg.animations.tiling),
                        "wallpaper" => Some(&mut cfg.animations.wallpaper),
                        "popup" => Some(&mut cfg.animations.popup),
                        _ => None,
                    };
                    if let Some(target) = ch {
                        match key.as_str() {
                            "enabled" => target.enabled = parse_bool(&val, true),
                            "style" => target.style = val,
                            "duration_ms" => target.duration_ms = parse_f64(&val, target.duration_ms).clamp(50.0, 1500.0),
                            "bezier" => target.bezier = parse_bezier(&val, target.bezier),
                            _ => {}
                        }
                    }
                    continue;
                }
                match key.as_str() {
                "enabled" => {
                    cfg.animations.enabled = parse_bool(&val, true);
                    cfg.bar.enable_animations = cfg.animations.enabled;
                }
                "fps_cap" => cfg.animations.fps_cap = (parse_i32(&val, 60).clamp(30, 144)) as u32,
                "global_speed" => cfg.animations.global_speed = parse_f64(&val, 1.0).clamp(0.25, 3.0),
                "duration_ms" => {
                    let d = parse_f64(&val, 200.0).clamp(50.0, 600.0);
                    cfg.animations.duration_ms = d;
                    cfg.animations.tiling.duration_ms = d;
                }
                "wallpaper_duration_ms" => {
                    let d = parse_f64(&val, 420.0).clamp(120.0, 1200.0);
                    cfg.animations.wallpaper_duration_ms = d;
                    cfg.animations.wallpaper.duration_ms = d;
                }
                "wallpaper_style" => cfg.animations.wallpaper.style = val,
                "wallpaper_direction" => cfg.animations.wallpaper_direction = val,
                "theme_transition_ms" => cfg.animations.theme_transition_ms = parse_f64(&val, 260.0).clamp(60.0, 1000.0),
                "workspace_duration_ms" => cfg.animations.workspace.duration_ms = parse_f64(&val, 190.0).clamp(60.0, 600.0),
                "workspace_bezier" => cfg.animations.workspace.bezier = parse_bezier(&val, cfg.animations.workspace.bezier),
                "tiling_bezier" => cfg.animations.tiling.bezier = parse_bezier(&val, cfg.animations.tiling.bezier),
                "wallpaper_bezier" => cfg.animations.wallpaper.bezier = parse_bezier(&val, cfg.animations.wallpaper.bezier),
                "popup_bezier" => cfg.animations.popup.bezier = parse_bezier(&val, cfg.animations.popup.bezier),
                _ => {}
                }
            },
            "clock" | "bar.clock" => match key.as_str() {
                "format" => {
                    if val == "24h" { cfg.bar.clock_12h = false; }
                    else if val == "12h" { cfg.bar.clock_12h = true; }
                    cfg.clock.format = val;
                }
                "show_seconds" => cfg.clock.show_seconds = parse_bool(&val, false),
                "show_date" => cfg.clock.show_date = parse_bool(&val, true),
                "date_format" => cfg.clock.date_format = val,
                _ => {}
            },
            "weather" | "bar.weather" => match key.as_str() {
                "enabled" => cfg.weather.enabled = parse_bool(&val, false),
                "location" => cfg.weather.location = val,
                "units" => cfg.weather.units = val,
                "refresh_minutes" => cfg.weather.refresh_minutes = (parse_i32(&val, 30).clamp(10, 240)) as u32,
                "show_icon" => cfg.weather.show_icon = parse_bool(&val, true),
                "show_condition" => cfg.weather.show_condition = parse_bool(&val, true),
                "timeout_ms" => cfg.weather.timeout_ms = (parse_i32(&val, 4000).clamp(1500, 15000)) as u32,
                _ => {}
            },
            "stats" | "bar.stats" => match key.as_str() {
                "poll_ms" => cfg.stats.poll_ms = (parse_i32(&val, 3000).clamp(1000, 10000)) as u32,
                "show_cpu" => cfg.stats.show_cpu = parse_bool(&val, true),
                "show_ram" => cfg.stats.show_ram = parse_bool(&val, true),
                "show_audio" => cfg.stats.show_audio = parse_bool(&val, true),
                "show_battery" => cfg.stats.show_battery = parse_bool(&val, true),
                "show_battery_time" => cfg.stats.show_battery_time = parse_bool(&val, true),
                "show_wifi" => cfg.stats.show_wifi = parse_bool(&val, true),
                "show_bluetooth" => cfg.stats.show_bluetooth = parse_bool(&val, true),
                _ => {}
            },
            "dock" => match key.as_str() {
                "enabled" => {
                    let en = parse_bool(&val, true);
                    cfg.dock.enabled = en;
                    cfg.general.dock_enabled = en;
                }
                "edge" => {
                    cfg.bar.dock_edge = BarPos::from_str(&val);
                    crate::win32::enforce_dock_edge(&mut cfg.bar);
                }
                "width" => cfg.dock.width = parse_i32(&val, 34).clamp(28, 56),
                "auto_hide" => cfg.dock.auto_hide = parse_bool(&val, false),
                "icon_size" => cfg.dock.icon_size = parse_i32(&val, 18).clamp(14, 28),
                "spacing" => cfg.dock.spacing = parse_i32(&val, 28).clamp(20, 40),
                "opacity" => cfg.dock.opacity = (parse_f64(&val, 0.94) as f32).clamp(0.4, 1.0),
                "radius" => cfg.dock.radius = (parse_f64(&val, 16.0) as f32).clamp(0.0, 24.0),
                _ => {}
            },
            "tray" => match key.as_str() {
                "enabled" => {
                    let en = parse_bool(&val, true);
                    cfg.tray.enabled = en;
                    cfg.bar.show_tray = en;
                }
                "custom_menu" => cfg.tray.custom_menu = parse_bool(&val, true),
                "max_visible" => cfg.tray.max_visible = (parse_i32(&val, 10).clamp(1, 32)) as usize,
                "hidden_items" => cfg.tray.hidden_items = parse_string_list(&val),
                "refresh_on_open" => cfg.tray.refresh_on_open = parse_bool(&val, true),
                _ => {}
            },
            "control_center" => match key.as_str() {
                "width" => cfg.control_center.width = parse_i32(&val, 390).clamp(320, 520),
                "radius" => cfg.control_center.radius = (parse_f64(&val, 16.0) as f32).clamp(0.0, 24.0),
                "opacity" => cfg.control_center.opacity = (parse_f64(&val, 0.94) as f32).clamp(0.5, 1.0),
                "show_perf_mode" => cfg.control_center.show_perf_mode = parse_bool(&val, true),
                "show_eye_care" => cfg.control_center.show_eye_care = parse_bool(&val, true),
                "show_caffeine" => cfg.control_center.show_caffeine = parse_bool(&val, true),
                "status_auto_clear_ms" => cfg.control_center.status_auto_clear_ms = (parse_i32(&val, 4000).clamp(1000, 15000)) as u32,
                _ => {}
            },
            "theme" => match key.as_str() {
                "follow_wallpaper" => cfg.theme.follow_wallpaper = parse_bool(&val, true),
                "accent" => cfg.theme.accent = val,
                "background" => cfg.theme.background = val,
                "surface" => cfg.theme.surface = val,
                "text" => cfg.theme.text = val,
                "muted" => cfg.theme.muted = val,
                "danger" => cfg.theme.danger = val,
                "font_family" => if !val.is_empty() { cfg.theme.font_family = val; },
                "font_size" => cfg.theme.font_size = (parse_f64(&val, 11.0) as f32).clamp(8.0, 18.0),
                "popup_opacity" => cfg.theme.popup_opacity = (parse_f64(&val, 0.94) as f32).clamp(0.5, 1.0),
                "blur" => cfg.theme.blur = parse_bool(&val, false),
                _ => {}
            },
            "hotkeys" => match key.as_str() {
                "suppress_windows_shortcuts" => cfg.hotkeys.suppress_windows_shortcuts = parse_string_list(&val),
                "auto_rehook_ms" => cfg.hotkeys.auto_rehook_ms = (parse_i32(&val, 15000).clamp(0, 120000)) as u32,
                _ => {}
            },
            "self_heal" => match key.as_str() {
                "enabled" => cfg.self_heal.enabled = parse_bool(&val, true),
                "auto_tier1" => cfg.self_heal.auto_tier1 = parse_bool(&val, true),
                "poll_interval_secs" => cfg.self_heal.poll_interval_secs = parse_i32(&val, 45).clamp(15, 600) as u32,
                "event_log_watch" => cfg.self_heal.event_log_watch = parse_bool(&val, true),
                "recover_keyboard" => cfg.self_heal.recover_keyboard = parse_bool(&val, true),
                "recover_touchpad" => cfg.self_heal.recover_touchpad = parse_bool(&val, true),
                "recover_text_input" => cfg.self_heal.recover_text_input = parse_bool(&val, true),
                "recover_audio_bt" => cfg.self_heal.recover_audio_bt = parse_bool(&val, true),
                "recover_wifi" => cfg.self_heal.recover_wifi = parse_bool(&val, false),
                "max_attempts_per_hour" => cfg.self_heal.max_attempts_per_hour = parse_i32(&val, 2).clamp(1, 10) as u32,
                "cooldown_secs" => cfg.self_heal.cooldown_secs = parse_i32(&val, 300).clamp(30, 3600) as u32,
                "notify_on_detect" => cfg.self_heal.notify_on_detect = parse_bool(&val, true),
                _ => {}
            },
            "tiling" => match key.as_str() {
                "gaps_in" => cfg.general.gap_inner = parse_i32(&val, 8).clamp(0, 32),
                "gaps_out" => cfg.general.gap_outer = parse_i32(&val, 8).clamp(0, 32),
                "min_tile_width" | "min_tile_height" => {
                    cfg.general.min_pane = parse_i32(&val, 300).clamp(160, 1000);
                }
                "border_width" => cfg.border.width = (parse_f64(&val, 2.0) as f32).clamp(1.0, 6.0),
                "border_radius" => cfg.border.radius = (parse_f64(&val, 11.0) as f32).clamp(0.0, 20.0),
                "workspace_count" => cfg.general.workspaces = (parse_i32(&val, 5).clamp(1, 5)) as usize,
                _ => {}
            },
            "bar" => match key.as_str() {
                "position" => {
                    cfg.bar.position = BarPos::from_str(&val);
                    crate::win32::enforce_dock_edge(&mut cfg.bar);
                }
                "dock_edge" => {
                    cfg.bar.dock_edge = BarPos::from_str(&val);
                    crate::win32::enforce_dock_edge(&mut cfg.bar);
                }
                "thickness" => cfg.bar.thickness = parse_i32(&val, 34).clamp(28, 44),
                "outer_margin" => cfg.bar.outer_margin = parse_i32(&val, 5).clamp(0, 14),
                "pill_radius" => cfg.bar.pill_radius = parse_i32(&val, 14).clamp(6, 18),
                "enable_animations" => {
                    cfg.bar.enable_animations = parse_bool(&val, true);
                    cfg.animations.enabled = cfg.bar.enable_animations;
                }
                "clock_12h" => cfg.bar.clock_12h = parse_bool(&val, true),
                "show_tray" => cfg.bar.show_tray = parse_bool(&val, true),
                "show_media" => cfg.bar.show_media = parse_bool(&val, true),
                "show_network" => cfg.bar.show_network = parse_bool(&val, true),
                "show_bluetooth" => cfg.bar.show_bluetooth = parse_bool(&val, true),
                "show_volume" => cfg.bar.show_volume = parse_bool(&val, true),
                "show_seconds" => cfg.clock.show_seconds = parse_bool(&val, false),
                _ => {}
            },
            "border" => match key.as_str() {
                "width" => cfg.border.width = (parse_f64(&val, 2.0) as f32).clamp(1.0, 6.0),
                "radius" => cfg.border.radius = (parse_f64(&val, 11.0) as f32).clamp(0.0, 20.0),
                "offset" => cfg.border.offset = parse_i32(&val, 4).clamp(1, 10),
                "corner_radius" => cfg.border.corner_radius = parse_i32(&val, 9).clamp(0, 20),
                _ => {}
            },
            "terminal" => match key.as_str() {
                "program" => if !val.is_empty() { cfg.terminal.program = val; },
                "fastfetch" => cfg.terminal.fastfetch = parse_bool(&val, true),
                "ipc_reuse" => cfg.terminal.ipc_reuse = parse_bool(&val, true),
                _ => {}
            },
            "hardware_keys" => match key.as_str() {
                "fn_lock_detected" => cfg.hardware_keys.fn_lock_detected = parse_bool(&val, false),
                "replace_native_osd" => cfg.hardware_keys.replace_native_osd = parse_bool(&val, true),
                "device_model" => cfg.hardware_keys.device_model = val,
                _ => {
                    custom_hw.insert(key, val);
                }
            },
            _ => {}
        }
    }

    if let Some(r) = cur_rule.take() {
        custom_rules.push(r);
    }
    if saw_binds && !custom_binds.is_empty() {
        cfg.raw_keybinds = custom_binds;
    }
    if saw_rules && !custom_rules.is_empty() {
        cfg.window_rules = custom_rules;
    }
    for (act_k, spec) in &mut cfg.hardware_keys.bindings {
        if let Some(v) = custom_hw.get(act_k) {
            *spec = v.clone();
        }
    }
    for (k, v) in custom_hw {
        if !cfg.hardware_keys.bindings.iter().any(|(a, _)| a == &k) {
            cfg.hardware_keys.bindings.push((k, v));
        }
    }
    let mut combined_binds = cfg.raw_keybinds.clone();
    if cfg.hardware_keys.replace_native_osd {
        for (act_name, spec) in &cfg.hardware_keys.bindings {
            if spec != "auto" && !spec.is_empty() && spec != "none" {
                combined_binds.push((spec.clone(), act_name.clone()));
            }
        }
    }
    cfg.keybinds = compile_keybinds(&combined_binds);
    crate::win32::enforce_dock_edge(&mut cfg.bar);
    cfg
}

pub fn serialize_yaml(cfg: &CaelestiaConfig) -> String {
    let mut s = String::with_capacity(4096);
    s.push_str("# Caelestia-WM Unified Configuration (hot-reloads automatically on save)\n\n");

    s.push_str("general:\n");
    s.push_str(&format!("  workspaces: {}\n", cfg.general.workspaces));
    s.push_str(&format!("  gap_outer: {}\n", cfg.general.gap_outer));
    s.push_str(&format!("  gap_inner: {}\n", cfg.general.gap_inner));
    s.push_str(&format!("  focus_follows_mouse: {}\n", cfg.general.focus_follows_mouse));
    s.push_str(&format!("  ffm_delay_ms: {}\n", cfg.general.ffm_delay_ms));
    s.push_str(&format!("  lock_tiled_drag: {}\n", cfg.general.lock_tiled_drag));
    s.push_str(&format!("  suppress_native_snap: {}\n", cfg.general.suppress_native_snap));
    s.push_str(&format!("  tile_system_apps: {}\n", cfg.general.tile_system_apps));
    s.push_str(&format!("  block_win_z: {}\n", cfg.general.block_win_z));
    s.push_str(&format!("  block_win_a: {}\n", cfg.general.block_win_a));
    s.push_str(&format!("  pass_win_v_clipboard: {}\n", cfg.general.pass_win_v_clipboard));
    s.push_str(&format!("  dock_enabled: {}\n", cfg.general.dock_enabled));
    s.push_str(&format!("  min_pane: {}\n\n", cfg.general.min_pane));

    s.push_str("animations:\n");
    s.push_str(&format!("  enabled: {}\n", cfg.animations.enabled));
    s.push_str(&format!("  fps_cap: {}\n", cfg.animations.fps_cap));
    s.push_str(&format!("  global_speed: {}\n", cfg.animations.global_speed));
    s.push_str(&format!("  duration_ms: {}\n", cfg.animations.duration_ms.round() as i32));
    s.push_str(&format!("  wallpaper_duration_ms: {}\n", cfg.animations.wallpaper_duration_ms.round() as i32));
    s.push_str(&format!("  wallpaper_style: \"{}\"\n", cfg.animations.wallpaper.style));
    s.push_str(&format!("  wallpaper_direction: \"{}\"\n", cfg.animations.wallpaper_direction));
    s.push_str(&format!("  workspace_duration_ms: {}\n", cfg.animations.workspace.duration_ms.round() as i32));
    s.push_str(&format!("  workspace_bezier: [{}, {}, {}, {}]\n", cfg.animations.workspace.bezier[0], cfg.animations.workspace.bezier[1], cfg.animations.workspace.bezier[2], cfg.animations.workspace.bezier[3]));
    s.push_str(&format!("  tiling_bezier: [{}, {}, {}, {}]\n", cfg.animations.tiling.bezier[0], cfg.animations.tiling.bezier[1], cfg.animations.tiling.bezier[2], cfg.animations.tiling.bezier[3]));
    s.push_str(&format!("  theme_transition_ms: {}\n\n", cfg.animations.theme_transition_ms.round() as i32));

    s.push_str("clock:\n");
    s.push_str(&format!("  format: \"{}\"\n", cfg.clock.format));
    s.push_str(&format!("  show_seconds: {}\n", cfg.clock.show_seconds));
    s.push_str(&format!("  show_date: {}\n", cfg.clock.show_date));
    s.push_str(&format!("  date_format: \"{}\"\n\n", cfg.clock.date_format));

    s.push_str("weather:\n");
    s.push_str(&format!("  enabled: {}\n", cfg.weather.enabled));
    s.push_str(&format!("  location: \"{}\"\n", cfg.weather.location));
    s.push_str(&format!("  units: \"{}\"\n", cfg.weather.units));
    s.push_str(&format!("  refresh_minutes: {}\n", cfg.weather.refresh_minutes));
    s.push_str(&format!("  show_icon: {}\n", cfg.weather.show_icon));
    s.push_str(&format!("  show_condition: {}\n", cfg.weather.show_condition));
    s.push_str(&format!("  timeout_ms: {}\n\n", cfg.weather.timeout_ms));

    s.push_str("tray:\n");
    s.push_str(&format!("  enabled: {}\n", cfg.tray.enabled));
    s.push_str(&format!("  custom_menu: {}\n", cfg.tray.custom_menu));
    s.push_str(&format!("  max_visible: {}\n", cfg.tray.max_visible));
    let hid = cfg.tray.hidden_items.iter().map(|x| format!("\"{}\"", x)).collect::<Vec<_>>().join(", ");
    s.push_str(&format!("  hidden_items: [{}]\n", hid));
    s.push_str(&format!("  refresh_on_open: {}\n\n", cfg.tray.refresh_on_open));

    s.push_str("hotkeys:\n");
    let sup = cfg.hotkeys.suppress_windows_shortcuts.iter().map(|x| format!("\"{}\"", x)).collect::<Vec<_>>().join(", ");
    s.push_str(&format!("  suppress_windows_shortcuts: [{}]\n", sup));
    s.push_str(&format!("  auto_rehook_ms: {}\n\n", cfg.hotkeys.auto_rehook_ms));

    s.push_str("bar:\n");
    s.push_str(&format!("  position: {}\n", cfg.bar.position.as_str()));
    s.push_str(&format!("  dock_edge: {}\n", cfg.bar.dock_edge.as_str()));
    s.push_str(&format!("  thickness: {}\n", cfg.bar.thickness));
    s.push_str(&format!("  outer_margin: {}\n", cfg.bar.outer_margin));
    s.push_str(&format!("  pill_radius: {}\n", cfg.bar.pill_radius));
    s.push_str(&format!("  enable_animations: {}\n", cfg.bar.enable_animations));
    s.push_str(&format!("  clock_12h: {}\n", cfg.bar.clock_12h));
    s.push_str(&format!("  show_tray: {}\n", cfg.bar.show_tray));
    s.push_str(&format!("  show_media: {}\n", cfg.bar.show_media));
    s.push_str(&format!("  show_network: {}\n", cfg.bar.show_network));
    s.push_str(&format!("  show_bluetooth: {}\n", cfg.bar.show_bluetooth));
    s.push_str(&format!("  show_volume: {}\n\n", cfg.bar.show_volume));

    s.push_str("border:\n");
    s.push_str(&format!("  width: {}\n", cfg.border.width));
    s.push_str(&format!("  radius: {}\n", cfg.border.radius));
    s.push_str(&format!("  offset: {}\n", cfg.border.offset));
    s.push_str(&format!("  corner_radius: {}\n\n", cfg.border.corner_radius));

    s.push_str("terminal:\n");
    s.push_str(&format!("  program: \"{}\"\n", cfg.terminal.program));
    s.push_str(&format!("  fastfetch: {}\n", cfg.terminal.fastfetch));
    s.push_str(&format!("  ipc_reuse: {}\n\n", cfg.terminal.ipc_reuse));

    s.push_str("self_heal:\n");
    s.push_str(&format!("  enabled: {}\n", cfg.self_heal.enabled));
    s.push_str(&format!("  auto_tier1: {}\n", cfg.self_heal.auto_tier1));
    s.push_str(&format!("  poll_interval_secs: {}\n", cfg.self_heal.poll_interval_secs));
    s.push_str(&format!("  event_log_watch: {}\n", cfg.self_heal.event_log_watch));
    s.push_str(&format!("  recover_keyboard: {}\n", cfg.self_heal.recover_keyboard));
    s.push_str(&format!("  recover_touchpad: {}\n", cfg.self_heal.recover_touchpad));
    s.push_str(&format!("  recover_text_input: {}\n", cfg.self_heal.recover_text_input));
    s.push_str(&format!("  recover_audio_bt: {}\n", cfg.self_heal.recover_audio_bt));
    s.push_str(&format!("  recover_wifi: {}\n", cfg.self_heal.recover_wifi));
    s.push_str(&format!("  max_attempts_per_hour: {}\n", cfg.self_heal.max_attempts_per_hour));
    s.push_str(&format!("  cooldown_secs: {}\n", cfg.self_heal.cooldown_secs));
    s.push_str(&format!("  notify_on_detect: {}\n\n", cfg.self_heal.notify_on_detect));

    s.push_str("hardware_keys:\n");
    s.push_str(&format!("  fn_lock_detected: {}\n", cfg.hardware_keys.fn_lock_detected));
    s.push_str(&format!("  replace_native_osd: {}\n", cfg.hardware_keys.replace_native_osd));
    s.push_str(&format!("  device_model: \"{}\"\n", cfg.hardware_keys.device_model));
    for (act, spec) in &cfg.hardware_keys.bindings {
        s.push_str(&format!("  {}: \"{}\"\n", act, spec));
    }
    s.push('\n');

    s.push_str("keybinds:\n");
    for (k, c) in &cfg.raw_keybinds {
        s.push_str(&format!("  \"{}\": \"{}\"\n", k, c));
    }
    s.push('\n');

    s.push_str("window_rules:\n");
    for r in &cfg.window_rules {
        s.push_str(&format!(
            "  - {{ match_exe: \"{}\", match_class: \"{}\", match_title: \"{}\", action: {}, strip_titlebar: {}, close_to_tray: {} }}\n",
            r.match_exe, r.match_class, r.match_title, r.action.as_str(), r.strip_titlebar.as_str(), r.close_to_tray
        ));
    }
    s
}

pub fn load_or_init_full_config() -> CaelestiaConfig {
    let dir = config_dir();
    let yaml_path = dir.join(CONFIG_FILE_NAME);
    if let Ok(raw) = fs::read_to_string(&yaml_path) {
        return parse_yaml_config(&raw);
    }

    // One-time migration from legacy caelestia-bar.json if present
    let mut cfg = CaelestiaConfig::default();
    let legacy = crate::win32::load_legacy_bar_json();
    cfg.bar = legacy.clone();
    cfg.animations.enabled = legacy.enable_animations;
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(&yaml_path, serialize_yaml(&cfg));
    cfg
}

pub fn match_window_rule(cfg: &CaelestiaConfig, exe_name: &str, cls: &str, title: &str) -> Option<WindowRule> {
    let exe_l = Path::new(exe_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(exe_name)
        .to_ascii_lowercase();
    let cls_l = cls.to_ascii_lowercase();
    let title_l = title.to_ascii_lowercase();
    for r in &cfg.window_rules {
        let exe_ok = r.match_exe.is_empty() || exe_l == r.match_exe.to_ascii_lowercase();
        let cls_ok = r.match_class.is_empty() || cls_l == r.match_class.to_ascii_lowercase();
        let tit_ok = r.match_title.is_empty() || title_l.contains(&r.match_title.to_ascii_lowercase());
        if exe_ok && cls_ok && tit_ok && (!r.match_exe.is_empty() || !r.match_class.is_empty() || !r.match_title.is_empty()) {
            return Some(r.clone());
        }
    }
    None
}

pub fn spawn_config_watcher() {
    thread::spawn(|| {
        let dir = config_dir();
        let _ = fs::create_dir_all(&dir);
        let wdir = wide(&dir.to_string_lossy());
        unsafe {
            let h_dir = CreateFileW(
                wdir.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0x0200_0000, // FILE_FLAG_BACKUP_SEMANTICS
                std::ptr::null_mut(),
            );
            if h_dir.is_null() || (h_dir as isize) == -1 {
                return;
            }
            let mut buf = [0u32; 512];
            let mut bytes_ret = 0u32;
            loop {
                let ok = ReadDirectoryChangesW(
                    h_dir,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    (buf.len() * 4) as u32,
                    0,
                    FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
                    &mut bytes_ret,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if ok == 0 {
                    thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
                if bytes_ret > 0 {
                    let bytes = core::slice::from_raw_parts(buf.as_ptr() as *const u8, bytes_ret as usize);
                    let mut off = 0usize;
                    let mut saw_yaml = false;
                    while off + 12 <= bytes.len() {
                        let next_off = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
                        let name_len = u32::from_le_bytes(bytes[off + 8..off + 12].try_into().unwrap()) as usize;
                        if off + 12 + name_len <= bytes.len() {
                            let wname = core::slice::from_raw_parts(
                                bytes[off + 12..off + 12 + name_len].as_ptr() as *const u16,
                                name_len / 2,
                            );
                            let name = String::from_utf16_lossy(wname);
                            if name.eq_ignore_ascii_case(CONFIG_FILE_NAME) {
                                saw_yaml = true;
                                break;
                            }
                        }
                        if next_off == 0 { break; }
                        off += next_off;
                    }
                    if saw_yaml {
                        thread::sleep(std::time::Duration::from_millis(60));
                        let mh = MAIN_HWND.load(std::sync::atomic::Ordering::Relaxed);
                        if mh != 0 && mh != (HWND_MESSAGE as usize) {
                            let _ = PostMessageW(mh as *mut core::ffi::c_void, WM_APP_RELOAD_CFG, 0, 0);
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_and_malformed_yaml_safe() {
        let empty = parse_yaml_config("");
        assert!(!empty.weather.enabled);
        assert!(!empty.clock.show_seconds);
        assert!(empty.hotkeys.suppress_windows_shortcuts.iter().any(|s| s.eq_ignore_ascii_case("win+x")));

        let broken = parse_yaml_config(":::not valid yaml[[[\n  ???\n");
        assert!(!broken.weather.enabled);
        assert!(broken.animations.enabled);
        assert_eq!(broken.animations.fps_cap, 60);
        assert!(broken.self_heal.enabled);
        assert!(!broken.self_heal.recover_wifi);
        assert_eq!(broken.self_heal.poll_interval_secs, 45);

        let clamped = parse_yaml_config("self_heal:\n  poll_interval_secs: 2\n  max_attempts_per_hour: 99\n  recover_wifi: true\n");
        assert_eq!(clamped.self_heal.poll_interval_secs, 15);
        assert_eq!(clamped.self_heal.max_attempts_per_hour, 10);
        assert!(clamped.self_heal.recover_wifi);
    }

    #[test]
    fn clock_cadence_respects_show_seconds() {
        assert_eq!(clock_timer_delay_ms(true, 0), 1000);
        assert_eq!(clock_timer_delay_ms(true, 45), 1000);
        assert_eq!(clock_timer_delay_ms(false, 45), 15020);
        assert_eq!(clock_timer_delay_ms(false, 0), 60020);
        assert_eq!(clock_timer_delay_ms(false, 59), 1020);
    }

    #[test]
    fn parses_animations_clock_weather_and_hotkeys_sections() {
        let raw = r#"
animations:
  enabled: true
  fps_cap: 60
  global_speed: 0.85
  wallpaper:
    style: circle
    duration_ms: 380
    bezier: [0.22, 1.0, 0.36, 1.0]
  wallpaper_direction: right_to_left
  workspace:
    duration_ms: 170
    bezier: [0.25, 0.9, 0.3, 1.0]
clock:
  format: 24h
  show_seconds: true
weather:
  enabled: true
  location: Tokyo
  units: F
  refresh_minutes: 20
hotkeys:
  suppress_windows_shortcuts: [win+x, win+q]
  auto_rehook_ms: 20000
"#;
        let cfg = parse_yaml_config(raw);
        assert_eq!(cfg.animations.wallpaper.style, "circle");
        assert_eq!(cfg.animations.wallpaper_direction, "right_to_left");
        assert!((cfg.animations.workspace.duration_ms - 170.0).abs() < 0.01);
        assert!((cfg.animations.workspace.bezier[0] - 0.25).abs() < 0.001);
        assert!(cfg.clock.show_seconds);
        assert_eq!(cfg.clock.format, "24h");
        assert!(cfg.weather.enabled);
        assert_eq!(cfg.weather.location, "Tokyo");
        assert_eq!(cfg.weather.units, "F");
        assert_eq!(cfg.hotkeys.auto_rehook_ms, 20000);
        assert!(cfg.hotkeys.suppress_windows_shortcuts.iter().any(|s| s == "win+q"));
    }
}
