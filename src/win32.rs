#![allow(dead_code, non_snake_case)]

use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};

pub type Bool = i32;
pub type Hwnd = *mut c_void;
pub type Hinstance = *mut c_void;
pub type Hdc = *mut c_void;
pub type Hicon = *mut c_void;
pub type Handle = *mut c_void;
pub type Hhook = *mut c_void;
pub type HwEventHook = *mut c_void;
pub type Hmonitor = *mut c_void;
pub type Lresult = isize;
pub type Wparam = usize;
pub type Lparam = isize;
pub type Hresult = i32;

// Window styles & messages
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_MINIMIZE: u32 = 0x2000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;

pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWA_TEXT_COLOR: u32 = 36;

/// Pure style-strip helper: removes native Win32 caption/frame chrome bits so
/// Windows 11 never flashes a white titlebar or resize border on stripped panes.
#[inline]
pub fn stripped_style_bits(style: u32) -> u32 {
    style & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU)
}

/// Idempotency guard: returns true only when at least one stripped chrome bit is set.
#[inline]
pub fn needs_style_strip(style: u32) -> bool {
    stripped_style_bits(style) != style
}

/// Forces dark DWM caption/text colors immediately so even if Windows momentarily
/// renders a non-client caption frame during spawn or cmd.exe title updates, it is
/// never bright white.
pub fn apply_dark_caption(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    let dark: i32 = 1;
    let cap_col: u32 = 0x001E_1614; // dark BGR COLORREF
    let txt_col: u32 = 0x00E6_D5D0; // light BGR COLORREF
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &cap_col as *const u32 as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &txt_col as *const u32 as *const c_void, 4);
    }
}

pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
pub const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
pub const WS_EX_LAYERED: u32 = 0x0008_0000;

pub const SWP_NOOWNERZORDER: u32 = 0x0200;

pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;
pub const GW_OWNER: u32 = 4;
pub const GA_ROOT: u32 = 2;

pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_RESTORE: i32 = 9;

pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
pub const SWP_NOCOPYBITS: u32 = 0x0100;

pub const HWND_TOP: Hwnd = 0 as Hwnd;
pub const HWND_BOTTOM: Hwnd = 1 as Hwnd;
pub const HWND_TOPMOST: Hwnd = (-1isize) as Hwnd;
pub const HWND_NOTOPMOST: Hwnd = (-2isize) as Hwnd;
pub const HWND_MESSAGE: Hwnd = (-3isize) as Hwnd;
pub const HWND_BROADCAST: Hwnd = 0xFFFFisize as Hwnd;

pub const WM_DESTROY: u32 = 0x0002;
pub const WM_CANCELMODE: u32 = 0x001F;
pub const WM_NCHITTEST: u32 = 0x0084;
pub const HTTRANSPARENT: isize = -1;
pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_COPYDATA: u32 = 0x004A;
pub const WM_DISPLAYCHANGE: u32 = 0x007E;
pub const WM_GETICON: u32 = 0x007F;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const SC_CLOSE: Wparam = 0xF060;
pub const SC_KEYMENU: Wparam = 0xF100;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_HOTKEY: u32 = 0x0312;
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const WM_POWERBROADCAST: u32 = 0x0218;
pub const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
pub const WM_DEVICECHANGE: u32 = 0x0219;
pub const DBT_DEVNODES_CHANGED: usize = 0x0007;
pub const DBT_DEVICEARRIVAL: usize = 0x8000;
pub const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
pub const ASFW_ANY: u32 = 0xFFFF_FFFF;

// Thread execution state (SetThreadExecutionState)
pub const ES_CONTINUOUS: u32 = 0x8000_0000;
pub const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
pub const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

pub const FILE_LIST_DIRECTORY: u32 = 0x0001;
pub const FILE_SHARE_READ: u32 = 0x0001;
pub const FILE_SHARE_WRITE: u32 = 0x0002;
pub const FILE_SHARE_DELETE: u32 = 0x0004;
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_NOTIFY_CHANGE_SIZE: u32 = 0x0008;
pub const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x0010;
pub const MSGFLT_ALLOW: u32 = 1;
pub const SPI_SETWINARRANGEMENT: u32 = 0x0083;
pub const SPI_GETWINARRANGEMENT: u32 = 0x0082;
pub const SPI_SETWORKAREA: u32 = 0x002F;
pub const SPI_GETWORKAREA: u32 = 0x0030;
pub const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub const WM_EXITSIZEMOVE: u32 = 0x0232;
pub const RDW_INVALIDATE: u32 = 0x0001;
pub const RDW_ALLCHILDREN: u32 = 0x0080;
pub const RDW_FRAME: u32 = 0x0400;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_CONTEXTMENU: u32 = 0x007B;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const TME_LEAVE: u32 = 0x0002;

// Menu constants
pub const MN_GETHMENU: u32 = 0x01E1;
pub const TPM_LEFTALIGN: u32 = 0x0000;
pub const TPM_LEFTBUTTON: u32 = 0x0000;
pub const TPM_RIGHTBUTTON: u32 = 0x0002;
pub const TPM_RETURNCMD: u32 = 0x0100;
pub const MIIM_STRING: u32 = 0x00000001;
pub const MIIM_BITMAP: u32 = 0x00000004;
pub const MIIM_FTYPE: u32 = 0x00000100;
pub const MIIM_DATA: u32 = 0x00000020;
pub const MIIM_ID: u32 = 0x00000002;
pub const MIIM_SUBMENU: u32 = 0x00000004;
pub const MIIM_CHECKMARKS: u32 = 0x00000008;
pub const MIIM_STATE: u32 = 0x00000001;
pub const MIIM_TYPE: u32 = 0x00000001;
pub const MF_SEPARATOR: u32 = 0x00000800;
pub const MF_DISABLED: u32 = 0x00000003;

// App custom messages
pub const WM_APP_TOGGLE_HOME: u32 = 0x8020;
pub const WM_APP_TOGGLE_SEARCH: u32 = 0x8021;
pub const WM_APP_TOGGLE_WALLS: u32 = 0x8022;
pub const WM_APP_TOGGLE_CTRL: u32 = 0x8023;
pub const WM_APP_SYNC_THEME: u32 = 0x8024;
pub const WM_APP_RELOAD_CFG: u32 = 0x8025;
pub const WM_APP_FG_CHANGED: u32 = 0x8026;
pub const WM_APP_WALL_READY: u32 = 0x8027;
pub const WM_APP_APPBAR: u32 = 0x8028;
pub const WM_APP_TOGGLE_TRAY: u32 = 0x8029;
pub const WM_APP_APPS_READY: u32 = 0x802A;
pub const WM_APP_TOGGLE_DRAWER: u32 = 0x802B;
pub const WM_APP_ALTTAB_STEP: u32 = 0x802C;
pub const WM_APP_ALTTAB_COMMIT: u32 = 0x802D;
pub const WM_APP_ALTTAB_CANCEL: u32 = 0x802E;
pub const WM_APP_SHOW_OSD: u32 = 0x802F;
pub const WM_APP_WM_ACTION: u32 = 0x8030;
pub const WM_APP_WM_SYNC: u32 = 0x8031;
pub const WM_APP_FFM_HOVER: u32 = 0x8032;
pub const WM_APP_LAUNCH_TERM: u32 = 0x8033;
pub const WM_APP_SMTC_UPDATED: u32 = 0x8034;
pub const WM_APP_WP_TRANS_READY: u32 = 0x8035;
pub const WM_APP_VSYNC_TICK: u32 = 0x8036;
pub const WM_APP_LAUNCH_RUN: u32 = 0x8037;
pub const WM_APP_DRAG_STATE: u32 = 0x8038;
pub const WM_APP_RESIZE_COALESCED: u32 = 0x803C;
pub const WM_APP_NET_READY: u32 = 0x8039;
pub const WM_APP_TITLE_CHANGED: u32 = 0x803A;
pub const WM_APP_TRAY_MENU_READY: u32 = 0x803B;
pub const WM_APP_AIRPLANE_DONE: u32 = 0x803D;
pub const WM_APP_CAFFEINE_EXPIRED: u32 = 0x803E;
pub const WM_APP_WP_OS_DONE: u32 = 0x803F;
pub const WM_APP_FORGET_DONE: u32 = 0x8040;
pub const WM_APP_SCAN_DONE: u32 = 0x8041;
pub const WM_APP_VOLUME_CHANGED: u32 = 0x8042;
pub const WM_APP_REHOOK: u32 = 0x8043;
pub const WM_APP_RESET_MODIFIERS: u32 = 0x8044;
pub const WM_APP_BRIGHTNESS_CHANGED: u32 = 0x8045;
pub const WM_APP_HEALTH_READY: u32 = 0x8046;
pub const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
pub const WTS_SESSION_UNLOCK: usize = 0x8;
pub const PBT_APMRESUMESUSPEND: usize = 0x7;
pub const PM_REMOVE: u32 = 0x0001;

// WinEvents
pub const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
pub const EVENT_SYSTEM_MOVESIZESTART: u32 = 0x000A;
pub const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
pub const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
pub const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
pub const EVENT_SYSTEM_DESKTOPSWITCH: u32 = 0x0020;
pub const EVENT_SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
pub const EVENT_OBJECT_CREATE: u32 = 0x8000;
pub const EVENT_OBJECT_DESTROY: u32 = 0x8001;
pub const EVENT_OBJECT_SHOW: u32 = 0x8002;
pub const EVENT_OBJECT_HIDE: u32 = 0x8003;
pub const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
pub const EVENT_OBJECT_NAMECHANGE: u32 = 0x800C;
pub const EVENT_OBJECT_CLOAKED: u32 = 0x8017;
pub const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;
pub const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
pub const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

// DWM attributes
pub const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
pub const DWMWA_CLOAK: u32 = 13;
pub const DWMWA_CLOAKED: u32 = 14;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWCP_ROUND: u32 = 2;
pub const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
pub const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 4;

// AppBar constants
pub const ABM_NEW: u32 = 0;
pub const ABM_REMOVE: u32 = 1;
pub const ABM_QUERYPOS: u32 = 2;
pub const ABM_SETPOS: u32 = 3;
pub const ABE_LEFT: u32 = 0;
pub const ABE_TOP: u32 = 1;
pub const ABE_RIGHT: u32 = 2;
pub const ABE_BOTTOM: u32 = 3;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
pub const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
pub const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
pub const SHGFI_ICON: u32 = 0x0000_0100;
pub const SHGFI_LARGEICON: u32 = 0x0000_0000;
pub const SHGFI_SMALLICON: u32 = 0x0000_0001;

// Global shared HWNDs & sync
pub static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);
pub static BAR_HWND: AtomicUsize = AtomicUsize::new(0);
pub static POPUP_HWND: AtomicUsize = AtomicUsize::new(0);
pub static TRAY_MENU_HWND: AtomicUsize = AtomicUsize::new(0);
pub static DOCK_HWND: AtomicUsize = AtomicUsize::new(0);
pub static SWITCHER_HWND: AtomicUsize = AtomicUsize::new(0);
pub static OSD_HWND: AtomicUsize = AtomicUsize::new(0);
pub static BORDER_HWND: AtomicUsize = AtomicUsize::new(0);
pub static GPU_ANIM_HWND: AtomicUsize = AtomicUsize::new(0);
pub static WP_TRANS_HWND: AtomicUsize = AtomicUsize::new(0);
pub static TRAY_PROXY_HWND: AtomicUsize = AtomicUsize::new(0);
pub static REAL_TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
pub static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
pub static QPC_FREQ: AtomicIsize = AtomicIsize::new(1);

pub static DRAWER_OPEN_FLAG: AtomicBool = AtomicBool::new(false);
pub static SWITCHER_OPEN_FLAG: AtomicBool = AtomicBool::new(false);
pub static POPUP_OPEN_FLAG: AtomicBool = AtomicBool::new(false);
pub static SUPPRESSED_HIDE_FLAG: AtomicBool = AtomicBool::new(false);

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct GuiThreadInfo {
    pub cb_size: u32,
    pub flags: u32,
    pub hwnd_active: Hwnd,
    pub hwnd_focus: Hwnd,
    pub hwnd_capture: Hwnd,
    pub hwnd_menu_owner: Hwnd,
    pub hwnd_move_size: Hwnd,
    pub hwnd_caret: Hwnd,
    pub rc_caret: Rect,
}
pub const GUI_INMOVESIZE: u32 = 0x0002;

#[repr(C)]
#[derive(Copy, Clone, Default, Eq, PartialEq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct WndClassExW {
    pub cb_size: u32,
    pub style: u32,
    pub lpfn_wnd_proc: unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult,
    pub cb_cls_extra: i32,
    pub cb_wnd_extra: i32,
    pub h_instance: Hinstance,
    pub h_icon: Hicon,
    pub h_cursor: Handle,
    pub hbr_background: Handle,
    pub lpsz_menu_name: *const u16,
    pub lpsz_class_name: *const u16,
    pub h_icon_sm: Hicon,
}

#[repr(C)]
pub struct Msg {
    pub hwnd: Hwnd,
    pub message: u32,
    pub w_param: Wparam,
    pub l_param: Lparam,
    pub time: u32,
    pub pt: Point,
}

#[repr(C)]
pub struct TrackMouseEvent {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub hwnd_track: Hwnd,
    pub dw_hover_time: u32,
}

#[repr(C)]
pub struct MonitorInfo {
    pub cb_size: u32,
    pub rc_monitor: Rect,
    pub rc_work: Rect,
    pub dw_flags: u32,
}

#[repr(C)]
pub struct AppBarData {
    pub cb_size: u32,
    pub h_wnd: Hwnd,
    pub u_callback_message: u32,
    pub u_edge: u32,
    pub rc: Rect,
    pub l_param: Lparam,
}

#[repr(C)]
pub struct CopyDataStruct {
    pub dw_data: usize,
    pub cb_data: u32,
    pub lp_data: *const c_void,
}

#[repr(C)]
#[derive(Clone, Default)]
pub struct MENUITEMINFOW {
    pub cb_size: u32,
    pub f_mask: u32,
    pub f_type: u32,
    pub f_state: u32,
    pub w_id: u32,
    pub h_sub_menu: *mut c_void,
    pub h_bmp_checked: *mut c_void,
    pub h_bmp_unchecked: *mut c_void,
    pub dw_item_data: usize,
    pub cch: u32,
    pub h_bmp_item: *mut c_void,
}

#[repr(C)]
pub struct SystemTime {
    pub w_year: u16,
    pub w_month: u16,
    pub w_day_of_week: u16,
    pub w_day: u16,
    pub w_hour: u16,
    pub w_minute: u16,
    pub w_second: u16,
    pub w_milliseconds: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Guid {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

pub const fn make_guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid { d1, d2, d3, d4 }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct MinMaxInfo {
    pub pt_reserved: Point,
    pub pt_max_size: Point,
    pub pt_max_position: Point,
    pub pt_min_track_size: Point,
    pub pt_max_track_size: Point,
}

#[repr(C)]
pub struct ShFileInfoW {
    pub h_icon: Hicon,
    pub i_icon: i32,
    pub dw_attributes: u32,
    pub sz_display_name: [u16; 260],
    pub sz_type_name: [u16; 80],
}

#[link(name = "user32")]
extern "system" {
    pub fn SetProcessDpiAwarenessContext(value: isize) -> isize;
    pub fn RegisterClassExW(lp_wc: *const WndClassExW) -> u16;
    pub fn CreateWindowExW(
        ex_style: u32,
        cls: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: Handle,
        inst: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    pub fn DestroyWindow(hwnd: Hwnd) -> Bool;
    pub fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult;
    pub fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min_f: u32, max_f: u32) -> Bool;
    pub fn TranslateMessage(msg: *const Msg) -> Bool;
    pub fn DispatchMessageW(msg: *const Msg) -> Lresult;
    pub fn PostQuitMessage(code: i32);
    pub fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, cb: *mut c_void) -> usize;
    pub fn KillTimer(hwnd: Hwnd, id: usize) -> Bool;
    pub fn TrackMouseEvent(tme: *mut TrackMouseEvent) -> Bool;
    pub fn GetCursorPos(pt: *mut Point) -> Bool;
    pub fn SetCursorPos(x: i32, y: i32) -> Bool;
    pub fn WindowFromPoint(pt: Point) -> Hwnd;
    pub fn GetAncestor(hwnd: Hwnd, flags: u32) -> Hwnd;
    pub fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> Bool;
    pub fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> Bool;
    pub fn BeginDeferWindowPos(num_windows: i32) -> Handle;
    pub fn DeferWindowPos(hdwp: Handle, hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> Handle;
    pub fn EndDeferWindowPos(hdwp: Handle) -> Bool;
    pub fn GetWindowLongW(hwnd: Hwnd, idx: i32) -> i32;
    pub fn SetWindowLongW(hwnd: Hwnd, idx: i32, val: i32) -> i32;
    pub fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
    pub fn ShowWindow(hwnd: Hwnd, cmd: i32) -> Bool;
    pub fn ShowWindowAsync(hwnd: Hwnd, cmd: i32) -> Bool;
    pub fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, Lparam) -> Bool, lp: Lparam) -> Bool;
    pub fn IsWindow(hwnd: Hwnd) -> Bool;
    pub fn IsWindowVisible(hwnd: Hwnd) -> Bool;
    pub fn IsIconic(hwnd: Hwnd) -> Bool;
    pub fn IsZoomed(hwnd: Hwnd) -> Bool;
    pub fn FindWindowW(cls: *const u16, title: *const u16) -> Hwnd;
    pub fn GetClassNameW(hwnd: Hwnd, buf: *mut u16, max_c: i32) -> i32;
    pub fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max_c: i32) -> i32;
    pub fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
    pub fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    pub fn SendMessageTimeoutW(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam, fl: u32, to: u32, res: *mut usize) -> isize;
    pub fn GetClassLongPtrW(hwnd: Hwnd, idx: i32) -> usize;
    pub fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
    pub fn SwitchToThisWindow(hwnd: Hwnd, f_alt_tab: Bool);
    pub fn SetActiveWindow(hwnd: Hwnd) -> Hwnd;
    pub fn SetFocus(hwnd: Hwnd) -> Hwnd;
    pub fn BringWindowToTop(hwnd: Hwnd) -> Bool;
    pub fn AttachThreadInput(attach: u32, attach_to: u32, f_attach: Bool) -> Bool;
    pub fn GetForegroundWindow() -> Hwnd;
    pub fn GetGUIThreadInfo(id_thread: u32, pgui: *mut GuiThreadInfo) -> Bool;
    pub fn GetShellWindow() -> Hwnd;
    pub fn GetSystemMetrics(n_index: i32) -> i32;
    pub fn PostMessageW(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Bool;
    pub fn SendMessageW(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult;
    pub fn AllowSetForegroundWindow(dw_process_id: u32) -> Bool;
    pub fn ChangeWindowMessageFilterEx(hwnd: Hwnd, msg: u32, action: u32, change_info: *mut c_void) -> Bool;
    pub fn FindWindowExW(parent: Hwnd, after: Hwnd, cls: *const u16, title: *const u16) -> Hwnd;
    pub fn EnumChildWindows(parent: Hwnd, cb: unsafe extern "system" fn(Hwnd, Lparam) -> Bool, lp: Lparam) -> Bool;
    pub fn RegisterWindowMessageW(s: *const u16) -> u32;
    pub fn MonitorFromPoint(pt: Point, flags: u32) -> Hmonitor;
    pub fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> Hmonitor;
    pub fn GetMonitorInfoW(mon: Hmonitor, mi: *mut MonitorInfo) -> Bool;
    pub fn SystemParametersInfoW(act: u32, p1: u32, pv: *mut c_void, f: u32) -> Bool;
    pub fn SetWinEventHook(min: u32, max: u32, hmod: Hinstance, cb: unsafe extern "system" fn(HwEventHook, u32, Hwnd, i32, i32, u32, u32), pid: u32, tid: u32, flags: u32) -> HwEventHook;
    pub fn UnhookWinEvent(hook: HwEventHook) -> Bool;
    pub fn LoadCursorW(inst: Hinstance, name: usize) -> Handle;
    pub fn DestroyIcon(hicon: Hicon) -> Bool;
    pub fn CopyIcon(hicon: Hicon) -> Hicon;
    pub fn GetAsyncKeyState(vk: i32) -> i16;
    pub fn RegisterHotKey(hwnd: Hwnd, id: i32, fs_modifiers: u32, vk: u32) -> Bool;
    pub fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> Bool;
    pub fn LockWorkStation() -> Bool;
    pub fn ExitWindowsEx(flags: u32, reason: u32) -> Bool;
    pub fn SetWindowRgn(hwnd: Hwnd, hrgn: Handle, redraw: Bool) -> i32;
    pub fn GetPropW(hwnd: Hwnd, name: *const u16) -> Handle;
    pub fn SetPropW(hwnd: Hwnd, name: *const u16, data: Handle) -> Bool;
    pub fn RemovePropW(hwnd: Hwnd, name: *const u16) -> Handle;
    pub fn RedrawWindow(hwnd: Hwnd, r: *const c_void, rgn: Handle, flags: u32) -> Bool;
    pub fn OpenClipboard(hwnd: Hwnd) -> Bool;
    pub fn CloseClipboard() -> Bool;
    pub fn GetClipboardData(fmt: u32) -> Handle;
    fn SendInput(c: u32, p: *const c_void, cb: i32) -> u32;
    pub fn ReleaseCapture() -> Bool;
    pub fn GetCapture() -> Hwnd;
    pub fn ClipCursor(rect: *const Rect) -> Bool;
    pub fn GetClipCursor(rect: *mut Rect) -> Bool;
    pub fn TrackPopupMenu(h_menu: *mut c_void, flags: u32, x: i32, y: i32, reserved: i32, hwnd: Hwnd, rect: *const Rect) -> Bool;
    pub fn GetMenuItemCount(h_menu: *mut c_void) -> i32;
    pub fn GetMenuItemInfoW(h_menu: *mut c_void, item: u32, by_position: Bool, mii: *mut MENUITEMINFOW) -> Bool;
    pub fn GetSubMenu(h_menu: *mut c_void, pos: i32) -> *mut c_void;
    pub fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> Bool;
}

#[repr(C)]
struct RawKeyInput {
    r#type: u32,
    _pad0: u32,
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    _pad1: u32,
    dw_extra_info: usize,
    _pad2: u64,
}

pub fn pulse_unassigned_vk() {
    let inps = [
        RawKeyInput { r#type: 1, _pad0: 0, w_vk: 0xE8, w_scan: 0, dw_flags: 0, time: 0, _pad1: 0, dw_extra_info: 0xCAE1_E572, _pad2: 0 },
        RawKeyInput { r#type: 1, _pad0: 0, w_vk: 0xE8, w_scan: 0, dw_flags: 2, time: 0, _pad1: 0, dw_extra_info: 0xCAE1_E572, _pad2: 0 },
    ];
    unsafe {
        let _ = SendInput(2, inps.as_ptr() as *const c_void, std::mem::size_of::<RawKeyInput>() as i32);
    }
}

#[link(name = "gdi32")]
extern "system" {
    pub fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> Handle;
    pub fn CombineRgn(dst: Handle, src1: Handle, src2: Handle, mode: i32) -> i32;
    pub fn DeleteObject(obj: Handle) -> Bool;
}

pub const DWM_TNP_RECTDESTINATION: u32 = 0x0000_0001;
pub const DWM_TNP_OPACITY: u32 = 0x0000_0004;
pub const DWM_TNP_VISIBLE: u32 = 0x0000_0008;

/// Exact Windows x64 `pack(1)` ABI layout of DWM_THUMBNAIL_PROPERTIES (45 bytes).
#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct DwmThumbnailProperties {
    pub dw_flags: u32,
    pub rc_destination: Rect,
    pub rc_source: Rect,
    pub opacity: u8,
    pub f_visible: Bool,
    pub f_source_client_area_only: Bool,
}

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmGetWindowAttribute(hwnd: Hwnd, attr: u32, val: *mut c_void, sz: u32) -> Hresult;
    pub fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, val: *const c_void, sz: u32) -> Hresult;
    pub fn DwmFlush() -> Hresult;
    pub fn DwmRegisterThumbnail(hwnd_destination: Hwnd, hwnd_source: Hwnd, ph_thumbnail_id: *mut Handle) -> Hresult;
    pub fn DwmUnregisterThumbnail(h_thumbnail_id: Handle) -> Hresult;
    pub fn DwmUpdateThumbnailProperties(h_thumbnail_id: Handle, ptn_properties: *const DwmThumbnailProperties) -> Hresult;
}

#[link(name = "shell32")]
extern "system" {
    pub fn ExtractIconExW(file: *const u16, idx: i32, lg: *mut Hicon, sm: *mut Hicon, n: u32) -> u32;
    pub fn ShellExecuteW(hwnd: Hwnd, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    pub fn SHGetFileInfoW(path: *const u16, attr: u32, sfi: *mut ShFileInfoW, cb: u32, flags: u32) -> usize;
    pub fn SHAppBarMessage(msg: u32, data: *mut AppBarData) -> usize;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoInitializeEx(res: *mut c_void, init: u32) -> Hresult;
    pub fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, ctx: u32, iid: *const Guid, ppv: *mut *mut c_void) -> Hresult;
    pub fn CoSetProxyBlanket(
        proxy: *mut c_void,
        authn_svc: u32,
        authz_svc: u32,
        server_princ_name: *const u16,
        authn_level: u32,
        imp_level: u32,
        auth_info: *mut c_void,
        capabilities: u32,
    ) -> Hresult;
}

#[link(name = "powrprof")]
extern "system" {
    pub fn SetSuspendState(hib: u8, force: u8, wake: u8) -> u8;
    pub fn PowerGetActiveScheme(user_root: Handle, active_policy_guid: *mut *mut Guid) -> u32;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn RegOpenKeyExW(hkey: Handle, subkey: *const u16, opts: u32, sam: u32, out: *mut Handle) -> i32;
    pub fn RegCreateKeyExW(hkey: Handle, subkey: *const u16, res: u32, cls: *mut u16, opts: u32, sam: u32, sec: *mut c_void, out: *mut Handle, disp: *mut u32) -> i32;
    pub fn RegSetValueExW(hkey: Handle, name: *const u16, res: u32, ty: u32, data: *const u8, cb: u32) -> i32;
    pub fn RegCloseKey(hkey: Handle) -> i32;
    fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> Handle;
    fn OpenServiceW(scm: Handle, name: *const u16, access: u32) -> Handle;
    fn ControlService(svc: Handle, control: u32, status: *mut ServiceStatus) -> Bool;
    fn QueryServiceStatus(svc: Handle, status: *mut ServiceStatus) -> Bool;
    fn StartServiceW(svc: Handle, num_args: u32, args: *const *const u16) -> Bool;
    fn CloseServiceHandle(obj: Handle) -> Bool;
}

#[repr(C)]
#[derive(Default)]
struct ServiceStatus {
    dw_service_type: u32,
    dw_current_state: u32,
    dw_controls_accepted: u32,
    dw_win32_exit_code: u32,
    dw_service_specific_exit_code: u32,
    dw_check_point: u32,
    dw_wait_hint: u32,
}

/// Safely restarts a Windows service via the native Service Control Manager
/// (zero PowerShell / console flash). Returns `false` cleanly if unprivileged
/// or if the service is missing/refuses stop.
pub fn restart_windows_service(name: &str) -> bool {
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_STOP: u32 = 0x0020;
    const SERVICE_START: u32 = 0x0010;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
    const SERVICE_STOPPED: u32 = 0x0000_0001;
    const SERVICE_RUNNING: u32 = 0x0000_0004;
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let wn = wide(name);
        let svc = OpenServiceW(scm, wn.as_ptr(), SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let _ = CloseServiceHandle(scm);
            return false;
        }
        let mut st = ServiceStatus::default();
        if QueryServiceStatus(svc, &mut st) != 0 && st.dw_current_state != SERVICE_STOPPED {
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if QueryServiceStatus(svc, &mut st) != 0 && st.dw_current_state == SERVICE_STOPPED {
                    break;
                }
            }
        }
        let started = StartServiceW(svc, 0, null()) != 0
            || (QueryServiceStatus(svc, &mut st) != 0 && st.dw_current_state == SERVICE_RUNNING);
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        started
    }
}

/// Registers a window for `WM_WTSSESSION_CHANGE` (unlock/lock notifications)
/// by dynamically loading `wtsapi32.dll`.
pub fn register_session_notify(hwnd: Hwnd) {
    unsafe {
        let hm = LoadLibraryW(wide("wtsapi32.dll").as_ptr());
        if hm.is_null() { return; }
        let pf = GetProcAddress(hm, b"WTSRegisterSessionNotification\0".as_ptr());
        if pf.is_null() { return; }
        let f: unsafe extern "system" fn(Hwnd, u32) -> Bool = std::mem::transmute(pf);
        let _ = f(hwnd, 0 /* NOTIFY_FOR_THIS_SESSION */);
    }
}

pub fn set_native_snap_enabled(enabled: bool) {
    const HKEY_CU: Handle = 0x8000_0001u32 as usize as Handle;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const SPI_SETWINARRANGING: u32 = 0x0083;
    const SPI_SETSNAPSIZING: u32 = 0x008F;
    let en_u32: u32 = if enabled { 1 } else { 0 };
    unsafe {
        let mut hk: Handle = null_mut();
        let desk = wide(r"Control Panel\Desktop");
        if RegOpenKeyExW(HKEY_CU, desk.as_ptr(), 0, KEY_WRITE, &mut hk) == 0 {
            let nm = wide("WindowArrangementActive");
            let val = wide(if enabled { "1" } else { "0" });
            let _ = RegSetValueExW(hk, nm.as_ptr(), 0, REG_SZ, val.as_ptr() as *const u8, (val.len() * 2) as u32);
            let _ = RegCloseKey(hk);
        }
        let adv = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
        if RegCreateKeyExW(HKEY_CU, adv.as_ptr(), 0, null_mut(), 0, KEY_WRITE, null_mut(), &mut hk, null_mut()) == 0 {
            for key_name in ["SnapAssist", "EnableSnapBar", "EnableSnapAssistFlyout", "SnapFill", "JointResize"] {
                let kn = wide(key_name);
                let _ = RegSetValueExW(hk, kn.as_ptr(), 0, REG_DWORD, &en_u32 as *const u32 as *const u8, 4);
            }
            let _ = RegCloseKey(hk);
        }
        let _ = SystemParametersInfoW(SPI_SETWINARRANGING, en_u32, null_mut(), 3);
        let _ = SystemParametersInfoW(SPI_SETSNAPSIZING, en_u32, null_mut(), 3);
    }
}

#[link(name = "winmm")]
extern "system" {
    pub fn timeBeginPeriod(uPeriod: u32) -> u32;
    pub fn timeEndPeriod(uPeriod: u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> Hinstance;
    pub fn CreateMutexW(sec: *mut c_void, own: Bool, name: *const u16) -> Handle;
    pub fn GetLastError() -> u32;
    pub fn GetCurrentProcess() -> Handle;
    pub fn GetCurrentThreadId() -> u32;
    pub fn SetPriorityClass(h_proc: Handle, cls: u32) -> Bool;
    pub fn OpenProcess(acc: u32, inh: Bool, pid: u32) -> Handle;
    pub fn QueryFullProcessImageNameW(hp: Handle, fl: u32, buf: *mut u16, sz: *mut u32) -> Bool;
    pub fn CloseHandle(h: Handle) -> Bool;
    pub fn GlobalLock(hmem: Handle) -> *const c_void;
    pub fn GlobalUnlock(hmem: Handle) -> Bool;
    pub fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    pub fn QueryPerformanceCounter(cnt: *mut i64) -> Bool;
    pub fn QueryPerformanceFrequency(freq: *mut i64) -> Bool;
    pub fn GetLocalTime(st: *mut SystemTime);
    pub fn GetTickCount64() -> u64;
    pub fn LoadLibraryW(name: *const u16) -> Handle;
    pub fn GetProcAddress(hmod: Handle, name: *const u8) -> *mut c_void;
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *mut c_void, disp: u32, flags: u32, tmpl: Handle) -> Handle;
    pub fn ReadDirectoryChangesW(h_dir: Handle, buf: *mut c_void, len: u32, watch_sub: Bool, filter: u32, ret_len: *mut u32, ov: *mut c_void, cb: *mut c_void) -> Bool;
    pub fn GetSystemPowerStatus(sps: *mut SystemPowerStatus) -> Bool;
    pub fn SetThreadExecutionState(flags: u32) -> u32;
}

#[repr(C)]
pub struct SystemPowerStatus {
    pub ac_line_status: u8,
    pub battery_flag: u8,
    pub battery_life_percent: u8,
    pub system_status_flag: u8,
    pub battery_life_time: u32,
    pub battery_full_life_time: u32,
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn wide_slice(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn is_hwnd_in_movesize(hwnd: Hwnd) -> bool {
    if hwnd.is_null() { return false; }
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if tid == 0 { return false; }
    let mut gti = GuiThreadInfo { cb_size: std::mem::size_of::<GuiThreadInfo>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(tid, &mut gti) != 0 && (gti.flags & GUI_INMOVESIZE) != 0 }
}

pub fn qpc_now_ms() -> f64 {
    let mut c = 0i64;
    unsafe { let _ = QueryPerformanceCounter(&mut c); }
    let freq = QPC_FREQ.load(Ordering::Relaxed).max(1) as f64;
    (c as f64 * 1000.0) / freq
}

pub fn ease_out_expo(t: f32) -> f32 {
    if t >= 1.0 { 1.0 } else { 1.0 - 2.0f32.powf(-10.0 * t) }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 { return 1.0; }
    let c1 = 1.42f32;
    let c3 = c1 + 1.0;
    let u = t - 1.0;
    1.0 + c3 * u * u * u + c1 * u * u
}

pub fn ease_out_quart(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u * u
}

pub fn ease_out_quint(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u * u * u
}

/// Exact Material 3 Emphasized Decelerate curve `cubic-bezier(0.05, 0.7, 0.1, 1.0)`
/// (the signature Caelestia / Quickshell animation curve: fast silky takeoff,
/// long buttery glide to rest, zero bounce/overshoot).
pub fn ease_m3_emphasized(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x <= 0.0 { return 0.0; }
    if x >= 1.0 { return 1.0; }
    let p1x = 0.05f32;
    let p1y = 0.70f32;
    let p2x = 0.10f32;
    let p2y = 1.00f32;
    let mut u = x;
    for _ in 0..6 {
        let inv = 1.0 - u;
        let bx = 3.0 * inv * inv * u * p1x + 3.0 * inv * u * u * p2x + u * u * u - x;
        let dbx = 3.0 * inv * inv * p1x + 6.0 * inv * u * (p2x - p1x) + 3.0 * u * u * (1.0 - p2x);
        if dbx.abs() < 1e-6 { break; }
        u = (u - bx / dbx).clamp(0.0, 1.0);
    }
    let inv = 1.0 - u;
    (3.0 * inv * inv * u * p1y + 3.0 * inv * u * u * p2y + u * u * u).clamp(0.0, 1.0)
}

pub fn process_image_path_by_pid(pid: u32) -> String {
    if pid == 0 { return String::new(); }
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() { return String::new(); }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut len) != 0;
        let _ = CloseHandle(hp);
        if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() }
    }
}

pub fn raw_process_image_path(hwnd: Hwnd) -> String {
    if hwnd.is_null() { return String::new(); }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid); }
    process_image_path_by_pid(pid)
}

pub fn process_image_path(hwnd: Hwnd) -> String {
    if hwnd.is_null() { return String::new(); }
    let mut parent_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut parent_pid); }
    let p = process_image_path_by_pid(parent_pid);
    if p.to_ascii_lowercase().ends_with("\\applicationframehost.exe") {
        struct UwpCtx { host_pid: u32, child_path: String }
        unsafe extern "system" fn cb(ch: Hwnd, lp: Lparam) -> Bool {
            let c = &mut *(lp as *mut UwpCtx);
            let mut cpid = 0u32;
            GetWindowThreadProcessId(ch, &mut cpid);
            if cpid != 0 && cpid != c.host_pid {
                let cp = process_image_path_by_pid(cpid);
                if !cp.is_empty() && !cp.to_ascii_lowercase().ends_with("\\applicationframehost.exe") {
                    c.child_path = cp;
                    return 0;
                }
            }
            1
        }
        let mut ctx = UwpCtx { host_pid: parent_pid, child_path: String::new() };
        unsafe { let _ = EnumChildWindows(hwnd, cb, &mut ctx as *mut UwpCtx as Lparam); }
        if !ctx.child_path.is_empty() {
            return ctx.child_path;
        }
    }
    p
}

pub fn window_class(hwnd: Hwnd) -> String {
    let mut buf = [0u16; 96];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() }
}

pub fn window_title(hwnd: Hwnd) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() }
}

pub fn is_window_cloaked(hwnd: Hwnd) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4) == 0 && cloaked != 0
    }
}

pub fn dwm_flush() {
    unsafe { let _ = DwmFlush(); }
}

pub fn set_window_cloaked(hwnd: Hwnd, cloak: bool) -> bool {
    let val: u32 = if cloak { 1 } else { 0 };
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &val as *const u32 as *const c_void, 4) == 0
    }
}

pub fn apply_rounded_corners(hwnd: Hwnd) {
    let pref = DWMWCP_ROUND;
    let none = DWMWA_COLOR_NONE;
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const u32 as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const u32 as *const c_void, 4);
    }
}

/// Check whether `hwnd`'s owning process is running elevated (TokenElevation != 0).
/// Used read-only on `EVENT_SYSTEM_FOREGROUND` to detect leaving an Admin window
/// (e.g. Terminal (Admin)) and reset any stale software modifier flags cleanly.
pub fn is_hwnd_elevated(hwnd: Hwnd) -> bool {
    is_uipi_blocked(hwnd)
}

/// Set dark DWM caption colors with a caller-supplied background COLORREF
/// (called immediately on EVENT_OBJECT_CREATE / SHOW to prevent white titlebars).
pub fn apply_dark_caption_rgb(hwnd: Hwnd, bg_rgb: u32, fg_rgb: u32) {
    if hwnd.is_null() { return; }
    let dark: i32 = 1;
    let bgr = |rgb: u32| -> u32 {
        let r = (rgb >> 16) & 0xFF;
        let g = (rgb >> 8) & 0xFF;
        let b = rgb & 0xFF;
        (b << 16) | (g << 8) | r
    };
    let cap_col = bgr(bg_rgb);
    let txt_col = bgr(fg_rgb);
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &cap_col as *const u32 as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &txt_col as *const u32 as *const c_void, 4);
    }
}

pub fn set_ws_prop(hwnd: Hwnd, ws: usize) {
    let prop = wide("CaelestiaWs");
    unsafe {
        let _ = SetPropW(hwnd, prop.as_ptr(), (ws + 1) as Handle);
    }
}

pub fn get_ws_prop(hwnd: Hwnd) -> Option<usize> {
    let prop = wide("CaelestiaWs");
    let v = unsafe { GetPropW(hwnd, prop.as_ptr()) as usize };
    if v >= 1 && v <= 16 { Some(v - 1) } else { None }
}

pub fn clear_ws_prop(hwnd: Hwnd) {
    let prop = wide("CaelestiaWs");
    unsafe {
        let _ = RemovePropW(hwnd, prop.as_ptr());
    }
}

pub fn primary_monitor_info() -> MonitorInfo {
    unsafe {
        let mon = MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MonitorInfo {
            cb_size: size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect { left: 0, top: 0, right: 1366, bottom: 768 },
            rc_work: Rect { left: 0, top: 44, right: 1366, bottom: 768 },
            dw_flags: 0,
        };
        if !mon.is_null() {
            let _ = GetMonitorInfoW(mon, &mut mi);
        }
        mi
    }
}

pub unsafe fn is_snip_overlay_hwnd(hwnd: Hwnd) -> bool {
    if hwnd.is_null() || IsWindowVisible(hwnd) == 0 || is_window_cloaked(hwnd) {
        return false;
    }
    let path = process_image_path(hwnd).to_ascii_lowercase();
    if path.ends_with("\\screenclippinghost.exe") {
        return true;
    }
    let tl = window_title(hwnd).to_ascii_lowercase();
    tl.contains("snipping tool overlay") || tl.contains("screen clipping")
}

pub fn recording_toolbar_rect() -> Option<Rect> {
    unsafe {
        let mut found: Option<Rect> = None;
        unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
            let out = &mut *(lp as *mut Option<Rect>);
            if out.is_some() { return 0; }
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || is_window_cloaked(hwnd) {
                return 1;
            }
            let t = window_title(hwnd).to_ascii_lowercase();
            if t.contains("recording toolbar") {
                let mut r = Rect::default();
                if GetWindowRect(hwnd, &mut r) != 0 && (r.right - r.left) > 0 && (r.bottom - r.top) > 0 {
                    *out = Some(r);
                }
            }
            1
        }
        let _ = EnumWindows(cb, &mut found as *mut Option<Rect> as Lparam);
        found
    }
}

/// Detect a borderless fullscreen window (e.g., browser video player) whose
/// left/right/bottom cover the monitor rect while its top was shifted down to
/// work_area.top (leaving a bar_height gap). Returns Some(monitor_rect) if so.
pub fn is_window_shifted_fullscreen(hwnd: Hwnd) -> Option<Rect> {
    if hwnd.is_null() { return None; }
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || is_caelestia_own_hwnd(hwnd) || is_window_cloaked(hwnd) {
            return None;
        }
        let cls = window_class(hwnd);
        if matches!(
            cls.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow" | "ApplicationManager_DesktopShellWindow"
        ) {
            return None;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if (style & WS_CAPTION) == WS_CAPTION {
            return None;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() { return None; }
        let mut mi = MonitorInfo { cb_size: size_of::<MonitorInfo>() as u32, rc_monitor: Rect::default(), rc_work: Rect::default(), dw_flags: 0 };
        if GetMonitorInfoW(hmon, &mut mi) == 0 { return None; }
        let m = mi.rc_monitor;
        let mut wr = Rect::default();
        if GetWindowRect(hwnd, &mut wr) == 0 { return None; }
        let mut er = wr;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut er as *mut Rect as *mut c_void, size_of::<Rect>() as u32);
        let side_ok = er.left <= m.left + 2 && er.right >= m.right - 2 && er.bottom >= m.bottom - 2;
        let shifted_top = er.top > m.top + 4 && er.top <= mi.rc_work.top + 12;
        if side_ok && shifted_top {
            Some(m)
        } else {
            None
        }
    }
}

pub fn is_true_fullscreen_hwnd(hwnd: Hwnd) -> bool {
    if hwnd.is_null() { return false; }
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || is_caelestia_own_hwnd(hwnd) || is_window_cloaked(hwnd) {
            return false;
        }
        if is_snip_overlay_hwnd(hwnd) {
            return true;
        }
        let cls = window_class(hwnd);
        if matches!(
            cls.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow" | "ApplicationManager_DesktopShellWindow"
        ) {
            return false;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() { return false; }
        let mut mi = MonitorInfo { cb_size: size_of::<MonitorInfo>() as u32, rc_monitor: Rect::default(), rc_work: Rect::default(), dw_flags: 0 };
        if GetMonitorInfoW(hmon, &mut mi) == 0 { return false; }
        let m = mi.rc_monitor;
        let mut wr = Rect::default();
        if GetWindowRect(hwnd, &mut wr) == 0 { return false; }
        let mut er = wr;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut er as *mut Rect as *mut c_void, size_of::<Rect>() as u32);
        let covers_er = er.left <= m.left + 1 && er.top <= m.top + 1 && er.right >= m.right - 1 && er.bottom >= m.bottom - 1;
        let covers_wr = wr.left <= m.left + 1 && wr.top <= m.top + 1 && wr.right >= m.right - 1 && wr.bottom >= m.bottom - 1;
        if !covers_er && !covers_wr { return false; }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION) == WS_CAPTION;
        let covers_beyond_work = mi.rc_work != mi.rc_monitor
            && (er.top < mi.rc_work.top - 4 || er.bottom > mi.rc_work.bottom + 4 || er.left < mi.rc_work.left - 4 || er.right > mi.rc_work.right + 4);
        (covers_er && (!has_caption || covers_beyond_work)) || (!has_caption && covers_wr)
    }
}

pub fn is_fullscreen_or_snip_active() -> bool {
    unsafe {
        // Strictly per-HWND: check foreground HWND (never confuse two separate
        // browser windows of the same PID, and ignore parked/inactive windows).
        let fg = GetForegroundWindow();
        if is_true_fullscreen_hwnd(fg) || is_window_shifted_fullscreen(fg).is_some() {
            return true;
        }
        unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
            if is_snip_overlay_hwnd(hwnd) {
                *(lp as *mut bool) = true;
                return 0;
            }
            1
        }
        let mut found = false;
        let _ = EnumWindows(cb, &mut found as *mut bool as Lparam);
        found
    }
}

pub fn is_caelestia_own_hwnd(hwnd: Hwnd) -> bool {
    let h = hwnd as usize;
    h != 0 && (
        h == MAIN_HWND.load(Ordering::Relaxed)
            || h == BAR_HWND.load(Ordering::Relaxed)
            || h == POPUP_HWND.load(Ordering::Relaxed)
            || h == TRAY_MENU_HWND.load(Ordering::Relaxed)
            || h == DOCK_HWND.load(Ordering::Relaxed)
            || h == SWITCHER_HWND.load(Ordering::Relaxed)
            || h == OSD_HWND.load(Ordering::Relaxed)
            || h == BORDER_HWND.load(Ordering::Relaxed)
            || h == GPU_ANIM_HWND.load(Ordering::Relaxed)
            || h == WP_TRANS_HWND.load(Ordering::Relaxed)
            || h == TRAY_PROXY_HWND.load(Ordering::Relaxed)
    )
}

/// Exact full-monitor wallpaper transition overlay bounds (zero DPI/rounding inset).
#[inline]
pub fn wallpaper_overlay_bounds(mon: Rect) -> Rect {
    Rect {
        left: mon.left,
        top: mon.top,
        right: mon.right.max(mon.left + 1),
        bottom: mon.bottom.max(mon.top + 1),
    }
}

/// Startup dock visibility state: ensures non-fullscreen startup initializes
/// `CaelestiaSideDockWnd` visible, on-screen, un-offset, and opaque on the
/// mirrored edge (`Bar = Top -> Dock = Left`, `Bar = Left -> Dock = Right`).
pub fn startup_dock_visible_state(
    dock_enabled: bool,
    is_fullscreen: bool,
    bar_pos: BarPos,
    mon: Rect,
    bar_thickness: i32,
    bar_margin: i32,
    dock_w: i32,
    dock_h: i32,
) -> (bool, Rect, f32, f32) {
    let dock_edge = mirror_dock_edge_for_bar(bar_pos);
    let w = dock_w.max(34);
    let h = dock_h.max(100);
    let min_top = if bar_pos == BarPos::Top { mon.top + bar_thickness + bar_margin + 10 } else { mon.top + 14 };
    let max_bottom = if bar_pos == BarPos::Bottom { mon.bottom - bar_thickness - bar_margin - 10 } else { mon.bottom - 14 };
    let mut y = mon.top + (mon.bottom - mon.top - h) / 2;
    if y + h > max_bottom { y = max_bottom - h; }
    if y < min_top { y = min_top; }
    let x = match dock_edge {
        BarPos::Right => {
            let right_off = if bar_pos == BarPos::Right { 48 + bar_margin * 2 } else { 6 };
            mon.right - right_off - w
        }
        BarPos::Left | BarPos::Top | BarPos::Bottom => {
            let left_off = if bar_pos == BarPos::Left { 48 + bar_margin * 2 } else { 6 };
            mon.left + left_off
        }
    };
    let rect = Rect { left: x, top: y, right: x + w, bottom: y + h };
    let show = dock_enabled && !is_fullscreen;
    (show, rect, if show { 1.0 } else { 0.0 }, 0.0)
}

pub fn insert_above_desktop_hwnd(wp_hwnd: Hwnd, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        struct Ctx { wp: Hwnd, last_app: Hwnd }
        unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
            let c = &mut *(lp as *mut Ctx);
            if hwnd == c.wp || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 { return 1; }
            let cls = window_class(hwnd);
            if cls == "Progman" || cls == "WorkerW" {
                return 0;
            }
            if !is_caelestia_own_hwnd(hwnd) && !is_window_cloaked(hwnd) {
                let mut r = Rect::default();
                if GetWindowRect(hwnd, &mut r) != 0 && (r.right - r.left) > 4 && (r.bottom - r.top) > 4 {
                    c.last_app = hwnd;
                }
            }
            1
        }
        let mut ctx = Ctx { wp: wp_hwnd, last_app: null_mut() };
        let _ = EnumWindows(cb, &mut ctx as *mut Ctx as Lparam);
        let after = if ctx.last_app.is_null() { HWND_TOP } else { ctx.last_app };
        let _ = SetWindowPos(wp_hwnd, after, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Re-anchor `WP_TRANS_HWND` strictly above `WorkerW`/`Progman` and below normal
/// windows/popups without hiding it when the wallpaper picker reopens or closes.
pub fn ensure_wp_trans_above_desktop(wp_hwnd: Hwnd, x: i32, y: i32, w: i32, h: i32) {
    if wp_hwnd.is_null() { return; }
    insert_above_desktop_hwnd(wp_hwnd, x, y, w, h);
}

pub fn hide_native_taskbar_quick() {
    unsafe {
        let proxy = TRAY_PROXY_HWND.load(Ordering::Relaxed) as Hwnd;
        let real = REAL_TRAY_HWND.load(Ordering::Relaxed) as Hwnd;
        // O(1) fast path: skip full EnumWindows scan when the native taskbar is
        // already known and hidden (cuts idle UI-thread CPU significantly).
        if !real.is_null() && real != proxy && IsWindow(real) != 0 && IsWindowVisible(real) == 0 {
            return;
        }
        unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
            let proxy = lp as Hwnd;
            if hwnd != proxy {
                let cls = window_class(hwnd);
                if cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" {
                    if cls == "Shell_TrayWnd" {
                        REAL_TRAY_HWND.store(hwnd as usize, Ordering::Relaxed);
                        // Keep Explorer's hidden Shell_TrayWnd below Caelestia's proxy in Z-order
                        // so FindWindowW("Shell_TrayWnd") hits Caelestia's tray proxy first!
                        let _ = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    if IsWindowVisible(hwnd) != 0 {
                        let mut abd = AppBarData {
                            cb_size: size_of::<AppBarData>() as u32,
                            h_wnd: hwnd,
                            u_callback_message: 0,
                            u_edge: ABE_BOTTOM,
                            rc: Rect::default(),
                            l_param: 1, // ABS_AUTOHIDE
                        };
                        let _ = SHAppBarMessage(0x0000_000A /* ABM_SETSTATE */, &mut abd);
                        let _ = ShowWindowAsync(hwnd, SW_HIDE);
                    }
                }
            }
            1
        }
        let _ = EnumWindows(cb, proxy as Lparam);
        if !proxy.is_null() {
            let _ = SetWindowPos(proxy, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

pub fn set_hollow_border_region(hwnd: Hwnd, w: i32, h: i32, thickness: i32, radius: i32) {
    if hwnd.is_null() || w <= thickness * 2 || h <= thickness * 2 { return; }
    unsafe {
        let r_out = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
        let r_in = CreateRoundRectRgn(thickness, thickness, w + 1 - thickness, h + 1 - thickness, (radius - 2).max(2) * 2, (radius - 2).max(2) * 2);
        let r_ring = CreateRoundRectRgn(0, 0, 1, 1, 1, 1);
        if !r_out.is_null() && !r_in.is_null() && !r_ring.is_null() {
            let _ = CombineRgn(r_ring, r_out, r_in, 4 /* RGN_DIFF */);
            let _ = SetWindowRgn(hwnd, r_ring, 1);
        }
        if !r_out.is_null() { let _ = DeleteObject(r_out); }
        if !r_in.is_null() { let _ = DeleteObject(r_in); }
    }
}

pub fn set_window_round_rgn(hwnd: Hwnd, w: i32, h: i32, radius: i32) {
    if hwnd.is_null() || w <= 16 || h <= 16 { return; }
    unsafe {
        let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
        if !rgn.is_null() {
            let _ = SetWindowRgn(hwnd, rgn, 1);
        }
    }
}

pub fn virtual_screen_right() -> i32 {
    unsafe {
        let x = GetSystemMetrics(76 /* SM_XVIRTUALSCREEN */);
        let w = GetSystemMetrics(78 /* SM_CXVIRTUALSCREEN */);
        (x + w).max(1920)
    }
}

pub fn is_uipi_blocked(hwnd: Hwnd) -> bool {
    if hwnd.is_null() { return true; }
    unsafe { PostMessageW(hwnd, 0, 0, 0) == 0 && GetLastError() == 5 }
}

pub fn shell_open(target: &str) {
    let t = wide(target);
    let op = wide("open");
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = ShellExecuteW(null_mut(), op.as_ptr(), t.as_ptr(), null(), null(), 1);
    }
}

pub fn bring_hwnd_to_front(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    unsafe {
        if IsWindow(hwnd) == 0 { return; }
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() { GetWindowThreadProcessId(fg, null_mut()) } else { 0 };
        let cur_tid = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
}

pub fn find_existing_exe_hwnd(exe_suffix_lower: &str) -> Option<Hwnd> {
    struct Ctx<'a> {
        suffix: &'a str,
        found: Option<Hwnd>,
    }
    unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
        let ctx = &mut *(lp as *mut Ctx<'_>);
        if ctx.found.is_some() { return 0; }
        if IsWindow(hwnd) == 0 || is_caelestia_own_hwnd(hwnd) { return 1; }
        if IsWindowVisible(hwnd) == 0 && IsIconic(hwnd) == 0 { return 1; }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if (style & WS_CHILD) != 0 { return 1; }
        if GetWindowTextLengthW(hwnd) == 0 { return 1; }
        let p = process_image_path(hwnd).to_ascii_lowercase();
        if p.ends_with(ctx.suffix) {
            ctx.found = Some(hwnd);
            return 0;
        }
        1
    }
    let mut ctx = Ctx { suffix: exe_suffix_lower, found: None };
    unsafe { let _ = EnumWindows(cb, &mut ctx as *mut Ctx<'_> as Lparam); }
    ctx.found
}

/// Returns true only for ephemeral capture overlays (ScreenClippingHost,
/// Recording toolbar, snip region selector), NOT the main Snipping Tool
/// viewer/editor window (which should be clamped inside work_area).
#[inline]
pub fn is_ephemeral_capture_overlay(exe_low: &str, cls_low: &str, t_low: &str) -> bool {
    exe_low == "screenclippinghost.exe"
        || cls_low.starts_with("microsoft.screen")
        || t_low.contains("recording toolbar")
        || t_low.contains("snipping tool overlay")
        || t_low.contains("screen clipping")
        || t_low.contains("screenclip")
}
#[inline]
pub fn point_in_window_rect(mx: i32, my: i32, w: i32, h: i32) -> bool {
    w > 0 && h > 0 && mx >= 0 && my >= 0 && mx < w && my < h
}

/// Pure classification helper: true for Win32 dialogs, resizable file pickers
/// (#32770 / IFileDialog), owned modal/popup windows, and non-resizable utility
/// popups that must float above maximized/tiled parent windows rather than
/// getting tiled behind them.
pub fn is_dialog_or_picker_window(cls: &str, style: u32, has_owner: bool, title: &str) -> bool {
    if cls == "#32770" {
        return true;
    }
    if has_owner {
        return true;
    }
    let tlow = title.to_ascii_lowercase();
    let is_popup = (style & WS_POPUP) != 0;
    let is_fixed_popup = is_popup && (style & WS_THICKFRAME) == 0 && (style & WS_MAXIMIZEBOX) == 0;
    if is_fixed_popup && !tlow.is_empty() {
        return true;
    }
    if is_popup && (tlow.contains("open") || tlow.contains("save as") || tlow.contains("select file") || tlow.contains("choose file") || tlow.contains("upload") || tlow.contains("attach") || tlow.contains("splash")) {
        return true;
    }
    false
}

pub fn spawn_hidden(exe: &str, args: &[&str]) {
    let _ = Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW).spawn();
}

pub fn spawn_ps_hidden(script: &str) {
    spawn_hidden("powershell.exe", &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script]);
}

pub fn launch_alacritty(admin: bool) {
    let tcfg = crate::config::get_config_snapshot().terminal;
    let prog = tcfg.program.trim();
    let default_ala = r"C:\Program Files\Alacritty\alacritty.exe";
    let exe_str = if !prog.is_empty() && prog != "alacritty.exe" && std::path::Path::new(prog).exists() {
        prog
    } else if std::path::Path::new(default_ala).exists() {
        default_ala
    } else if !prog.is_empty() {
        prog
    } else {
        "alacritty.exe"
    };
    let ff_env = if tcfg.fastfetch { "1" } else { "0" };
    let home = env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    if admin {
        let op = wide("runas");
        let f = wide(exe_str);
        let dir = wide(&home);
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), dir.as_ptr(), 1);
        }
    } else {
        unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
        let _ = Command::new(exe_str)
            .current_dir(&home)
            .env("CAELESTIA_FASTFETCH", ff_env)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

#[derive(Copy, Clone)]
pub struct Palette {
    pub primary: u32,
    pub on_primary: u32,
    pub secondary: u32,
    pub tertiary: u32,
    pub muted: u32,
    pub fg: u32,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            primary: 0x0084_D2E5,
            on_primary: 0x0000_363F,
            secondary: 0x00B2_CBD2,
            tertiary: 0x00BE_C5EB,
            muted: 0x003F_484B,
            fg: 0x00DE_E3E5,
        }
    }
}

fn json_str(raw: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let idx = raw.find(&pat)?;
    let rest = &raw[idx + pat.len()..];
    let col = rest.find(':')?;
    let val = rest[col + 1..].trim_start();
    if let Some(s) = val.strip_prefix('"') {
        let end = s.find('"')?;
        return Some(s[..end].to_string());
    }
    None
}

fn parse_hex_rgb(s: &str, def: u32) -> u32 {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() == 6 {
        u32::from_str_radix(clean, 16).unwrap_or(def)
    } else {
        def
    }
}

pub fn config_dir() -> PathBuf {
    let home = env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config")
}

pub fn read_palette() -> Palette {
    let mut p = Palette::default();
    if let Ok(raw) = fs::read_to_string(config_dir().join("caelestia-palette.json")) {
        if let Some(v) = json_str(&raw, "primary") { p.primary = parse_hex_rgb(&v, p.primary); }
        if let Some(v) = json_str(&raw, "onPrimary") { p.on_primary = parse_hex_rgb(&v, p.on_primary); }
        if let Some(v) = json_str(&raw, "secondary") { p.secondary = parse_hex_rgb(&v, p.secondary); }
        if let Some(v) = json_str(&raw, "tertiary") { p.tertiary = parse_hex_rgb(&v, p.tertiary); }
        if let Some(v) = json_str(&raw, "muted") { p.muted = parse_hex_rgb(&v, p.muted); }
        if let Some(v) = json_str(&raw, "fg") { p.fg = parse_hex_rgb(&v, p.fg); }
    }
    p
}

#[derive(Copy, Clone, Eq, PartialEq)]
#[derive(Debug)]
pub enum BarPos {
    Top,
    Bottom,
    Left,
    Right,
}

impl BarPos {
    pub fn as_str(&self) -> &'static str {
        match self {
            BarPos::Top => "top",
            BarPos::Bottom => "bottom",
            BarPos::Left => "left",
            BarPos::Right => "right",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bottom" => BarPos::Bottom,
            "left" => BarPos::Left,
            "right" => BarPos::Right,
            _ => BarPos::Top,
        }
    }
    pub fn is_vert(&self) -> bool {
        matches!(self, BarPos::Left | BarPos::Right)
    }
}

#[derive(Clone)]
pub struct BarConfig {
    pub position: BarPos,
    pub dock_edge: BarPos,
    pub thickness: i32,
    pub outer_margin: i32,
    pub pill_radius: i32,
    pub enable_animations: bool,
    pub clock_12h: bool,
    pub show_tray: bool,
    pub show_media: bool,
    pub show_network: bool,
    pub show_bluetooth: bool,
    pub show_volume: bool,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            position: BarPos::Top,
            dock_edge: BarPos::Left,
            thickness: 34,
            outer_margin: 5,
            pill_radius: 14,
            enable_animations: true,
            clock_12h: true,
            show_tray: true,
            show_media: true,
            show_network: true,
            show_bluetooth: true,
            show_volume: true,
        }
    }
}

pub fn load_legacy_bar_json() -> BarConfig {
    let mut c = BarConfig::default();
    if let Ok(raw) = fs::read_to_string(config_dir().join("caelestia-bar.json")) {
        if let Some(pos) = json_str(&raw, "position") { c.position = BarPos::from_str(&pos); }
        for (k, tgt) in [("thickness", &mut c.thickness), ("outer_margin", &mut c.outer_margin), ("pill_radius", &mut c.pill_radius)] {
            let pat = format!("\"{}\"", k);
            if let Some(idx) = raw.find(&pat) {
                if let Some(col) = raw[idx + pat.len()..].find(':') {
                    let num: String = raw[idx + pat.len() + col + 1..].trim_start().chars().take_while(|ch| ch.is_ascii_digit()).collect();
                    if let Ok(v) = num.parse::<i32>() { *tgt = v; }
                }
            }
        }
        if let Some(idx) = raw.find("\"enable_animations\"") {
            if let Some(col) = raw[idx + 19..].find(':') {
                let tail = raw[idx + 19 + col + 1..].trim_start();
                if tail.starts_with("false") {
                    c.enable_animations = false;
                }
            }
        }
    }
    c.thickness = c.thickness.clamp(28, 44);
    c.outer_margin = c.outer_margin.clamp(0, 14);
    c.pill_radius = c.pill_radius.clamp(6, 18);
    c
}

pub fn load_config() -> BarConfig {
    crate::config::get_config_snapshot().bar
}

pub fn save_config(c: &BarConfig) {
    let mut full = crate::config::get_config_snapshot();
    full.bar = c.clone();
    full.animations.enabled = c.enable_animations;
    crate::config::save_live_config(&full);
}

// ========================================================================
// Canonical window classification (capture exclusion, focus border, dock,
// switcher, top-bar pill). One helper reused by every subsystem.
// ========================================================================

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WinClassKind {
    Managed,     // normal app window: tiling, border, dock, bar-pill eligible
    Excluded,    // capture/tool/system overlay: never manage or list
    DesktopShell, // Progman/WorkerW desktop windows: "Desktop" pill
}

impl Default for WinClassKind {
    fn default() -> Self { Self::Managed }
}

#[derive(Clone, Debug, Default)]
pub struct WindowClassification {
    pub kind: WinClassKind,
    pub cls: String,
    pub exe: String,
    pub title: String,
}

pub fn classify_window(hwnd: Hwnd) -> WindowClassification {
    let mut out = WindowClassification::default();
    if hwnd.is_null() {
        out.kind = WinClassKind::Excluded;
        return out;
    }
    unsafe {
        if IsWindow(hwnd) == 0 {
            out.kind = WinClassKind::Excluded;
            return out;
        }
        out.cls = window_class(hwnd);
        out.title = window_title(hwnd);
        out.exe = process_image_path(hwnd);
    }
    let cls_low = out.cls.to_ascii_lowercase();
    let exe_low = Path::new(&out.exe)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let t_low = out.title.to_ascii_lowercase();

    // Caelestia's own overlay HWNDs are never managed.
    if is_caelestia_own_hwnd(hwnd) {
        out.kind = WinClassKind::Excluded;
        return out;
    }

    // Ephemeral capture overlays only (Recording toolbar, ScreenClippingHost,
    // snip region selector). Main Snipping Tool editor/viewer window stays
    // Managed so it clamps cleanly inside work_area below top bar & beside dock.
    if is_ephemeral_capture_overlay(&exe_low, &cls_low, &t_low) {
        out.kind = WinClassKind::Excluded;
        return out;
    }

    // Desktop shell windows are classified separately from Excluded overlays.
    if cls_low == "progman" || cls_low == "workerw" {
        out.kind = WinClassKind::DesktopShell;
        return out;
    }

    // System shells & desktop infrastructure.
    if matches!(
        cls_low.as_str(),
        "shell_traywnd" | "shell_secondarytraywnd" | "#32768"
            | "tooltips_class32" | "notifyiconoverflowwindow"
            | "toplevelwindowforoverflowxamlisland" | "tasklistthumbnailwnd"
            | "multitaskingviewframe" | "foregroundstaging"
            | "applicationmanager_desktopshellwindow"
            | "xaml_windowedpopupclass" | "chrome_renderwidgethosthwnd"
            | "windows.ui.composition.desktopwindowcontentbridge"
    ) || cls_low.starts_with("ime")
        || cls_low.contains("cand")
        || cls_low.starts_with("dde")
        || cls_low.starts_with("msctf")
        || cls_low.starts_with("caelestia")
    {
        out.kind = WinClassKind::Excluded;
        return out;
    }
    out
}

/// Mirror rule for the dock opposite the bar. `dock_edge != bar_edge` is
/// enforced by construction: T/B/R -> L, L -> R.
#[inline]
pub fn mirror_dock_edge_for_bar(bar_edge: BarPos) -> BarPos {
    match bar_edge {
        BarPos::Left => BarPos::Right,
        BarPos::Right | BarPos::Top | BarPos::Bottom => BarPos::Left,
    }
}

/// Call after loading/switching bar position to guarantee `dock_edge != bar_edge`.
#[inline]
pub fn enforce_dock_edge(bar: &mut BarConfig) {
    if bar.dock_edge == bar.position {
        bar.dock_edge = mirror_dock_edge_for_bar(bar.position);
    }
}

#[derive(Clone, Copy)]
pub struct ShellLayout {
    pub bar_edge: BarPos,
    pub dock_edge: BarPos,
    pub bar_rect: Rect,
    pub dock_rect: Rect,
    pub work_area: Rect,
    pub inset_left: i32,
    pub inset_top: i32,
    pub inset_right: i32,
    pub inset_bottom: i32,
    pub slide_dx: i32, // -x when the dock is on the Left, +x when on the Right
}

/// Pure shell-layout resolver. Given the bar edge and monitor/dpi geometry,
/// compute bar/dock rects, work-area insets, the dock slide vector, and the
/// dock-toolbar mirror edge. No side effects: no window mutation, no appbar
/// calls. `dpi_scale` scales physical dock/bar sizes; pass 1.0 when the
/// monitor rect is already in physical pixels.
pub fn resolve_shell_layout(
    bar_edge: BarPos,
    monitor_rect: Rect,
    dpi_scale: f32,
    bar_thickness: i32,
    bar_margin: i32,
    dock_width: i32,
    dock_height: i32,
) -> ShellLayout {
    let dpi = dpi_scale.max(1.0);
    let m = monitor_rect;
    let mw = (m.right - m.left).max(1);
    let mh = (m.bottom - m.top).max(1);
    let h_res = ((bar_thickness as f32) * dpi) as i32 + bar_margin * 2;
    let v_res = (48.0_f32 * dpi) as i32 + bar_margin * 2;
    let dock_w = (((dock_width as f32) * dpi) as i32).max(1);
    let dock_h = (((dock_height as f32) * dpi) as i32).max(1);

    let dock_edge = mirror_dock_edge_for_bar(bar_edge);
    let slide_dx = match dock_edge {
        BarPos::Left => -1i32,
        BarPos::Right => 1i32,
        BarPos::Top | BarPos::Bottom => 0,
    };

    // Bar rect
    let (bar_x, bar_y, bar_w, bar_h) = match bar_edge {
        BarPos::Top => (m.left + bar_margin, m.top + bar_margin, (mw - bar_margin * 4).max(400), h_res),
        BarPos::Bottom => (m.left + bar_margin, m.bottom - bar_margin - h_res, (mw - bar_margin * 4).max(400), h_res),
        BarPos::Left => (m.left + bar_margin, m.top + bar_margin, v_res, (mh - bar_margin * 2).max(400)),
        BarPos::Right => (m.right - bar_margin - v_res, m.top + bar_margin, v_res, (mh - bar_margin * 2).max(400)),
    };
    let bar_rect = Rect { left: bar_x, top: bar_y, right: bar_x + bar_w, bottom: bar_y + bar_h };

    // Dock rect (anchored on its edge, sliding inward from that edge)
    let (dock_x, dock_y, dock_w2, dock_h2) = match dock_edge {
        BarPos::Left => (m.left + bar_margin, m.top + bar_margin, dock_w, dock_h.min(mh.max(1)).clamp(200, mh)),
        BarPos::Right => (m.right - bar_margin - dock_w, m.top + bar_margin, dock_w, dock_h.min(mh.max(1)).clamp(200, mh)),
        BarPos::Top => (m.left + bar_margin, m.top + bar_margin, dock_w.clamp(200, mw.max(1)), dock_h),
        BarPos::Bottom => (m.left + bar_margin, m.bottom - bar_margin - dock_h, dock_w.clamp(200, mw.max(1)), dock_h),
    };
    let dock_rect = Rect { left: dock_x, top: dock_y, right: dock_x + dock_w2, bottom: dock_y + dock_h2 };

    // Work area = monitor minus bar edge inset and dock edge inset
    let mut wa = Rect { left: m.left, top: m.top, right: m.right, bottom: m.bottom };
    let (mut il, mut it, mut ir, mut ib) = (0i32, 0i32, 0i32, 0i32);
    match bar_edge {
        BarPos::Top => { it = h_res; wa.top = m.top + h_res; }
        BarPos::Bottom => { ib = h_res; wa.bottom = m.bottom - h_res; }
        BarPos::Left => { il = v_res; wa.left = m.left + v_res; }
        BarPos::Right => { ir = v_res; wa.right = m.right - v_res; }
    }
    match dock_edge {
        BarPos::Left => { il = il.max(dock_w); wa.left = wa.left.max(m.left + dock_w); }
        BarPos::Right => { ir = ir.max(dock_w); wa.right = wa.right.min(m.right - dock_w); }
        BarPos::Top => { it = it.max(dock_h); wa.top = wa.top.max(m.top + dock_h); }
        BarPos::Bottom => { ib = ib.max(dock_h); wa.bottom = wa.bottom.min(m.bottom - dock_h); }
    }

    ShellLayout { bar_edge, dock_edge, bar_rect, dock_rect, work_area: wa, inset_left: il, inset_top: it, inset_right: ir, inset_bottom: ib, slide_dx }
}

// ========================================================================
// Core Audio / MMDevice COM bindings (raw vtable, mirrors sys.rs style)
// ========================================================================

pub const CLSCTX_ALL: u32 = 23;

pub const DEVICE_STATE_ACTIVE: u32 = 0x00000001;
pub const DEVICE_STATE_DISABLED: u32 = 0x00000002;
pub const DEVICE_STATE_NOTPRESENT: u32 = 0x00000004;
pub const DEVICE_STATE_UNPLUGGED: u32 = 0x00000008;

// EDataFlow enum: eRender = 0, eCapture = 1, eAll = 2
pub const EDATA_FLOW_E_RENDER: u32 = 0;
pub const EDATA_FLOW_E_CAPTURE: u32 = 1;
pub const EDATA_FLOW_E_ALL: u32 = 2;

// ERole enum: eConsole = 0, eMultimedia = 1, eCommunications = 2
pub const ER_E_CONSOLE: u32 = 0;
pub const ER_E_MULTIMEDIA: u32 = 1;
pub const ER_E_COMMUNICATIONS: u32 = 2;

// Failure HRESULTs that trigger endpoint re-acquisition.
pub const AUDCLNT_E_DEVICE_INVALIDATED: Hresult = 0x88890008u32 as i32;
pub const RPC_E_DISCONNECTED: Hresult = 0x80010108u32 as i32;

// CLSID_MMDeviceEnumerator = {BCDE0395-E52F-467C-8E3D-C4579291692E}
pub const CLSID_MMDEV_ENUM: Guid = make_guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
// IID_IMMDeviceEnumerator = {A95664D2-9614-4F35-A746-DE8DB63617E6}
pub const IID_IMMDEV_ENUM: Guid = make_guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
// IID_IAudioEndpointVolume = {5CDF2C82-841E-4546-9722-0CF74078229A}
pub const IID_IAUDIO_END_VOL: Guid = make_guid(0x5CDF2C82, 0x841E, 0x4546, [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A]);
// IID_IMMNotificationClient = {7991EEC9-7E89-4D89-84C8-1C619606008F}
pub const IID_IMM_NOTIF_CLIENT: Guid = make_guid(0x7991EEC9, 0x7E89, 0x4D89, [0x84, 0xC8, 0x1C, 0x61, 0x96, 0x06, 0x00, 0x8F]);
// CLSID_CPolicyConfigClient = {870AF99C-171D-4F9E-AF0D-E63DF40C2BC9}
pub const CLSID_POLICY_CONFIG: Guid = make_guid(0x870AF99C, 0x171D, 0x4F9E, [0xAF, 0x0D, 0xE6, 0x3D, 0xF4, 0x0C, 0x2B, 0xC9]);
// IID_IPolicyConfig = {F8679F50-850A-41CF-9C72-430F290290C8}
pub const IID_IPOLICY_CONFIG: Guid = make_guid(0xF8679F50, 0x850A, 0x41CF, [0x9C, 0x72, 0x43, 0x0F, 0x29, 0x02, 0x90, 0xC8]);
// IID_IAudioEndpointVolumeCallback
pub const IID_AEPV_CALLBACK: Guid = make_guid(0x657804FA, 0xD6AD, 0x4492, [0xAE, 0x14, 0x22, 0x47, 0xD9, 0xE7, 0x7D, 0x48]);

// IMMDeviceEnumerator vtable offsets (IUnknown = 0..2)
// 3: EnumAudioEndpoints, 4: GetDefaultAudioEndpoint, 5: GetDevice,
// 6: RegisterEndpointNotificationCallback, 7: UnregisterEndpointNotificationCallback
pub const IMMDEV_ENUM_REGISTER_CALLBACK: usize = 6;
pub const IMMDEV_ENUM_UNREGISTER_CALLBACK: usize = 7;

// IMMDeviceCollection vtable offsets (IUnknown = 0..2)
// 3: GetCount, 4: Item
pub const IMMDEV_COLL_GET_COUNT: usize = 3;
pub const IMMDEV_COLL_ITEM: usize = 4;

// IMMDevice vtable offsets (IUnknown = 0..2)
// 3: Activate, 4: OpenPropertyStore, 5: GetId, 6: GetState
pub const IMMDEV_OPEN_PROP_STORE: usize = 4;
pub const IMMDEV_GET_ID: usize = 5;
pub const IMMDEV_GET_STATE: usize = 6;

// IAudioEndpointVolume vtable offsets (IUnknown = 0..2)
// 3: RegisterControlChangeNotify, 4: UnregisterControlChangeNotify,
// 5: GetChannelCount, 6: SetMasterVolumeLevel, 7: SetMasterVolumeLevelScalar,
// 8: GetMasterVolumeLevel, 9: GetMasterVolumeLevelScalar,
// 10: SetChannelVolumeLevel, 11: SetChannelVolumeLevelScalar,
// 12: GetChannelVolumeLevel, 13: GetChannelVolumeLevelScalar,
// 14: SetMute, 15: GetMute
pub const AEPV_REGISTER_CALLBACK: usize = 3;
pub const AEPV_UNREGISTER_CALLBACK: usize = 4;
pub const AEPV_SET_MASTER_VOL_SCALAR: usize = 7;
pub const AEPV_GET_MASTER_VOL_SCALAR: usize = 9;
pub const AEPV_SET_MUTE: usize = 14;
pub const AEPV_GET_MUTE: usize = 15;

// IPolicyConfig vtable offset (IUnknown = 0..2, 10 preceding methods = 3..12)
pub const IPOLICY_CONFIG_SET_DEFAULT_ENDPOINT: usize = 13;

// IPropertyStore vtable offsets (IUnknown = 0..2)
// 3: GetCount, 4: GetAt, 5: GetValue
pub const IPROP_STORE_GET_VALUE: usize = 5;

// PKEY_Device_FriendlyName = {A45C254E-DF1C-4EFD-8020-67D146A850E0}, pid 14
pub const PKEY_DEVICE_FRIENDLYNAME_FMTID: Guid =
    make_guid(0xA45C254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
pub const PKEY_DEVICE_FRIENDLYNAME_PID: u32 = 14;

// ========================================================================
// WLAN (wlanapi.dll) constants and structures
// ========================================================================

pub const WLAN_INTERFACE_STATE_NOT_READY: u32 = 0;
pub const WLAN_INTERFACE_STATE_CONNECTED: u32 = 1;
pub const WLAN_INTERFACE_STATE_ADHOC_NETWORK_FORMED: u32 = 2;
pub const WLAN_INTERFACE_STATE_DISCONNECTING: u32 = 3;
pub const WLAN_INTERFACE_STATE_DISCONNECTED: u32 = 4;
pub const WLAN_INTERFACE_STATE_ASSOCIATING: u32 = 5;
pub const WLAN_INTERFACE_STATE_DISCOVERING: u32 = 6;
pub const WLAN_INTERFACE_STATE_AUTHENTICATING: u32 = 7;

pub const WLAN_CONNECTION_MODE_PROFILE: u32 = 0;
pub const WLAN_CONNECTION_MODE_TEMPORARY: u32 = 1;
pub const WLAN_CONNECTION_MODE_SECURED: u32 = 2;
pub const WLAN_CONNECTION_MODE_AUTO: u32 = 3;
pub const WLAN_CONNECTION_MODE_DISCOVER_PREVIEW: u32 = 4;
pub const WLAN_CONNECTION_MODE_INVALID: u32 = 5;

pub const WLAN_REASON_CODE_SUCCESS: u32 = 0;

pub const WLAN_AVAILABLE_NETWORK_CONNECTED: u32 = 1;
pub const WLAN_AVAILABLE_NETWORK_HAS_PROFILE: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanInterfaceInfo {
    pub guid: Guid,
    pub description: [u16; 256],
    pub state: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanAvailableNetwork {
    pub profile_name: [u16; 256],
    pub dot11_ssid: crate::sys::Dot11Ssid,
    pub dot11_bss_type: u32,
    pub number_of_bssids: u32,
    pub network_connectable: i32,
    pub wlan_not_reason_code: u32,
    pub number_of_phy_types: u32,
    pub dot11_phy_types: [u32; 8],
    pub more_phy_types: i32,
    pub wlan_signal_quality: u32,
    pub security_enabled: i32,
    pub dot11_default_auth_algorithm: u32,
    pub dot11_default_cipher_algorithm: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[link(name = "wlanapi")]
extern "system" {
    fn WlanDeleteProfile(ch: Handle, guid: *const Guid, profile_name: *const u16, res: *mut c_void) -> u32;
}

// ========================================================================
// Bluetooth (BluetoothAPIs.dll)
// ========================================================================

#[link(name = "BluetoothAPIs")]
extern "system" {
    pub fn BluetoothRemoveDevice(address: *const u64) -> u32;
}

// ========================================================================
// Unit tests for pure shell-layout logic
// ========================================================================
/// Pure classifier for Windows 10 (`NativeHWNDHost`) and Windows 11 24H2
/// (`XamlExplorerHostIslandWindow` via `Windows.Internal.HardwareConfirmator.dll`)
/// native volume/brightness OSD flyout windows.
///
/// Strictly bounds-checks size so larger Explorer XAML islands (Alt+Tab, Task View,
/// Win+Z Snap Layouts) are NEVER suppressed.
#[inline]
pub fn is_native_osd_window(cls: &str, proc_path_lower: &str, rect: Rect) -> bool {
    if !proc_path_lower.ends_with("\\explorer.exe") {
        return false;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    match cls {
        "NativeHWNDHost" => w > 30 && w < 360 && h > 30 && h < 220,
        "XamlExplorerHostIslandWindow" => (80..=480).contains(&w) && (24..=220).contains(&h),
        _ => false,
    }
}

/// Pure guard: if Explorer reuses `XamlExplorerHostIslandWindow` at a large size
/// (e.g. Alt+Tab / Task View / Snap Layouts), make sure it is uncloaked.
#[inline]
pub fn should_uncloak_large_explorer_island(cls: &str, rect: Rect) -> bool {
    if cls != "XamlExplorerHostIslandWindow" {
        return false;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    w > 480 || h > 220
}

/// Suppresses any currently visible/pending native Windows volume/brightness OSD
/// flyout (`XamlExplorerHostIslandWindow` / `NativeHWNDHost`) owned by `explorer.exe`.
pub fn suppress_native_osd_windows() {
    for cls_name in ["XamlExplorerHostIslandWindow", "NativeHWNDHost"] {
        let cls_w = wide(cls_name);
        unsafe {
            let mut h = FindWindowExW(null_mut(), null_mut(), cls_w.as_ptr(), null());
            let mut hops = 0u32;
            while !h.is_null() && hops < 32 {
                hops += 1;
                let mut r = Rect::default();
                if GetWindowRect(h, &mut r) != 0 {
                    let p = process_image_path(h).to_ascii_lowercase();
                    if is_native_osd_window(cls_name, &p, r) {
                        let _ = set_window_cloaked(h, true);
                        let _ = ShowWindowAsync(h, SW_HIDE);
                    } else if should_uncloak_large_explorer_island(cls_name, r) && is_window_cloaked(h) {
                        let _ = set_window_cloaked(h, false);
                    }
                }
                h = FindWindowExW(null_mut(), h, cls_w.as_ptr(), null());
            }
        }
    }
}

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Locate_DevNodeW(pdn_dev_inst: *mut u32, p_device_id: *const u16, ul_flags: u32) -> u32;
    fn CM_Reenumerate_DevNode(dn_dev_inst: u32, ul_flags: u32) -> u32;
}

static PNP_RESCAN_INFLIGHT: AtomicBool = AtomicBool::new(false);

/// Pure check: returns true if the cursor clip rect is smaller than the virtual
/// screen (e.g., left trapped by a crashed game, UAC switch, or stuck popup).
#[inline]
pub fn is_cursor_clip_stuck(clip: Rect, vscreen: Rect) -> bool {
    let cw = (clip.right - clip.left).max(0);
    let ch = (clip.bottom - clip.top).max(0);
    let vw = (vscreen.right - vscreen.left).max(1);
    let vh = (vscreen.bottom - vscreen.top).max(1);
    cw < vw || ch < vh
}

/// Immediately releases any stuck mouse capture and removes any restrictive
/// `ClipCursor` trap (safe on UI thread, zero locks/I/O).
pub fn recover_mouse_input() {
    unsafe {
        let _ = ReleaseCapture();
        let _ = ClipCursor(null());
    }
}

/// Triggers a lightweight, non-blocking native `cfgmgr32.dll` PnP device
/// re-enumeration on a worker thread (zero PowerShell, zero console flash) so
/// Windows re-discovers sleeping/phantom USB or BLE HID mice cleanly.
pub fn spawn_pnp_hid_rescan() {
    if PNP_RESCAN_INFLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("caelestia-pnp".into())
        .spawn(|| {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    PNP_RESCAN_INFLIGHT.store(false, Ordering::Release);
                }
            }
            let _g = Guard;
            unsafe {
                let mut root_inst = 0u32;
                if CM_Locate_DevNodeW(&mut root_inst, null(), 0 /* CM_LOCATE_DEVNODE_NORMAL */) == 0 {
                    let _ = CM_Reenumerate_DevNode(root_inst, 0 /* CM_REENUMERATE_NORMAL */);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_dock_edge_for_bar_tests() {
        // T/B/R -> L, L -> R
        assert_eq!(mirror_dock_edge_for_bar(BarPos::Top), BarPos::Left);
        assert_eq!(mirror_dock_edge_for_bar(BarPos::Bottom), BarPos::Left);
        assert_eq!(mirror_dock_edge_for_bar(BarPos::Right), BarPos::Left);
        assert_eq!(mirror_dock_edge_for_bar(BarPos::Left), BarPos::Right);
    }

    #[test]
    fn enforce_dock_edge_tests() {
        // When dock_edge != position, no change
        let mut bar = BarConfig { position: BarPos::Top, dock_edge: BarPos::Left, ..Default::default() };
        enforce_dock_edge(&mut bar);
        assert_eq!(bar.dock_edge, BarPos::Left);

        // When dock_edge == position, mirror
        let mut bar = BarConfig { position: BarPos::Top, dock_edge: BarPos::Top, ..Default::default() };
        enforce_dock_edge(&mut bar);
        assert_eq!(bar.dock_edge, BarPos::Left);

        let mut bar = BarConfig { position: BarPos::Left, dock_edge: BarPos::Left, ..Default::default() };
        enforce_dock_edge(&mut bar);
        assert_eq!(bar.dock_edge, BarPos::Right);
    }

    #[test]
    fn resolve_shell_layout_tests() {
        let monitor = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };

        // Bar = Top -> Dock = Left
        let layout = resolve_shell_layout(BarPos::Top, monitor, 1.0, 34, 5, 34, 400);
        assert_eq!(layout.bar_edge, BarPos::Top);
        assert_eq!(layout.dock_edge, BarPos::Left);
        assert_eq!(layout.slide_dx, -1);

        // Bar = Bottom -> Dock = Left
        let layout = resolve_shell_layout(BarPos::Bottom, monitor, 1.0, 34, 5, 34, 400);
        assert_eq!(layout.bar_edge, BarPos::Bottom);
        assert_eq!(layout.dock_edge, BarPos::Left);
        assert_eq!(layout.slide_dx, -1);

        // Bar = Left -> Dock = Right
        let layout = resolve_shell_layout(BarPos::Left, monitor, 1.0, 34, 5, 34, 400);
        assert_eq!(layout.bar_edge, BarPos::Left);
        assert_eq!(layout.dock_edge, BarPos::Right);
        assert_eq!(layout.slide_dx, 1);

        // Bar = Right -> Dock = Left
        let layout = resolve_shell_layout(BarPos::Right, monitor, 1.0, 34, 5, 34, 400);
        assert_eq!(layout.bar_edge, BarPos::Right);
        assert_eq!(layout.dock_edge, BarPos::Left);
        assert_eq!(layout.slide_dx, -1);

        // Dock edge != bar edge always
        for bar_edge in [BarPos::Top, BarPos::Bottom, BarPos::Left, BarPos::Right] {
            let layout = resolve_shell_layout(bar_edge, monitor, 1.0, 34, 5, 34, 400);
            assert_ne!(layout.dock_edge, layout.bar_edge, "dock_edge must differ from bar_edge for {:?}", bar_edge);
        }

        // Work-area excludes bar edge and dock edge
        let layout = resolve_shell_layout(BarPos::Top, monitor, 1.0, 34, 5, 34, 400);
        assert_eq!(layout.inset_top, 34 + 10); // h_res + margin*2... actually h_res = 34+10 = 44
        assert!(layout.work_area.top > monitor.top);
        assert!(layout.work_area.left > monitor.left); // dock on left

        let layout = resolve_shell_layout(BarPos::Bottom, monitor, 1.0, 34, 5, 34, 400);
        assert!(layout.work_area.bottom < monitor.bottom);

        let layout = resolve_shell_layout(BarPos::Left, monitor, 1.0, 34, 5, 34, 400);
        assert!(layout.work_area.left > monitor.left);
    }

    #[test]
    fn point_in_window_rect_tests() {
        assert!(point_in_window_rect(0, 0, 100, 40));
        assert!(point_in_window_rect(99, 39, 100, 40));
        assert!(!point_in_window_rect(-1, 0, 100, 40));
        assert!(!point_in_window_rect(0, -1, 100, 40));
        assert!(!point_in_window_rect(100, 0, 100, 40));
        assert!(!point_in_window_rect(0, 40, 100, 40));
        assert!(!point_in_window_rect(0, 0, 0, 40));
        assert!(!point_in_window_rect(0, 0, 100, 0));
    }

    #[test]
    fn is_dialog_or_picker_window_tests() {
        // #32770 resizable file picker (has WS_THICKFRAME, no owner) -> must float!
        assert!(is_dialog_or_picker_window("#32770", WS_POPUP | WS_THICKFRAME, false, "Open"));
        // Owned window (even when owner is fullscreen/unmanaged) -> must float!
        assert!(is_dialog_or_picker_window("MozillaDialogClass", WS_POPUP | WS_THICKFRAME, true, "Save"));
        // Popup file picker by title -> must float!
        assert!(is_dialog_or_picker_window("CustomPicker", WS_POPUP | WS_THICKFRAME, false, "Select File to Upload"));
        // Fixed non-resizable popup dialog -> must float!
        assert!(is_dialog_or_picker_window("DialogClass", WS_POPUP, false, "Properties"));
        // Normal top-level unowned app window -> must NOT be forced to float!
        assert!(!is_dialog_or_picker_window("MozillaWindowClass", 0x00CF_0000, false, "Zen Browser"));
        assert!(!is_dialog_or_picker_window("CabinetWClass", 0x00CF_0000, false, "Open Documents"));
    }

    #[test]
    fn snipping_tool_classification_tests() {
        // Main Snipping Tool viewer/editor -> Managed (clamped inside work_area)
        assert!(!is_ephemeral_capture_overlay("snippingtool.exe", "applicationframewindow", "snipping tool"));
        assert!(!is_ephemeral_capture_overlay("snippingtool.exe", "microsoft.ui.content.desktopchildsitebridge", "snipping tool"));
        // Ephemeral overlays -> Excluded
        assert!(is_ephemeral_capture_overlay("screenclippinghost.exe", "window", "screen clipping"));
        assert!(is_ephemeral_capture_overlay("snippingtool.exe", "window", "recording toolbar"));
        assert!(is_ephemeral_capture_overlay("snippingtool.exe", "window", "snipping tool overlay"));
    }

    #[test]
    fn ease_m3_emphasized_tests() {
        assert_eq!(ease_m3_emphasized(0.0), 0.0);
        assert_eq!(ease_m3_emphasized(1.0), 1.0);
        assert!(ease_m3_emphasized(0.2) > 0.55);
        let mut prev = 0.0f32;
        for i in 1..=20 {
            let v = ease_m3_emphasized(i as f32 / 20.0);
            assert!(v >= prev && v <= 1.0, "non-monotonic or overshoot at {}: {} vs {}", i, v, prev);
            prev = v;
        }
    }

    #[test]
    fn native_osd_window_classifier_tests() {
        let small_w11 = Rect { left: 573, top: 696, right: 793, bottom: 744 }; // 220x48
        let small_w10 = Rect { left: 60, top: 60, right: 200, bottom: 180 }; // 140x120
        let alt_tab = Rect { left: 100, top: 100, right: 1266, bottom: 668 }; // 1166x568

        assert!(is_native_osd_window("XamlExplorerHostIslandWindow", r"c:\windows\explorer.exe", small_w11));
        assert!(is_native_osd_window("NativeHWNDHost", r"c:\windows\explorer.exe", small_w10));
        // Must NEVER suppress non-explorer processes or large Alt+Tab/TaskView/Snap islands
        assert!(!is_native_osd_window("XamlExplorerHostIslandWindow", r"c:\app\other.exe", small_w11));
        assert!(!is_native_osd_window("XamlExplorerHostIslandWindow", r"c:\windows\explorer.exe", alt_tab));
        assert!(should_uncloak_large_explorer_island("XamlExplorerHostIslandWindow", alt_tab));
        assert!(!should_uncloak_large_explorer_island("XamlExplorerHostIslandWindow", small_w11));
    }

    #[test]
    fn cursor_clip_stuck_tests() {
        let full = Rect { left: 0, top: 0, right: 1366, bottom: 768 };
        let trapped = Rect { left: 100, top: 100, right: 800, bottom: 600 };
        assert!(!is_cursor_clip_stuck(full, full));
        assert!(is_cursor_clip_stuck(trapped, full));
    }
}
