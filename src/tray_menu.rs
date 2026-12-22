#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::gpu::{draw_glass_card, draw_icon, draw_line, draw_text, fill_round, Align, GpuSurface};
use crate::sys::TrayItem;
use crate::win32::{qpc_now_ms, *};

// ---------------------------------------------------------------------------
// Tray menu state
// ---------------------------------------------------------------------------

static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);
static MENUPOPUP_HOOK: Mutex<Option<usize>> = Mutex::new(None);
static MENUPOPUP_TARGET_PID: AtomicU64 = AtomicU64::new(0);
static MENUPOPUP_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);

pub const TRAY_MENU_W: i32 = 224;
pub const TRAY_MENU_HEADER_H: i32 = 30;
pub const TRAY_MENU_ROW_H: i32 = 32;
pub const TRAY_MENU_PAD_Y: i32 = 6;
pub const TRAY_MENU_ITEM_COUNT: usize = 5;
pub const TRAY_MENU_H: i32 =
    TRAY_MENU_HEADER_H + TRAY_MENU_PAD_Y * 2 + (TRAY_MENU_ITEM_COUNT as i32) * TRAY_MENU_ROW_H + 8;

pub const TRAY_ACT_OPEN: i32 = 0;
pub const TRAY_ACT_NATIVE_MENU: i32 = 1;
pub const TRAY_ACT_TOGGLE_HIDE: i32 = 2;
pub const TRAY_ACT_OPEN_LOC: i32 = 3;
pub const TRAY_ACT_QUIT: i32 = 4;

pub fn is_tray_menu_open() -> bool {
    TRAY_MENU_OPEN.load(Ordering::Relaxed)
}

pub fn set_tray_menu_open(open: bool) {
    TRAY_MENU_OPEN.store(open, Ordering::Relaxed);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuEntry {
    pub action: i32,
    pub icon: &'static str,
    pub label: &'static str,
    pub danger: bool,
    pub sep_before: bool,
}

/// Builds the 5 themed entries for `CaelestiaTrayMenuWnd` (zero stubs).
pub fn tray_menu_entries(is_hidden: bool, quit_armed: bool) -> Vec<TrayMenuEntry> {
    vec![
        TrayMenuEntry {
            action: TRAY_ACT_OPEN,
            icon: "\u{E8A7}",
            label: "Open / Focus",
            danger: false,
            sep_before: false,
        },
        TrayMenuEntry {
            action: TRAY_ACT_NATIVE_MENU,
            icon: "\u{E712}",
            label: "Native App Menu...",
            danger: false,
            sep_before: false,
        },
        TrayMenuEntry {
            action: TRAY_ACT_TOGGLE_HIDE,
            icon: if is_hidden { "\u{E890}" } else { "\u{ED1A}" },
            label: if is_hidden { "Unhide in Tray" } else { "Hide from Tray" },
            danger: false,
            sep_before: true,
        },
        TrayMenuEntry {
            action: TRAY_ACT_OPEN_LOC,
            icon: "\u{E8DA}",
            label: "Open File Location",
            danger: false,
            sep_before: false,
        },
        TrayMenuEntry {
            action: TRAY_ACT_QUIT,
            icon: "\u{E7E8}",
            label: if quit_armed { "Sure? Click to Quit" } else { "Quit App" },
            danger: true,
            sep_before: true,
        },
    ]
}

/// Returns a stable lowercase identifier for `tray.hidden_items` persistence.
pub fn tray_item_id(it: &TrayItem) -> String {
    let base = Path::new(&it.exe_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !base.is_empty() {
        base
    } else {
        it.title.trim().to_ascii_lowercase()
    }
}

/// Pure helper: checks whether a tray item matches any entry in `tray.hidden_items`.
pub fn is_tray_item_hidden_by_cfg(it: &TrayItem, hidden_items: &[String]) -> bool {
    let id = tray_item_id(it);
    let title_l = it.title.trim().to_ascii_lowercase();
    hidden_items.iter().any(|h| {
        let hl = h.trim().to_ascii_lowercase();
        !hl.is_empty() && (hl == id || hl == title_l)
    })
}

/// Pure helper: positions the tray context menu clamped strictly inside `work_area`.
pub fn tray_menu_rect_clamped(anchor_x: i32, anchor_y: i32, mw: i32, mh: i32, work_area: Rect) -> Rect {
    let wa_l = work_area.left + 4;
    let wa_t = work_area.top + 4;
    let wa_r = (work_area.right - 4).max(wa_l + mw);
    let wa_b = (work_area.bottom - 4).max(wa_t + mh);
    let mut x = anchor_x + 4;
    if x + mw > wa_r {
        x = (anchor_x - mw - 4).max(wa_l);
    }
    x = x.clamp(wa_l, wa_r - mw);
    let y = anchor_y.clamp(wa_t, wa_b - mh);
    Rect { left: x, top: y, right: x + mw, bottom: y + mh }
}

/// Pure helper: hit-tests local coordinates inside `CaelestiaTrayMenuWnd`.
pub fn tray_menu_hit_test(mx: i32, my: i32, mw: i32, mh: i32) -> i32 {
    if mx < 6 || mx > mw - 6 || my < 0 || my >= mh {
        return -1;
    }
    let y0 = TRAY_MENU_HEADER_H + TRAY_MENU_PAD_Y;
    for i in 0..TRAY_MENU_ITEM_COUNT {
        let ry = y0 + (i as i32) * TRAY_MENU_ROW_H;
        if my >= ry && my < ry + TRAY_MENU_ROW_H {
            return i as i32;
        }
    }
    -1
}

/// Pure 2-click Quit confirmation transition.
/// Returns `(next_armed, should_quit_now)`.
#[inline]
pub fn tray_quit_confirm_step(currently_armed: bool) -> (bool, bool) {
    if currently_armed {
        (false, true)
    } else {
        (true, false)
    }
}

/// GPU-renders the custom Caelestia-themed tray context menu window.
pub fn render_tray_menu_gpu(
    surf: &GpuSurface,
    mw: i32,
    mh: i32,
    pal: Palette,
    entries: &[TrayMenuEntry],
    selected: i32,
    title: &str,
) {
    if !surf.begin(mw, mh) {
        return;
    }
    let w = mw as f32;
    let h = mh as f32;
    let fg = 0xFFE6_E8F2u32;
    let muted = 0xFF96_9CB4u32;
    let danger_fg = 0xFFF3_8BA8u32;
    let accent = 0xFF00_0000 | pal.primary;
    let accent_soft = 0x3300_0000 | pal.primary;

    draw_glass_card(0.0, 0.0, w, h, 11.0, pal);

    let hdr = if title.trim().is_empty() { "Tray App" } else { title.trim() };
    draw_text(11.0, true, Align::Left, accent, 12.0, 6.0, w - 24.0, 20.0, hdr);
    draw_line(10.0, TRAY_MENU_HEADER_H as f32 - 1.0, w - 10.0, TRAY_MENU_HEADER_H as f32 - 1.0, 0x22FF_FFFF, 1.0);

    let y0 = (TRAY_MENU_HEADER_H + TRAY_MENU_PAD_Y) as f32;
    for (i, e) in entries.iter().enumerate() {
        let ry = y0 + (i as f32) * (TRAY_MENU_ROW_H as f32);
        if e.sep_before && i > 0 {
            draw_line(12.0, ry, w - 12.0, ry, 0x1CFF_FFFF, 1.0);
        }
        let hov = selected == i as i32;
        if hov {
            let bg = if e.danger { 0x36F3_8BA8 } else { accent_soft };
            fill_round(7.0, ry + 2.0, w - 14.0, TRAY_MENU_ROW_H as f32 - 4.0, 7.0, bg);
        }
        let ic_col = if e.danger {
            danger_fg
        } else if hov {
            accent
        } else {
            muted
        };
        let tx_col = if e.danger {
            danger_fg
        } else if hov {
            0xFFFF_FFFF
        } else {
            fg
        };
        draw_icon(11.5, Align::Center, ic_col, 12.0, ry, 20.0, TRAY_MENU_ROW_H as f32, e.icon);
        draw_text(11.5, hov, Align::Left, tx_col, 36.0, ry, w - 46.0, TRAY_MENU_ROW_H as f32, e.label);
    }

    surf.end();
}

// ---------------------------------------------------------------------------
// Legacy compatibility types (kept for existing imports if needed)
// ---------------------------------------------------------------------------

pub const TRAY_MENU_SHOW: u32 = 1000;
pub const TRAY_MENU_RESTORE: u32 = 1001;
pub const TRAY_MENU_PIN_BAR: u32 = 1002;
pub const TRAY_MENU_PIN_OVERFLOW: u32 = 1003;
pub const TRAY_MENU_OPEN_LOCATION: u32 = 1004;
pub const TRAY_MENU_END_TASK: u32 = 1005;
pub const TRAY_MENU_SEPARATOR: u32 = 1006;

pub fn arm_menu_popup_hook(pid: u32) {
    unsafe {
        let hook = SetWinEventHook(
            EVENT_SYSTEM_MENUPOPUPSTART,
            EVENT_SYSTEM_MENUPOPUPSTART,
            null_mut(),
            menu_popup_callback,
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if !hook.is_null() {
            if let Ok(mut guard) = MENUPOPUP_HOOK.lock() {
                *guard = Some(hook as usize);
            }
        }
        MENUPOPUP_TARGET_PID.store(pid as u64, Ordering::Relaxed);
        MENUPOPUP_DEADLINE_MS.store(qpc_now_ms() as u64 + 400, Ordering::Relaxed);
    }
}

pub fn disarm_menu_popup_hook() {
    unsafe {
        if let Ok(mut guard) = MENUPOPUP_HOOK.lock() {
            if let Some(hook) = guard.take() {
                if hook != 0 {
                    let _ = UnhookWinEvent(hook as HwEventHook);
                }
            }
        }
    }
    MENUPOPUP_TARGET_PID.store(0, Ordering::Relaxed);
    MENUPOPUP_DEADLINE_MS.store(0, Ordering::Relaxed);
}

unsafe extern "system" fn menu_popup_callback(
    _hook: HwEventHook,
    event: u32,
    hwnd: Hwnd,
    _id_object: i32,
    _child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_MENUPOPUPSTART {
        return;
    }
    let target_pid = MENUPOPUP_TARGET_PID.load(Ordering::Relaxed);
    if target_pid == 0 {
        return;
    }
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, &mut pid);
    if pid as u64 != target_pid {
        return;
    }
    let _ = read_menu_items(hwnd);
}

pub fn read_menu_items(hwnd: Hwnd) -> Option<Vec<MenuItemInfo>> {
    unsafe {
        let h_menu: *mut c_void = SendMessageTimeoutW(
            hwnd,
            MN_GETHMENU,
            0,
            0,
            0x0002,
            200,
            null_mut(),
        ) as *mut c_void;
        if h_menu.is_null() {
            return None;
        }
        let count = GetMenuItemCount(h_menu);
        if count <= 0 {
            return None;
        }
        let mut items = Vec::new();
        for i in 0..count {
            let mut mii: MENUITEMINFOW = MENUITEMINFOW::default();
            mii.cb_size = std::mem::size_of::<MENUITEMINFOW>() as u32;
            mii.f_mask = MIIM_TYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU;
            mii.cch = 256;
            if GetMenuItemInfoW(h_menu, i as u32, 1, &mut mii) != 0 {
                let item_type = if (mii.f_type & MF_SEPARATOR) != 0 {
                    MenuItemType::Separator
                } else {
                    MenuItemType::Regular
                };
                items.push(MenuItemInfo {
                    item_type,
                    id: mii.w_id,
                    enabled: (mii.f_state & MF_DISABLED) == 0,
                    checked: (mii.f_state & 0x00000008) != 0,
                    submenu: !mii.h_sub_menu.is_null(),
                    text: String::new(),
                });
            }
        }
        if items.is_empty() { None } else { Some(items) }
    }
}

#[derive(Clone)]
pub struct MenuItemInfo {
    pub item_type: MenuItemType,
    pub id: u32,
    pub enabled: bool,
    pub checked: bool,
    pub submenu: bool,
    pub text: String,
}

#[derive(Clone, PartialEq)]
pub enum MenuItemType {
    Regular,
    Separator,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_entries_and_confirm_flow() {
        let normal = tray_menu_entries(false, false);
        assert_eq!(normal.len(), 5);
        assert_eq!(normal[0].label, "Open / Focus");
        assert_eq!(normal[1].label, "Native App Menu...");
        assert_eq!(normal[2].label, "Hide from Tray");
        assert_eq!(normal[3].label, "Open File Location");
        assert_eq!(normal[4].label, "Quit App");

        let hidden_armed = tray_menu_entries(true, true);
        assert_eq!(hidden_armed[2].label, "Unhide in Tray");
        assert!(hidden_armed[4].label.contains("Sure?"));

        // 2-click confirm guard
        assert_eq!(tray_quit_confirm_step(false), (true, false));
        assert_eq!(tray_quit_confirm_step(true), (false, true));
    }

    #[test]
    fn tray_menu_rect_clamps_to_work_area_and_hit_tests() {
        let wa = Rect { left: 0, top: 40, right: 1366, bottom: 768 };
        let r_br = tray_menu_rect_clamped(1355, 740, TRAY_MENU_W, TRAY_MENU_H, wa);
        assert!(r_br.right <= wa.right - 4);
        assert!(r_br.bottom <= wa.bottom - 4);
        assert!(r_br.left >= wa.left + 4);
        assert!(r_br.top >= wa.top + 4);

        let r_tl = tray_menu_rect_clamped(-10, 5, TRAY_MENU_W, TRAY_MENU_H, wa);
        assert_eq!(r_tl.left, 4);
        assert_eq!(r_tl.top, 44);

        assert_eq!(tray_menu_hit_test(20, 10, TRAY_MENU_W, TRAY_MENU_H), -1); // header
        assert_eq!(tray_menu_hit_test(20, TRAY_MENU_HEADER_H + TRAY_MENU_PAD_Y + 4, TRAY_MENU_W, TRAY_MENU_H), 0);
        assert_eq!(tray_menu_hit_test(20, TRAY_MENU_HEADER_H + TRAY_MENU_PAD_Y + TRAY_MENU_ROW_H * 4 + 4, TRAY_MENU_W, TRAY_MENU_H), 4);
        assert_eq!(tray_menu_hit_test(-1, 60, TRAY_MENU_W, TRAY_MENU_H), -1);
    }
}
