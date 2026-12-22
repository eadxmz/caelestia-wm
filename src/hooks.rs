#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

use crate::config::{CaelestiaConfig, KeyAction, KeyCombo};
use crate::smtc::{dispatch_media_action, MediaAction};
use crate::win32::*;
use crate::wm::focus_hwnd_clean;

const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const LLKHF_ALTDOWN: u32 = 0x20;
const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const INPUT_KEYBOARD: u32 = 1;
const MAGIC_EXTRA: usize = 0xCAE1_E572;

// Action IDs posted in wParam of WM_APP_WM_ACTION
pub const ACT_FOCUS_WS_BASE: usize = 100; // 100..104
pub const ACT_MOVE_WS_BASE: usize = 110;  // 110..114
pub const ACT_FOCUS_LEFT: usize = 200;
pub const ACT_FOCUS_DOWN: usize = 201;
pub const ACT_FOCUS_UP: usize = 202;
pub const ACT_FOCUS_RIGHT: usize = 203;
pub const ACT_MOVE_LEFT: usize = 210;
pub const ACT_MOVE_DOWN: usize = 211;
pub const ACT_MOVE_UP: usize = 212;
pub const ACT_MOVE_RIGHT: usize = 213;
pub const ACT_CYCLE_PREV: usize = 220;
pub const ACT_CYCLE_NEXT: usize = 221;
pub const ACT_PROMOTE: usize = 230;
pub const ACT_FLIP_H: usize = 231;
pub const ACT_FLIP_V: usize = 232;
pub const ACT_RESIZE_H_INC: usize = 240;
pub const ACT_RESIZE_H_DEC: usize = 241;
pub const ACT_RESIZE_V_INC: usize = 242;
pub const ACT_RESIZE_V_DEC: usize = 243;
pub const ACT_TOGGLE_FLOAT: usize = 250;
pub const ACT_TOGGLE_MONOCLE: usize = 251;
pub const ACT_RETILE: usize = 252;
pub const ACT_CLOSE: usize = 253;
pub const ACT_MINIMIZE: usize = 254;
pub const ACT_OPEN_FILES: usize = 260;
pub const ACT_SNIP: usize = 261;
pub const ACT_SPLIT_H: usize = 262;
pub const ACT_SPLIT_V: usize = 263;
pub const ACT_BRIGHT_UP: usize = 264;
pub const ACT_BRIGHT_DOWN: usize = 265;
pub const ACT_VOL_UP: usize = 266;
pub const ACT_VOL_DOWN: usize = 267;
pub const ACT_VOL_MUTE: usize = 268;
pub const ACT_RELOAD_CFG: usize = 269;
pub const ACT_MEDIA_PLAY: usize = 270;
pub const ACT_MEDIA_NEXT: usize = 271;
pub const ACT_MEDIA_PREV: usize = 272;

static WIN_HELD: AtomicBool = AtomicBool::new(false);
static WIN_CHORD: AtomicBool = AtomicBool::new(false);
static WIN_SWALLOWED: AtomicBool = AtomicBool::new(false);
static HELD_WIN_VK: AtomicUsize = AtomicUsize::new(0);
static ALT_TAB_ACTIVE: AtomicBool = AtomicBool::new(false);
static RETURN_DOWN: AtomicBool = AtomicBool::new(false);
static FFM_ARMED: AtomicBool = AtomicBool::new(false);
static SWALLOWED_VKS: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
static LAST_MEDIA_KEY_MS: AtomicUsize = AtomicUsize::new(0);
pub static ALT_SPACE_PRESSED: AtomicBool = AtomicBool::new(false);
static ALT_SPACE_HELD: AtomicBool = AtomicBool::new(false);

#[inline]
fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Pure check: should Alt+Space be handled?
/// Plain Alt+Space only (no Ctrl/Shift/Win, no auto-repeat).
pub fn should_handle_alt_space(vk: u32, alt: bool, ctrl: bool, shift: bool, win: bool, is_repeat: bool) -> bool {
    vk == 0x20 && alt && !ctrl && !shift && !win && !is_repeat
}

/// Pure hotkey classifier for plain Alt+Space vs Alt+Enter:
/// - Plain Alt+Space toggles when fresh, swallows auto-repeat while held.
/// - Alt+Enter passes straight through to terminals/browsers/fullscreen apps.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum AltHotkeyAction {
    ToggleSearchAndSwallow,
    SwallowOnly,
    PassThrough,
}

pub fn classify_alt_hotkey(vk: u32, alt: bool, ctrl: bool, shift: bool, win: bool, was_held: bool) -> AltHotkeyAction {
    if vk == 0x20 && alt && !ctrl && !shift && !win {
        if was_held {
            AltHotkeyAction::SwallowOnly
        } else {
            AltHotkeyAction::ToggleSearchAndSwallow
        }
    } else {
        AltHotkeyAction::PassThrough
    }
}

/// Pure guard: block the custom Alt+Tab switcher while true fullscreen or snip
/// suppression is active so fullscreen video (e.g. YouTube) never bugs out.
#[inline]
pub fn should_allow_alttab_switcher(suppressed_hide: bool, is_fullscreen: bool) -> bool {
    !suppressed_hide && !is_fullscreen
}

pub fn clear_alt_tab_active() {
    ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
}
static LAST_MOUSE_X: AtomicIsize = AtomicIsize::new(-9999);
static LAST_MOUSE_Y: AtomicIsize = AtomicIsize::new(-9999);
static KB_HOOK: AtomicUsize = AtomicUsize::new(0);
static MOUSE_HOOK: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
struct MsLlHookStruct {
    pt: Point,
    mouse_data: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct KeybdInput {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
union InputUnion {
    ki: KeybdInput,
    _pad: [u64; 4],
}

#[repr(C)]
struct Input {
    r#type: u32,
    u: InputUnion,
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32, proc_fn: *mut c_void, hmod: Hinstance, tid: u32) -> Hhook;
    fn UnhookWindowsHookEx(hh: Hhook) -> Bool;
    fn CallNextHookEx(hh: Hhook, code: i32, wp: Wparam, lp: Lparam) -> Lresult;
    fn SendInput(c: u32, inp: *const c_void, cb: i32) -> u32;
    fn PostThreadMessageW(id_thread: u32, msg: u32, wp: Wparam, lp: Lparam) -> Bool;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThread() -> Handle;
    fn SetThreadPriority(h_thread: Handle, n_priority: i32) -> Bool;
}

static HOOK_TID: AtomicU32 = AtomicU32::new(0);
static LAST_HID_BRIGHT_MS: AtomicUsize = AtomicUsize::new(0);
static TERM_HELD_VK: AtomicU32 = AtomicU32::new(0);
static BLOCK_WIN_Z: AtomicBool = AtomicBool::new(true);
static BLOCK_WIN_A: AtomicBool = AtomicBool::new(true);
static BLOCK_WIN_X: AtomicBool = AtomicBool::new(true);
static BLOCK_WIN_Q: AtomicBool = AtomicBool::new(false);
static PASS_WIN_V: AtomicBool = AtomicBool::new(true);
static REPLACE_OSD: AtomicBool = AtomicBool::new(true);
static FFM_ENABLED: AtomicBool = AtomicBool::new(true);
static FFM_DELAY_MS: AtomicU32 = AtomicU32::new(35);
static HOOK_HINST: AtomicUsize = AtomicUsize::new(0);
static HOOK_LAST_REHOOK_MS: AtomicUsize = AtomicUsize::new(0);
static REHOOK_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static SUPPRESS_WIN_CHORDS: OnceLock<RwLock<Vec<u32>>> = OnceLock::new();

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

/// Logs hook install/rehook failures (never called on keyboard hot path).
fn log_hook_err(msg: &str, err: u32) {
    use std::io::Write;
    let p = std::env::temp_dir().join("caelestia_hooks.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} err={}", msg, err);
    }
}

/// Authoritatively clears ALL software modifier, chord, and repeat-guard flags.
/// Invoked on `EVENT_SYSTEM_DESKTOPSWITCH` (UAC / Lock / Ctrl+Alt+Del), leaving
/// an elevated window (`Terminal (Admin)`), power resume, display change, and
/// manual `Reset Hotkeys / Rehook`.
pub fn reset_modifier_state() {
    WIN_HELD.store(false, Ordering::Release);
    WIN_CHORD.store(false, Ordering::Release);
    WIN_SWALLOWED.store(false, Ordering::Release);
    HELD_WIN_VK.store(0, Ordering::Release);
    ALT_TAB_ACTIVE.store(false, Ordering::Release);
    RETURN_DOWN.store(false, Ordering::Release);
    TERM_HELD_VK.store(0, Ordering::Release);
    ALT_SPACE_HELD.store(false, Ordering::Release);
    FFM_ARMED.store(false, Ordering::Release);
    for slot in &SWALLOWED_VKS {
        slot.store(false, Ordering::Release);
    }
}

/// Pure helper: checks whether a `Win+<vk>` shortcut should be suppressed
/// strictly per configured `suppress_windows_shortcuts` (default blocks `Win+X`;
/// keeps `Win+Shift+S` and `Win+L` allowed unless explicitly configured).
#[inline]
pub fn should_suppress_win_vk(
    vk: u32,
    win: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    block_win_z: bool,
    block_win_a: bool,
    block_win_x: bool,
    block_win_q: bool,
) -> bool {
    if !win || ctrl || alt { return false; }
    // Never accidentally suppress Win+Shift+S (0x53) or Win+L (0x4C) via defaults.
    if vk == 0x53 && shift { return false; }
    if vk == 0x4C && !shift { return false; }
    (vk == 0x5A && block_win_z)
        || (vk == 0x41 && block_win_a)
        || (vk == 0x58 && !shift && block_win_x)
        || (vk == 0x51 && !shift && block_win_q)
}

/// Pure guard: ensures rehook requests cannot double-install concurrently.
#[inline]
pub fn try_begin_rehook(in_progress: &AtomicBool) -> bool {
    !in_progress.swap(true, Ordering::AcqRel)
}

/// Request the dedicated hook thread to cleanly unhook + reinstall WH_KEYBOARD_LL
/// and WH_MOUSE_LL and reset all modifier flags. Safe to call from UI thread.
pub fn request_rehook() {
    reset_modifier_state();
    let tid = HOOK_TID.load(Ordering::Relaxed);
    if tid != 0 {
        unsafe { let _ = PostThreadMessageW(tid, WM_APP_REHOOK, 1, 0); }
    }
}

/// Watchdog variant: skips hook churn while a mouse button is held down so
/// dragging or active gaming is never interrupted by a 1ms re-registration.
pub fn request_rehook_if_idle() {
    unsafe {
        if GetAsyncKeyState(0x01) < 0 || GetAsyncKeyState(0x02) < 0 || GetAsyncKeyState(0x04) < 0 {
            return;
        }
    }
    let tid = HOOK_TID.load(Ordering::Relaxed);
    if tid != 0 {
        unsafe { let _ = PostThreadMessageW(tid, WM_APP_REHOOK, 0, 0); }
    }
}

/// Reinstall low-level hooks strictly on the hook thread (unhooking previous
/// valid handles first — never leaks HHOOKs or double-installs).
unsafe fn reinstall_hooks_on_thread() {
    if !try_begin_rehook(&REHOOK_IN_PROGRESS) {
        return;
    }
    let hinst = HOOK_HINST.load(Ordering::Relaxed) as Hinstance;
    if !hinst.is_null() {
        let old_kb = KB_HOOK.swap(0, Ordering::AcqRel) as Hhook;
        if !old_kb.is_null() { let _ = UnhookWindowsHookEx(old_kb); }
        let old_ms = MOUSE_HOOK.swap(0, Ordering::AcqRel) as Hhook;
        if !old_ms.is_null() { let _ = UnhookWindowsHookEx(old_ms); }

        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc as *mut c_void, hinst, 0);
        if kb.is_null() { log_hook_err("SetWindowsHookExW(WH_KEYBOARD_LL) failed", GetLastError()); }
        let ms = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc as *mut c_void, hinst, 0);
        if ms.is_null() { log_hook_err("SetWindowsHookExW(WH_MOUSE_LL) failed", GetLastError()); }
        KB_HOOK.store(kb as usize, Ordering::Release);
        MOUSE_HOOK.store(ms as usize, Ordering::Release);
        HOOK_LAST_REHOOK_MS.store(GetTickCount64() as usize, Ordering::Relaxed);
    }
    reset_modifier_state();
    REHOOK_IN_PROGRESS.store(false, Ordering::Release);
}

fn parse_win_vk_name(s: &str) -> Option<u32> {
    let low = s.trim().to_ascii_lowercase();
    let key = low.strip_prefix("win+").unwrap_or(&low);
    if key.len() == 1 {
        let ch = key.bytes().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u32);
        }
    }
    None
}

#[derive(Clone, Default)]
struct HookTable {
    binds: Vec<(KeyCombo, KeyAction)>,
}

static HOOK_TABLE: OnceLock<RwLock<HookTable>> = OnceLock::new();

fn hook_table_lock() -> &'static RwLock<HookTable> {
    HOOK_TABLE.get_or_init(|| {
        let cfg = crate::config::get_config_snapshot();
        BLOCK_WIN_Z.store(cfg.general.block_win_z, Ordering::Relaxed);
        BLOCK_WIN_A.store(cfg.general.block_win_a, Ordering::Relaxed);
        PASS_WIN_V.store(cfg.general.pass_win_v_clipboard, Ordering::Relaxed);
        REPLACE_OSD.store(cfg.hardware_keys.replace_native_osd, Ordering::Relaxed);
        FFM_ENABLED.store(cfg.general.focus_follows_mouse, Ordering::Relaxed);
        FFM_DELAY_MS.store(cfg.general.ffm_delay_ms.clamp(10, 400), Ordering::Relaxed);
        RwLock::new(HookTable {
            binds: cfg.keybinds.into_iter().map(|b| (b.combo, b.action)).collect(),
        })
    })
}

pub fn sync_hook_table(cfg: &CaelestiaConfig) {
    BLOCK_WIN_Z.store(cfg.general.block_win_z, Ordering::Relaxed);
    BLOCK_WIN_A.store(cfg.general.block_win_a, Ordering::Relaxed);
    PASS_WIN_V.store(cfg.general.pass_win_v_clipboard, Ordering::Relaxed);
    REPLACE_OSD.store(cfg.hardware_keys.replace_native_osd, Ordering::Relaxed);
    FFM_ENABLED.store(cfg.general.focus_follows_mouse, Ordering::Relaxed);
    FFM_DELAY_MS.store(cfg.general.ffm_delay_ms.clamp(10, 400), Ordering::Relaxed);
    let mut b_x = false;
    let mut b_q = false;
    let mut extra_vks = Vec::new();
    for s in &cfg.hotkeys.suppress_windows_shortcuts {
        match s.trim().to_ascii_lowercase().as_str() {
            "win+x" => b_x = true,
            "win+q" => b_q = true,
            "win+z" => BLOCK_WIN_Z.store(true, Ordering::Relaxed),
            "win+a" => BLOCK_WIN_A.store(true, Ordering::Relaxed),
            other => {
                if let Some(vk) = parse_win_vk_name(other) {
                    extra_vks.push(vk);
                }
            }
        }
    }
    BLOCK_WIN_X.store(b_x, Ordering::Relaxed);
    BLOCK_WIN_Q.store(b_q, Ordering::Relaxed);
    if let Ok(mut g) = SUPPRESS_WIN_CHORDS.get_or_init(|| RwLock::new(Vec::new())).write() {
        *g = extra_vks;
    }
    if let Ok(mut g) = hook_table_lock().write() {
        g.binds = cfg.keybinds.iter().map(|b| (b.combo, b.action)).collect();
    }
}

pub fn get_ffm_delay_ms() -> u32 {
    FFM_DELAY_MS.load(Ordering::Relaxed)
}

#[repr(C)]
struct RawInputDevice {
    us_usage_page: u16,
    us_usage: u16,
    dw_flags: u32,
    hwnd_target: Hwnd,
}

#[repr(C)]
struct RawInputHeader {
    dw_type: u32,
    dw_size: u32,
    h_device: Handle,
    w_param: Wparam,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterRawInputDevices(devs: *const RawInputDevice, num: u32, sz: u32) -> Bool;
    fn GetRawInputData(hraw: Handle, cmd: u32, data: *mut c_void, pcb: *mut u32, hdr_sz: u32) -> u32;
    fn GetRawInputDeviceInfoW(hdev: Handle, cmd: u32, data: *mut c_void, pcb: *mut u32) -> u32;
}

fn dispatch_action(action: KeyAction, vk: u32) {
    match action {
        KeyAction::FocusWs(ws) => post_main(WM_APP_WM_ACTION, ACT_FOCUS_WS_BASE + ws, 0),
        KeyAction::MoveToWs(ws) => post_main(WM_APP_WM_ACTION, ACT_MOVE_WS_BASE + ws, 0),
        KeyAction::FocusLeft => post_main(WM_APP_WM_ACTION, ACT_FOCUS_LEFT, 0),
        KeyAction::FocusDown => post_main(WM_APP_WM_ACTION, ACT_FOCUS_DOWN, 0),
        KeyAction::FocusUp => post_main(WM_APP_WM_ACTION, ACT_FOCUS_UP, 0),
        KeyAction::FocusRight => post_main(WM_APP_WM_ACTION, ACT_FOCUS_RIGHT, 0),
        KeyAction::MoveLeft => post_main(WM_APP_WM_ACTION, ACT_MOVE_LEFT, 0),
        KeyAction::MoveDown => post_main(WM_APP_WM_ACTION, ACT_MOVE_DOWN, 0),
        KeyAction::MoveUp => post_main(WM_APP_WM_ACTION, ACT_MOVE_UP, 0),
        KeyAction::MoveRight => post_main(WM_APP_WM_ACTION, ACT_MOVE_RIGHT, 0),
        KeyAction::CyclePrev => post_main(WM_APP_WM_ACTION, ACT_CYCLE_PREV, 0),
        KeyAction::CycleNext => post_main(WM_APP_WM_ACTION, ACT_CYCLE_NEXT, 0),
        KeyAction::Promote => post_main(WM_APP_WM_ACTION, ACT_PROMOTE, 0),
        KeyAction::FlipSplit => post_main(WM_APP_WM_ACTION, ACT_FLIP_H, 0),
        KeyAction::SplitHorizontal => post_main(WM_APP_WM_ACTION, ACT_SPLIT_H, 0),
        KeyAction::SplitVertical => post_main(WM_APP_WM_ACTION, ACT_SPLIT_V, 0),
        KeyAction::ResizeHInc => post_main(WM_APP_WM_ACTION, ACT_RESIZE_H_INC, 0),
        KeyAction::ResizeHDec => post_main(WM_APP_WM_ACTION, ACT_RESIZE_H_DEC, 0),
        KeyAction::ResizeVInc => post_main(WM_APP_WM_ACTION, ACT_RESIZE_V_INC, 0),
        KeyAction::ResizeVDec => post_main(WM_APP_WM_ACTION, ACT_RESIZE_V_DEC, 0),
        KeyAction::ToggleFloat => post_main(WM_APP_WM_ACTION, ACT_TOGGLE_FLOAT, 0),
        KeyAction::ToggleMonocle => post_main(WM_APP_WM_ACTION, ACT_TOGGLE_MONOCLE, 0),
        KeyAction::Retile => post_main(WM_APP_WM_ACTION, ACT_RETILE, 0),
        KeyAction::CloseWindow => post_main(WM_APP_WM_ACTION, ACT_CLOSE, 0),
        KeyAction::MinimizeWindow => post_main(WM_APP_WM_ACTION, ACT_MINIMIZE, 0),
        KeyAction::LaunchTerminal => {
            if vk == 0 || TERM_HELD_VK.swap(vk, Ordering::Relaxed) != vk {
                post_main(WM_APP_LAUNCH_TERM, 0, 0);
            }
        }
        KeyAction::LaunchTerminalAdmin => {
            if vk == 0 || TERM_HELD_VK.swap(vk, Ordering::Relaxed) != vk {
                post_main(WM_APP_LAUNCH_TERM, 1, 0);
            }
        }
        KeyAction::OpenLauncher => post_main(WM_APP_TOGGLE_SEARCH, 0, 0),
        KeyAction::ToggleHome => post_main(WM_APP_TOGGLE_HOME, 0, 0),
        KeyAction::ToggleWallpapers => post_main(WM_APP_TOGGLE_WALLS, 0, 0),
        KeyAction::ToggleControlCenter => post_main(WM_APP_TOGGLE_CTRL, 0, 0),
        KeyAction::ToggleDrawer => post_main(WM_APP_TOGGLE_DRAWER, 0, 0),
        KeyAction::ToggleTray => post_main(WM_APP_TOGGLE_TRAY, 0, 0),
        KeyAction::OpenFiles => post_main(WM_APP_WM_ACTION, ACT_OPEN_FILES, 0),
        KeyAction::ScreenSnip => post_main(WM_APP_WM_ACTION, ACT_SNIP, 0),
        KeyAction::RunDialog => post_main(WM_APP_LAUNCH_RUN, 0, 0),
        KeyAction::AltTabNext => {
            if !should_allow_alttab_switcher(SUPPRESSED_HIDE_FLAG.load(Ordering::Relaxed), false) {
                ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
                return;
            }
            ALT_TAB_ACTIVE.store(true, Ordering::Relaxed);
            post_main(WM_APP_ALTTAB_STEP, 1, 0);
        }
        KeyAction::AltTabPrev => {
            if !should_allow_alttab_switcher(SUPPRESSED_HIDE_FLAG.load(Ordering::Relaxed), false) {
                ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
                return;
            }
            ALT_TAB_ACTIVE.store(true, Ordering::Relaxed);
            post_main(WM_APP_ALTTAB_STEP, 0, 0);
        }
        KeyAction::VolumeUp => post_main(WM_APP_WM_ACTION, ACT_VOL_UP, 0),
        KeyAction::VolumeDown => post_main(WM_APP_WM_ACTION, ACT_VOL_DOWN, 0),
        KeyAction::VolumeMute => post_main(WM_APP_WM_ACTION, ACT_VOL_MUTE, 0),
        KeyAction::BrightnessUp => {
            LAST_HID_BRIGHT_MS.store(unsafe { GetTickCount64() } as usize, Ordering::Relaxed);
            post_main(WM_APP_WM_ACTION, ACT_BRIGHT_UP, 0);
        }
        KeyAction::BrightnessDown => {
            LAST_HID_BRIGHT_MS.store(unsafe { GetTickCount64() } as usize, Ordering::Relaxed);
            post_main(WM_APP_WM_ACTION, ACT_BRIGHT_DOWN, 0);
        }
        KeyAction::MediaPlayPause => {
            let now = unsafe { GetTickCount64() } as usize;
            dispatch_media_action(MediaAction::PlayPause);
            LAST_MEDIA_KEY_MS.store(now, Ordering::Relaxed);
        }
        KeyAction::MediaNext => {
            let now = unsafe { GetTickCount64() } as usize;
            dispatch_media_action(MediaAction::Next);
            LAST_MEDIA_KEY_MS.store(now, Ordering::Relaxed);
        }
        KeyAction::MediaPrev => {
            let now = unsafe { GetTickCount64() } as usize;
            // Double-tap guard: ignore if a media key fired within 300ms (prevents
            // Fn+F8 double-skipping two tracks back when the key repeats).
            let prev = LAST_MEDIA_KEY_MS.load(Ordering::Relaxed);
            if now.saturating_sub(prev) >= 300 {
                dispatch_media_action(MediaAction::Prev);
                LAST_MEDIA_KEY_MS.store(now, Ordering::Relaxed);
            }
        }
        KeyAction::ReloadConfig => post_main(WM_APP_WM_ACTION, ACT_RELOAD_CFG, 0),
        KeyAction::BlockNative => {}
    }
}

fn match_key_action(win: bool, ctrl: bool, alt: bool, shift: bool, vk: u32, scan: u32) -> Option<KeyAction> {
    let guard = hook_table_lock().try_read().ok()?;
    let mut found: Option<KeyAction> = None;
    for (kc, act) in &guard.binds {
        if kc.win == win && kc.ctrl == ctrl && kc.alt == alt && kc.shift == shift {
            if kc.vk != 0 && kc.vk == vk {
                found = Some(*act);
            } else if kc.vk == 0 && kc.scan != 0 && kc.scan == scan {
                found = Some(*act);
            }
        }
    }
    found
}

fn handle_hid_consumer_usages(usages: &[u16]) {
    let now = unsafe { GetTickCount64() } as usize;
    let tbl_opt = hook_table_lock().try_read().ok();
    for &u in usages {
        if u == 0 { continue; }
        let mut handled = false;
        if let Some(ref guard) = tbl_opt {
            for (kc, act) in &guard.binds {
                if kc.hid == u && !kc.win && !kc.ctrl && !kc.alt && !kc.shift {
                    dispatch_action(*act, 0);
                    handled = true;
                }
            }
        }
        if !handled && REPLACE_OSD.load(Ordering::Relaxed) && (u == 0x006F || u == 0x0070) {
            let prev = LAST_HID_BRIGHT_MS.load(Ordering::Relaxed);
            if now.saturating_sub(prev) >= 50 {
                LAST_HID_BRIGHT_MS.store(now, Ordering::Relaxed);
                post_main(WM_APP_WM_ACTION, if u == 0x006F { ACT_BRIGHT_UP } else { ACT_BRIGHT_DOWN }, 0);
            }
        }
    }
}

fn post_main(msg: u32, wp: Wparam, lp: Lparam) {
    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if !mh.is_null() {
        unsafe { let _ = PostMessageW(mh, msg, wp, lp); }
    }
}

fn is_ctrl_down() -> bool { unsafe { GetAsyncKeyState(0xA2) < 0 || GetAsyncKeyState(0xA3) < 0 } }
fn is_shift_down() -> bool { unsafe { GetAsyncKeyState(0xA0) < 0 || GetAsyncKeyState(0xA1) < 0 } }
fn is_alt_down() -> bool { unsafe { GetAsyncKeyState(0xA4) < 0 || GetAsyncKeyState(0xA5) < 0 } }
fn is_win_down() -> bool { unsafe { GetAsyncKeyState(0x5B) < 0 || GetAsyncKeyState(0x5C) < 0 } }

fn key_input(vk: u16, flags: u32) -> Input {
    Input {
        r#type: INPUT_KEYBOARD,
        u: InputUnion { ki: KeybdInput { w_vk: vk, w_scan: 0, dw_flags: flags, time: 0, dw_extra_info: MAGIC_EXTRA } },
    }
}

fn send_win_mask_release(win_vk: u16) {
    let inputs = [
        key_input(0xE8, 0),
        key_input(0xE8, KEYEVENTF_KEYUP),
        key_input(win_vk, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ];
    unsafe { let _ = SendInput(inputs.len() as u32, inputs.as_ptr() as *const c_void, size_of::<Input>() as i32); }
}

unsafe extern "system" fn keyboard_proc(n_code: i32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if n_code >= 0 && l_param != 0 {
        let k = &*(l_param as *const KbdLlHookStruct);
        if k.dw_extra_info != MAGIC_EXTRA {
            let wp = w_param as u32;
            let is_down = wp == WM_KEYDOWN || wp == WM_SYSKEYDOWN;
            let is_up = wp == WM_KEYUP || wp == WM_SYSKEYUP;
            let vk = k.vk_code;
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let alt = (k.flags & LLKHF_ALTDOWN) != 0 || is_alt_down();
            let os_win_down = is_win_down();
            let is_mod = is_modifier_vk(vk);

            if !is_mod && !os_win_down && WIN_HELD.load(Ordering::Relaxed) {
                // Self-heal if Win KEYUP was consumed by Lock Screen / UAC / Secure Desktop
                WIN_HELD.store(false, Ordering::Relaxed);
                WIN_CHORD.store(false, Ordering::Relaxed);
                WIN_SWALLOWED.store(false, Ordering::Relaxed);
                HELD_WIN_VK.store(0, Ordering::Relaxed);
            }
            if !is_mod && !alt && ALT_SPACE_HELD.load(Ordering::Relaxed) {
                ALT_SPACE_HELD.store(false, Ordering::Relaxed);
            }
            if !is_mod && !os_win_down && !ctrl && RETURN_DOWN.load(Ordering::Relaxed) {
                RETURN_DOWN.store(false, Ordering::Relaxed);
            }
            if !is_mod && !os_win_down && !ctrl && !alt && TERM_HELD_VK.load(Ordering::Relaxed) != 0 {
                TERM_HELD_VK.store(0, Ordering::Relaxed);
            }
            if ALT_TAB_ACTIVE.load(Ordering::Relaxed) && !alt && !is_mod {
                ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
                post_main(WM_APP_ALTTAB_COMMIT, 0, 0);
            }
            let win = os_win_down;

            // Always reset RETURN_DOWN before swallowed KEYUP early return so multi-terminal Enter hotkeys re-arm immediately!
            if is_up && (vk == 0x0D || is_mod) {
                RETURN_DOWN.store(false, Ordering::Relaxed);
            }
            if is_up && vk == TERM_HELD_VK.load(Ordering::Relaxed) {
                TERM_HELD_VK.store(0, Ordering::Relaxed);
            }
            // Always release matching swallowed non-modifier KEYUP cleanly; never block any modifier KEYUP!
            if is_up && !is_mod && vk < 256 && SWALLOWED_VKS[vk as usize].swap(false, Ordering::Relaxed) {
                return 1;
            }

            // Emergency keyboard-only recovery chord: Ctrl+Alt+Shift+R
            // (unclips cursor, releases capture, resets modifiers, reinstalls hooks,
            // rescans PnP HID devices, resets radios & rebinds audio without a mouse).
            if is_down && vk == 0x52 && ctrl && alt && shift && !win {
                SWALLOWED_VKS[vk as usize].store(true, Ordering::Relaxed);
                post_main(WM_APP_REHOOK, 1, 0);
                return 1;
            }

            // 1) Win key tap & release management (Hyprland SUPER)
            if vk == 0x5B || vk == 0x5C {
                if is_down {
                    if !WIN_HELD.load(Ordering::Relaxed) {
                        WIN_HELD.store(true, Ordering::Relaxed);
                        WIN_CHORD.store(false, Ordering::Relaxed);
                        WIN_SWALLOWED.store(false, Ordering::Relaxed);
                        HELD_WIN_VK.store(vk as usize, Ordering::Relaxed);
                    }
                } else if is_up && WIN_HELD.load(Ordering::Relaxed) {
                    let was_chord = WIN_CHORD.swap(false, Ordering::Relaxed);
                    let swallowed = WIN_SWALLOWED.swap(false, Ordering::Relaxed);
                    WIN_HELD.store(false, Ordering::Relaxed);
                    let rel = HELD_WIN_VK.load(Ordering::Relaxed) as u16;
                    let tvk = if rel != 0 { rel } else { vk as u16 };
                    if !was_chord {
                        send_win_mask_release(tvk);
                        post_main(WM_APP_TOGGLE_HOME, 0, 0);
                        return 1;
                    } else if swallowed {
                        send_win_mask_release(tvk);
                        return 1;
                    }
                }
                return CallNextHookEx(KB_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param);
            }

            // Never intercept modifier presses/releases directly
            if is_mod {
                if is_up && (vk == 0xA4 || vk == 0xA5) {
                    if ALT_TAB_ACTIVE.swap(false, Ordering::Relaxed) {
                        post_main(WM_APP_ALTTAB_COMMIT, 0, 0);
                    }
                }
                return CallNextHookEx(KB_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param);
            }

            // 2) Ctrl+Esc -> Home Menu instead of Windows Start Menu
            if is_down && vk == 0x1B && ctrl && !shift && !alt && !win {
                SWALLOWED_VKS[0x1B].store(true, Ordering::Relaxed);
                post_main(WM_APP_TOGGLE_HOME, 0, 0);
                return 1;
            }

            if vk == 0x0D && is_up {
                RETURN_DOWN.store(false, Ordering::Relaxed);
            }

            // 3) Explicitly pass Win+V cleanly through to Windows Clipboard History (no window shrink!)
            if win && !ctrl && !alt && !shift && vk == 0x56 && PASS_WIN_V.load(Ordering::Relaxed) {
                WIN_CHORD.store(true, Ordering::Relaxed);
                return CallNextHookEx(KB_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param);
            }

            // 4) Explicitly block Win+Z (Snap), Win+A (Quick Settings), Win+X (Quick Link),
            //    and configured `suppress_windows_shortcuts` (preserving Win+Shift+S / Win+L).
            let mut extra_block = false;
            if win && !ctrl && !alt && !shift {
                if let Some(lock) = SUPPRESS_WIN_CHORDS.get() {
                    if let Ok(g) = lock.try_read() {
                        extra_block = g.contains(&vk);
                    }
                }
            }
            if extra_block || should_suppress_win_vk(
                vk, win, ctrl, alt, shift,
                BLOCK_WIN_Z.load(Ordering::Relaxed),
                BLOCK_WIN_A.load(Ordering::Relaxed),
                BLOCK_WIN_X.load(Ordering::Relaxed),
                BLOCK_WIN_Q.load(Ordering::Relaxed),
            ) {
                WIN_CHORD.store(true, Ordering::Relaxed);
                WIN_SWALLOWED.store(true, Ordering::Relaxed);
                if is_down && vk < 256 {
                    SWALLOWED_VKS[vk as usize].store(true, Ordering::Relaxed);
                }
                return 1;
            }

            // 5) Escape cancels Alt+Tab switcher when active
            if is_down && vk == 0x1B && ALT_TAB_ACTIVE.load(Ordering::Relaxed) {
                ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
                SWALLOWED_VKS[0x1B].store(true, Ordering::Relaxed);
                post_main(WM_APP_ALTTAB_CANCEL, 0, 0);
                return 1;
            }

            // 5b) Route Alt+F4 through CloseFocused so Flutter/tray apps (WARP, Metrolist) also close reliably
            if is_down && !win && !ctrl && alt && !shift && vk == 0x73 {
                SWALLOWED_VKS[0x73].store(true, Ordering::Relaxed);
                post_main(WM_APP_WM_ACTION, ACT_CLOSE, 0);
                return 1;
            }

            // 5c) Alt+Space -> Search/Launcher (suppresses native Win32 system menu SC_KEYMENU).
            // NOTE: WH_KEYBOARD_LL l_param is a pointer to KbdLlHookStruct, NOT WM_KEYDOWN lParam,
            // so auto-repeat MUST be tracked via ALT_SPACE_HELD (not l_param bit 30).
            if is_up && (vk == 0x20 || vk == 0x12 || vk == 0xA4 || vk == 0xA5) {
                ALT_SPACE_HELD.store(false, Ordering::Relaxed);
            }
            if is_down {
                match classify_alt_hotkey(vk, alt, ctrl, shift, win, ALT_SPACE_HELD.load(Ordering::Relaxed)) {
                    AltHotkeyAction::ToggleSearchAndSwallow => {
                        ALT_SPACE_HELD.store(true, Ordering::Relaxed);
                        ALT_SPACE_PRESSED.store(true, Ordering::Relaxed);
                        post_main(WM_APP_TOGGLE_SEARCH, 0, 0);
                        SWALLOWED_VKS[0x20].store(true, Ordering::Relaxed);
                        return 1;
                    }
                    AltHotkeyAction::SwallowOnly => {
                        SWALLOWED_VKS[0x20].store(true, Ordering::Relaxed);
                        return 1;
                    }
                    AltHotkeyAction::PassThrough => {}
                }
            }

            // 6) Unified config.yaml chord & hardware key lookup
            if is_down {
                if let Some(act) = match_key_action(win, ctrl, alt, shift, vk, k.scan_code) {
                    // Guard fullscreen toggle (Win+F / Win+Shift+M) against key auto-repeat
                    // so holding the chord doesn't immediately exit fullscreen and re-tile peers.
                    if act == KeyAction::ToggleMonocle && vk < 256 && SWALLOWED_VKS[vk as usize].load(Ordering::Relaxed) {
                        return 1;
                    }
                    dispatch_action(act, vk);
                    if win {
                        WIN_CHORD.store(true, Ordering::Relaxed);
                        WIN_SWALLOWED.store(true, Ordering::Relaxed);
                    }
                    if vk < 256 {
                        SWALLOWED_VKS[vk as usize].store(true, Ordering::Relaxed);
                    }
                    return 1;
                }
                if win {
                    WIN_CHORD.store(true, Ordering::Relaxed);
                }
            }
        }
    }
    CallNextHookEx(KB_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param)
}

unsafe extern "system" fn raw_hid_wnd_proc(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult {
    const WM_INPUT: u32 = 0x00FF;
    const RID_INPUT: u32 = 0x1000_0003;
    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    if msg == WM_INPUT && lp != 0 {
        let mut sz = 0u32;
        let _ = GetRawInputData(lp as Handle, RID_INPUT, null_mut(), &mut sz, size_of::<RawInputHeader>() as u32);
        if sz >= size_of::<RawInputHeader>() as u32 && sz <= 2048 {
            let mut buf = vec![0u8; sz as usize];
            if GetRawInputData(lp as Handle, RID_INPUT, buf.as_mut_ptr() as *mut c_void, &mut sz, size_of::<RawInputHeader>() as u32) == sz {
                let hdr = &*(buf.as_ptr() as *const RawInputHeader);
                if hdr.dw_type == 2 /* RIM_TYPEHID */ && buf.len() >= size_of::<RawInputHeader>() + 8 {
                    let hid_ptr = buf.as_ptr().add(size_of::<RawInputHeader>());
                    let dw_size_hid = u32::from_le_bytes([*hid_ptr, *hid_ptr.add(1), *hid_ptr.add(2), *hid_ptr.add(3)]);
                    let dw_count = u32::from_le_bytes([*hid_ptr.add(4), *hid_ptr.add(5), *hid_ptr.add(6), *hid_ptr.add(7)]);
                    let raw_data_off = size_of::<RawInputHeader>() + 8;
                    if dw_size_hid > 0 && dw_count > 0 && buf.len() >= raw_data_off + dw_size_hid as usize {
                        let mut pp_sz = 0u32;
                        let _ = GetRawInputDeviceInfoW(hdr.h_device, RIDI_PREPARSEDDATA, null_mut(), &mut pp_sz);
                        type FnHidPGetUsages = unsafe extern "system" fn(i32, u16, u16, *mut u16, *mut u32, *const u8, *mut u8, u32) -> i32;
                        static HIDP_FN: OnceLock<Option<FnHidPGetUsages>> = OnceLock::new();
                        let fn_opt = *HIDP_FN.get_or_init(|| {
                            let hm = LoadLibraryW(wide("hid.dll").as_ptr());
                            if hm.is_null() { return None; }
                            let p = GetProcAddress(hm, b"HidP_GetUsages\0".as_ptr());
                            if p.is_null() { None } else { Some(std::mem::transmute(p)) }
                        });
                        if let (Some(hidp_get_usages), true) = (fn_opt, pp_sz > 0 && pp_sz <= 65536) {
                            let mut pp = vec![0u8; pp_sz as usize];
                            if GetRawInputDeviceInfoW(hdr.h_device, RIDI_PREPARSEDDATA, pp.as_mut_ptr() as *mut c_void, &mut pp_sz) == pp_sz {
                                let mut usages = [0u16; 16];
                                let mut u_cnt = 16u32;
                                let pkt = buf.as_ptr().add(raw_data_off) as *mut u8;
                                if hidp_get_usages(0 /* HidP_Input */, 0x0C, 0, usages.as_mut_ptr(), &mut u_cnt, pp.as_ptr(), pkt, dw_size_hid) >= 0 && u_cnt > 0 {
                                    handle_hid_consumer_usages(&usages[..u_cnt.min(16) as usize]);
                                }
                            }
                        }
                    }
                }
            }
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn mouse_proc(n_code: i32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if n_code >= 0 && w_param == 0x0200 && l_param != 0 && FFM_ENABLED.load(Ordering::Relaxed) {
        let m = &*(l_param as *const MsLlHookStruct);
        let dx = (m.pt.x - LAST_MOUSE_X.load(Ordering::Relaxed) as i32).abs();
        let dy = (m.pt.y - LAST_MOUSE_Y.load(Ordering::Relaxed) as i32).abs();
        if dx >= 6 || dy >= 6 {
            LAST_MOUSE_X.store(m.pt.x as isize, Ordering::Relaxed);
            LAST_MOUSE_Y.store(m.pt.y as isize, Ordering::Relaxed);
            if !FFM_ARMED.swap(true, Ordering::Relaxed) {
                post_main(WM_APP_FFM_HOVER, 0, 0);
            }
        }
    }
    CallNextHookEx(MOUSE_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param)
}

/// Always reset FFM_ARMED so hover-to-focus can never permanently wedge if
/// TIMER_FFM fires during a mouse press or drag.
pub fn disarm_ffm() {
    FFM_ARMED.store(false, Ordering::Relaxed);
}

pub fn perform_ffm_hover() {
    FFM_ARMED.store(false, Ordering::Relaxed);
    unsafe {
        if GetAsyncKeyState(0x01) < 0 || GetAsyncKeyState(0x02) < 0 || GetAsyncKeyState(0x04) < 0 { return; }
        if ALT_TAB_ACTIVE.load(Ordering::Relaxed) || WIN_HELD.load(Ordering::Relaxed) { return; }
        if DRAWER_OPEN_FLAG.load(Ordering::Relaxed) || SWITCHER_OPEN_FLAG.load(Ordering::Relaxed) || POPUP_OPEN_FLAG.load(Ordering::Relaxed) {
            return;
        }
        let fg = GetForegroundWindow();
        if !fg.is_null() {
            let fc = window_class(fg);
            if fc == "#32768" || fc == "Windows.UI.Core.CoreWindow" { return; }
        }
        let mut pt = Point::default();
        if GetCursorPos(&mut pt) == 0 { return; }
        let h_pt = WindowFromPoint(pt);
        if h_pt.is_null() { return; }
        let root = GetAncestor(h_pt, GA_ROOT);
        if root.is_null() || root == fg || is_caelestia_own_hwnd(root) || IsWindowVisible(root) == 0 || IsIconic(root) != 0 || is_window_cloaked(root) {
            return;
        }
        let mut r = Rect::default();
        if GetWindowRect(root, &mut r) == 0 || r.left >= virtual_screen_right() + 200 {
            return;
        }
        let ex = GetWindowLongW(root, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 { return; }
        if GetWindowTextLengthW(root) == 0 { return; }
        let cls = window_class(root);
        if matches!(cls.as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW" | "#32768" | "Xaml_WindowedPopupClass") {
            return;
        }
        focus_hwnd_clean(root);
    }
}

pub fn spawn_hooks_thread(hinst_usize: usize) -> std::thread::JoinHandle<()> {
    HOOK_HINST.store(hinst_usize, Ordering::Release);
    std::thread::spawn(move || unsafe {
        let hinst = hinst_usize as Hinstance;
        let _ = SetThreadPriority(GetCurrentThread(), 2 /* THREAD_PRIORITY_HIGHEST */);
        HOOK_TID.store(GetCurrentThreadId(), Ordering::Relaxed);
        let cls_w = wide("CaelestiaRawHidWnd");
        let wc = WndClassExW {
            cb_size: size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: raw_hid_wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: null_mut(),
            h_cursor: null_mut(),
            hbr_background: null_mut(),
            lpsz_menu_name: null(),
            lpsz_class_name: cls_w.as_ptr(),
            h_icon_sm: null_mut(),
        };
        let _ = RegisterClassExW(&wc);
        let raw_hwnd = CreateWindowExW(0, cls_w.as_ptr(), null(), 0, 0, 0, 0, 0, (-3isize) as Hwnd, null_mut(), hinst, null_mut());
        if !raw_hwnd.is_null() {
            let rid = RawInputDevice {
                us_usage_page: 0x0C,
                us_usage: 0x01,
                dw_flags: 0x0000_0100 /* RIDEV_INPUTSINK */,
                hwnd_target: raw_hwnd,
            };
            let _ = RegisterRawInputDevices(&rid, 1, size_of::<RawInputDevice>() as u32);
        }
        reinstall_hooks_on_thread();
        let mut msg: Msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_APP_REHOOK {
                reinstall_hooks_on_thread();
                continue;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        if !raw_hwnd.is_null() { let _ = DestroyWindow(raw_hwnd); }
        let ms = MOUSE_HOOK.swap(0, Ordering::AcqRel) as Hhook;
        if !ms.is_null() { let _ = UnhookWindowsHookEx(ms); }
        let kb = KB_HOOK.swap(0, Ordering::AcqRel) as Hhook;
        if !kb.is_null() { let _ = UnhookWindowsHookEx(kb); }
    })
}

pub fn stop_hooks_thread(jh: std::thread::JoinHandle<()>) {
    let tid = HOOK_TID.load(Ordering::Relaxed);
    if tid != 0 {
        unsafe { let _ = PostThreadMessageW(tid, 0x0012 /* WM_QUIT */, 0, 0); }
    }
    let _ = jh.join();
}

// ========================================================================
// Unit tests for Alt+Space filter
// ========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_handle_alt_space_tests() {
        // Plain Alt+Space -> handled
        assert!(should_handle_alt_space(0x20, true, false, false, false, false));

        // Ctrl+Alt+Space -> not handled
        assert!(!should_handle_alt_space(0x20, true, true, false, false, false));

        // Alt+Shift+Space -> not handled
        assert!(!should_handle_alt_space(0x20, true, false, true, false, false));

        // Win+Alt+Space -> not handled
        assert!(!should_handle_alt_space(0x20, true, false, false, true, false));

        // Auto-repeat -> not handled
        assert!(!should_handle_alt_space(0x20, true, false, false, false, true));

        // Wrong key -> not handled
        assert!(!should_handle_alt_space(0x21, true, false, false, false, false));

        // No Alt -> not handled
        assert!(!should_handle_alt_space(0x20, false, false, false, false, false));

        // Alt+Space toggles when fresh, swallows auto-repeat when held
        assert_eq!(classify_alt_hotkey(0x20, true, false, false, false, false), AltHotkeyAction::ToggleSearchAndSwallow);
        assert_eq!(classify_alt_hotkey(0x20, true, false, false, false, true), AltHotkeyAction::SwallowOnly);
        // Alt+Enter (VK_RETURN = 0x0D) passes straight through to terminals/browsers
        assert_eq!(classify_alt_hotkey(0x0D, true, false, false, false, false), AltHotkeyAction::PassThrough);
        assert_eq!(classify_alt_hotkey(0x0D, true, false, false, false, true), AltHotkeyAction::PassThrough);
        // Win+S (VK_S = 0x53) does not conflict with Alt+Space classifier
        assert_eq!(classify_alt_hotkey(0x53, false, false, false, true, false), AltHotkeyAction::PassThrough);
    }

    #[test]
    fn should_allow_alttab_switcher_tests() {
        assert!(should_allow_alttab_switcher(false, false));
        assert!(!should_allow_alttab_switcher(true, false));
        assert!(!should_allow_alttab_switcher(false, true));
        assert!(!should_allow_alttab_switcher(true, true));
    }

    #[test]
    fn suppress_win_shortcuts_modifier_reset_and_rehook_tests() {
        // Default suppresses Win+X, Win+Z, Win+A; preserves Win+Shift+S & Win+L
        assert!(should_suppress_win_vk(0x58, true, false, false, false, true, true, true, false));
        assert!(should_suppress_win_vk(0x51, true, false, false, false, true, true, true, true));
        assert!(!should_suppress_win_vk(0x51, true, false, false, false, true, true, true, false));
        assert!(!should_suppress_win_vk(0x53, true, false, false, true, true, true, true, true));
        assert!(!should_suppress_win_vk(0x4C, true, false, false, false, true, true, true, true));

        // Stuck modifier / repeat flags clear cleanly on reset
        WIN_HELD.store(true, Ordering::Relaxed);
        ALT_SPACE_HELD.store(true, Ordering::Relaxed);
        SWALLOWED_VKS[0x58].store(true, Ordering::Relaxed);
        reset_modifier_state();
        assert!(!WIN_HELD.load(Ordering::Relaxed));
        assert!(!ALT_SPACE_HELD.load(Ordering::Relaxed));
        assert!(!SWALLOWED_VKS[0x58].load(Ordering::Relaxed));

        // Rehook guard refuses concurrent double-install
        let flag = AtomicBool::new(false);
        assert!(try_begin_rehook(&flag));
        assert!(!try_begin_rehook(&flag));
        flag.store(false, Ordering::Release);
        assert!(try_begin_rehook(&flag));
    }
}
