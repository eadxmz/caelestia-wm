#![allow(dead_code, non_snake_case)]

use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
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

pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
pub const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;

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
pub const WM_TIMER: u32 = 0x0113;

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
pub const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub const WM_EXITSIZEMOVE: u32 = 0x0232;
pub const RDW_INVALIDATE: u32 = 0x0001;
pub const RDW_ALLCHILDREN: u32 = 0x0080;
pub const RDW_FRAME: u32 = 0x0400;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const TME_LEAVE: u32 = 0x0002;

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
pub const WM_APP_NET_READY: u32 = 0x8039;
pub const WM_APP_TITLE_CHANGED: u32 = 0x803A;

// WinEvents
pub const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
pub const EVENT_SYSTEM_MOVESIZESTART: u32 = 0x000A;
pub const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
pub const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
pub const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
pub const EVENT_OBJECT_CREATE: u32 = 0x8000;
pub const EVENT_OBJECT_DESTROY: u32 = 0x8001;
pub const EVENT_OBJECT_SHOW: u32 = 0x8002;
pub const EVENT_OBJECT_HIDE: u32 = 0x8003;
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
pub static DOCK_HWND: AtomicUsize = AtomicUsize::new(0);
pub static SWITCHER_HWND: AtomicUsize = AtomicUsize::new(0);
pub static OSD_HWND: AtomicUsize = AtomicUsize::new(0);
pub static BORDER_HWND: AtomicUsize = AtomicUsize::new(0);
pub static WP_TRANS_HWND: AtomicUsize = AtomicUsize::new(0);
pub static TRAY_PROXY_HWND: AtomicUsize = AtomicUsize::new(0);
pub static REAL_TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
pub static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
pub static QPC_FREQ: AtomicIsize = AtomicIsize::new(1);

pub static DRAWER_OPEN_FLAG: AtomicBool = AtomicBool::new(false);
pub static SWITCHER_OPEN_FLAG: AtomicBool = AtomicBool::new(false);
pub static POPUP_OPEN_FLAG: AtomicBool = AtomicBool::new(false);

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
#[derive(Copy, Clone, Default, Eq, PartialEq)]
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
#[derive(Copy, Clone)]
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

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmGetWindowAttribute(hwnd: Hwnd, attr: u32, val: *mut c_void, sz: u32) -> Hresult;
    pub fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, val: *const c_void, sz: u32) -> Hresult;
    pub fn DwmFlush() -> Hresult;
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

pub fn set_window_cloaked(hwnd: Hwnd, cloak: bool) {
    let val: u32 = if cloak { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &val as *const u32 as *const c_void, 4);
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
        let fg = GetForegroundWindow();
        if is_true_fullscreen_hwnd(fg) {
            return true;
        }
        unsafe extern "system" fn cb(hwnd: Hwnd, lp: Lparam) -> Bool {
            if is_snip_overlay_hwnd(hwnd) {
                *(lp as *mut bool) = true;
                return 0;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW) == 0 && (ex & WS_EX_NOACTIVATE) == 0 && is_true_fullscreen_hwnd(hwnd) {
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
            || h == DOCK_HWND.load(Ordering::Relaxed)
            || h == SWITCHER_HWND.load(Ordering::Relaxed)
            || h == OSD_HWND.load(Ordering::Relaxed)
            || h == BORDER_HWND.load(Ordering::Relaxed)
            || h == WP_TRANS_HWND.load(Ordering::Relaxed)
            || h == TRAY_PROXY_HWND.load(Ordering::Relaxed)
    )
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

pub fn hide_native_taskbar_quick() {
    unsafe {
        let proxy = TRAY_PROXY_HWND.load(Ordering::Relaxed) as Hwnd;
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
        let _ = ShellExecuteW(null_mut(), op.as_ptr(), t.as_ptr(), null(), null(), 1);
    }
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
        unsafe { let _ = ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), dir.as_ptr(), 1); }
    } else {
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
