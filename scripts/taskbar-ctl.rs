use std::env;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::Duration;

type Handle = *mut c_void;
type Hwnd = *mut c_void;
type Hmonitor = *mut c_void;
type Hdc = *mut c_void;
type Bool = i32;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SWP_HIDEWINDOW: u32 = 0x0080;
const SWP_NOOWNERZORDER: u32 = 0x0200;
const SWP_ASYNCWINDOWPOS: u32 = 0x4000;

const ABM_GETSTATE: u32 = 0x00000004;
const ABM_SETSTATE: u32 = 0x0000000A;
const ABS_AUTOHIDE: isize = 0x00000001;

const SPI_SETWORKAREA: u32 = 0x002F;
const SPIF_SENDCHANGE: u32 = 0x0002;

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITORINFOF_PRIMARY: u32 = 1;

#[repr(C)]
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct AppBarData {
    cb_size: u32,
    hwnd: Hwnd,
    callback_message: u32,
    edge: u32,
    rc: Rect,
    l_param: isize,
}

#[repr(C)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: Rect,
    rc_work: Rect,
    dw_flags: u32,
}

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> isize;
    fn EnumWindows(lp_enum_func: unsafe extern "system" fn(Hwnd, isize) -> Bool, l_param: isize) -> Bool;
    fn GetClassNameW(hwnd: Hwnd, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: Hwnd) -> Bool;
    fn IsZoomed(hwnd: Hwnd) -> Bool;
    fn GetWindowRect(hwnd: Hwnd, lp_rect: *mut Rect) -> Bool;
    fn ShowWindowAsync(hwnd: Hwnd, n_cmd_show: i32) -> Bool;
    fn SetWindowPos(hwnd: Hwnd, hwnd_after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> Bool;
    fn SystemParametersInfoW(ui_action: u32, ui_param: u32, pv_param: *mut c_void, f_win_ini: u32) -> Bool;
    fn EnumDisplayMonitors(hdc: Hdc, lprc_clip: *const Rect, lpfn_enum: unsafe extern "system" fn(Hmonitor, Hdc, *mut Rect, isize) -> Bool, dw_data: isize) -> Bool;
    fn GetMonitorInfoW(h_monitor: Hmonitor, lpmi: *mut MonitorInfo) -> Bool;
    fn MonitorFromWindow(hwnd: Hwnd, dw_flags: u32) -> Hmonitor;
}

#[link(name = "shell32")]
extern "system" {
    fn SHAppBarMessage(dw_message: u32, p_data: *mut AppBarData) -> usize;
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: Bool, dw_process_id: u32) -> Handle;
    fn QueryFullProcessImageNameW(h_process: Handle, dw_flags: u32, lp_exe_name: *mut u16, lpdw_size: *mut u32) -> Bool;
    fn CloseHandle(h_object: Handle) -> Bool;
    fn GetCurrentProcessId() -> u32;
}

#[derive(Clone, Debug)]
struct TaskbarWin {
    hwnd: Hwnd,
    class: String,
    pid: u32,
    visible: bool,
    rect: Rect,
}

#[derive(Clone, Debug)]
struct MonitorData {
    hmon: Hmonitor,
    rect: Rect,
    work: Rect,
    primary: bool,
}

fn is_windows_explorer(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        let _ = CloseHandle(h);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let sys_root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let expected = format!(r"{}\explorer.exe", sys_root.trim_end_matches('\\'));
        path.eq_ignore_ascii_case(&expected)
    }
}

unsafe extern "system" fn collect_taskbars_cb(hwnd: Hwnd, l_param: isize) -> Bool {
    let out = &mut *(l_param as *mut Vec<TaskbarWin>);
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return 1;
    }
    let class = String::from_utf16_lossy(&buf[..n as usize]);
    if class != "Shell_TrayWnd" && class != "Shell_SecondaryTrayWnd" {
        return 1;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if !is_windows_explorer(pid) {
        return 1;
    }
    let mut rect = Rect::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    out.push(TaskbarWin {
        hwnd,
        class,
        pid,
        visible: IsWindowVisible(hwnd) != 0,
        rect,
    });
    1
}

fn list_taskbars() -> Vec<TaskbarWin> {
    let mut list = Vec::new();
    unsafe {
        let _ = EnumWindows(collect_taskbars_cb, &mut list as *mut Vec<TaskbarWin> as isize);
    }
    list
}

unsafe extern "system" fn collect_monitors_cb(hmon: Hmonitor, _hdc: Hdc, _r: *mut Rect, l_param: isize) -> Bool {
    let list = &mut *(l_param as *mut Vec<MonitorData>);
    let mut mi = MonitorInfo {
        cb_size: size_of::<MonitorInfo>() as u32,
        rc_monitor: Rect::default(),
        rc_work: Rect::default(),
        dw_flags: 0,
    };
    if GetMonitorInfoW(hmon, &mut mi) != 0 {
        list.push(MonitorData {
            hmon,
            rect: mi.rc_monitor,
            work: mi.rc_work,
            primary: (mi.dw_flags & MONITORINFOF_PRIMARY) != 0,
        });
    }
    1
}

fn list_monitors() -> Vec<MonitorData> {
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(null_mut(), null(), collect_monitors_cb, &mut list as *mut Vec<MonitorData> as isize);
    }
    list
}

fn set_appbar_state(primary_hwnd: Hwnd, state: isize) -> usize {
    unsafe {
        let mut abd: AppBarData = zeroed();
        abd.cb_size = size_of::<AppBarData>() as u32;
        abd.hwnd = primary_hwnd;
        abd.l_param = state;
        SHAppBarMessage(ABM_SETSTATE, &mut abd)
    }
}

fn get_appbar_state(primary_hwnd: Hwnd) -> usize {
    unsafe {
        let mut abd: AppBarData = zeroed();
        abd.cb_size = size_of::<AppBarData>() as u32;
        abd.hwnd = primary_hwnd;
        SHAppBarMessage(ABM_GETSTATE, &mut abd)
    }
}

fn set_work_area(mut rect: Rect, broadcast: bool) -> bool {
    let flags = if broadcast { SPIF_SENDCHANGE } else { 0 };
    unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, &mut rect as *mut Rect as *mut c_void, flags) != 0 }
}

struct RefitCtx {
    own_pid: u32,
    monitors: Vec<MonitorData>,
}

unsafe extern "system" fn refit_cb(hwnd: Hwnd, l_param: isize) -> Bool {
    let ctx = &*(l_param as *const RefitCtx);
    if IsWindowVisible(hwnd) == 0 || IsZoomed(hwnd) == 0 {
        return 1;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == ctx.own_pid {
        return 1;
    }
    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
    let Some(m) = ctx.monitors.iter().find(|m| m.hmon == hmon) else {
        return 1;
    };
    let mut r = Rect::default();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return 1;
    }
    // Preserve standard Windows DWM resize overhang on left/top/right if maximized window has frame borders
    let overhang_l = (m.work.left - r.left).clamp(0, 16);
    let overhang_t = (m.work.top - r.top).clamp(0, 16);
    let overhang_r = (r.right - m.work.right).clamp(0, 16);
    let target_l = m.rect.left - overhang_l;
    let target_t = m.rect.top - overhang_t;
    let target_r = m.rect.right + overhang_r;
    let target_b = m.rect.bottom + overhang_l; // symmetrical bottom frame overhang when present
    if r.bottom < m.rect.bottom - 2 || r.top > m.rect.top + 2 {
        let _ = SetWindowPos(
            hwnd,
            null_mut(),
            target_l,
            target_t,
            target_r - target_l,
            target_b - target_t,
            SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
        );
    }
    1
}

fn refit_maximized_windows(monitors: &[MonitorData]) {
    let ctx = RefitCtx {
        own_pid: unsafe { GetCurrentProcessId() },
        monitors: monitors.to_vec(),
    };
    unsafe {
        let _ = EnumWindows(refit_cb, &ctx as *const RefitCtx as isize);
    }
}

fn reclaim_taskbar_strip(m: &MonitorData, bars: &[TaskbarWin]) -> Rect {
    let mut target = m.work;
    if let Some(bar) = bars.iter().max_by_key(|b| overlap_area(m.rect, b.rect)) {
        let mw = m.rect.right - m.rect.left;
        let mh = m.rect.bottom - m.rect.top;
        let bw = bar.rect.right - bar.rect.left;
        let bh = bar.rect.bottom - bar.rect.top;
        // Reclaim only the monitor edge where Explorer's taskbar resides, preserving other appbars (e.g. top YASB bar).
        if bw >= mw * 9 / 10 && bar.rect.top > m.rect.top + mh / 2 {
            target.bottom = m.rect.bottom;
        } else if bw >= mw * 9 / 10 && bar.rect.bottom < m.rect.top + mh / 2 {
            target.top = m.rect.top;
        } else if bh >= mh * 9 / 10 && bar.rect.right < m.rect.left + mw / 2 {
            target.left = m.rect.left;
        } else if bh >= mh * 9 / 10 && bar.rect.left > m.rect.left + mw / 2 {
            target.right = m.rect.right;
        } else {
            target.bottom = m.rect.bottom;
        }
    } else {
        target.bottom = m.rect.bottom;
    }
    target
}

fn hide_taskbars() {
    let bars = list_taskbars();
    if let Some(primary) = bars.iter().find(|b| b.class == "Shell_TrayWnd") {
        let _ = set_appbar_state(primary.hwnd, ABS_AUTOHIDE);
        // Let Explorer finish its ABS_AUTOHIDE transition before hiding the window,
        // otherwise Explorer re-applies WS_VISIBLE during its slide animation.
        sleep(Duration::from_millis(350));
    }

    let bars = list_taskbars();
    for b in &bars {
        unsafe {
            let _ = ShowWindowAsync(b.hwnd, SW_HIDE);
            let _ = SetWindowPos(
                b.hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW | SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    for _ in 0..15 {
        if bars.iter().all(|b| unsafe { IsWindowVisible(b.hwnd) == 0 }) {
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let monitors = list_monitors();
    for m in &monitors {
        let target = reclaim_taskbar_strip(m, &bars);
        if m.work != target {
            let _ = set_work_area(target, true);
        }
    }
    sleep(Duration::from_millis(200));
    // Re-assert hide and non-broadcast work area in case Explorer tried to re-show on WM_SETTINGCHANGE
    for b in &bars {
        unsafe {
            if IsWindowVisible(b.hwnd) != 0 {
                let _ = ShowWindowAsync(b.hwnd, SW_HIDE);
                let _ = SetWindowPos(
                    b.hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
    let bars_after = list_taskbars();
    let monitors_after = list_monitors();
    for m in &monitors_after {
        let target = reclaim_taskbar_strip(m, &bars_after);
        if m.work != target {
            let _ = set_work_area(target, false);
        }
    }
    refit_maximized_windows(&monitors_after);
}

fn overlap_area(a: Rect, b: Rect) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64;
    w * h
}

fn subtract_bar(monitor: Rect, bar: Rect) -> Rect {
    let mw = monitor.right - monitor.left;
    let mh = monitor.bottom - monitor.top;
    let bw = bar.right - bar.left;
    let bh = bar.bottom - bar.top;
    if bw >= mw * 9 / 10 && bar.bottom >= monitor.bottom - 2 && bar.top > monitor.top + mh / 2 {
        Rect { bottom: bar.top, ..monitor }
    } else if bw >= mw * 9 / 10 && bar.top <= monitor.top + 2 && bar.bottom < monitor.top + mh / 2 {
        Rect { top: bar.bottom, ..monitor }
    } else if bh >= mh * 9 / 10 && bar.left <= monitor.left + 2 && bar.right < monitor.left + mw / 2 {
        Rect { left: bar.right, ..monitor }
    } else if bh >= mh * 9 / 10 && bar.right >= monitor.right - 2 && bar.left > monitor.left + mw / 2 {
        Rect { right: bar.left, ..monitor }
    } else {
        monitor
    }
}

fn restore_taskbars() {
    let bars = list_taskbars();
    if let Some(primary) = bars.iter().find(|b| b.class == "Shell_TrayWnd") {
        // Clear ABS_AUTOHIDE (0 = normal non-autohide taskbar)
        let _ = set_appbar_state(primary.hwnd, 0);
    }
    for b in &bars {
        unsafe {
            let _ = ShowWindowAsync(b.hwnd, SW_SHOW);
            let _ = SetWindowPos(
                b.hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    for _ in 0..10 {
        if bars.iter().all(|b| unsafe { IsWindowVisible(b.hwnd) != 0 }) {
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let bars_now = list_taskbars();
    let monitors = list_monitors();
    for m in &monitors {
        let mut work = m.rect;
        if let Some(bar) = bars_now.iter().max_by_key(|b| overlap_area(m.rect, b.rect)) {
            if overlap_area(m.rect, bar.rect) > 0 {
                work = subtract_bar(m.rect, bar.rect);
            }
        }
        let _ = set_work_area(work, true);
    }
}

fn print_status() {
    let bars = list_taskbars();
    let state = bars.iter().find(|b| b.class == "Shell_TrayWnd").map(|b| get_appbar_state(b.hwnd)).unwrap_or(0);
    println!("appbar_state={state}");
    for b in &bars {
        println!(
            "taskbar class={} pid={} visible={} rect=({},{},{},{})",
            b.class, b.pid, b.visible, b.rect.left, b.rect.top, b.rect.right, b.rect.bottom
        );
    }
    for m in list_monitors() {
        println!(
            "monitor primary={} bounds=({},{},{},{}) work=({},{},{},{})",
            m.primary, m.rect.left, m.rect.top, m.rect.right, m.rect.bottom, m.work.left, m.work.top, m.work.right, m.work.bottom
        );
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let cmd = env::args().nth(1).unwrap_or_else(|| "status".to_string());
    match cmd.as_str() {
        "hide" => hide_taskbars(),
        "restore" => restore_taskbars(),
        "status" => print_status(),
        other => {
            eprintln!("Usage: taskbar-ctl.exe <hide|restore|status> (got '{other}')");
            std::process::exit(2);
        }
    }
}
