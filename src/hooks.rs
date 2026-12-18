#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};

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

static WIN_HELD: AtomicBool = AtomicBool::new(false);
static WIN_CHORD: AtomicBool = AtomicBool::new(false);
static WIN_SWALLOWED: AtomicBool = AtomicBool::new(false);
static HELD_WIN_VK: AtomicUsize = AtomicUsize::new(0);
static ALT_TAB_ACTIVE: AtomicBool = AtomicBool::new(false);
static RETURN_DOWN: AtomicBool = AtomicBool::new(false);
static FFM_ARMED: AtomicBool = AtomicBool::new(false);
static SWALLOWED_VKS: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

#[inline]
fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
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

static HOOK_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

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
            }
            if !is_mod && !os_win_down && !ctrl && RETURN_DOWN.load(Ordering::Relaxed) {
                RETURN_DOWN.store(false, Ordering::Relaxed);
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
            // Always release matching swallowed non-modifier KEYUP cleanly; never block any modifier KEYUP!
            if is_up && !is_mod && vk < 256 && SWALLOWED_VKS[vk as usize].swap(false, Ordering::Relaxed) {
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

            // 3) Ctrl+Enter / Ctrl+Shift+Enter -> Instant Alacritty Terminal
            if vk == 0x0D && ctrl && !alt && !win {
                if is_down {
                    SWALLOWED_VKS[0x0D].store(true, Ordering::Relaxed);
                    if !RETURN_DOWN.swap(true, Ordering::Relaxed) {
                        post_main(WM_APP_LAUNCH_TERM, if shift { 1 } else { 0 }, 0);
                    }
                    return 1;
                }
            }
            if vk == 0x0D && is_up {
                RETURN_DOWN.store(false, Ordering::Relaxed);
            }

            // 3b) Alt+Enter -> Caelestia Search (all other Alt shortcuts stay native to apps!)
            if vk == 0x0D && alt && !ctrl && !shift && !win && is_down {
                SWALLOWED_VKS[0x0D].store(true, Ordering::Relaxed);
                post_main(WM_APP_TOGGLE_SEARCH, 0, 0);
                return 1;
            }

            // 4) Alt+Tab / Alt+Shift+Tab -> Same-Workspace Caelestia Switcher
            if vk == 0x09 && alt && !ctrl && !win && is_down {
                ALT_TAB_ACTIVE.store(true, Ordering::Relaxed);
                SWALLOWED_VKS[0x09].store(true, Ordering::Relaxed);
                post_main(WM_APP_ALTTAB_STEP, if shift { 0 } else { 1 }, 0);
                return 1;
            }
            if is_down && vk == 0x1B && ALT_TAB_ACTIVE.load(Ordering::Relaxed) {
                ALT_TAB_ACTIVE.store(false, Ordering::Relaxed);
                SWALLOWED_VKS[0x1B].store(true, Ordering::Relaxed);
                post_main(WM_APP_ALTTAB_CANCEL, 0, 0);
                return 1;
            }

            // 4b) Win+Alt+R -> Windows Run Dialog (auto-tiled by WM)
            if win && alt && !ctrl && is_down && vk == 0x52 {
                post_main(WM_APP_LAUNCH_RUN, 0, 0);
                WIN_CHORD.store(true, Ordering::Relaxed);
                WIN_SWALLOWED.store(true, Ordering::Relaxed);
                SWALLOWED_VKS[vk as usize].store(true, Ordering::Relaxed);
                return 1;
            }

            // 5) SUPER (Win + ...) Hyprland native WM shortcuts!
            if win && !alt && !ctrl && is_down {
                let mut consumed = true;
                match vk {
                    0x09 => {} // Win+Tab -> disabled cleanly
                    0x31..=0x35 => {
                        let ws = (vk - 0x31) as usize;
                        post_main(WM_APP_WM_ACTION, if shift { ACT_MOVE_WS_BASE + ws } else { ACT_FOCUS_WS_BASE + ws }, 0);
                    }
                    0x48 | 0x25 => post_main(WM_APP_WM_ACTION, if shift { ACT_MOVE_LEFT } else { ACT_FOCUS_LEFT }, 0),  // H / Left
                    0x4A | 0x28 => post_main(WM_APP_WM_ACTION, if shift { ACT_MOVE_DOWN } else { ACT_FOCUS_DOWN }, 0),  // J / Down
                    0x4B | 0x26 => post_main(WM_APP_WM_ACTION, if shift { ACT_MOVE_UP } else { ACT_FOCUS_UP }, 0),      // K / Up
                    0x4C | 0x27 => {
                        // Win+L stays OS LockWorkStation; Win+Shift+L or Win+Right moves/focuses right!
                        if vk == 0x27 || shift {
                            post_main(WM_APP_WM_ACTION, if shift { ACT_MOVE_RIGHT } else { ACT_FOCUS_RIGHT }, 0);
                        } else {
                            consumed = false;
                        }
                    }
                    0x0D => {
                        if !RETURN_DOWN.swap(true, Ordering::Relaxed) {
                            post_main(WM_APP_LAUNCH_TERM, if shift { 1 } else { 0 }, 0);
                        }
                    }
                    0x20 => post_main(WM_APP_TOGGLE_SEARCH, 0, 0),    // Win+Space
                    0x51 => post_main(WM_APP_WM_ACTION, ACT_CLOSE, 0), // Win+Q
                    0x46 => post_main(WM_APP_WM_ACTION, ACT_TOGGLE_MONOCLE, 0), // Win+F
                    0x56 => post_main(WM_APP_WM_ACTION, ACT_TOGGLE_FLOAT, 0),   // Win+V
                    0x52 => post_main(WM_APP_WM_ACTION, if shift { ACT_RETILE } else { ACT_FLIP_H }, 0), // Win+R / Shift+R
                    0x50 => post_main(WM_APP_WM_ACTION, ACT_PROMOTE, 0), // Win+P
                    0x4D => post_main(WM_APP_WM_ACTION, ACT_MINIMIZE, 0), // Win+M
                    0x45 => post_main(WM_APP_WM_ACTION, ACT_OPEN_FILES, 0), // Win+E -> RustyFiles
                    0x57 => post_main(WM_APP_TOGGLE_WALLS, 0, 0),     // Win+W
                    0x43 => post_main(WM_APP_TOGGLE_CTRL, 0, 0),      // Win+C
                    0x44 => post_main(WM_APP_TOGGLE_DRAWER, 0, 0),    // Win+D
                    0x42 => post_main(WM_APP_TOGGLE_TRAY, 0, 0),      // Win+B -> System Tray (prevents OS taskbar reveal)
                    0x54 => post_main(WM_APP_WM_ACTION, ACT_TOGGLE_FLOAT, 0), // Win+T -> Toggle Float (prevents OS taskbar reveal)
                    0x58 => post_main(WM_APP_WM_ACTION, ACT_FLIP_H, 0), // Win+X -> Flip split (blocks Windows Quick Link menu + taskbar reveal)
                    0x53 => {
                        if shift {
                            post_main(WM_APP_WM_ACTION, ACT_SNIP, 0); // Win+Shift+S -> Snip
                        } else {
                            post_main(WM_APP_TOGGLE_SEARCH, 0, 0);    // Win+S -> Caelestia Search
                        }
                    }
                    0xBB => post_main(WM_APP_WM_ACTION, if shift { ACT_RESIZE_V_INC } else { ACT_RESIZE_H_INC }, 0),
                    0xBD => post_main(WM_APP_WM_ACTION, if shift { ACT_RESIZE_V_DEC } else { ACT_RESIZE_H_DEC }, 0),
                    _ => consumed = false,
                }
                WIN_CHORD.store(true, Ordering::Relaxed);
                if consumed {
                    WIN_SWALLOWED.store(true, Ordering::Relaxed);
                    if vk < 256 { SWALLOWED_VKS[vk as usize].store(true, Ordering::Relaxed); }
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(KB_HOOK.load(Ordering::Relaxed) as Hhook, n_code, w_param, l_param)
}

unsafe extern "system" fn mouse_proc(n_code: i32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if n_code >= 0 && w_param == 0x0200 && l_param != 0 {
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
        if root.is_null() || root == fg || is_caelestia_own_hwnd(root) || IsWindowVisible(root) == 0 || IsIconic(root) != 0 {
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
    std::thread::spawn(move || unsafe {
        let hinst = hinst_usize as Hinstance;
        let _ = SetThreadPriority(GetCurrentThread(), 2 /* THREAD_PRIORITY_HIGHEST */);
        HOOK_TID.store(GetCurrentThreadId(), Ordering::Relaxed);
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc as *mut c_void, hinst, 0);
        let ms = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc as *mut c_void, hinst, 0);
        KB_HOOK.store(kb as usize, Ordering::Relaxed);
        MOUSE_HOOK.store(ms as usize, Ordering::Relaxed);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        if !ms.is_null() { let _ = UnhookWindowsHookEx(ms); }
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
