use crate::ffi::*;
use crate::ops::{
    default_install_dir, install_all, is_installed_at, pick_folder, restore_taskbar_native,
    uninstall_all, InstallOptions, ProgressSink, UninstallOptions, APP_NAME, APP_VERSION,
};
use core::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;

const COL_BG: COLORREF = rgb(24, 24, 37);
const COL_CARD: COLORREF = rgb(30, 30, 46);
const COL_SURFACE2: COLORREF = rgb(43, 43, 64);
const COL_BORDER: COLORREF = rgb(69, 71, 90);
const COL_TEXT: COLORREF = rgb(205, 214, 244);
const COL_MUTED: COLORREF = rgb(166, 173, 200);
const COL_ACCENT: COLORREF = rgb(203, 166, 247);
const COL_ACCENT_PRESS: COLORREF = rgb(180, 142, 250);
const COL_ON_ACCENT: COLORREF = rgb(17, 17, 27);
const COL_DANGER: COLORREF = rgb(243, 139, 168);
const COL_SUCCESS: COLORREF = rgb(166, 227, 161);

const ID_EDIT_PATH: usize = 101;
const ID_BTN_BROWSE: usize = 102;
const ID_CHK_1: usize = 201;
const ID_CHK_5: usize = 205;
const ID_BTN_RESTORE: usize = 301;
const ID_BTN_PROBE: usize = 304;
const ID_BTN_MODE: usize = 302;
const ID_BTN_PRIMARY: usize = 303;

const WM_APP_PROGRESS: UINT = WM_APP + 1;
const WM_APP_DONE: UINT = WM_APP + 2;

const GWLP_USERDATA: i32 = -21;

struct UiState {
    hwnd: HWND,
    dpi: i32,
    h_instance: HINSTANCE,
    br_bg: HBRUSH,
    br_card: HBRUSH,
    font_title: HFONT,
    font_sub: HFONT,
    font_body: HFONT,
    font_btn: HFONT,
    font_small: HFONT,
    edit_path: HWND,
    btn_browse: HWND,
    chk: [HWND; 5],
    chk_vals: [bool; 5],
    btn_restore: HWND,
    btn_probe: HWND,
    btn_mode: HWND,
    btn_primary: HWND,
    uninstall_mode: bool,
    busy: bool,
    finished: bool,
    had_error: bool,
    progress_pct: u32,
    status_text: String,
    initial_dir: PathBuf,
    uninst_chk_vals: [bool; 2],
}

static WORKER_ACTIVE: AtomicBool = AtomicBool::new(false);
static LAUNCH_MUTEX: Mutex<()> = Mutex::new(());

fn scale(dpi: i32, px: i32) -> i32 {
    (px * dpi + 48) / 96
}

unsafe fn enable_dpi_awareness() {
    let user32 = GetModuleHandleW(to_wide("user32.dll").as_ptr());
    if !user32.is_null() {
        let p = GetProcAddress(user32, b"SetProcessDpiAwarenessContext\0".as_ptr());
        if !p.is_null() {
            let f: unsafe extern "system" fn(isize) -> BOOL = core::mem::transmute(p);
            if f(-4) != 0 {
                return;
            }
        }
    }
    SetProcessDPIAware();
}

unsafe fn apply_dwm_dark_frame(hwnd: HWND) {
    let dwm = LoadLibraryW(to_wide("dwmapi.dll").as_ptr());
    if dwm.is_null() {
        return;
    }
    let p = GetProcAddress(dwm, b"DwmSetWindowAttribute\0".as_ptr());
    if !p.is_null() {
        let set_attr: unsafe extern "system" fn(HWND, DWORD, *const c_void, DWORD) -> HRESULT =
            core::mem::transmute(p);
        let dark: DWORD = 1;
        let _ = set_attr(hwnd, 20, &dark as *const DWORD as *const c_void, 4);
        let corner: DWORD = 2; // DWMWCP_ROUND
        let _ = set_attr(hwnd, 33, &corner as *const DWORD as *const c_void, 4);
    }
    FreeLibrary(dwm);
}

unsafe fn mk_font(dpi: i32, pt_px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -scale(dpi, pt_px),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH,
        to_wide(face).as_ptr(),
    )
}

unsafe fn get_edit_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 2];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    from_wide(&buf[..(n.max(0) as usize)])
}

struct WindowProgressSink {
    hwnd: HWND,
}

impl ProgressSink for WindowProgressSink {
    fn step(&mut self, percent: u32, message: &str) {
        let boxed = Box::into_raw(Box::new(message.to_string()));
        unsafe {
            PostMessageW(self.hwnd, WM_APP_PROGRESS, percent as WPARAM, boxed as LPARAM);
        }
    }
}

unsafe fn sync_controls_to_mode(st: &mut UiState) {
    let install_labels = [
        "Install dependencies via winget (Alacritty, Nerd Font, Fastfetch)",
        "Download latest matugen theme generator (from GitHub)",
        "Hide Windows taskbar & reclaim full work area (taskbar-ctl)",
        "Start Caelestia WM automatically at logon (Task Scheduler)",
        "Launch Caelestia WM right after installation finishes",
    ];
    let uninstall_labels = [
        "Restore native Windows taskbar and full work area",
        "Also purge user configs (bar, palette, fastfetch, bin\\matugen)",
    ];

    if st.uninstall_mode {
        SetWindowTextW(
            st.hwnd,
            to_wide(&format!("{} Installer — Uninstall", APP_NAME)).as_ptr(),
        );
        for (i, &h) in st.chk.iter().enumerate() {
            if i < 2 {
                SetWindowTextW(h, to_wide(uninstall_labels[i]).as_ptr());
                ShowWindow(h, SW_SHOW);
            } else {
                ShowWindow(h, SW_HIDE);
            }
        }
        SetWindowTextW(st.btn_mode, to_wide("Install Mode").as_ptr());
        SetWindowTextW(
            st.btn_primary,
            to_wide(if st.finished { "Close" } else { "Uninstall" }).as_ptr(),
        );
    } else {
        SetWindowTextW(
            st.hwnd,
            to_wide(&format!("{} Setup v{}", APP_NAME, APP_VERSION)).as_ptr(),
        );
        for (i, &h) in st.chk.iter().enumerate() {
            SetWindowTextW(h, to_wide(install_labels[i]).as_ptr());
            ShowWindow(h, SW_SHOW);
        }
        SetWindowTextW(st.btn_mode, to_wide("Uninstall...").as_ptr());
        SetWindowTextW(
            st.btn_primary,
            to_wide(if st.finished { "Finish" } else { "Install Caelestia WM" }).as_ptr(),
        );
    }
    EnableWindow(st.edit_path, if st.busy { FALSE } else { TRUE });
    EnableWindow(st.btn_browse, if st.busy { FALSE } else { TRUE });
    EnableWindow(st.btn_restore, if st.busy { FALSE } else { TRUE });
    EnableWindow(st.btn_probe, if st.busy { FALSE } else { TRUE });
    EnableWindow(st.btn_mode, if st.busy { FALSE } else { TRUE });
    EnableWindow(st.btn_primary, if st.busy { FALSE } else { TRUE });
    for &h in &st.chk {
        EnableWindow(h, if st.busy { FALSE } else { TRUE });
        InvalidateRect(h, null(), TRUE);
    }
    InvalidateRect(st.btn_primary, null(), TRUE);
    InvalidateRect(st.btn_mode, null(), TRUE);
    InvalidateRect(st.btn_probe, null(), TRUE);
    InvalidateRect(st.btn_restore, null(), TRUE);
    InvalidateRect(st.btn_browse, null(), TRUE);
    InvalidateRect(st.hwnd, null(), FALSE);
}

unsafe fn draw_rounded_box(
    hdc: HDC,
    rc: RECT,
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
) {
    let br = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_b = SelectObject(hdc, br as HGDIOBJ);
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(br as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn paint_checkbox(st: &UiState, dis: &DRAWITEMSTRUCT, idx: usize) {
    let hdc = dis.hDC;
    let rc = dis.rcItem;
    let d = st.dpi;
    FillRect(hdc, &rc, st.br_bg);

    let checked = if st.uninstall_mode {
        if idx < 2 {
            st.uninst_chk_vals[idx]
        } else {
            false
        }
    } else {
        st.chk_vals[idx]
    };

    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let box_sz = scale(d, 18);
    let box_top = rc.top + ((rc.bottom - rc.top) - box_sz) / 2;
    let box_rc = RECT {
        left: rc.left + scale(d, 2),
        top: box_top,
        right: rc.left + scale(d, 2) + box_sz,
        bottom: box_top + box_sz,
    };

    let fill = if checked { COL_ACCENT } else { COL_CARD };
    let border = if checked {
        COL_ACCENT
    } else if (dis.itemState & ODS_FOCUS) != 0 {
        COL_ACCENT
    } else {
        COL_BORDER
    };
    draw_rounded_box(hdc, box_rc, scale(d, 6), fill, border);

    if checked {
        let chk_pen = CreatePen(PS_SOLID, scale(d, 2).max(2), COL_ON_ACCENT);
        let old_p = SelectObject(hdc, chk_pen as HGDIOBJ);
        let x0 = box_rc.left + scale(d, 4);
        let y0 = box_rc.top + scale(d, 9);
        let x1 = box_rc.left + scale(d, 7);
        let y1 = box_rc.top + scale(d, 13);
        let x2 = box_rc.left + scale(d, 14);
        let y2 = box_rc.top + scale(d, 5);
        MoveToEx(hdc, x0, y0, null_mut());
        LineTo(hdc, x1, y1);
        LineTo(hdc, x2, y2);
        SelectObject(hdc, old_p);
        DeleteObject(chk_pen as HGDIOBJ);
    }

    let label = get_edit_text(dis.hwndItem);
    let mut text_rc = RECT {
        left: box_rc.right + scale(d, 10),
        top: rc.top,
        right: rc.right,
        bottom: rc.bottom,
    };
    let old_f = SelectObject(hdc, st.font_body as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, if disabled { COL_MUTED } else { COL_TEXT });
    let w = to_wide(&label);
    DrawTextW(
        hdc,
        w.as_ptr(),
        -1,
        &mut text_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(hdc, old_f);
}

unsafe fn paint_button(st: &UiState, dis: &DRAWITEMSTRUCT) {
    let hdc = dis.hDC;
    let rc = dis.rcItem;
    let d = st.dpi;
    FillRect(hdc, &rc, st.br_bg);

    let id = dis.CtlID as usize;
    let pressed = (dis.itemState & ODS_SELECTED) != 0;
    let disabled = (dis.itemState & ODS_DISABLED) != 0;

    let (fill, border, text_col) = if id == ID_BTN_PRIMARY {
        if disabled {
            (COL_SURFACE2, COL_BORDER, COL_MUTED)
        } else if st.uninstall_mode && !st.finished {
            (
                if pressed { rgb(225, 112, 144) } else { COL_DANGER },
                COL_DANGER,
                COL_ON_ACCENT,
            )
        } else {
            (
                if pressed { COL_ACCENT_PRESS } else { COL_ACCENT },
                COL_ACCENT,
                COL_ON_ACCENT,
            )
        }
    } else {
        let f = if pressed { COL_SURFACE2 } else { COL_CARD };
        let b = if (dis.itemState & ODS_FOCUS) != 0 {
            COL_ACCENT
        } else {
            COL_BORDER
        };
        let t = if disabled { COL_MUTED } else { COL_TEXT };
        (f, b, t)
    };

    let mut b_rc = rc;
    b_rc.right -= 1;
    b_rc.bottom -= 1;
    draw_rounded_box(hdc, b_rc, scale(d, 10), fill, border);

    let label = get_edit_text(dis.hwndItem);
    let old_f = SelectObject(hdc, st.font_btn as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_col);
    let w = to_wide(&label);
    DrawTextW(
        hdc,
        w.as_ptr(),
        -1,
        &mut b_rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, old_f);
}

unsafe fn paint_window(st: &UiState, hwnd: HWND) {
    let mut ps: PAINTSTRUCT = core::mem::zeroed();
    let hdc_win = BeginPaint(hwnd, &mut ps);
    let mut cli = RECT::default();
    GetClientRect(hwnd, &mut cli);

    let w = (cli.right - cli.left).max(1);
    let h = (cli.bottom - cli.top).max(1);
    let hdc = CreateCompatibleDC(hdc_win);
    let bmp = CreateCompatibleBitmap(hdc_win, w, h);
    let old_bmp = SelectObject(hdc, bmp);

    let d = st.dpi;
    let m = scale(d, 24);
    FillRect(hdc, &cli, st.br_bg);

    // Header card
    let header_rc = RECT {
        left: m,
        top: scale(d, 18),
        right: w - m,
        bottom: scale(d, 114),
    };
    draw_rounded_box(hdc, header_rc, scale(d, 14), COL_CARD, COL_BORDER);

    // Accent badge dot/pill inside header
    let badge_rc = RECT {
        left: header_rc.left + scale(d, 18),
        top: header_rc.top + scale(d, 18),
        right: header_rc.left + scale(d, 128),
        bottom: header_rc.top + scale(d, 40),
    };
    draw_rounded_box(hdc, badge_rc, scale(d, 10), COL_ACCENT, COL_ACCENT);
    let old_f = SelectObject(hdc, st.font_small as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COL_ON_ACCENT);
    let mut b_txt = badge_rc;
    DrawTextW(
        hdc,
        to_wide("CAELESTIA SHELL").as_ptr(),
        -1,
        &mut b_txt,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // Title + Version
    SelectObject(hdc, st.font_title as HGDIOBJ);
    SetTextColor(hdc, COL_TEXT);
    let mut title_rc = RECT {
        left: badge_rc.right + scale(d, 12),
        top: header_rc.top + scale(d, 14),
        right: header_rc.right - scale(d, 16),
        bottom: header_rc.top + scale(d, 46),
    };
    let title_str = if st.uninstall_mode {
        format!("Uninstall {}", APP_NAME)
    } else {
        format!("{} v{}", APP_NAME, APP_VERSION)
    };
    DrawTextW(
        hdc,
        to_wide(&title_str).as_ptr(),
        -1,
        &mut title_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(hdc, st.font_sub as HGDIOBJ);
    SetTextColor(hdc, COL_MUTED);
    let mut sub_rc = RECT {
        left: header_rc.left + scale(d, 18),
        top: header_rc.top + scale(d, 52),
        right: header_rc.right - scale(d, 18),
        bottom: header_rc.bottom - scale(d, 8),
    };
    let sub_str = if st.uninstall_mode {
        "Stops Caelestia cleanly, restores the Windows taskbar & removes startup hooks."
    } else {
        "Ultra-low-RAM Rust & DirectComposition tiling WM for Windows 11."
    };
    DrawTextW(
        hdc,
        to_wide(sub_str).as_ptr(),
        -1,
        &mut sub_rc,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );

    // Section Label: Install Location
    SelectObject(hdc, st.font_small as HGDIOBJ);
    SetTextColor(hdc, COL_MUTED);
    let mut lbl_rc = RECT {
        left: m,
        top: scale(d, 128),
        right: w - m,
        bottom: scale(d, 148),
    };
    DrawTextW(
        hdc,
        to_wide("INSTALL DIRECTORY").as_ptr(),
        -1,
        &mut lbl_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // Edit frame border around edit control
    let edit_frame = RECT {
        left: m,
        top: scale(d, 152),
        right: w - m - scale(d, 96),
        bottom: scale(d, 186),
    };
    draw_rounded_box(hdc, edit_frame, scale(d, 8), COL_CARD, COL_BORDER);

    // Options header
    let mut opt_lbl = RECT {
        left: m,
        top: scale(d, 200),
        right: w - m,
        bottom: scale(d, 220),
    };
    DrawTextW(
        hdc,
        to_wide(if st.uninstall_mode { "REMOVAL OPTIONS" } else { "SETUP OPTIONS" }).as_ptr(),
        -1,
        &mut opt_lbl,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // Status message
    SelectObject(hdc, st.font_small as HGDIOBJ);
    SetTextColor(
        hdc,
        if st.had_error {
            COL_DANGER
        } else if st.finished {
            COL_SUCCESS
        } else {
            COL_MUTED
        },
    );
    let mut stat_rc = RECT {
        left: m,
        top: scale(d, 384),
        right: w - m,
        bottom: scale(d, 404),
    };
    DrawTextW(
        hdc,
        to_wide(&st.status_text).as_ptr(),
        -1,
        &mut stat_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    // Custom Progress Bar
    let pb_rc = RECT {
        left: m,
        top: scale(d, 408),
        right: w - m,
        bottom: scale(d, 420),
    };
    draw_rounded_box(hdc, pb_rc, scale(d, 6), COL_CARD, COL_BORDER);
    if st.progress_pct > 0 {
        let span = pb_rc.right - pb_rc.left;
        let fill_w = ((span * (st.progress_pct.min(100) as i32)) / 100).max(scale(d, 12));
        let fill_rc = RECT {
            left: pb_rc.left,
            top: pb_rc.top,
            right: (pb_rc.left + fill_w).min(pb_rc.right),
            bottom: pb_rc.bottom,
        };
        let fill_col = if st.had_error {
            COL_DANGER
        } else if st.finished {
            COL_SUCCESS
        } else {
            COL_ACCENT
        };
        draw_rounded_box(hdc, fill_rc, scale(d, 6), fill_col, fill_col);
    }

    SelectObject(hdc, old_f);

    BitBlt(hdc_win, 0, 0, w, h, hdc, 0, 0, 0x00CC_0020);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

unsafe fn layout_children(st: &UiState, hwnd: HWND) {
    let mut cli = RECT::default();
    GetClientRect(hwnd, &mut cli);
    let w = cli.right - cli.left;
    let d = st.dpi;
    let m = scale(d, 24);
    let browse_w = scale(d, 86);

    SetWindowPos(
        st.edit_path,
        null_mut(),
        m + scale(d, 10),
        scale(d, 159),
        w - (m * 2) - browse_w - scale(d, 26),
        scale(d, 20),
        SWP_NOZORDER,
    );
    SetWindowPos(
        st.btn_browse,
        null_mut(),
        w - m - browse_w,
        scale(d, 152),
        browse_w,
        scale(d, 34),
        SWP_NOZORDER,
    );

    let chk_y0 = scale(d, 224);
    let chk_h = scale(d, 29);
    for (i, &h) in st.chk.iter().enumerate() {
        SetWindowPos(
            h,
            null_mut(),
            m,
            chk_y0 + (i as i32) * chk_h,
            w - (m * 2),
            scale(d, 24),
            SWP_NOZORDER,
        );
    }

    let btn_y = scale(d, 434);
    let btn_h = scale(d, 38);
    let btn_restore_w = scale(d, 118);
    let btn_probe_w = scale(d, 102);
    let btn_mode_w = scale(d, 98);
    let btn_prim_w = scale(d, 166);
    let gap = scale(d, 8);

    SetWindowPos(
        st.btn_restore,
        null_mut(),
        m,
        btn_y,
        btn_restore_w,
        btn_h,
        SWP_NOZORDER,
    );
    SetWindowPos(
        st.btn_probe,
        null_mut(),
        m + btn_restore_w + gap,
        btn_y,
        btn_probe_w,
        btn_h,
        SWP_NOZORDER,
    );
    SetWindowPos(
        st.btn_mode,
        null_mut(),
        w - m - btn_prim_w - gap - btn_mode_w,
        btn_y,
        btn_mode_w,
        btn_h,
        SWP_NOZORDER,
    );
    SetWindowPos(
        st.btn_primary,
        null_mut(),
        w - m - btn_prim_w,
        btn_y,
        btn_prim_w,
        btn_h,
        SWP_NOZORDER,
    );
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UiState;

    match msg {
        WM_CREATE => {
            let cs_first = *(lparam as *const LPVOID);
            let st = &mut *(cs_first as *mut UiState);
            st.hwnd = hwnd;
            let raw_dpi = GetDpiForWindow(hwnd) as i32;
            st.dpi = if raw_dpi > 0 { raw_dpi } else { 96 };
            st.br_bg = CreateSolidBrush(COL_BG);
            st.br_card = CreateSolidBrush(COL_CARD);
            st.font_title = mk_font(st.dpi, 20, FW_BOLD, "Segoe UI");
            st.font_sub = mk_font(st.dpi, 13, FW_NORMAL, "Segoe UI");
            st.font_body = mk_font(st.dpi, 13, FW_NORMAL, "Segoe UI");
            st.font_btn = mk_font(st.dpi, 13, FW_SEMIBOLD, "Segoe UI");
            st.font_small = mk_font(st.dpi, 11, FW_SEMIBOLD, "Segoe UI");

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs_first as isize);
            apply_dwm_dark_frame(hwnd);

            let win_w = scale(st.dpi, 560);
            let win_h = scale(st.dpi, 520);
            let sx = GetSystemMetrics(SM_CXSCREEN);
            let sy = GetSystemMetrics(SM_CYSCREEN);
            SetWindowPos(
                hwnd,
                null_mut(),
                (sx - win_w) / 2,
                (sy - win_h) / 2,
                win_w,
                win_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );

            let mk_btn = |id: usize, txt: &str| -> HWND {
                let h = CreateWindowExW(
                    0,
                    to_wide("BUTTON").as_ptr(),
                    to_wide(txt).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                    0,
                    0,
                    10,
                    10,
                    hwnd,
                    id as HMENU,
                    st.h_instance,
                    null_mut(),
                );
                SendMessageW(h, WM_SETFONT, st.font_body as WPARAM, 1);
                h
            };

            st.edit_path = CreateWindowExW(
                0,
                to_wide("EDIT").as_ptr(),
                to_wide(&st.initial_dir.to_string_lossy()).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                0,
                0,
                10,
                10,
                hwnd,
                ID_EDIT_PATH as HMENU,
                st.h_instance,
                null_mut(),
            );
            SendMessageW(st.edit_path, WM_SETFONT, st.font_body as WPARAM, 1);

            st.btn_browse = mk_btn(ID_BTN_BROWSE, "Browse...");
            for i in 0..5 {
                st.chk[i] = mk_btn(ID_CHK_1 + i, "");
            }
            st.btn_restore = mk_btn(ID_BTN_RESTORE, "Restore Taskbar");
            st.btn_probe = mk_btn(ID_BTN_PROBE, "Probe Fn Keys");
            st.btn_mode = mk_btn(ID_BTN_MODE, "Uninstall...");
            st.btn_primary = mk_btn(ID_BTN_PRIMARY, "Install Caelestia WM");

            layout_children(st, hwnd);
            sync_controls_to_mode(st);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            if !ptr.is_null() {
                paint_window(&*ptr, hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = wparam as HDC;
                SetTextColor(hdc, COL_TEXT);
                SetBkColor(hdc, COL_CARD);
                return st.br_card as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETCURSOR => {
            if !ptr.is_null() {
                let target = wparam as HWND;
                let st = &*ptr;
                let is_hand = target == st.btn_browse
                    || target == st.btn_restore
                    || target == st.btn_probe
                    || target == st.btn_mode
                    || target == st.btn_primary
                    || st.chk.contains(&target);
                if is_hand {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND as LPCWSTR));
                    return TRUE as LRESULT;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DRAWITEM => {
            if !ptr.is_null() {
                let st = &*ptr;
                let dis = &*(lparam as *const DRAWITEMSTRUCT);
                let id = dis.CtlID as usize;
                if (ID_CHK_1..=ID_CHK_5).contains(&id) {
                    paint_checkbox(st, dis, id - ID_CHK_1);
                    return TRUE as LRESULT;
                }
                if id == ID_BTN_BROWSE
                    || id == ID_BTN_RESTORE
                    || id == ID_BTN_PROBE
                    || id == ID_BTN_MODE
                    || id == ID_BTN_PRIMARY
                {
                    paint_button(st, dis);
                    return TRUE as LRESULT;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let id = (wparam & 0xFFFF) as usize;
                let code = ((wparam >> 16) & 0xFFFF) as UINT;
                if code == BN_CLICKED && !st.busy {
                    if (ID_CHK_1..=ID_CHK_5).contains(&id) {
                        let idx = id - ID_CHK_1;
                        if st.uninstall_mode {
                            if idx < 2 {
                                st.uninst_chk_vals[idx] = !st.uninst_chk_vals[idx];
                            }
                        } else {
                            st.chk_vals[idx] = !st.chk_vals[idx];
                        }
                        InvalidateRect(st.chk[idx], null(), TRUE);
                        return 0;
                    }
                    match id {
                        ID_BTN_BROWSE => {
                            if let Some(p) = pick_folder(hwnd) {
                                SetWindowTextW(st.edit_path, to_wide(&p.to_string_lossy()).as_ptr());
                                st.finished = false;
                                st.had_error = false;
                                st.progress_pct = 0;
                                st.status_text = if is_installed_at(&p) {
                                    "Existing installation detected — ready to update or uninstall."
                                        .into()
                                } else {
                                    "Ready to install.".into()
                                };
                                sync_controls_to_mode(st);
                            }
                            return 0;
                        }
                        ID_BTN_RESTORE => {
                            let path = PathBuf::from(get_edit_text(st.edit_path).trim());
                            let _ = restore_taskbar_native(Some(&path));
                            st.status_text = "Native Windows taskbar and work area restored.".into();
                            st.had_error = false;
                            InvalidateRect(hwnd, null(), FALSE);
                            return 0;
                        }
                        ID_BTN_PROBE => {
                            let dir_text = get_edit_text(st.edit_path);
                            let dir = if dir_text.trim().is_empty() { default_install_dir() } else { PathBuf::from(dir_text.trim()) };
                            if let Some(res) = crate::probe::run_probe_dialog(hwnd, &dir) {
                                st.status_text = format!(
                                    "Saved hardware keys for {} (Bright: {} / {}).",
                                    res.device_model, res.brightness_down, res.brightness_up
                                );
                                st.had_error = false;
                            } else {
                                st.status_text = "Hardware key probe canceled.".into();
                            }
                            InvalidateRect(hwnd, null(), FALSE);
                            return 0;
                        }
                        ID_BTN_MODE => {
                            st.uninstall_mode = !st.uninstall_mode;
                            st.finished = false;
                            st.had_error = false;
                            st.progress_pct = 0;
                            st.status_text = if st.uninstall_mode {
                                "Ready to uninstall Caelestia WM cleanly.".into()
                            } else {
                                "Ready to install.".into()
                            };
                            sync_controls_to_mode(st);
                            return 0;
                        }
                        ID_BTN_PRIMARY => {
                            if st.finished {
                                PostQuitMessage(0);
                                return 0;
                            }
                            let dir_text = get_edit_text(st.edit_path);
                            let target_dir = if dir_text.trim().is_empty() {
                                default_install_dir()
                            } else {
                                PathBuf::from(dir_text.trim())
                            };
                            if st.uninstall_mode {
                                let ans = MessageBoxW(
                                    hwnd,
                                    to_wide(&format!(
                                        "Uninstall {} from {} and restore the Windows taskbar?",
                                        APP_NAME,
                                        target_dir.display()
                                    ))
                                    .as_ptr(),
                                    to_wide(APP_NAME).as_ptr(),
                                    MB_YESNO | MB_ICONWARNING,
                                );
                                if ans != IDYES {
                                    return 0;
                                }
                            }

                            st.busy = true;
                            st.finished = false;
                            st.had_error = false;
                            st.progress_pct = 4;
                            st.status_text = "Starting operation...".into();
                            WORKER_ACTIVE.store(true, Ordering::SeqCst);
                            sync_controls_to_mode(st);

                            let uninstall_mode = st.uninstall_mode;
                            let inst_opts = InstallOptions {
                                target_dir: target_dir.clone(),
                                install_winget_deps: st.chk_vals[0],
                                install_matugen: st.chk_vals[1],
                                hide_taskbar: st.chk_vals[2],
                                autostart: st.chk_vals[3],
                                launch_after: st.chk_vals[4],
                                ..InstallOptions::default()
                            };
                            let uninst_opts = UninstallOptions {
                                target_dir,
                                restore_taskbar: st.uninst_chk_vals[0],
                                purge_configs: st.uninst_chk_vals[1],
                                ..UninstallOptions::default()
                            };
                            let hwnd_num = hwnd as usize;
                            thread::spawn(move || {
                                let _guard = LAUNCH_MUTEX.lock();
                                let hw = hwnd_num as HWND;
                                let mut sink = WindowProgressSink { hwnd: hw };
                                let res = if uninstall_mode {
                                    uninstall_all(&uninst_opts, &mut sink)
                                } else {
                                    install_all(&inst_opts, &mut sink)
                                };
                                let ok_flag: WPARAM = if res.is_ok() { 1 } else { 0 };
                                let msg_param: LPARAM = match res {
                                    Ok(()) => 0,
                                    Err(e) => Box::into_raw(Box::new(e)) as LPARAM,
                                };
                                PostMessageW(hw, WM_APP_DONE, ok_flag, msg_param);
                            });
                            return 0;
                        }
                        _ => {}
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_PROGRESS => {
            let text_box = if lparam != 0 {
                Some(Box::from_raw(lparam as *mut String))
            } else {
                None
            };
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.progress_pct = (wparam as u32).min(100);
                if let Some(t) = text_box {
                    st.status_text = *t;
                }
                InvalidateRect(hwnd, null(), FALSE);
            }
            0
        }
        WM_APP_DONE => {
            WORKER_ACTIVE.store(false, Ordering::SeqCst);
            let err_box = if lparam != 0 {
                Some(Box::from_raw(lparam as *mut String))
            } else {
                None
            };
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.busy = false;
                if wparam == 1 {
                    st.finished = true;
                    st.had_error = false;
                    st.progress_pct = 100;
                } else {
                    st.finished = false;
                    st.had_error = true;
                    if let Some(e) = err_box {
                        let msg = (*e).clone();
                        st.status_text = msg.clone();
                        MessageBoxW(
                            hwnd,
                            to_wide(&msg).as_ptr(),
                            to_wide(APP_NAME).as_ptr(),
                            MB_OK | MB_ICONERROR,
                        );
                    }
                }
                sync_controls_to_mode(st);
            }
            0
        }
        WM_CLOSE => {
            if WORKER_ACTIVE.load(Ordering::SeqCst) {
                return 0;
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            if !ptr.is_null() {
                let st = Box::from_raw(ptr);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DeleteObject(st.br_bg as HGDIOBJ);
                DeleteObject(st.br_card as HGDIOBJ);
                DeleteObject(st.font_title as HGDIOBJ);
                DeleteObject(st.font_sub as HGDIOBJ);
                DeleteObject(st.font_body as HGDIOBJ);
                DeleteObject(st.font_btn as HGDIOBJ);
                DeleteObject(st.font_small as HGDIOBJ);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_gui(initial_dir: PathBuf, uninstall_mode: bool) -> i32 {
    unsafe {
        enable_dpi_awareness();
        let h_inst = GetModuleHandleW(null());
        let cls_name = to_wide("CaelestiaSetupWnd");

        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: h_inst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR),
            hbrBackground: GetStockObject(NULL_BRUSH) as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);

        let init_status = if uninstall_mode {
            "Ready to uninstall Caelestia WM cleanly.".to_string()
        } else if is_installed_at(&initial_dir) {
            "Existing installation detected — ready to update or uninstall.".to_string()
        } else {
            "Ready to install Caelestia WM.".to_string()
        };

        let st = Box::into_raw(Box::new(UiState {
            hwnd: null_mut(),
            dpi: 96,
            h_instance: h_inst,
            br_bg: null_mut(),
            br_card: null_mut(),
            font_title: null_mut(),
            font_sub: null_mut(),
            font_body: null_mut(),
            font_btn: null_mut(),
            font_small: null_mut(),
            edit_path: null_mut(),
            btn_browse: null_mut(),
            chk: [null_mut(); 5],
            chk_vals: [true, true, true, true, true],
            btn_restore: null_mut(),
            btn_probe: null_mut(),
            btn_mode: null_mut(),
            btn_primary: null_mut(),
            uninstall_mode,
            busy: false,
            finished: false,
            had_error: false,
            progress_pct: 0,
            status_text: init_status,
            initial_dir,
            uninst_chk_vals: [true, false],
        }));

        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            cls_name.as_ptr(),
            to_wide(&format!("{} Setup v{}", APP_NAME, APP_VERSION)).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            560,
            520,
            null_mut(),
            null_mut(),
            h_inst,
            st as LPVOID,
        );
        if hwnd.is_null() {
            let _ = Box::from_raw(st);
            return 1;
        }

        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);

        let mut msg: MSG = core::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        msg.wParam as i32
    }
}
