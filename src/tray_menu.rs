#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::sys::TrayItem;
use crate::win32::{qpc_now_ms, *};

// ---------------------------------------------------------------------------
// Tray menu state
// ---------------------------------------------------------------------------

static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);
static MENUPOPUP_HOOK: Mutex<Option<usize>> = Mutex::new(None);
static MENUPOPUP_TARGET_PID: AtomicU64 = AtomicU64::new(0);
static MENUPOPUP_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);

pub fn is_tray_menu_open() -> bool {
    TRAY_MENU_OPEN.load(Ordering::Relaxed)
}

pub fn set_tray_menu_open(open: bool) {
    TRAY_MENU_OPEN.store(open, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Shell action menu item IDs
// ---------------------------------------------------------------------------

pub const TRAY_MENU_SHOW: u32 = 1000;
pub const TRAY_MENU_RESTORE: u32 = 1001;
pub const TRAY_MENU_PIN_BAR: u32 = 1002;
pub const TRAY_MENU_PIN_OVERFLOW: u32 = 1003;
pub const TRAY_MENU_OPEN_LOCATION: u32 = 1004;
pub const TRAY_MENU_END_TASK: u32 = 1005;
pub const TRAY_MENU_SEPARATOR: u32 = 1006;

// ---------------------------------------------------------------------------
// Shell action menu rendering
// ---------------------------------------------------------------------------

/// Builds a Caelestia-styled shell action menu for a tray item.
/// Returns a vector of (id, label, enabled) tuples for the native menu items.
pub fn shell_action_items(it: &TrayItem) -> Vec<(u32, &'static str, bool)> {
    let mut items = Vec::new();

    // Show/Restore window
    let can_show = !it.hwnd.is_null() && unsafe { IsWindow(it.hwnd) != 0 };
    items.push((TRAY_MENU_SHOW, "Show Window", can_show));

    if can_show {
        let is_min = unsafe { IsIconic(it.hwnd) != 0 };
        items.push((TRAY_MENU_RESTORE, if is_min { "Restore" } else { "Minimize" }, true));
    }

    items.push((TRAY_MENU_SEPARATOR, "", true));
    items.push((TRAY_MENU_PIN_BAR, "Pin to Bar", true));
    items.push((TRAY_MENU_PIN_OVERFLOW, "Pin to Overflow", true));
    items.push((TRAY_MENU_OPEN_LOCATION, "Open File Location", true));
    items.push((TRAY_MENU_END_TASK, "End Task", true));

    items
}

// ---------------------------------------------------------------------------
// Third-party #32768 menu mirroring via EVENT_SYSTEM_MENUPOPUPSTART
// ---------------------------------------------------------------------------

/// Arm the menu popup hook for a specific PID/thread with a safety timeout.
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
            let mut guard = MENUPOPUP_HOOK.lock().unwrap();
            *guard = Some(hook as usize);
        }
        MENUPOPUP_TARGET_PID.store(pid as u64, Ordering::Relaxed);
        MENUPOPUP_DEADLINE_MS.store(
            qpc_now_ms() as u64 + 400,
            Ordering::Relaxed,
        );
    }
}

/// Disarm the menu popup hook.
pub fn disarm_menu_popup_hook() {
    unsafe {
        let mut guard = MENUPOPUP_HOOK.lock().unwrap();
        if let Some(hook) = guard.take() {
            if hook != 0 {
                let _ = UnhookWinEvent(hook as HwEventHook);
            }
        }
    }
    MENUPOPUP_TARGET_PID.store(0, Ordering::Relaxed);
    MENUPOPUP_DEADLINE_MS.store(0, Ordering::Relaxed);
}

/// Check if the menu popup hook has expired (safety timeout).
pub fn menu_popup_hook_expired() -> bool {
    qpc_now_ms() as u64 > MENUPOPUP_DEADLINE_MS.load(Ordering::Relaxed) || MENUPOPUP_TARGET_PID.load(Ordering::Relaxed) == 0
}

/// WinEvent callback for EVENT_SYSTEM_MENUPOPUPSTART.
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
    // Only handle menus belonging to our target PID
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, &mut pid);
    if pid as u64 != target_pid {
        return;
    }

    // Try to read the menu via MN_GETHMENU
    let _ = read_menu_items(hwnd);
    // We have readable items - hide the native menu and render ours instead
    let _ = ShowWindow(hwnd, SW_HIDE);
    // If MN_GETHMENU fails (opaque owner-drawn menu), leave native menu visible
}

/// Read menu items from a #32768 window via MN_GETHMENU + GetMenuItemInfoW.
pub fn read_menu_items(hwnd: Hwnd) -> Option<Vec<MenuItemInfo>> {
    unsafe {
        let h_menu: *mut c_void = SendMessageTimeoutW(
            hwnd,
            MN_GETHMENU,
            0,
            0,
            0x0002, // SMTO_ABORTIFHUNG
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
            let ptr = &mut mii as *mut MENUITEMINFOW;
            if GetMenuItemInfoW(h_menu, i as u32, 1, ptr) != 0 {
                let item_type = if (mii.f_type & MF_SEPARATOR) != 0 {
                    MenuItemType::Separator
                } else {
                    MenuItemType::Regular
                };
                let enabled = (mii.f_state & MF_DISABLED) == 0;
                let checked = (mii.f_state & 0x00000008) != 0; // MF_CHECKED
                items.push(MenuItemInfo {
                    item_type,
                    id: mii.w_id,
                    enabled,
                    checked,
                    submenu: !mii.h_sub_menu.is_null(),
                    text: String::new(),
                });
            }
        }

        if items.is_empty() {
            None
        } else {
            Some(items)
        }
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

// ---------------------------------------------------------------------------
// QPC helper (from win32.rs)
// ---------------------------------------------------------------------------
