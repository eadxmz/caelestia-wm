#![windows_subsystem = "windows"]
#![allow(dead_code, non_snake_case)]

mod animation;
mod bar_ui;
mod config;
mod dock_ui;
mod gpu;
mod health;
mod hooks;
mod popups;
mod radios;
mod smtc;
mod sys;
mod win32;
mod audio;
mod brightness;
mod run_dialog;
mod tray_menu;
mod weather;
mod wm;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use bar_ui::{render_bar_gpu, BarRenderState, HitPill, PillKind};
use dock_ui::{drawer_target_height, hit_test_dock, rail_target_height, render_dock_gpu, render_osd_gpu, render_switcher_gpu, DOCK_MARGIN_LEFT, DRAWER_W, RAIL_W};
use gpu::{
    desktop_surface_sig, draw_wallpaper_transition, init_gpu, pack_wallpaper_mode, shutdown_gpu,
    wallpaper_mode_for_style, wallpaper_wipe_dir_code, GpuBmp, GpuSurface, IconCache,
};
use hooks::{
    clear_alt_tab_active, disarm_ffm, get_ffm_delay_ms, perform_ffm_hover, request_rehook,
    request_rehook_if_idle, reset_modifier_state, should_allow_alttab_switcher,
    spawn_hooks_thread, stop_hooks_thread, sync_hook_table,
    ACT_BRIGHT_DOWN, ACT_BRIGHT_UP, ACT_CLOSE, ACT_CYCLE_NEXT, ACT_CYCLE_PREV, ACT_FLIP_H,
    ACT_FLIP_V, ACT_FOCUS_DOWN, ACT_FOCUS_LEFT, ACT_FOCUS_RIGHT, ACT_FOCUS_UP, ACT_FOCUS_WS_BASE,
    ACT_MEDIA_NEXT, ACT_MEDIA_PLAY, ACT_MEDIA_PREV, ACT_MINIMIZE, ACT_MOVE_DOWN, ACT_MOVE_LEFT,
    ACT_MOVE_RIGHT, ACT_MOVE_UP, ACT_MOVE_WS_BASE, ACT_OPEN_FILES, ACT_PROMOTE, ACT_RELOAD_CFG,
    ACT_RESIZE_H_DEC, ACT_RESIZE_H_INC, ACT_RESIZE_V_DEC, ACT_RESIZE_V_INC, ACT_RETILE, ACT_SNIP,
    ACT_SPLIT_H, ACT_SPLIT_V, ACT_TOGGLE_FLOAT, ACT_TOGGLE_MONOCLE, ACT_VOL_DOWN, ACT_VOL_MUTE,
    ACT_VOL_UP,
    ALT_SPACE_PRESSED,
};
use popups::{popup_dimensions, popup_dimensions_ext, render_popup_gpu, PopupKind, PopupRenderState, HOME_ITEMS};
use audio::{
    audio_backend, bt_connected_but_not_default_from_lists, bt_connected_missing_active_endpoint,
    fallback_output_when_missing, list_output_devices, list_output_devices_by_state,
    pick_newly_connected_output, set_default_output, should_emit_external_volume_ui,
};
use brightness::{last_self_brightness_ms, mark_self_brightness_set, should_emit_external_brightness_ui, spawn_brightness_watcher, stop_brightness_watcher};
use radios::{bt_forget_ex, bt_pair, bt_query_devices, bt_toggle, bt_toggle_device, forget_cancel, forget_step, format_airplane_failure, format_bt_toggle_status, reset_pending_flags, spawn_snapshot_refresh, wifi_connect_new, wifi_connect_saved, wifi_disconnect, wifi_forget, wifi_scan, wifi_toggle, BtForgetResult, ForgetKind, ForgetPendingGuard, ForgetStep, ScopedStatuses, STATUS_TTL_MS};
use smtc::{enqueue_media_cmd, get_media_snapshot, spawn_smtc_thread, MediaArtCache, MediaSnapshot};
use sys::{activate_tray_item, apply_wallpaper, available_letters, broadcast_taskbar_created, decode_wall_screen_bytes, decode_wall_thumb_bytes, execute_search_item, filter_and_sort_search, handle_tray_copydata, index_apps, is_high_perf_plan, open_browser_app, open_files_app, read_brightness, refresh_tray_items, resolve_wallpaper_path, sample_battery, sample_cpu, sample_ram, scan_wallpapers, set_brightness, set_desktop_wallpaper_only, set_eye_warm, spawn_apps_cache_refresh, sync_theme_for_path, toggle_power_plan, trigger_sync_theme, wall_cache_dir, wall_cache_key, AppCategory, AppEntry, BtItem, NetBtSnapshot, NetItem, TrayItem};
use tray_menu::{
    disarm_menu_popup_hook, is_tray_item_hidden_by_cfg, is_tray_menu_open,
    read_menu_items, render_tray_menu_gpu, set_tray_menu_open, tray_item_id, tray_menu_entries,
    tray_menu_hit_test, tray_menu_rect_clamped, tray_quit_confirm_step, MenuItemInfo,
    MenuItemType, TRAY_ACT_NATIVE_MENU, TRAY_ACT_OPEN, TRAY_ACT_OPEN_LOC, TRAY_ACT_QUIT,
    TRAY_ACT_TOGGLE_HIDE, TRAY_MENU_H, TRAY_MENU_ITEM_COUNT, TRAY_MENU_W,
};
use win32::*;
use wm::{should_reject_stale_ws_event, Dir, DockAppInfo, SplitAxis, WmAction, WmEngine, WM_SELF_MOVING, WS_COUNT};

const TIMER_FAST_CLOCK: usize = 1;
const TIMER_METRICS: usize = 2;
const TIMER_NET_SLOW: usize = 3;
const TIMER_WM_DEBOUNCE: usize = 5;
const TIMER_HIDE_TRAY: usize = 7;
const TIMER_FFM: usize = 8;
const TIMER_STARTUP_DEFER: usize = 9;
const TIMER_POST_SPAWN_DRIFT: usize = 25;
const TIMER_AUDIO_REBIND: usize = 26;
const TIMER_HOOK_WATCHDOG: usize = 27;
const TIMER_OSD_SUPPRESS: usize = 28;
const TIMER_HEALTH_POLL: usize = 29;
const TIMER_HEALTH_DEBOUNCE: usize = 30;

const TIMER_OUTSIDE_CLICK: usize = 12;

const TIMER_DOCK_OUTSIDE: usize = 21;
const TIMER_SW_ALT_GUARD: usize = 23;
const TIMER_OSD_HIDE: usize = 24;

static WALL_GEN: AtomicUsize = AtomicUsize::new(0);
static WALL_TRANS_GEN: AtomicUsize = AtomicUsize::new(0);
static WM_DEBOUNCE_PENDING: AtomicBool = AtomicBool::new(false);
static AIRPLANE_LAST_DETAIL: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static WP_OS_DONE_GEN: AtomicU64 = AtomicU64::new(0);

struct ForgetDoneMsg {
    is_wifi: bool,
    ok: bool,
    needs_settings: bool,
    label: String,
}

struct ScanDoneMsg {
    is_wifi: bool,
    bts: Vec<BtItem>,
    nearby: Vec<BtItem>,
    wifi_nets: Vec<NetItem>,
}
// Resize event coalescing: at most one frame tick per burst (i5-4200U CPU hygiene)
static RESIZE_COALESCE_UNTIL: AtomicU64 = AtomicU64::new(0);
static POST_SPAWN_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static OSD_SUPPRESS_PASS: AtomicU8 = AtomicU8::new(0);
static AUDIO_REBIND_STAGE: AtomicU8 = AtomicU8::new(0);
static BT_A2DP_REPAIR_INFLIGHT: AtomicBool = AtomicBool::new(false);
static BT_A2DP_LAST_HEAL_MS: AtomicU64 = AtomicU64::new(0);

/// Staggered audio endpoint refresh (250ms -> 1000ms -> 2400ms) so newly
/// connected Bluetooth A2DP headphones always appear in the sound menu once
/// Audiosrv finishes activating them.
fn schedule_audio_rebind(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    AUDIO_REBIND_STAGE.store(1, Ordering::Release);
    unsafe { let _ = SetTimer(hwnd, TIMER_AUDIO_REBIND, 250, null_mut()); }
}
static TIMER_1MS_ON: AtomicBool = AtomicBool::new(false);
static APPBAR_REG: AtomicBool = AtomicBool::new(false);
// Caffeine keep-awake backend. A persistent long-lived thread (spawned in
// main()) owns SetThreadExecutionState for the whole session; the main thread
// only flips these atomics (0=Off, 1=30m, 2=1h, 3=2h, 4=∞).
static CAFFEINE_MODE: AtomicU8 = AtomicU8::new(0);
static CAFFEINE_DEADLINE: AtomicU64 = AtomicU64::new(0); // f64::to_bits of qpc deadline ms; 0 = ∞
static CAFFEINE_STOP: AtomicBool = AtomicBool::new(false); // set on WM_DESTROY to shut the thread down
static CAFFEINE_LOCK: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new(); // wakes the thread immediately on toggle/exit

// Panic-safe snapshot of Eye Care state (updated on every set_eye_warm /
// saved_gamma mutation) so the panic hook can restore gamma without borrowing CTX_PTR.
static PANIC_EYE_WARM: AtomicBool = AtomicBool::new(false);
static PANIC_SAVED_GAMMA: Mutex<Option<[u16; 768]>> = Mutex::new(None);

fn panic_sync_eye_warm(eye_warm: bool, saved_gamma: &Option<[u16; 768]>) {
    PANIC_EYE_WARM.store(eye_warm, Ordering::Relaxed);
    *PANIC_SAVED_GAMMA.lock().unwrap() = *saved_gamma;
}

const CAFFEINE_ES: u32 = ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED;

fn caffeine_clear_es() {
    unsafe { let _ = SetThreadExecutionState(ES_CONTINUOUS); }
}

fn caffeine_pair() -> &'static (Mutex<bool>, Condvar) {
    CAFFEINE_LOCK.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

// Persistent keep-awake thread: owns SetThreadExecutionState for the whole
// session. It blocks on a condvar while Off (idle wakeups = 0) and is notified
// immediately on toggle/expiry/exit. The main thread only flips the atomics and
// notifies; the thread itself drops the keep-awake state on any transition to
// Off (toggle-off, expiry, WM_DESTROY).
fn caffeine_thread() {
    let pair = caffeine_pair();
    let mut prev_mode: u8 = 0;
    'session: loop {
        let mut g = match pair.0.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let stopped = CAFFEINE_STOP.load(Ordering::Acquire);
        if stopped {
            drop(g);
            if prev_mode != 0 { caffeine_clear_es(); }
            break 'session;
        }
        let mode = CAFFEINE_MODE.load(Ordering::Acquire);
        if mode == 0 {
            // Off: block until notified (idle wakeups = 0). Transition to Off
            // (toggle-off/expiry) drops the keep-awake state here.
            if prev_mode != 0 { caffeine_clear_es(); }
            g = match pair.1.wait(g) {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            drop(g);
            prev_mode = 0;
            continue;
        }
        drop(g);
        // On: enforce expiry, re-assert keep-awake state, then nap up to 1s
        // (interrupted immediately on toggle-off/stop via the condvar).
        let now = qpc_now_ms();
        if mode != 4 {
            // CAFFEINE_DEADLINE is stored before CAFFEINE_MODE (Release); load
            // MODE then DEADLINE with Acquire so the deadline is always visible.
            let deadline = f64::from_bits(CAFFEINE_DEADLINE.load(Ordering::Acquire));
            if deadline != 0.0 && now >= deadline {
                CAFFEINE_MODE.store(0, Ordering::Release);
                caffeine_clear_es();
                prev_mode = 0;
                let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                if !mh.is_null() { unsafe { let _ = PostMessageW(mh, WM_APP_CAFFEINE_EXPIRED, 0, 0); } }
                continue;
            }
        }
        unsafe { let _ = SetThreadExecutionState(CAFFEINE_ES); }
        prev_mode = mode;
        let g = match pair.0.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let _ = pair.1.wait_timeout(g, Duration::from_secs(1));
    }
}
static VSYNC_PAIR: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();
static VSYNC_QUEUED: AtomicBool = AtomicBool::new(false);
static VSYNC_STOP: AtomicBool = AtomicBool::new(false);

#[inline]
fn vsync_pair() -> &'static (Mutex<bool>, Condvar) {
    VSYNC_PAIR.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

fn spawn_vsync_thread() -> thread::JoinHandle<()> {
    thread::spawn(|| {
        let pair = vsync_pair();
        let mut last_tick_ms = qpc_now_ms();
        loop {
            let mut active = match pair.0.lock() {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            while !*active && !VSYNC_STOP.load(Ordering::Relaxed) {
                active = match pair.1.wait(active) {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
            }
            if VSYNC_STOP.load(Ordering::Relaxed) {
                break;
            }
            drop(active);

            let _ = crate::gpu::wait_vblank();
            let now = qpc_now_ms();
            let el = now - last_tick_ms;
            if el < 14.5 {
                let rem = ((16.0 - el).ceil() as u64).clamp(1, 16);
                thread::sleep(Duration::from_millis(rem));
            }
            last_tick_ms = qpc_now_ms();
            if VSYNC_STOP.load(Ordering::Relaxed) {
                break;
            }
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            if !mh.is_null() && !VSYNC_QUEUED.swap(true, Ordering::AcqRel) {
                unsafe {
                    if PostMessageW(mh, WM_APP_VSYNC_TICK, 0, 0) == 0 {
                        VSYNC_QUEUED.store(false, Ordering::Release);
                    }
                }
            }
        }
    })
}

fn set_hires_timer(on: bool) {
    let was = TIMER_1MS_ON.swap(on, Ordering::Relaxed);
    if on && !was {
        unsafe { let _ = timeBeginPeriod(1); }
    } else if !on && was {
        unsafe { let _ = timeEndPeriod(1); }
    }
}

struct AppCtx {
    cfg: BarConfig,
    pal: Palette,
    pal_from: Palette,
    pal_to: Palette,
    pal_anim_ms: f64,
    pal_animating: bool,
    icons: IconCache,
    media_art: MediaArtCache,
    media: MediaSnapshot,
    wm: WmEngine,

    // Surfaces
    bar_surf: GpuSurface,
    pop_surf: GpuSurface,
    dock_surf: GpuSurface,
    sw_surf: GpuSurface,
    osd_surf: GpuSurface,

    // Bar state
    bar_rect: Rect,
    dock_rect: Rect,
    pills: Vec<HitPill>,
    hover_pill: Option<PillKind>,
    tracking_bar: bool,
    ws_anim_pos: f32,
    ws_pill_anim: animation::AnimatedValue<f32>,
    last_frame_inst: Option<std::time::Instant>,
    active_title: String,
    active_mode: String,
    active_alt: bool,
    suppressed_hide: bool,
    user_drag_hwnd: isize,

    // Clock & metrics
    clock_str: String,
    clock_alt_str: String,
    clock_alt: bool,
    year: i32,
    month: i32,
    day: i32,
    view_year: i32,
    view_month: i32,
    prev_idle: u64,
    prev_kern: u64,
    prev_user: u64,
    cpu_pct: u32,
    ram_pct: u32,
    ram_used_gb: f32,
    ram_alt: bool,

    // Audio / brightness / battery / net
    vol_pct: u32,
    vol_muted: bool,
    bright_pct: Option<u32>,
    high_perf: bool,
    eye_warm: bool,
    saved_gamma: Option<[u16; 768]>,
    batt_present: bool,
    batt_pct: u32,
    batt_charging: bool,
    batt_secs: u32,
    batt_alt: bool,
    wifi_connected: bool,
    wifi_radio_on: bool,
    wifi_ssid: String,
    wifi_sig: u32,
    wifi_alt: bool,
    wifi_nets: Vec<NetItem>,
    wifi_auth_ssid: Option<String>,
    wifi_auth_pass: String,
    wifi_auth_auth: u32,
    wifi_auth_cipher: u32,
    wifi_auth_reveal: bool,
    forget_pending: Option<ForgetKind>,
    forget_armed_ms: f64,
    statuses: ScopedStatuses,
    wifi_scanning: bool,
    bt_radio_on: bool,
    bt_devs: Vec<BtItem>,
    bt_nearby: Vec<BtItem>,
    bt_scanning: bool,
    bt_scan_started_ms: f64,
    last_net_gen: usize,
    last_drag_end_hwnd: isize,
    last_drag_end_ms: f64,
    tray_items: Vec<TrayItem>,
    tray_menu_items: Vec<MenuItemInfo>,
    tray_menu_target: Option<TrayItem>,
    tray_menu_surf: GpuSurface,
    tray_menu_rect: Rect,
    tray_menu_sel: i32,
    tray_menu_quit_armed: bool,
    tray_menu_quit_ms: f64,
    prev_fg_elevated: bool,
    weather_str: String,
    // Control Center quick-toggle state
    airplane_mode: bool,
    caffeine_state: u8, // 0=Off, 1=30m, 2=1h, 3=2h, 4=∞
    caffeine_deadline_ms: f64,
    dnd_enabled: bool,
    power_mode: u8, // 0=Power Saver, 1=Balanced, 2=Performance
    mic_muted: bool,
    cc_tab: u8, // 0=Quick toggles, 1=Audio output picker
    output_devices: Vec<(String, String, bool)>, // (id, friendly_name, is_default) for cc_tab 1
    health: health::HealthSnapshot,
    known_output_ids: HashSet<String>,
    bt_mismatch: bool,
    airplane_pending: bool,

    // Popup state machine: Hidden -> Opening(t) -> Open -> Closing(t) -> Hidden
    popup: PopupKind,
    popup_state: PopupState,
    popup_gen: u64,
    popup_rect: Rect,
    popup_anchor: bar_ui::RectF,
    popup_w: i32,
    popup_h: i32,
    popup_hover: i32,
    popup_focus_open_ms: f64,
    slider_drag: u8,
    search_query: String,
    search_apps: Vec<AppEntry>,
    search_sel: usize,
    search_scroll: usize,
    search_cat: AppCategory,
    search_sort_az: bool,
    search_letter: Option<char>,
    run_query: String,
    run_mru: Vec<String>,
    run_error: String,
    run_cursor: usize,
    wallpapers: Vec<PathBuf>,
    wp_thumbs: HashMap<usize, GpuBmp>,
    wp_sel: usize,
    wp_scroll_cur: f32,
    wp_scroll_target: f32,
    wp_scroll_start: f32,
    wp_scroll_ms: f64,
    wp_loading: bool,

    // SideDock state
    dock_open: bool,
    dock_pinned: bool,
    dock_cur_w: i32,
    dock_cur_h: i32,
    dock_target_h: i32,
    dock_state: DockState,
    dock_anim_ms: f64,
    dock_hov_zone: i32,
    dock_hov_item: i32,
    dock_hov_close: bool,
    dock_apps: Vec<DockAppInfo>,

    // Switcher & OSD
    sw_items: Vec<DockAppInfo>,
    sw_sel: usize,
    sw_sel_cur: f32,
    sw_sel_start: f32,
    sw_sel_ms: f64,
    sw_visible: bool,
    sw_anim_ms: f64,
    sw_animating: bool,
    osd_is_vol: bool,
    osd_pct: u32,
    osd_pct_cur: f32,
    osd_pct_start: f32,
    osd_fill_ms: f64,
    osd_muted: bool,
    osd_anim_ms: f64,
    osd_phase: u8, // 0=idle, 1=opening, 2=closing
    osd_animating: bool,

    // Smooth GPU Wallpaper Transitions (5 shader-free D2D geometric modes + 2-phase settle dissolve)
    wp_trans_surf: GpuSurface,
    wp_old_bmp: Option<GpuBmp>,
    wp_new_bmp: Option<GpuBmp>,
    wp_trans_ms: f64,
    wp_last_step_ms: f64,
    wp_progress: f32,
    wp_os_done_ms: f64,
    wp_fade_ms: f64,
    wp_fade_phase: u8,
    wp_os_confirmed: bool,
    wp_pending_palette: bool,
    wp_trans_origin: (f32, f32),
    wp_pending_path: Option<PathBuf>,
    wp_trans_mode: i32,
    wp_transition_id: u64,
    // LRU cache for carousel thumbnails at display resolution (key: canonical path)
    wp_thumb_lru: Vec<(String, ThumbEntry)>,
    wp_thumb_lru_order: Vec<String>,
    // Clamped delta time to prevent spiral-of-death on slow frames
    last_frame_dt: f64,
}

/// Popup state machine FSM.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PopupState {
    Hidden,       // Popup not visible, no animation
    Opening(f64), // Animating in (start_ms stored)
    Open,         // Fully visible and interactive
    Closing(f64), // Animating out (start_ms stored)
}

/// Dock auto-hide state machine FSM.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DockState {
    Hidden,   // Dock not visible (rail collapsed, opacity 0)
    Opening,  // Animating rail in (opacity 0→1, slide in)
    Open,     // Dock fully visible (rail or drawer)
    Closing,  // Animating rail out (opacity 1→0, slide out)
}

fn any_anim_active(c: &AppCtx) -> bool {
    c.wm.animating
        || c.wm.anim.has_active()
        || c.wm.has_gpu_thumbs()
        || c.wm.border_anim.active
        || c.wp_pending_path.is_some() && c.wp_fade_phase == 0
        || c.pal_animating
        || matches!(c.dock_state, DockState::Opening | DockState::Closing)
        || matches!(c.popup_state, PopupState::Opening(_) | PopupState::Closing(_))
        || c.sw_animating
        || c.osd_animating
        || c.user_drag_hwnd != 0
        || c.ws_pill_anim.is_active()
        || (c.popup == PopupKind::Wallpapers && (c.wp_scroll_cur - c.wp_scroll_target).abs() > 0.002)
}

fn refresh_hires_timer(c: &AppCtx) {
    let active = any_anim_active(c);
    set_hires_timer(active);
    let pair = vsync_pair();
    if let Ok(mut g) = pair.0.lock() {
        if *g != active {
            *g = active;
            if active {
                pair.1.notify_one();
            }
        }
    }
}

fn sync_ws_pill_anim(c: &mut AppCtx, old_ws: usize) {
    if c.wm.active_ws != old_ws {
        let dur = if c.cfg.enable_animations { 0.26 } else { 0.0 };
        c.ws_pill_anim.retarget(c.wm.active_ws as f32, dur, animation::BezierCurve::HYPR_SMOOTH);
        refresh_hires_timer(c);
    }
}

static mut CTX_PTR: *mut AppCtx = null_mut();

#[inline]
fn ctx_mut() -> &'static mut AppCtx {
    unsafe { &mut *CTX_PTR }
}

fn update_clock(c: &mut AppCtx) {
    let mut st: SystemTime = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut st); }
    let full = config::get_config_snapshot();
    let use_24h = full.clock.format.to_ascii_lowercase().contains("24");
    let show_sec = full.clock.show_seconds;
    let base_time = if use_24h {
        if show_sec {
            format!("{:02}:{:02}:{:02}", st.w_hour, st.w_minute, st.w_second)
        } else {
            format!("{:02}:{:02}", st.w_hour, st.w_minute)
        }
    } else {
        let ap = if st.w_hour >= 12 { "PM" } else { "AM" };
        let h12 = if st.w_hour % 12 == 0 { 12 } else { st.w_hour % 12 };
        if show_sec {
            format!("{}:{:02}:{:02} {}", h12, st.w_minute, st.w_second, ap)
        } else {
            format!("{}:{:02} {}", h12, st.w_minute, ap)
        }
    };
    c.clock_str = if full.weather.enabled && !c.weather_str.is_empty() {
        format!("{} · {}", base_time, c.weather_str)
    } else {
        base_time
    };
    let dows = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let mons = ["", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let dn = dows.get(st.w_day_of_week as usize).copied().unwrap_or("");
    let mn = mons.get(st.w_month as usize).copied().unwrap_or("");
    c.clock_alt_str = if full.clock.show_date {
        format!("{} {} {}", dn, mn, st.w_day)
    } else {
        c.clock_str.clone()
    };
    c.year = st.w_year as i32;
    c.month = st.w_month as i32;
    c.day = st.w_day as i32;
}

fn schedule_clock_timer(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    let full = config::get_config_snapshot();
    let mut st: SystemTime = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut st); }
    let delay = config::clock_timer_delay_ms(full.clock.show_seconds, st.w_second);
    unsafe { let _ = SetTimer(hwnd, TIMER_FAST_CLOCK, delay, null_mut()); }
}

fn schedule_watchdog_timer(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    let ms = config::get_config_snapshot().hotkeys.auto_rehook_ms;
    unsafe {
        if ms > 0 {
            let _ = SetTimer(hwnd, TIMER_HOOK_WATCHDOG, ms.max(5000), null_mut());
        } else {
            let _ = KillTimer(hwnd, TIMER_HOOK_WATCHDOG);
        }
    }
}

fn apply_tray_hidden_from_cfg(items: &mut [TrayItem]) {
    let hidden = config::get_config_snapshot().tray.hidden_items;
    for it in items.iter_mut() {
        it.hidden = is_tray_item_hidden_by_cfg(it, &hidden);
    }
}

fn update_metrics(c: &mut AppCtx) {
    c.cpu_pct = sample_cpu(&mut c.prev_idle, &mut c.prev_kern, &mut c.prev_user);
    let (rp, ug, _) = sample_ram();
    c.ram_pct = rp;
    c.ram_used_gb = ug;
    let (bp, bpct, bch, bsec) = sample_battery();
    c.batt_present = bp;
    c.batt_pct = bpct;
    c.batt_charging = bch;
    c.batt_secs = bsec;
    c.bright_pct = read_brightness();
    c.high_perf = is_high_perf_plan();
}

fn refresh_bt_mismatch(c: &mut AppCtx) {
    let connected: Vec<String> = c.bt_devs.iter().filter(|d| d.connected).map(|d| d.name.clone()).collect();
    c.bt_mismatch = bt_connected_but_not_default_from_lists(&c.output_devices, &connected);
}

/// Refreshes active output devices and, when `allow_auto_switch` is true,
/// automatically switches Windows's default playback device across all 3 roles
/// to any newly connected sound output (preferring stereo A2DP Headphones over
/// Hands-Free mono). Subsequent manual switches by the user are always respected
/// because `known_output_ids` tracks already-seen endpoints.
fn sync_output_devices(c: &mut AppCtx, allow_auto_switch: bool) -> bool {
    let devs = list_output_devices();
    let mut switched = false;
    if allow_auto_switch {
        if let Some(new_id) = pick_newly_connected_output(&c.known_output_ids, &devs) {
            if set_default_output(&new_id) {
                switched = true;
            }
        } else if let Some(fb_id) = fallback_output_when_missing(&devs) {
            if set_default_output(&fb_id) {
                switched = true;
            }
        }
    }
    let final_devs = if switched { list_output_devices() } else { devs };
    c.known_output_ids = final_devs.iter().map(|(id, _, _)| id.to_ascii_lowercase()).collect();
    c.output_devices = final_devs;
    refresh_bt_mismatch(c);
    if switched {
        let (vp, vm) = audio_backend().read();
        c.vol_pct = vp;
        c.vol_muted = vm;
        if config::get_config_snapshot().hardware_keys.replace_native_osd {
            show_osd(true, vp, vm);
        }
    }
    switched
}

/// Self-recovery for classic BT audio devices (e.g. JBL TUNE510BT) that report
/// connected while Windows leaves their render endpoint at NOTPRESENT (state=4).
/// Runs strictly off the UI thread with a 20s cooldown:
///   1. Enable-only A2DP/HFP/Headset profile restore (NEVER calls DISABLE).
///   2. If still stuck after 600ms, safely restarts BTAGService, bthavctpsvc, and
///      Audiosrv via native SCM (zero PowerShell; silently skips if non-admin)
///      and triggers a native cfgmgr32 PnP rescan.
///   3. Posts WM_DEVICECHANGE so staggered TIMER_AUDIO_REBIND picks up and
///      auto-switches to stereo Headphones the instant Windows activates it.
fn trigger_bt_audio_repair_if_stuck(c: &AppCtx) {
    if BT_A2DP_REPAIR_INFLIGHT.load(Ordering::Acquire) {
        return;
    }
    let bt_conn: Vec<(String, u64, bool)> = c
        .bt_devs
        .iter()
        .filter(|d| d.connected && !health::is_bt_auth_failed(d.addr))
        .map(|d| (d.name.clone(), d.addr, d.is_ble))
        .collect();
    if bt_conn.is_empty() {
        return;
    }
    let all_devs = list_output_devices_by_state(0x0F);
    let stuck = bt_connected_missing_active_endpoint(&c.output_devices, &all_devs, &bt_conn);
    let now_ms = qpc_now_ms();
    let last_ms = f64::from_bits(BT_A2DP_LAST_HEAL_MS.load(Ordering::Acquire));
    if !radios::should_run_bt_heal(last_ms, now_ms, 20_000.0, !stuck.is_empty()) {
        return;
    }
    if BT_A2DP_REPAIR_INFLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    BT_A2DP_LAST_HEAL_MS.store(now_ms.to_bits(), Ordering::Release);
    thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                BT_A2DP_REPAIR_INFLIGHT.store(false, Ordering::Release);
            }
        }
        let _g = Guard;
        // Step 1: Safe enable-only profile restore (never uninstalls services).
        for &addr in &stuck {
            unsafe { let _ = crate::gpu::gpu_bt_reactivate_a2dp(addr); }
        }
        thread::sleep(Duration::from_millis(600));
        // Step 2: Check if still stuck at NOTPRESENT; if so, restart BT Audio
        // Gateway + AVCTP + Audiosrv via native SCM (zero PowerShell).
        let active_now = list_output_devices();
        let all_now = list_output_devices_by_state(0x0F);
        let still_stuck = bt_connected_missing_active_endpoint(&active_now, &all_now, &bt_conn);
        if !still_stuck.is_empty() {
            let _ = restart_windows_service("BTAGService");
            let _ = restart_windows_service("bthavctpsvc");
            let _ = restart_windows_service("Audiosrv");
            spawn_pnp_hid_rescan();
        }
        // Step 3: Trigger staggered TIMER_AUDIO_REBIND to rebind & auto-switch.
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            unsafe { let _ = PostMessageW(mh, WM_DEVICECHANGE, DBT_DEVNODES_CHANGED, 0); }
        }
    });
}

fn update_net_bt(c: &mut AppCtx) {
    let _ = c;
    spawn_snapshot_refresh(false);
}

fn dock_reserve_left(_c: &AppCtx) -> i32 {
    // Dock reserve magnitude; workspace_bounds applies it on cfg.dock_edge,
    // which is always mirrored opposite cfg.position (dock_edge != bar_edge).
    DOCK_MARGIN_LEFT + RAIL_W + 6
}

fn apply_work_area(cfg: &BarConfig) {
    let bar = BAR_HWND.load(Ordering::Relaxed) as Hwnd;
    if bar.is_null() { return; }
    let mi = primary_monitor_info();
    let mon = mi.rc_monitor;
    let h_res = cfg.thickness + cfg.outer_margin * 2;
    let v_res = 48 + cfg.outer_margin * 2;
    let dock_enabled = config::get_config_snapshot().general.dock_enabled;
    let dock_res = if dock_enabled { DOCK_MARGIN_LEFT + RAIL_W + 6 } else { 0 };

    // Reserve BOTH the bar edge AND the mirrored dock edge so maximized /
    // restored apps (including the main Snipping Tool editor window) never
    // sit behind the top bar or the left/right side dock.
    let mut desired = mon;
    match cfg.position {
        BarPos::Top => desired.top = mon.top + h_res,
        BarPos::Bottom => desired.bottom = mon.bottom - h_res,
        BarPos::Left => desired.left = mon.left + v_res,
        BarPos::Right => desired.right = mon.right - v_res,
    }
    if dock_res > 0 {
        match cfg.dock_edge {
            BarPos::Left => desired.left = desired.left.max(mon.left + dock_res),
            BarPos::Right => desired.right = desired.right.min(mon.right - dock_res),
            BarPos::Top => desired.top = desired.top.max(mon.top + dock_res),
            BarPos::Bottom => desired.bottom = desired.bottom.min(mon.bottom - dock_res),
        }
    }
    if mi.rc_work == desired { return; }
    let (edge, rc) = match cfg.position {
        BarPos::Top => (ABE_TOP, Rect { left: mon.left, top: mon.top, right: mon.right, bottom: mon.top + h_res }),
        BarPos::Bottom => (ABE_BOTTOM, Rect { left: mon.left, top: mon.bottom - h_res, right: mon.right, bottom: mon.bottom }),
        BarPos::Left => (ABE_LEFT, Rect { left: mon.left, top: mon.top, right: mon.left + v_res, bottom: mon.bottom }),
        BarPos::Right => (ABE_RIGHT, Rect { left: mon.right - v_res, top: mon.top, right: mon.right, bottom: mon.bottom }),
    };
    unsafe {
        let mut abd = AppBarData {
            cb_size: size_of::<AppBarData>() as u32,
            h_wnd: bar, u_callback_message: WM_APP_APPBAR, u_edge: edge, rc, l_param: 0,
        };
        if !APPBAR_REG.swap(true, Ordering::Relaxed) {
            let _ = SHAppBarMessage(ABM_NEW, &mut abd);
        }
        let _ = SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        match cfg.position {
            BarPos::Top => abd.rc.bottom = abd.rc.top + h_res,
            BarPos::Bottom => abd.rc.top = abd.rc.bottom - h_res,
            BarPos::Left => abd.rc.right = abd.rc.left + v_res,
            BarPos::Right => abd.rc.left = abd.rc.right - v_res,
        }
        let _ = SHAppBarMessage(ABM_SETPOS, &mut abd);
        // Apply combined bar + dock work area cleanly via SPI_SETWORKAREA.
        let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, &mut desired as *mut Rect as *mut c_void, 0);
        hide_native_taskbar_quick();
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() { let _ = SetTimer(mh, TIMER_HIDE_TRAY, 180, null_mut()); }
        let c = ctx_mut();
        c.wm.update_border_target(cfg, false);
    }
}

fn unregister_appbar() {
    let bar = BAR_HWND.load(Ordering::Relaxed) as Hwnd;
    if bar.is_null() || !APPBAR_REG.swap(false, Ordering::Relaxed) { return; }
    unsafe {
        let mut abd = AppBarData {
            cb_size: size_of::<AppBarData>() as u32,
            h_wnd: bar, u_callback_message: WM_APP_APPBAR, u_edge: ABE_TOP, rc: Rect::default(), l_param: 0,
        };
        let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

fn cancel_switcher(c: &mut AppCtx) {
    disarm_ffm();
    clear_alt_tab_active();
    let sw = SWITCHER_HWND.load(Ordering::Relaxed) as Hwnd;
    if !sw.is_null() {
        unsafe {
            let _ = KillTimer(sw, TIMER_SW_ALT_GUARD);
            let _ = ShowWindow(sw, SW_HIDE);
        }
    }
    c.sw_visible = false;
    c.sw_animating = false;
    c.sw_items.clear();
    SWITCHER_OPEN_FLAG.store(false, Ordering::Relaxed);
}

fn check_fullscreen_snip(c: &mut AppCtx) {
    // Disable/cancel Switcher while fullscreen (e.g. YouTube) so Alt+Tab never
    // bugs out or overlays fullscreen video.
    let manual_fs = c.wm.fullscreen_state.as_ref().is_some_and(|fs| fs.ws_idx == c.wm.active_ws);
    let fs = if manual_fs {
        true
    } else {
        is_fullscreen_or_snip_active()
    };
    if c.suppressed_hide == fs {
        SUPPRESSED_HIDE_FLAG.store(fs, Ordering::Relaxed);
        return;
    }
    c.suppressed_hide = fs;
    c.wm.suppressed_hide = fs;
    SUPPRESSED_HIDE_FLAG.store(fs, Ordering::Relaxed);
    let bar = BAR_HWND.load(Ordering::Relaxed) as Hwnd;
    let dock = DOCK_HWND.load(Ordering::Relaxed) as Hwnd;
    let border = BORDER_HWND.load(Ordering::Relaxed) as Hwnd;
    if fs {
        close_popup();
        cancel_switcher(c);
    }
    unsafe {
        let cmd = if fs { SW_HIDE } else { SW_SHOWNOACTIVATE };
        if !bar.is_null() { let _ = ShowWindow(bar, cmd); }
        if !dock.is_null() { let _ = ShowWindow(dock, cmd); }
        if !border.is_null() && fs { let _ = ShowWindow(border, SW_HIDE); }
    }
    if !fs {
        let cfg = c.cfg.clone();
        let dl = dock_reserve_left(c);
        c.wm.scan_and_reconcile(&cfg, dl, true);
        if std::mem::take(&mut c.wm.post_spawn_check) {
            POST_SPAWN_STAGE.store(1, Ordering::Relaxed);
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            if !mh.is_null() { unsafe { let _ = SetTimer(mh, TIMER_POST_SPAWN_DRIFT, 450, null_mut()); } }
        }
        render_bar();
        render_dock();
        c.wm.update_border_target(&cfg, false);
    }
}

fn render_bar() {
    let hwnd = BAR_HWND.load(Ordering::Relaxed) as Hwnd;
    if hwnd.is_null() { return; }
    let c = ctx_mut();
    if c.suppressed_hide { return; }

    let mi = primary_monitor_info();
    let mon = mi.rc_monitor;
    let m = c.cfg.outer_margin;
    let (bx, by, bw, bh) = if !c.cfg.position.is_vert() {
        let bw = (mon.right - mon.left - m * 4).max(400);
        let bh = c.cfg.thickness;
        let bx = mon.left + m * 2;
        let by = if c.cfg.position == BarPos::Top { mon.top + m } else { mon.bottom - m - bh };
        (bx, by, bw, bh)
    } else {
        let bw = 48;
        let bh = (mon.bottom - mon.top - m * 2).max(400);
        let bx = if c.cfg.position == BarPos::Left { mon.left + m } else { mon.right - m - bw };
        let by = mon.top + m;
        (bx, by, bw, bh)
    };
    c.bar_rect = Rect { left: bx, top: by, right: bx + bw, bottom: by + bh };
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, bx, by, bw, bh, SWP_NOACTIVATE);
    }

    let ws_pop = c.wm.workspace_populated();
    let (atitle, amode) = c.wm.focus_title_hint();
    c.active_title = atitle;
    c.active_mode = amode;
    let bt_cnt = c.bt_devs.iter().filter(|d| d.connected).count();

    render_bar_gpu(
        &c.bar_surf,
        bw,
        bh,
        BarRenderState {
            cfg: &c.cfg,
            bar_rect: c.bar_rect,
            pal: c.pal,
            hover: c.hover_pill,
            popup_open_tray: c.popup == PopupKind::Tray,
            active_ws: c.wm.active_ws,
            ws_anim_pos: c.ws_anim_pos,
            ws_populated: ws_pop,
            active_title: &c.active_title,
            active_mode: &c.active_mode,
            active_alt: c.active_alt,
            clock_str: &c.clock_str,
            clock_alt_str: &c.clock_alt_str,
            clock_alt: c.clock_alt,
            media: &c.media,
            media_art: &mut c.media_art,
            tray_items: &c.tray_items,
            cpu_pct: c.cpu_pct,
            ram_pct: c.ram_pct,
            ram_used_gb: c.ram_used_gb,
            ram_alt: c.ram_alt,
            vol_pct: c.vol_pct,
            vol_muted: c.vol_muted,
            wifi_connected: c.wifi_connected,
            wifi_radio_on: c.wifi_radio_on,
            wifi_ssid: &c.wifi_ssid,
            wifi_sig: c.wifi_sig,
            wifi_alt: c.wifi_alt,
            bt_radio_on: c.bt_radio_on,
            bt_connected_cnt: bt_cnt,
            batt_present: c.batt_present,
            batt_pct: c.batt_pct,
            batt_charging: c.batt_charging,
            batt_secs: c.batt_secs,
            batt_alt: c.batt_alt,
        },
        &mut c.pills,
    );
}

fn render_dock() {
    let hwnd = DOCK_HWND.load(Ordering::Relaxed) as Hwnd;
    if hwnd.is_null() { return; }
    let c = ctx_mut();
    if c.suppressed_hide || !config::get_config_snapshot().general.dock_enabled {
        unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
        return;
    }
    let w = c.dock_cur_w.max(RAIL_W);
    let h = c.dock_cur_h.max(100);
    let r = dock_layout(c);
    if r != c.dock_rect || unsafe { IsWindowVisible(hwnd) == 0 } {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        c.dock_rect = r;
    }
    let monocle = c.wm.workspaces[c.wm.active_ws].monocle;
    render_dock_gpu(
        &c.dock_surf, w, h, c.pal, c.wm.active_ws, c.high_perf, c.eye_warm, monocle, c.dock_pinned,
        c.dock_hov_zone, c.dock_hov_item, c.dock_hov_close, &c.dock_apps, &mut c.icons,
    );
}

fn dock_layout(c: &AppCtx) -> Rect {
    let mi = primary_monitor_info();
    let mon = mi.rc_monitor;
    let m = c.cfg.outer_margin;
    let w = c.dock_cur_w.max(RAIL_W);
    let h = c.dock_cur_h.max(100);
    // Vertically center the side dock and clear the top/bottom bar so it never
    // overlaps the bar or Zen's top-left toolbar / Back button.
    let min_top = if c.cfg.position == BarPos::Top {
        mon.top + c.cfg.thickness + m + 10
    } else {
        mon.top + 14
    };
    let max_bottom = if c.cfg.position == BarPos::Bottom {
        mon.bottom - c.cfg.thickness - m - 10
    } else {
        mon.bottom - 14
    };
    let mut y = mon.top + (mon.bottom - mon.top - h) / 2;
    if y + h > max_bottom { y = max_bottom - h; }
    if y < min_top { y = min_top; }
    let x = match c.cfg.dock_edge {
        BarPos::Right => {
            let right_off = if c.cfg.position == BarPos::Right { 48 + m * 2 } else { DOCK_MARGIN_LEFT };
            mon.right - right_off - w
        }
        BarPos::Left | BarPos::Top | BarPos::Bottom => {
            let left_off = if c.cfg.position == BarPos::Left { 48 + m * 2 } else { DOCK_MARGIN_LEFT };
            mon.left + left_off
        }
    };
    Rect { left: x, top: y, right: x + w, bottom: y + h }
}

fn position_dock(c: &AppCtx) {
    let dock = DOCK_HWND.load(Ordering::Relaxed) as Hwnd;
    if dock.is_null() { return; }
    let r = dock_layout(c);
    unsafe { let _ = SetWindowPos(dock, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW); }
}

/// Deterministic startup dock-reveal helper: guarantees `CaelestiaSideDockWnd`
/// is visible, un-offset, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`, positioned on the
/// expected mirrored edge, and painted synchronously right after startup layout
/// (no `Win+D` required).
fn reveal_dock_startup(c: &mut AppCtx) {
    let dock = DOCK_HWND.load(Ordering::Relaxed) as Hwnd;
    if dock.is_null() { return; }
    let mi = primary_monitor_info();
    let dock_enabled = config::get_config_snapshot().general.dock_enabled;
    let is_fs = c.suppressed_hide || is_fullscreen_or_snip_active();
    let (show, r, opacity, slide_dx) = startup_dock_visible_state(
        dock_enabled,
        is_fs,
        c.cfg.position,
        mi.rc_monitor,
        c.cfg.thickness,
        c.cfg.outer_margin,
        c.dock_cur_w.max(RAIL_W),
        c.dock_cur_h.max(100),
    );
    unsafe {
        let ex = GetWindowLongW(dock, GWL_EXSTYLE) as u32;
        let want_ex = ex | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        if want_ex != ex {
            let _ = SetWindowLongW(dock, GWL_EXSTYLE, want_ex as i32);
        }
        if show {
            let _ = ShowWindow(dock, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(dock, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        } else {
            let _ = ShowWindow(dock, SW_HIDE);
        }
    }
    c.dock_rect = r;
    c.dock_surf.set_transform(opacity, 1.0, 0.0, (r.bottom - r.top).max(100) as f32 * 0.5, slide_dx, 0.0);
    if show {
        let monocle = c.wm.workspaces[c.wm.active_ws].monocle;
        render_dock_gpu(
            &c.dock_surf,
            r.right - r.left,
            r.bottom - r.top,
            c.pal,
            c.wm.active_ws,
            c.high_perf,
            c.eye_warm,
            monocle,
            c.dock_pinned,
            c.dock_hov_zone,
            c.dock_hov_item,
            c.dock_hov_close,
            &c.dock_apps,
            &mut c.icons,
        );
    }
}

fn dock_slide_sign(c: &AppCtx) -> f32 {
    if c.cfg.dock_edge == BarPos::Right { 1.0 } else { -1.0 }
}

fn set_dock_open(open: bool) {
    let c = ctx_mut();
    if c.dock_open == open { return; }
    c.dock_open = open;
    DRAWER_OPEN_FLAG.store(open, Ordering::Relaxed);
    // Reconcile before opening the Dock so ghost (destroyed/hidden/cloaked)
    // entries never reach the popup — no idle polling.
    let cfg = c.cfg.clone();
    let dl = dock_reserve_left(c);
    c.wm.scan_and_reconcile(&cfg, dl, false);
    c.dock_apps = c.wm.collect_dock_apps(false);
    let dock = DOCK_HWND.load(Ordering::Relaxed) as Hwnd;
    if !c.cfg.enable_animations || dock.is_null() {
        c.dock_state = if open { DockState::Open } else { DockState::Hidden };
        c.dock_cur_w = if open { DRAWER_W } else { RAIL_W };
        c.dock_target_h = if open { drawer_target_height(c.dock_apps.len()) } else { rail_target_height(c.dock_apps.len()) };
        c.dock_cur_h = c.dock_target_h;
        c.dock_rect = dock_layout(c);
        position_dock(c);
        render_dock();
        c.dock_surf.set_transform(1.0, 1.0, 0.0, c.dock_cur_h as f32 * 0.5, 0.0, 0.0);
        if !dock.is_null() {
            unsafe {
                if open { let _ = SetTimer(dock, TIMER_DOCK_OUTSIDE, 60, null_mut()); } else { let _ = KillTimer(dock, TIMER_DOCK_OUTSIDE); }
            }
        }
        c.wm.update_border_target(&cfg, false);
        return;
    }

    c.dock_anim_ms = qpc_now_ms();
    let sgn = dock_slide_sign(c);
    if open {
        // Zero-redraw DirectComposition GPU drawer slide-in (+x on Right dock, -x on Left)
        c.dock_state = DockState::Opening;
        c.dock_cur_w = DRAWER_W;
        c.dock_target_h = drawer_target_height(c.dock_apps.len());
        c.dock_cur_h = c.dock_target_h;
        c.dock_rect = dock_layout(c);
        position_dock(c);
        render_dock();
        c.dock_surf.set_transform(0.08, 0.92, 0.0, c.dock_cur_h as f32 * 0.5, sgn * 24.0, 0.0);
    } else {
        // Slide/fade dock out before rail snap-in
        c.dock_state = DockState::Closing;
    }
    refresh_hires_timer(c);
    unsafe {
        if open {
            let _ = SetTimer(dock, TIMER_DOCK_OUTSIDE, 60, null_mut());
        } else {
            let _ = KillTimer(dock, TIMER_DOCK_OUTSIDE);
        }
    }
    c.wm.update_border_target(&cfg, false);
}

fn compute_popup_rect(c: &AppCtx, pw: i32, ph: i32) -> Rect {
    let mi = primary_monitor_info();
    let mon = mi.rc_monitor;
    if c.popup == PopupKind::Wallpapers {
        return Rect { left: mon.left, top: mon.top + (mon.bottom - mon.top - ph) / 2, right: mon.left + pw, bottom: mon.top + (mon.bottom - mon.top + ph) / 2 };
    }
    let br = c.bar_rect;
    let ax = br.left + c.popup_anchor.x.round() as i32;
    let ay = br.top + c.popup_anchor.y.round() as i32;
    let ah = c.popup_anchor.h.round() as i32;
    let gap = 7;
    let (mut px, mut py) = match c.cfg.position {
        BarPos::Top => (if c.popup == PopupKind::Search { mon.left + (mon.right - mon.left - pw) / 2 } else { ax }, br.bottom + gap),
        BarPos::Bottom => (if c.popup == PopupKind::Search { mon.left + (mon.right - mon.left - pw) / 2 } else { ax }, br.top - gap - ph),
        BarPos::Left => (br.right + gap, ay + (ah - ph) / 2),
        BarPos::Right => (br.left - gap - pw, ay + (ah - ph) / 2),
    };
    // Control Center / menu anchors yield to the dock on its mirrored edge.
    if c.cfg.dock_edge == BarPos::Left && px < c.dock_rect.right.saturating_add(8) {
        px = c.dock_rect.right + 8;
    }
    if c.cfg.dock_edge == BarPos::Right && px + pw > c.dock_rect.left.saturating_sub(8) {
        px = (c.dock_rect.left - 8 - pw).max(mon.left + 8);
    }
    px = px.clamp(mon.left + 8, (mon.right - pw - 8).max(mon.left + 8));
    py = py.clamp(mon.top + 8, (mon.bottom - ph - 8).max(mon.top + 8));
    Rect { left: px, top: py, right: px + pw, bottom: py + ph }
}

fn render_popup() {
    let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
    if pop.is_null() { return; }
    let c = ctx_mut();
    if c.popup == PopupKind::None { return; }
    let (pw, ph) = if c.popup == PopupKind::ControlCenter && c.cc_tab == 1 {
        (390, popups::output_picker_height(c.output_devices.len(), c.bt_mismatch))
    } else if c.popup == PopupKind::ControlCenter && c.cc_tab == 2 {
        (390, popups::health_panel_height(c.health.active_fault_count()))
    } else {
        popup_dimensions_ext(
            c.popup,
            c.wifi_nets.len(),
            c.wifi_auth_ssid.is_some(),
            c.bt_devs.len(),
            c.bt_nearby.len(),
            c.tray_items.iter().filter(|it| !it.hidden).count(),
        )
    };
    c.popup_w = pw;
    c.popup_h = ph;
    let r = compute_popup_rect(c, pw, ph);
    c.popup_rect = r;
    unsafe {
        let _ = SetWindowPos(pop, HWND_TOPMOST, r.left, r.top, pw, ph, SWP_NOACTIVATE);
    }
    let forget_key_owned = c.forget_pending.as_ref().map(|fk| match fk {
        ForgetKind::Wifi { ssid, .. } => format!("wifi:{}", ssid),
        ForgetKind::Bt { addr, .. } => format!("bt:{}", addr),
    });
    let now_st = qpc_now_ms();
    let _ = c.statuses.expire(now_st);
    render_popup_gpu(
        &c.pop_surf,
        PopupRenderState {
            kind: c.popup,
            pw,
            ph,
            cfg: &c.cfg,
            pal: c.pal,
            hover: c.popup_hover,
            search_query: &c.search_query,
            search_apps: &c.search_apps,
            search_sel: c.search_sel,
            search_scroll: c.search_scroll,
            search_cat: c.search_cat,
            search_sort_az: c.search_sort_az,
            search_letter: c.search_letter,
            run_query: &c.run_query,
            run_error: &c.run_error,
            run_mru: &c.run_mru,
            run_cursor: c.run_cursor,
            wallpapers: &c.wallpapers,
            wp_thumbs: &c.wp_thumbs,
            wp_sel: c.wp_sel,
            wp_scroll_cur: c.wp_scroll_cur,
            year: c.year,
            month: c.month,
            day: c.day,
            view_year: c.view_year,
            view_month: c.view_month,
            media: &c.media,
            media_art: &mut c.media_art,
            vol_pct: c.vol_pct,
            vol_muted: c.vol_muted,
            bright_pct: c.bright_pct,
            wifi_connected: c.wifi_connected,
            wifi_radio_on: c.wifi_radio_on,
            wifi_ssid: &c.wifi_ssid,
            wifi_sig: c.wifi_sig,
            wifi_nets: &c.wifi_nets,
            wifi_auth_ssid: c.wifi_auth_ssid.as_deref(),
            wifi_auth_pass: &c.wifi_auth_pass,
            wifi_auth_reveal: c.wifi_auth_reveal,
            bt_radio_on: c.bt_radio_on,
            bt_devs: &c.bt_devs,
            bt_nearby: &c.bt_nearby,
            bt_scanning: c.bt_scanning,
            wifi_status: c.statuses.wifi_text(now_st),
            bt_status: c.statuses.bt_text(now_st),
            airplane_status: c.statuses.airplane_text(now_st),
            forget_key: forget_key_owned.as_deref(),
            tray_items: &c.tray_items,
            tray_menu_items: &c.tray_menu_items,
            cpu_pct: c.cpu_pct,
            ram_pct: c.ram_pct,
            batt_pct: c.batt_pct,
            high_perf: c.high_perf,
            eye_warm: c.eye_warm,
            airplane_mode: c.airplane_mode,
            caffeine_state: c.caffeine_state,
            caffeine_deadline_ms: c.caffeine_deadline_ms,
            dnd_enabled: c.dnd_enabled,
            power_mode: c.power_mode,
            mic_muted: c.mic_muted,
            cc_tab: c.cc_tab,
            bt_connected_cnt: c.bt_devs.iter().filter(|d| d.connected).count(),
            bt_mismatch: c.bt_mismatch,
            output_devices: &c.output_devices,
            health: &c.health,
            icons: &mut c.icons,
        },
    );
}

fn finish_close_popup(c: &mut AppCtx) {
    WALL_GEN.fetch_add(1, Ordering::Relaxed);
    let closing_kind = c.popup;
    c.popup = PopupKind::None;
    c.popup_state = PopupState::Hidden;
    POPUP_OPEN_FLAG.store(false, Ordering::Relaxed);
    c.popup_hover = -1;
    c.slider_drag = 0;
    c.wifi_auth_ssid = None;
    c.wifi_auth_pass.clear();
    c.wifi_auth_reveal = false;
    c.bt_scanning = false;
    c.bt_scan_started_ms = 0.0;
    c.wp_thumbs.clear();
    c.wp_loading = false;
    if closing_kind == PopupKind::Run {
        run_dialog::set_run_dialog_open(false);
    }
    // Clean up tray context menu state
    if closing_kind == PopupKind::Tray || closing_kind == PopupKind::TrayContextMenu {
        close_tray_menu(c);
        disarm_menu_popup_hook();
        c.tray_menu_items.clear();
    }
    // Clear forget confirmation and stale completed status banners when popup closes
    forget_cancel();
    c.forget_pending = None;
    c.forget_armed_ms = 0.0;
    c.statuses.clear_stale(c.wifi_scanning, c.bt_scanning, c.airplane_pending);
    if closing_kind == PopupKind::Wallpapers && c.wp_pending_path.is_some() {
        let wpt = WP_TRANS_HWND.load(Ordering::Relaxed) as Hwnd;
        let mi = primary_monitor_info();
        let b = wallpaper_overlay_bounds(mi.rc_monitor);
        ensure_wp_trans_above_desktop(wpt, b.left, b.top, b.right - b.left, b.bottom - b.top);
    }
    let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
    if !pop.is_null() {
        unsafe {
            let _ = KillTimer(pop, TIMER_OUTSIDE_CLICK);
            // Keep the D2D/DComp popup surface warm across toggles to avoid the
            // ~1s cold swapchain reallocation stall on Intel HD 4400.
            let _ = ShowWindow(pop, SW_HIDE);
        }
    }
    refresh_hires_timer(c);
    disarm_ffm();
    render_bar();
}

fn close_popup() {
    let c = ctx_mut();
    if matches!(c.popup_state, PopupState::Hidden) || matches!(c.popup_state, PopupState::Closing(_)) { return; }
    let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
    if c.cfg.enable_animations && !pop.is_null() {
        WALL_GEN.fetch_add(1, Ordering::Relaxed);
        c.popup_state = PopupState::Closing(qpc_now_ms());
        c.slider_drag = 0;
        refresh_hires_timer(c);
        unsafe {
            let _ = KillTimer(pop, TIMER_OUTSIDE_CLICK);
        }
    } else {
        finish_close_popup(c);
    }
}

fn open_run_dialog() {
    let c = ctx_mut();
    if c.popup == PopupKind::Run && !matches!(c.popup_state, PopupState::Closing(_)) {
        close_popup();
        run_dialog::set_run_dialog_open(false);
        return;
    }
    c.run_query.clear();
    c.run_cursor = 0;
    c.run_error.clear();
    if c.run_mru.is_empty() {
        c.run_mru = run_dialog::get_mru();
    }
    open_popup(PopupKind::Run, None);
    run_dialog::set_run_dialog_open(true);
}

fn find_anchor(c: &AppCtx, kind: PillKind) -> bar_ui::RectF {
    for p in &c.pills {
        if p.kind == kind { return p.group; }
    }
    bar_ui::RectF { x: 8.0, y: 0.0, w: 34.0, h: 34.0 }
}

fn open_popup(kind: PopupKind, anchor_override: Option<bar_ui::RectF>) {
    let c = ctx_mut();
    if c.popup == kind && matches!(c.popup_state, PopupState::Open) { close_popup(); return; }
    WALL_GEN.fetch_add(1, Ordering::Relaxed);
    c.wp_thumbs.clear();
    c.wp_loading = false;
    c.popup_gen = c.popup_gen.wrapping_add(1);
    c.popup_state = PopupState::Opening(0.0);
    c.popup = kind;
    POPUP_OPEN_FLAG.store(true, Ordering::Relaxed);
    c.popup_hover = -1;
    c.slider_drag = 0;
    forget_cancel();
    c.forget_pending = None;
    c.forget_armed_ms = 0.0;
    c.statuses.clear_stale(c.wifi_scanning, c.bt_scanning, c.airplane_pending);
    c.popup_anchor = anchor_override.unwrap_or_else(|| match kind {
        PopupKind::Home => find_anchor(c, PillKind::Home),
        PopupKind::Search => find_anchor(c, PillKind::Search),
        PopupKind::Wallpapers => find_anchor(c, PillKind::Walls),
        PopupKind::Calendar => find_anchor(c, PillKind::Clock),
        PopupKind::Media => find_anchor(c, PillKind::MediaOpen),
        PopupKind::Volume => find_anchor(c, PillKind::Volume),
        PopupKind::Wifi => find_anchor(c, PillKind::Wifi),
        PopupKind::Bluetooth => find_anchor(c, PillKind::Bt),
        PopupKind::ControlCenter => find_anchor(c, PillKind::Ctrl),
        PopupKind::Power => find_anchor(c, PillKind::Power),
        PopupKind::Tray => find_anchor(c, PillKind::Tray),
        PopupKind::Run => find_anchor(c, PillKind::Search),
        PopupKind::TrayContextMenu => find_anchor(c, PillKind::Tray),
        PopupKind::None => bar_ui::RectF { x: 0.0, y: 0.0, w: 34.0, h: 34.0 },
    });

    match kind {
        PopupKind::Calendar => { c.view_year = c.year; c.view_month = c.month; }
        PopupKind::Search => {
            c.search_query.clear(); c.search_sel = 0; c.search_scroll = 0;
            if c.search_apps.is_empty() {
                c.search_apps = index_apps();
                spawn_apps_cache_refresh();
            }
        }
        PopupKind::Run => {
            c.run_query.clear();
            c.run_cursor = 0;
            c.run_error.clear();
            if c.run_mru.is_empty() {
                c.run_mru = run_dialog::get_mru();
            }
        }
        PopupKind::TrayContextMenu => {
            c.tray_menu_items.clear();
            c.popup_hover = -1;
        }
        PopupKind::Wallpapers => {
            // Re-opening the wallpaper picker mid-commit must NEVER hide or drop WP_TRANS_HWND.
            if c.wp_pending_path.is_some() {
                let wpt = WP_TRANS_HWND.load(Ordering::Relaxed) as Hwnd;
                let mi = primary_monitor_info();
                let b = wallpaper_overlay_bounds(mi.rc_monitor);
                ensure_wp_trans_above_desktop(wpt, b.left, b.top, b.right - b.left, b.bottom - b.top);
            }
            c.wallpapers = scan_wallpapers();
            if !c.wallpapers.is_empty() {
                c.wp_sel = c.wp_sel.min(c.wallpapers.len() - 1);
                c.wp_scroll_cur = c.wp_sel as f32;
                c.wp_scroll_target = c.wp_sel as f32;
            }
            let cdir = wall_cache_dir();
            let _ = fs::create_dir_all(&cdir);
            let mut missing = Vec::new();
            for (idx, p) in c.wallpapers.iter().enumerate() {
                let cp = cdir.join(format!("{}_224.bgra", wall_cache_key(p)));
                if let Ok(bytes) = fs::read(&cp) {
                    if bytes.len() == 224 * 136 * 4 {
                        if let Some(bmp) = GpuBmp::from_pbgra(&bytes, 224, 136) {
                            c.wp_thumbs.insert(idx, bmp);
                            continue;
                        }
                    }
                }
                missing.push((idx, p.clone(), cp));
            }
            if !missing.is_empty() && !c.wp_loading {
                c.wp_loading = true;
                let gen = WALL_GEN.fetch_add(1, Ordering::Relaxed) + 1;
                thread::spawn(move || {
                    for (idx, p, cp) in missing {
                        if WALL_GEN.load(Ordering::Relaxed) != gen { break; }
                        if let Some(pix) = decode_wall_thumb_bytes(&p) {
                            let _ = fs::write(&cp, &pix);
                            let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
                            if WALL_GEN.load(Ordering::Relaxed) != gen || pop.is_null() { break; }
                            let bx = Box::into_raw(Box::new((idx, pix)));
                            unsafe {
                                if PostMessageW(pop, WM_APP_WALL_READY, gen, bx as isize) == 0 {
                                    drop(Box::from_raw(bx));
                                    break;
                                }
                            }
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                });
            }
        }
        PopupKind::Wifi | PopupKind::Bluetooth | PopupKind::ControlCenter => {
            // Serve cached state immediately (0 ms open) and refresh asynchronously
            // on a worker thread so CC never stalls on wlanapi/BT/COM calls.
            if kind == PopupKind::ControlCenter {
                update_metrics(c);
                c.media = get_media_snapshot();
                c.output_devices = list_output_devices();
                refresh_bt_mismatch(c);
            }
            spawn_snapshot_refresh(kind == PopupKind::Bluetooth);
        }
        PopupKind::Volume => {
            c.output_devices = list_output_devices();
        }
        PopupKind::Tray => {
            refresh_tray_items(&mut c.tray_items);
            apply_tray_hidden_from_cfg(&mut c.tray_items);
        }
        _ => {}
    }

    let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
    if !pop.is_null() {
        unsafe {
            let needs_focus = matches!(kind, PopupKind::Search | PopupKind::Wallpapers | PopupKind::Run);
            let ex = GetWindowLongW(pop, GWL_EXSTYLE) as u32;
            let new_ex = if needs_focus { ex & !WS_EX_NOACTIVATE } else { ex | WS_EX_NOACTIVATE };
            let _ = SetWindowLongW(pop, GWL_EXSTYLE, new_ex as i32);
            let _ = SetWindowPos(pop, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);

            if needs_focus { c.popup_focus_open_ms = qpc_now_ms(); }
            render_popup();
            if c.cfg.enable_animations {
                let dy = if c.cfg.position == BarPos::Bottom { 12.0 } else { -12.0 };
                c.pop_surf.set_transform(0.02, 0.93, c.popup_w as f32 * 0.5, c.popup_h as f32 * 0.5, 0.0, dy);
                c.popup_state = PopupState::Opening(qpc_now_ms());
                refresh_hires_timer(c);
            } else {
                c.popup_state = PopupState::Open;
                c.pop_surf.set_transform(1.0, 1.0, c.popup_w as f32 * 0.5, c.popup_h as f32 * 0.5, 0.0, 0.0);
            }
            let _ = ShowWindow(pop, if needs_focus { SW_SHOW } else { SW_SHOWNOACTIVATE });
            if needs_focus {
                let _ = BringWindowToTop(pop);
                if SetForegroundWindow(pop) == 0 || GetForegroundWindow() != pop {
                    pulse_unassigned_vk();
                    let _ = BringWindowToTop(pop);
                    let _ = SetForegroundWindow(pop);
                }
                let _ = SetActiveWindow(pop);
                let _ = SetFocus(pop);
            }
            let _ = SetTimer(pop, TIMER_OUTSIDE_CLICK, 45, null_mut());
        }
    }
    render_bar();
}

fn show_osd(is_vol: bool, pct: u32, muted: bool) {
    let osd = OSD_HWND.load(Ordering::Relaxed) as Hwnd;
    if osd.is_null() { return; }
    let c = ctx_mut();
    let was_open = unsafe { IsWindowVisible(osd) != 0 } && c.osd_phase != 2;
    let now = qpc_now_ms();
    if !was_open {
        c.osd_pct_cur = pct as f32;
        c.osd_pct_start = pct as f32;
        c.osd_anim_ms = now;
        c.osd_phase = 1;
    } else {
        c.osd_pct_start = c.osd_pct_cur;
        c.osd_phase = if c.osd_phase == 1 { 1 } else { 0 };
    }
    c.osd_is_vol = is_vol;
    c.osd_pct = pct;
    c.osd_muted = muted;
    c.osd_fill_ms = now;
    let mi = primary_monitor_info();
    let m = mi.rc_monitor;
    let (w, h) = (250, 40);
    let x = m.left + (m.right - m.left - w) / 2;
    let y = m.bottom - h - 26;
    unsafe {
        let _ = SetWindowPos(osd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = SetTimer(osd, TIMER_OSD_HIDE, 1400, null_mut());
    }
    render_osd_gpu(&c.osd_surf, w, h, c.pal, is_vol, pct, c.osd_pct_cur, muted);
    if c.cfg.enable_animations {
        if !was_open {
            c.osd_surf.set_transform(0.10, 0.93, w as f32 * 0.5, h as f32 * 0.5, 0.0, 10.0);
        }
        c.osd_animating = true;
        refresh_hires_timer(c);
    } else {
        c.osd_phase = 0;
        c.osd_animating = false;
        c.osd_surf.set_transform(1.0, 1.0, w as f32 * 0.5, h as f32 * 0.5, 0.0, 0.0);
    }
}

struct WpTransPayload {
    old_px: Option<Vec<u8>>,
    new_px: Vec<u8>,
    new_path: PathBuf,
    mw: i32,
    mh: i32,
    cx: f32,
    cy: f32,
    transition_id: u64,
}

// LRU carousel thumbnail cache at display resolution.
// Keyed by canonical path, evicts oldest when over capacity.
// Stores raw pixel data (GpuBmp is not Clone) and re-creates GpuBmp on access.
const WP_THUMB_LRU_CAP: usize = 8;

struct ThumbEntry {
    pixels: Vec<u8>,
    w: i32,
    h: i32,
}

fn wp_get_thumb_lru(c: &mut AppCtx, path: &Path, mw: i32, mh: i32) -> Option<GpuBmp> {
    let canon = path.to_string_lossy().to_string();
    // Check existing cache
    for (i, entry) in c.wp_thumb_lru.iter().enumerate() {
        if entry.0 == canon {
            // Move to front (most recently used)
            let entry = c.wp_thumb_lru.remove(i);
            c.wp_thumb_lru.insert(0, entry);
            if let Some(pos) = c.wp_thumb_lru_order.iter().position(|x| x == &canon) {
                c.wp_thumb_lru_order.remove(pos);
            }
            c.wp_thumb_lru_order.insert(0, canon);
            return GpuBmp::from_pbgra(&c.wp_thumb_lru[0].1.pixels, c.wp_thumb_lru[0].1.w, c.wp_thumb_lru[0].1.h);
        }
    }
    // Decode new thumbnail
    let decoded = decode_wall_screen_bytes(path, mw, mh)?;
    let bmp = GpuBmp::from_pbgra(&decoded, mw, mh)?;
    // Evict if over capacity
    while c.wp_thumb_lru.len() >= WP_THUMB_LRU_CAP {
        if let Some(old) = c.wp_thumb_lru.pop() {
            if let Some(pos) = c.wp_thumb_lru_order.iter().position(|x| x == &old.0) {
                c.wp_thumb_lru_order.remove(pos);
            }
        }
    }
    c.wp_thumb_lru.insert(0, (canon.clone(), ThumbEntry { pixels: decoded, w: mw, h: mh }));
    c.wp_thumb_lru_order.insert(0, canon);
    Some(bmp)
}

fn start_wallpaper_transition(new_path: PathBuf, ox: f32, oy: f32) {
    let c = ctx_mut();
    let acfg = config::get_config_snapshot().animations;
    if !c.cfg.enable_animations || !acfg.enabled || !acfg.wallpaper.enabled
        || wallpaper_mode_for_style(&acfg.wallpaper.style, c.wp_trans_mode).is_none()
    {
        apply_wallpaper(&new_path);
        return;
    }
    // Defer matugen palette extraction until AFTER the transition overlay settles
    // so 4K matugen never collides with WIC/Explorer decodes on the 2-core i5-4200U.
    c.wp_pending_palette = true;
    let old_path = resolve_wallpaper_path(None);
    let mi = primary_monitor_info();
    let b = wallpaper_overlay_bounds(mi.rc_monitor);
    let mw = (b.right - b.left).max(640);
    let mh = (b.bottom - b.top).max(400);
    let gen = WALL_TRANS_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let transition_id = c.wp_transition_id.wrapping_add(1);
    c.wp_transition_id = transition_id;
    let cx = ox.clamp(0.0, mw as f32);
    let cy = oy.clamp(0.0, mh as f32);

    // Decode sequentially on one worker thread (linear scaling) to keep CPU spikes low on 2C/4T.
    thread::spawn(move || {
        let new_px = decode_wall_screen_bytes(&new_path, mw, mh);
        let Some(new_px) = new_px else {
            set_desktop_wallpaper_only(&new_path);
            return;
        };
        let old_px = old_path
            .filter(|op| op != &new_path)
            .and_then(|op| decode_wall_screen_bytes(&op, mw, mh));
        let mh_hwnd = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if WALL_TRANS_GEN.load(Ordering::Relaxed) != gen || mh_hwnd.is_null() { return; }
        let bx = Box::into_raw(Box::new(WpTransPayload { old_px, new_px, new_path, mw, mh, cx, cy, transition_id }));
        unsafe {
            if PostMessageW(mh_hwnd, WM_APP_WP_TRANS_READY, gen, bx as isize) == 0 {
                drop(Box::from_raw(bx));
            }
        }
    });
}

fn render_wp_trans_frame(c: &AppCtx, progress: f32) {
    let mi = primary_monitor_info();
    let b = wallpaper_overlay_bounds(mi.rc_monitor);
    let mw = (b.right - b.left).max(640);
    let mh = (b.bottom - b.top).max(400);
    let w = mw as f32;
    let h = mh as f32;
    let acfg = config::get_config_snapshot().animations;
    let bz = acfg.wallpaper.bezier;
    let curve = animation::BezierCurve::new(bz[0], bz[1], bz[2], bz[3]);
    let e = curve.sample(progress.clamp(0.0, 1.0));
    let base_mode = wallpaper_mode_for_style(&acfg.wallpaper.style, c.wp_trans_mode).unwrap_or(0);
    let packed_mode = pack_wallpaper_mode(base_mode, wallpaper_wipe_dir_code(&acfg.wallpaper_direction));
    let (cx, cy) = c.wp_trans_origin;

    if c.wp_trans_surf.begin(mw, mh) {
        if let Some(ref nb) = c.wp_new_bmp {
            draw_wallpaper_transition(
                c.wp_old_bmp.as_ref(),
                nb,
                w,
                h,
                cx,
                cy,
                e,
                packed_mode,
                c.pal.primary,
                c.pal.secondary,
            );
        }
        c.wp_trans_surf.end();
    }
}

fn finish_wp_transition(c: &mut AppCtx) {
    let finished_path = c.wp_pending_path.take();
    hide_native_taskbar_quick();
    let wpt = WP_TRANS_HWND.load(Ordering::Relaxed) as Hwnd;
    if !wpt.is_null() { unsafe { let _ = ShowWindow(wpt, SW_HIDE); } }
    let mi = primary_monitor_info();
    let b = wallpaper_overlay_bounds(mi.rc_monitor);
    let mw = (b.right - b.left).max(640) as f32;
    let mh = (b.bottom - b.top).max(400) as f32;
    c.wp_trans_surf.set_transform(1.0, 1.0, mw * 0.5, mh * 0.5, 0.0, 0.0);
    c.wp_trans_surf.release_backing();
    c.wp_old_bmp = None;
    c.wp_new_bmp = None;
    c.wp_fade_phase = 0;
    c.wp_progress = 0.0;
    c.wp_os_confirmed = false;
    c.wp_trans_mode = (c.wp_trans_mode + 1) % 3;
    let cfg = c.cfg.clone();
    c.wm.update_border_target(&cfg, false);
    render_bar();
    if c.wp_pending_palette {
        c.wp_pending_palette = false;
        sync_theme_for_path(finished_path);
    }
    refresh_hires_timer(c);
}

fn set_bar_pos(pos: BarPos) {
    let c = ctx_mut();
    if c.cfg.position == pos { return; }
    c.cfg.position = pos;
    c.cfg.dock_edge = mirror_dock_edge_for_bar(pos);
    enforce_dock_edge(&mut c.cfg);
    save_config(&c.cfg);
    unregister_appbar();
    apply_work_area(&c.cfg);
    render_bar();
    render_dock();
    let cfg = c.cfg.clone();
    let dl = dock_reserve_left(c);
    c.wm.apply_layout(&cfg, dl, true);
    refresh_hires_timer(c);
    if c.popup != PopupKind::None { render_popup(); }
}

fn execute_home_action(id: i32) {
    match id {
        1 => launch_alacritty(false),
        2 => launch_alacritty(true),
        3 => open_files_app(),
        4 => shell_open("ms-screenclip:"),
        5 => shell_open("DisplaySwitch.exe"),
        6 => shell_open("ms-settings:"),
        7 => trigger_sync_theme(),
        8 => spawn_ps_hidden(&format!("& '{}'", config_dir().join("restore-taskbar.ps1").display())),
        9 => open_run_dialog(),
        10 => unsafe { let _ = LockWorkStation(); },
        11 => unsafe { let _ = SetSuspendState(0, 0, 0); },
        12 => spawn_hidden("shutdown.exe", &["/r", "/t", "0"]),
        13 => spawn_hidden("shutdown.exe", &["/s", "/t", "0"]),
        14 => {
            recover_mouse_input();
            reset_modifier_state();
            reset_pending_flags();
            request_rehook();
            spawn_pnp_hid_rescan();
            let c = ctx_mut();
            audio_backend().rebind_endpoint();
            let _ = sync_output_devices(c, true);
            trigger_bt_audio_repair_if_stuck(c);
            refresh_tray_items(&mut c.tray_items);
            apply_tray_hidden_from_cfg(&mut c.tray_items);
            spawn_snapshot_refresh(false);
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            schedule_audio_rebind(mh);
            c.statuses.set_airplane("Mouse, hotkeys, audio & radios reset", "", qpc_now_ms(), STATUS_TTL_MS);
            render_bar();
        }
        100 => set_bar_pos(BarPos::Top),
        101 => set_bar_pos(BarPos::Bottom),
        102 => set_bar_pos(BarPos::Left),
        103 => set_bar_pos(BarPos::Right),
        _ => {}
    }
}

fn finish_user_drag(c: &mut AppCtx, ended: isize) {
    c.user_drag_hwnd = 0;
    disarm_ffm();
    let now = qpc_now_ms();
    if ended == 0 || (ended == c.last_drag_end_hwnd && (now - c.last_drag_end_ms) < 120.0) {
        refresh_hires_timer(c);
        return;
    }
    c.last_drag_end_hwnd = ended;
    c.last_drag_end_ms = now;
    let cfg = c.cfg.clone();
    let dl = dock_reserve_left(c);
    c.wm.on_user_drag_end(ended, &cfg, dl);
    c.dock_apps = c.wm.collect_dock_apps(false);
    render_bar();
    render_dock();
    refresh_hires_timer(c);
}

#[inline]
fn lerp_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let blend = |c1: u32, c2: u32| -> u32 {
        let f1 = (c1 as f32) / 255.0;
        let f2 = (c2 as f32) / 255.0;
        let v = (f1 * f1 * (1.0 - t) + f2 * f2 * t).sqrt().clamp(0.0, 1.0);
        (v * 255.0 + 0.5) as u32
    };
    let r = blend((a >> 16) & 0xFF, (b >> 16) & 0xFF);
    let g = blend((a >> 8) & 0xFF, (b >> 8) & 0xFF);
    let bl = blend(a & 0xFF, b & 0xFF);
    (r << 16) | (g << 8) | bl
}

#[inline]
fn lerp_palette(a: Palette, b: Palette, t: f32) -> Palette {
    Palette {
        primary: lerp_rgb(a.primary, b.primary, t),
        on_primary: lerp_rgb(a.on_primary, b.on_primary, t),
        secondary: lerp_rgb(a.secondary, b.secondary, t),
        tertiary: lerp_rgb(a.tertiary, b.tertiary, t),
        muted: lerp_rgb(a.muted, b.muted, t),
        fg: lerp_rgb(a.fg, b.fg, t),
    }
}

fn step_vsync_frame(c: &mut AppCtx) {
    let now = qpc_now_ms();
    let now_inst = std::time::Instant::now();
    // Clamp Instant/QPC dt <= 0.05s to prevent spiral-of-death after idle sleep.
    let dt_secs = c
        .last_frame_inst
        .map_or(0.0, |prev| now_inst.saturating_duration_since(prev).as_secs_f32())
        .clamp(0.0, 0.05);
    c.last_frame_inst = Some(now_inst);
    c.last_frame_dt = now;
    let cfg = c.cfg.clone();
    gpu::begin_batch();

    if c.pal_animating && c.wp_pending_path.is_none() {
        let dur = config::get_config_snapshot().animations.theme_transition_ms.clamp(40.0, 1200.0);
        let p = ((now - c.pal_anim_ms) / dur).clamp(0.0, 1.0) as f32;
        c.pal = lerp_palette(c.pal_from, c.pal_to, ease_out_cubic(p));
        c.wm.pal = c.pal;
        if p >= 1.0 {
            c.pal = c.pal_to;
            c.wm.pal = c.pal;
            c.pal_animating = false;
        }
        // Only defer palette-animation ticks during active tiling animations
        // (explicit WS-switch render_bar() is never deferred).
        if !wm::should_defer_bar_repaint(true, c.wm.animating) {
            render_bar();
            render_dock();
            if c.popup != PopupKind::None { render_popup(); }
            if !c.wm.border_anim.active {
                c.wm.render_border(c.pal);
            }
        }
    }

    if c.user_drag_hwnd == 0 && (c.wm.animating || c.wm.border_anim.active || c.wm.anim.has_active()) {
        let _ = c.wm.step_animations(&cfg, c.pal);
    }

    if c.user_drag_hwnd != 0 {
        let dh = c.user_drag_hwnd as Hwnd;
        let still_dragging = unsafe { GetAsyncKeyState(0x01) < 0 } || is_hwnd_in_movesize(dh);
        if still_dragging {
            let _ = c.wm.sync_border_to_hwnd_live(c.user_drag_hwnd, c.pal);
        } else {
            let ended = c.user_drag_hwnd;
            finish_user_drag(c, ended);
        }
    }

    if c.ws_pill_anim.is_active() {
        let prev = c.ws_anim_pos;
        c.ws_pill_anim.tick(dt_secs);
        c.ws_anim_pos = c.ws_pill_anim.current;
        if (c.ws_anim_pos - prev).abs() > 0.008 || !c.ws_pill_anim.is_active() {
            render_bar();
        }
    }

    match c.popup_state {
        PopupState::Opening(start_ms) => {
            let cx = c.popup_w.max(100) as f32 * 0.5;
            let cy = c.popup_h.max(100) as f32 * 0.5;
            let base_dy = if c.cfg.position == BarPos::Bottom { 16.0 } else { -16.0 };
            let t = ((now - start_ms) / 250.0).clamp(0.0, 1.0) as f32;
            let eo = ease_m3_emphasized(t);
            let op = ease_out_cubic((t * 2.0).clamp(0.0, 1.0));
            c.pop_surf.set_transform(0.05 + 0.95 * op, 0.95 + 0.05 * eo, cx, cy, 0.0, base_dy * (1.0 - eo));
            if t >= 1.0 {
                c.popup_state = PopupState::Open;
                c.pop_surf.set_transform(1.0, 1.0, cx, cy, 0.0, 0.0);
            }
        }
        PopupState::Closing(start_ms) => {
            let cx = c.popup_w.max(100) as f32 * 0.5;
            let cy = c.popup_h.max(100) as f32 * 0.5;
            let base_dy = if c.cfg.position == BarPos::Bottom { 12.0 } else { -12.0 };
            let t = ((now - start_ms) / 165.0).clamp(0.0, 1.0) as f32;
            let e = ease_m3_emphasized(t);
            c.pop_surf.set_transform(1.0 - e, 1.0 - 0.04 * e, cx, cy, 0.0, base_dy * 0.8 * e);
            if t >= 1.0 {
                c.pop_surf.set_transform(1.0, 1.0, cx, cy, 0.0, 0.0);
                finish_close_popup(c);
            }
        }
        PopupState::Open | PopupState::Hidden => {}
    }

    if c.popup == PopupKind::Wallpapers && (c.wp_scroll_cur - c.wp_scroll_target).abs() > 0.002 {
        let t = ((now - c.wp_scroll_ms) / 260.0).clamp(0.0, 1.0) as f32;
        c.wp_scroll_cur = c.wp_scroll_start + (c.wp_scroll_target - c.wp_scroll_start) * ease_m3_emphasized(t);
        if t >= 1.0 { c.wp_scroll_cur = c.wp_scroll_target; }
        render_popup();
    }

    match c.dock_state {
        DockState::Opening => {
            let ch = c.dock_cur_h.max(100) as f32;
            let sgn = dock_slide_sign(c);
            let t = ((now - c.dock_anim_ms) / 240.0).clamp(0.0, 1.0) as f32;
            let eo = ease_m3_emphasized(t);
            let op = ease_out_cubic((t * 1.9).clamp(0.0, 1.0));
            c.dock_surf.set_transform(0.08 + 0.92 * op, 0.95 + 0.05 * eo, 0.0, ch * 0.5, sgn * 22.0 * (1.0 - eo), 0.0);
            if t >= 1.0 {
                c.dock_surf.set_transform(1.0, 1.0, 0.0, ch * 0.5, 0.0, 0.0);
                c.dock_state = DockState::Open;
                refresh_hires_timer(c);
            }
        }
        DockState::Closing => {
            let ch = c.dock_cur_h.max(100) as f32;
            let sgn = dock_slide_sign(c);
            let t = ((now - c.dock_anim_ms) / 175.0).clamp(0.0, 1.0) as f32;
            let eo = ease_m3_emphasized(t);
            c.dock_surf.set_transform(1.0 - eo, 1.0 - 0.05 * eo, 0.0, ch * 0.5, sgn * 18.0 * eo, 0.0);
            if t >= 1.0 {
                c.dock_cur_w = RAIL_W;
                c.dock_target_h = rail_target_height(c.dock_apps.len());
                c.dock_cur_h = c.dock_target_h;
                c.dock_state = DockState::Hidden;
                render_dock();
                c.dock_surf.set_transform(1.0, 1.0, 0.0, c.dock_cur_h as f32 * 0.5, 0.0, 0.0);
                refresh_hires_timer(c);
            }
        }
        DockState::Open | DockState::Hidden => {}
    }

    if c.sw_animating {
        let cnt_i = c.sw_items.len().clamp(1, 6) as i32;
        let w = if c.sw_items.is_empty() { 268 } else { 24 + cnt_i * 144 };
        let h = 152;
        let cx = w as f32 * 0.5;
        let cy = h as f32 * 0.5;
        let t_open = ((now - c.sw_anim_ms) / 210.0).clamp(0.0, 1.0) as f32;
        if t_open < 1.0 {
            let eo = ease_m3_emphasized(t_open);
            let op = ease_out_cubic((t_open * 2.0).clamp(0.0, 1.0));
            c.sw_surf.set_transform(0.05 + 0.95 * op, 0.95 + 0.05 * eo, cx, cy, 0.0, 12.0 * (1.0 - eo));
        } else {
            c.sw_surf.set_transform(1.0, 1.0, cx, cy, 0.0, 0.0);
        }
        let target_sel = c.sw_sel as f32;
        let t_sel = ((now - c.sw_sel_ms) / 165.0).clamp(0.0, 1.0) as f32;
        let sel_moving = (c.sw_sel_cur - target_sel).abs() > 0.002;
        if sel_moving {
            c.sw_sel_cur = c.sw_sel_start + (target_sel - c.sw_sel_start) * ease_m3_emphasized(t_sel);
            if t_sel >= 1.0 { c.sw_sel_cur = target_sel; }
            render_switcher_gpu(&c.sw_surf, w, h, c.pal, c.wm.active_ws, c.sw_sel, c.sw_sel_cur, &c.sw_items, &mut c.icons);
        }
        if t_open >= 1.0 && !sel_moving {
            c.sw_animating = false;
        }
    }

    if c.osd_animating {
        let target_pct = c.osd_pct as f32;
        let t_fill = ((now - c.osd_fill_ms) / 165.0).clamp(0.0, 1.0) as f32;
        let fill_moving = (c.osd_pct_cur - target_pct).abs() > 0.1;
        if fill_moving {
            c.osd_pct_cur = c.osd_pct_start + (target_pct - c.osd_pct_start) * ease_m3_emphasized(t_fill);
            if t_fill >= 1.0 { c.osd_pct_cur = target_pct; }
            render_osd_gpu(&c.osd_surf, 250, 40, c.pal, c.osd_is_vol, c.osd_pct, c.osd_pct_cur, c.osd_muted);
        }
        match c.osd_phase {
            1 => {
                let t = ((now - c.osd_anim_ms) / 210.0).clamp(0.0, 1.0) as f32;
                let eo = ease_m3_emphasized(t);
                let op = ease_out_cubic((t * 2.0).clamp(0.0, 1.0));
                c.osd_surf.set_transform(0.08 + 0.92 * op, 0.95 + 0.05 * eo, 125.0, 20.0, 0.0, 12.0 * (1.0 - eo));
                if t >= 1.0 {
                    c.osd_surf.set_transform(1.0, 1.0, 125.0, 20.0, 0.0, 0.0);
                    c.osd_phase = 0;
                }
            }
            2 => {
                let t = ((now - c.osd_anim_ms) / 165.0).clamp(0.0, 1.0) as f32;
                let eo = ease_m3_emphasized(t);
                c.osd_surf.set_transform(1.0 - eo, 1.0 - 0.04 * eo, 125.0, 20.0, 0.0, 10.0 * eo);
                if t >= 1.0 {
                    c.osd_phase = 0;
                    c.osd_animating = false;
                    let osd = OSD_HWND.load(Ordering::Relaxed) as Hwnd;
                    if !osd.is_null() { unsafe { let _ = ShowWindow(osd, SW_HIDE); } }
                    c.osd_surf.set_transform(1.0, 1.0, 125.0, 20.0, 0.0, 0.0);
                }
            }
            _ => {}
        }
        if c.osd_phase == 0 && !fill_moving {
            c.osd_animating = false;
        }
    }

    if c.wp_pending_path.is_some() {
        let acfg = config::get_config_snapshot().animations;
        let speed = acfg.global_speed.clamp(0.25, 4.0);
        let wp_dur = (acfg.wallpaper.duration_ms.max(acfg.wallpaper_duration_ms.max(180.0)) * speed).clamp(180.0, 1500.0) as f32;
        if c.wp_fade_phase == 0 {
            let dt = (now - c.wp_last_step_ms).clamp(0.0, 33.33) as f32;
            c.wp_last_step_ms = now;
            c.wp_progress = (c.wp_progress + dt / wp_dur).clamp(0.0, 1.0);
            render_wp_trans_frame(c, c.wp_progress);
            if c.wp_progress >= 1.0 {
                // Guarantee a final opaque new-wallpaper frame, then stop busy-spinning
                // and let WM_APP_WP_OS_DONE (keyed by transition_id) dismiss in 1 frame.
                render_wp_trans_frame(c, 1.0);
                c.wp_fade_phase = 1;
                if WP_OS_DONE_GEN.load(Ordering::Acquire) == c.wp_transition_id {
                    finish_wp_transition(c);
                }
            }
        } else if c.wp_fade_phase == 1 && WP_OS_DONE_GEN.load(Ordering::Acquire) == c.wp_transition_id {
            finish_wp_transition(c);
        }
    }

    gpu::end_batch();
    if !any_anim_active(c) {
        c.last_frame_inst = None;
    }
    refresh_hires_timer(c);
}

fn dispatch_wm_action(code: usize) {
    let c = ctx_mut();
    check_fullscreen_snip(c);
    if code == ACT_OPEN_FILES { open_files_app(); return; }
    if code == ACT_SNIP { shell_open("ms-screenclip:"); return; }
    if code == ACT_RELOAD_CFG {
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() { unsafe { let _ = PostMessageW(mh, WM_APP_RELOAD_CFG, 0, 0); } }
        return;
    }
    if code == ACT_BRIGHT_UP || code == ACT_BRIGHT_DOWN {
        let cur = c.bright_pct.or_else(read_brightness).unwrap_or(50);
        let nxt = if code == ACT_BRIGHT_UP { (cur + 5).min(100) } else { cur.saturating_sub(5) };
        if set_brightness(nxt) {
            mark_self_brightness_set(qpc_now_ms());
            c.bright_pct = Some(nxt);
            render_bar();
            if c.popup == PopupKind::ControlCenter { render_popup(); }
            if config::get_config_snapshot().hardware_keys.replace_native_osd {
                suppress_native_osd_windows();
                show_osd(false, nxt, false);
            }
        }
        return;
    }
    if code == ACT_VOL_UP || code == ACT_VOL_DOWN || code == ACT_VOL_MUTE {
        let ab = audio_backend();
        if code == ACT_VOL_MUTE {
            let (pct, muted) = ab.set_mute_verified(!c.vol_muted);
            c.vol_pct = pct;
            c.vol_muted = muted;
        } else {
            // Read real endpoint state first so we never double-step if AudioSrv
            // already processed the hardware key (verified against OnNotify).
            let (cur_pct, _) = ab.read();
            let nxt = if code == ACT_VOL_UP { (cur_pct + 4).min(100) } else { cur_pct.saturating_sub(4) };
            let (pct, muted) = ab.set_pct_verified(nxt);
            c.vol_pct = pct;
            c.vol_muted = muted;
        }
        render_bar();
        if c.popup == PopupKind::ControlCenter { render_popup(); }
        if config::get_config_snapshot().hardware_keys.replace_native_osd {
            show_osd(true, c.vol_pct, c.vol_muted);
        }
        return;
    }
    if code == ACT_MEDIA_PLAY { enqueue_media_cmd(1); return; }
    if code == ACT_MEDIA_NEXT { enqueue_media_cmd(2); return; }
    if code == ACT_MEDIA_PREV { enqueue_media_cmd(3); return; }
    let mut code = code;
    // Coalesce queued FocusWs bursts so rapid WS 1 <-> WS 2 presses jump straight to the latest WS.
    if (ACT_FOCUS_WS_BASE..ACT_FOCUS_WS_BASE + WS_COUNT).contains(&code) {
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            unsafe {
                let mut m: Msg = zeroed();
                while PeekMessageW(&mut m, mh, WM_APP_WM_ACTION, WM_APP_WM_ACTION, PM_REMOVE) != 0 {
                    if (ACT_FOCUS_WS_BASE..ACT_FOCUS_WS_BASE + WS_COUNT).contains(&m.w_param) {
                        code = m.w_param;
                    } else {
                        let _ = PostMessageW(mh, m.message, m.w_param, m.l_param);
                        break;
                    }
                }
            }
        }
    }
    let act = match code {
        x if (ACT_FOCUS_WS_BASE..ACT_FOCUS_WS_BASE + WS_COUNT).contains(&x) => WmAction::FocusWs(x - ACT_FOCUS_WS_BASE),
        x if (ACT_MOVE_WS_BASE..ACT_MOVE_WS_BASE + WS_COUNT).contains(&x) => WmAction::MoveToWs(x - ACT_MOVE_WS_BASE),
        ACT_FOCUS_LEFT => WmAction::FocusDir(Dir::Left),
        ACT_FOCUS_DOWN => WmAction::FocusDir(Dir::Down),
        ACT_FOCUS_UP => WmAction::FocusDir(Dir::Up),
        ACT_FOCUS_RIGHT => WmAction::FocusDir(Dir::Right),
        ACT_MOVE_LEFT => WmAction::MoveDir(Dir::Left),
        ACT_MOVE_DOWN => WmAction::MoveDir(Dir::Down),
        ACT_MOVE_UP => WmAction::MoveDir(Dir::Up),
        ACT_MOVE_RIGHT => WmAction::MoveDir(Dir::Right),
        ACT_CYCLE_PREV => WmAction::CycleFocus(-1),
        ACT_CYCLE_NEXT => WmAction::CycleFocus(1),
        ACT_PROMOTE => WmAction::Promote,
        ACT_FLIP_H => WmAction::FlipAxis(SplitAxis::Vertical),
        ACT_FLIP_V => WmAction::FlipAxis(SplitAxis::Horizontal),
        ACT_SPLIT_H => WmAction::SetSplitAxis(SplitAxis::Vertical),
        ACT_SPLIT_V => WmAction::SetSplitAxis(SplitAxis::Horizontal),
        ACT_RESIZE_H_INC => WmAction::Resize(SplitAxis::Vertical, 0.045),
        ACT_RESIZE_H_DEC => WmAction::Resize(SplitAxis::Vertical, -0.045),
        ACT_RESIZE_V_INC => WmAction::Resize(SplitAxis::Horizontal, 0.045),
        ACT_RESIZE_V_DEC => WmAction::Resize(SplitAxis::Horizontal, -0.045),
        ACT_TOGGLE_FLOAT => WmAction::ToggleFloat,
        ACT_TOGGLE_MONOCLE => WmAction::ToggleMonocle,
        ACT_RETILE => WmAction::Retile,
        ACT_CLOSE => WmAction::CloseFocused,
        ACT_MINIMIZE => WmAction::MinimizeFocused,
        _ => return,
    };
    let old_ws = c.wm.active_ws;
    let cfg = c.cfg.clone();
    let dl = dock_reserve_left(c);
    c.wm.execute_action(act, &cfg, dl);
    if matches!(act, WmAction::ToggleMonocle) {
        check_fullscreen_snip(c);
    }
    if matches!(act, WmAction::CloseFocused) {
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            WM_DEBOUNCE_PENDING.store(true, Ordering::Release);
            unsafe { let _ = SetTimer(mh, TIMER_WM_DEBOUNCE, 120, null_mut()); }
        }
    }
    // Atomic canonical `(active_ws, title, mode)` snapshot painted once immediately.
    let snap = c.wm.switch_snapshot();
    c.active_title = snap.title;
    c.active_mode = snap.mode;
    sync_ws_pill_anim(c, old_ws);
    if !c.suppressed_hide {
        render_bar();
        c.dock_apps = c.wm.collect_dock_apps(false);
        render_dock();
    }
    refresh_hires_timer(c);
}

unsafe extern "system" fn win_event_cb(_hook: HwEventHook, event: u32, hwnd: Hwnd, id_obj: i32, child: i32, _t: u32, _time: u32) {
    if event == EVENT_SYSTEM_DESKTOPSWITCH {
        reset_modifier_state();
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            let _ = PostMessageW(mh, WM_APP_RESET_MODIFIERS, 0, 0);
            let _ = PostMessageW(mh, WM_APP_REHOOK, 0, 0);
        }
        return;
    }
    if id_obj != 0 || child != 0 || hwnd.is_null() || WM_SELF_MOVING.load(Ordering::Relaxed) || is_caelestia_own_hwnd(hwnd) {
        return;
    }
    if (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD) != 0 {
        return;
    }
    // Pre-apply dark DWM caption IMMEDIATELY on create/show (before style strip or layout)
    // so Alacritty/cmd/Notepad/Snipping Tool never flash a white titlebar frame.
    if event == EVENT_OBJECT_CREATE || event == EVENT_OBJECT_SHOW {
        let cls = window_class(hwnd);
        if (cls == "NativeHWNDHost" || cls == "XamlExplorerHostIslandWindow")
            && config::get_config_snapshot().hardware_keys.replace_native_osd
        {
            let mut r = Rect::default();
            if GetWindowRect(hwnd, &mut r) != 0 {
                let p = process_image_path(hwnd).to_ascii_lowercase();
                if is_native_osd_window(&cls, &p, r) {
                    let _ = set_window_cloaked(hwnd, true);
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                    return;
                } else if should_uncloak_large_explorer_island(&cls, r) && is_window_cloaked(hwnd) {
                    let _ = set_window_cloaked(hwnd, false);
                }
            }
        }
        if cls != "#32768" && cls != "#32770" && cls != "Shell_TrayWnd" && cls != "Shell_SecondaryTrayWnd"
            && cls != "tooltips_class32" && cls != "SysShadow"
        {
            apply_dark_caption(hwnd);
        }
        if event == EVENT_OBJECT_CREATE {
            return;
        }
    }
    if event == EVENT_SYSTEM_MOVESIZESTART || event == EVENT_SYSTEM_MOVESIZEEND {
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            let _ = PostMessageW(mh, WM_APP_DRAG_STATE, if event == EVENT_SYSTEM_MOVESIZESTART { 1 } else { 0 }, hwnd as isize);
        }
        return;
    }
    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if event == EVENT_OBJECT_NAMECHANGE {
        if !mh.is_null() && hwnd == GetForegroundWindow() {
            let _ = PostMessageW(mh, WM_APP_TITLE_CHANGED, hwnd as usize, 0);
        }
        return;
    }
    // Coalesce bursts of resize/location-change events strictly via ONE debounced
    // TIMER_WM_DEBOUNCE (never firing an extra synchronous WM_APP_RESIZE_COALESCED!).
    if event == EVENT_OBJECT_LOCATIONCHANGE {
        if !mh.is_null() && IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && hwnd == GetForegroundWindow() {
            if !WM_DEBOUNCE_PENDING.swap(true, Ordering::AcqRel) {
                let _ = SetTimer(mh, TIMER_WM_DEBOUNCE, 24, null_mut());
            }
        }
        return;
    }
    // Cloaking native Start Menu Experience Host & native taskbar if OS triggers them
    if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_UNCLOAKED || event == EVENT_SYSTEM_FOREGROUND {
        let cls = window_class(hwnd);
        if cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" {
            hide_native_taskbar_quick();
            return;
        }
        if (cls == "NativeHWNDHost" || cls == "XamlExplorerHostIslandWindow")
            && config::get_config_snapshot().hardware_keys.replace_native_osd
        {
            let p = process_image_path(hwnd).to_ascii_lowercase();
            let mut r = Rect::default();
            if GetWindowRect(hwnd, &mut r) != 0 {
                if is_native_osd_window(&cls, &p, r) {
                    let _ = set_window_cloaked(hwnd, true);
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                    return;
                } else if should_uncloak_large_explorer_island(&cls, r) && is_window_cloaked(hwnd) {
                    let _ = set_window_cloaked(hwnd, false);
                }
            }
        }
        if cls == "Windows.UI.Core.CoreWindow" || cls.starts_with("Xaml") {
            let p = process_image_path(hwnd).to_ascii_lowercase();
            if p.ends_with("\\startmenuexperiencehost.exe") {
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
                return;
            }
        }
    }
    if !mh.is_null() {
        // Coalesce bursts of spawn/close/show/focus events inside 24ms into ONE reconcile pass.
        if !WM_DEBOUNCE_PENDING.swap(true, Ordering::AcqRel) {
            let delay = if matches!(event, EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED) { 18 } else { 24 };
            let _ = SetTimer(mh, TIMER_WM_DEBOUNCE, delay, null_mut());
        }
        if matches!(event, EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MINIMIZESTART | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_UNCLOAKED | EVENT_OBJECT_CLOAKED) {
            let _ = PostMessageW(mh, WM_APP_FG_CHANGED, 0, 0);
        }
    }
}

/// Pure guard for wallpaper-transition results: a posted result should only be
/// applied when both its WALL_TRANS_GEN generation and its monotonic
/// transition_id still match the current ones, otherwise a rapid successive
/// wallpaper pick superseded it and the stale result is dropped cleanly.
#[inline]
fn transcoded_wallpaper_sig() -> Option<(u64, u128)> {
    let appdata = std::env::var("APPDATA").ok()?;
    let tc = PathBuf::from(appdata).join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    let meta = std::fs::metadata(&tc).ok()?;
    if meta.len() == 0 { return None; }
    let mtime = meta.modified().ok()?
        .duration_since(std::time::UNIX_EPOCH).ok()?
        .as_nanos();
    Some((meta.len(), mtime))
}

fn wallpaper_wait_ready(same_path: bool, prev_sig: Option<(u64, u128)>, cur_sig: Option<(u64, u128)>, elapsed_ms: u64, max_wait_ms: u64) -> bool {
    if same_path || elapsed_ms >= max_wait_ms {
        return true;
    }
    match (prev_sig, cur_sig) {
        (Some(p), Some(c)) => c != p && c.0 > 0,
        (None, Some(c)) => c.0 > 0,
        _ => false,
    }
}

fn transition_result_applies(msg_gen: u64, wall_trans_gen: u64, msg_transition_id: u64, current_transition_id: u64) -> bool {
    msg_gen == wall_trans_gen && msg_transition_id == current_transition_id
}

unsafe extern "system" fn main_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    let c = ctx_mut();
    match msg {
        WM_APP_VSYNC_TICK => {
            VSYNC_QUEUED.store(false, Ordering::Release);
            step_vsync_frame(c);
            0
        }
        WM_APP_WM_ACTION => { dispatch_wm_action(w_param); 0 }
        WM_APP_LAUNCH_TERM => { launch_alacritty(w_param != 0); 0 }
        WM_APP_LAUNCH_RUN => { open_run_dialog(); 0 }
        WM_HOTKEY => {
            if w_param == 1 { open_run_dialog(); }
            0
        }
        WM_APP_DRAG_STATE => {
            if w_param != 0 && l_param != 0 {
                if c.wm.lock_tiled_drag(l_param, true) {
                    refresh_hires_timer(c);
                    return 0;
                }
                let _ = KillTimer(hwnd, TIMER_WM_DEBOUNCE);
                // Always clear WM_DEBOUNCE_PENDING when cancelling TIMER_WM_DEBOUNCE,
                // otherwise win_event_cb stops scheduling reconciles permanently!
                WM_DEBOUNCE_PENDING.store(false, Ordering::Release);
                c.wm.cancel_all_morphs();
                c.wm.animating = false;
                c.user_drag_hwnd = l_param;
                let _ = c.wm.sync_border_to_hwnd_live(l_param, c.pal);
                refresh_hires_timer(c);
            } else {
                let ended = if l_param != 0 { l_param } else { c.user_drag_hwnd };
                finish_user_drag(c, ended);
            }
            0
        }
        WM_APP_TOGGLE_HOME => { open_popup(PopupKind::Home, None); 0 }
        WM_APP_TOGGLE_SEARCH => { open_popup(PopupKind::Search, None); 0 }
        WM_APP_TOGGLE_WALLS => { open_popup(PopupKind::Wallpapers, None); 0 }
        WM_APP_TOGGLE_CTRL => {
            // Rate-limited SMTC rescan on Control Center open so the media card
            // reflects the current session without waiting for the next poll.
            c.media = get_media_snapshot();
            open_popup(PopupKind::ControlCenter, None);
            0
        }
        WM_APP_TOGGLE_TRAY => { open_popup(PopupKind::Tray, None); 0 }
        WM_APP_TOGGLE_DRAWER => { set_dock_open(!c.dock_open); 0 }
        WM_APP_RELOAD_CFG => {
            let full = config::reload_live_config();
            sync_hook_table(&full);
            set_native_snap_enabled(!full.general.suppress_native_snap);
            c.cfg = full.bar.clone();
            c.wm.sync_anim_config();
            apply_tray_hidden_from_cfg(&mut c.tray_items);
            if full.weather.enabled {
                weather::maybe_refresh_weather(&full.weather);
                c.weather_str = weather::cached_weather();
            } else {
                weather::maybe_refresh_weather(&full.weather);
                c.weather_str.clear();
            }
            update_clock(c);
            schedule_clock_timer(hwnd);
            schedule_watchdog_timer(hwnd);
            let _ = SetTimer(hwnd, TIMER_METRICS, full.stats.poll_ms.clamp(1000, 15000), null_mut());
            if full.self_heal.enabled {
                let ms = full.self_heal.poll_interval_secs.max(15) * 1000;
                let _ = SetTimer(hwnd, TIMER_HEALTH_POLL, ms, null_mut());
            } else {
                let _ = KillTimer(hwnd, TIMER_HEALTH_POLL);
            }
            apply_work_area(&c.cfg);
            let cfg = c.cfg.clone();
            let dl = dock_reserve_left(c);
            c.wm.scan_and_reconcile(&cfg, dl, false);
            c.dock_apps = c.wm.collect_dock_apps(false);
            render_bar();
            render_dock();
            if c.popup != PopupKind::None { render_popup(); }
            0
        }
        WM_APP_RESET_MODIFIERS => {
            recover_mouse_input();
            reset_modifier_state();
            let _ = SetTimer(hwnd, TIMER_HEALTH_DEBOUNCE, 2500, null_mut());
            0
        }
        WM_APP_HEALTH_READY => {
            if l_param != 0 {
                let snap = Box::from_raw(l_param as *mut health::HealthSnapshot);
                let notify_msg = snap.newly_detected_summary.clone();
                c.health = *snap;
                if let Some(msg) = notify_msg {
                    let hcfg = config::get_config_snapshot().self_heal;
                    if hcfg.notify_on_detect {
                        c.statuses.set_airplane(msg, "", qpc_now_ms(), 5000.0);
                    }
                }
                if c.popup == PopupKind::ControlCenter {
                    render_popup();
                }
            }
            0
        }
        WM_APP_REHOOK => {
            recover_mouse_input();
            reset_modifier_state();
            request_rehook();
            if w_param == 1 {
                // Full keyboard-only recovery (Ctrl+Alt+Shift+R)
                reset_pending_flags();
                spawn_pnp_hid_rescan();
                audio_backend().rebind_endpoint();
                c.output_devices = list_output_devices();
                refresh_bt_mismatch(c);
                refresh_tray_items(&mut c.tray_items);
                apply_tray_hidden_from_cfg(&mut c.tray_items);
                spawn_snapshot_refresh(false);
                schedule_audio_rebind(hwnd);
                c.statuses.set_airplane("Mouse, hotkeys, audio & radios reset", "", qpc_now_ms(), STATUS_TTL_MS);
                render_bar();
            }
            0
        }
        WM_APP_SYNC_THEME => {
            // Defer palette reload until an active wallpaper transition finishes so
            // theme repaints never compete with the wipe on HD 4400.
            if c.wp_pending_path.is_some() {
                c.wp_pending_palette = true;
                return 0;
            }
            let target = read_palette();
            let anim_cfg = config::get_config_snapshot().animations;
            let cfg = c.cfg.clone();
            if c.cfg.enable_animations && anim_cfg.enabled && anim_cfg.theme_transition_ms > 20.0 {
                c.pal_from = c.pal;
                c.pal_to = target;
                c.pal_anim_ms = qpc_now_ms();
                c.pal_animating = true;
            } else {
                c.pal_animating = false;
                c.pal = target;
                c.pal_to = target;
                c.wm.pal = target;
                render_bar();
                render_dock();
                c.wm.update_border_target(&cfg, false);
                if c.popup != PopupKind::None { render_popup(); }
            }
            // Always re-gate border target immediately on palette reload so an
            // empty desktop never pops in a stale full-work-area border.
            c.wm.update_border_target(&cfg, false);
            refresh_hires_timer(c);
            0
        }
        WM_APP_TITLE_CHANGED => {
            // Ignore stale title-change events from cloaked, hidden, or off-WS windows.
            if w_param != 0 {
                let hi = w_param as isize;
                let ms_since = if c.wm.last_ws_switch_ms > 0.0 { qpc_now_ms() - c.wm.last_ws_switch_ms } else { 9999.0 };
                let cloaked = is_window_cloaked(hi as Hwnd);
                let hidden = c.wm.hidden_by_ws.contains(&hi) || c.wm.cloaked_by_us.contains(&hi);
                if should_reject_stale_ws_event(c.wm.find_ws_for(hi), c.wm.active_ws, cloaked, hidden, ms_since) {
                    return 0;
                }
                c.wm.ensure_chrome_if_stripped(w_param as Hwnd);
            }
            let snap = c.wm.switch_snapshot();
            if snap.title != c.active_title || snap.mode != c.active_mode {
                c.active_title = snap.title;
                c.active_mode = snap.mode;
                render_bar();
            }
            0
        }
        WM_APP_APPS_READY => { c.search_apps = index_apps(); if c.popup == PopupKind::Search { render_popup(); } 0 }
        WM_APP_SMTC_UPDATED => {
            c.media = get_media_snapshot();
            render_bar();
            if matches!(c.popup, PopupKind::Media | PopupKind::ControlCenter) { render_popup(); }
            0
        }
        WM_APP_FG_CHANGED => {
            let fg0 = GetForegroundWindow();
            if !fg0.is_null() && !is_caelestia_own_hwnd(fg0) {
                let cur_elev = is_hwnd_elevated(fg0);
                if c.prev_fg_elevated && !cur_elev {
                    // Leaving an elevated window (e.g. Terminal (Admin)) back to normal app:
                    // clear any missed modifier/repeat guards immediately so shortcuts never cascade.
                    reset_modifier_state();
                }
                c.prev_fg_elevated = cur_elev;
                if let Some(m) = is_window_shifted_fullscreen(fg0) {
                    WM_SELF_MOVING.store(true, Ordering::Relaxed);
                    let _ = SetWindowPos(fg0, HWND_TOP, m.left, m.top, (m.right - m.left).max(320), (m.bottom - m.top).max(200), SWP_SHOWWINDOW);
                    WM_SELF_MOVING.store(false, Ordering::Relaxed);
                }
            }
            check_fullscreen_snip(c);
            if c.suppressed_hide {
                return 0;
            }
            if c.user_drag_hwnd != 0 {
                let _ = c.wm.sync_border_to_hwnd_live(c.user_drag_hwnd, c.pal);
                return 0;
            }
            let cfg = c.cfg.clone();
            let old_ws = c.wm.active_ws;
            let fg = GetForegroundWindow();
            if !fg.is_null() && !is_caelestia_own_hwnd(fg) && !WM_SELF_MOVING.load(Ordering::Relaxed) {
                let fgi = fg as isize;
                let ms_since = if c.wm.last_ws_switch_ms > 0.0 { qpc_now_ms() - c.wm.last_ws_switch_ms } else { 9999.0 };
                let cloaked = is_window_cloaked(fg);
                let hidden = c.wm.hidden_by_ws.contains(&fgi) || c.wm.cloaked_by_us.contains(&fgi);
                if should_reject_stale_ws_event(c.wm.find_ws_for(fgi), c.wm.active_ws, cloaked, hidden, ms_since) {
                    return 0;
                }
                c.wm.ensure_chrome_if_stripped(fg);
                if let Some(wi) = c.wm.find_ws_for(fgi) {
                    if wi != c.wm.active_ws {
                        let mut r = Rect::default();
                        if GetWindowRect(fg, &mut r) != 0 && r.left < virtual_screen_right() + 500 {
                            let dl = dock_reserve_left(c);
                            c.wm.focus_or_switch_to(fg, &cfg, dl);
                            sync_ws_pill_anim(c, old_ws);
                        }
                    }
                }
            }
            c.wm.update_border_target(&cfg, true);
            c.wm.enforce_z_order();
            refresh_hires_timer(c);
            render_bar();
            0
        }
        WM_APP_NET_READY => {
            if l_param == 0 {
                let next_w = weather::cached_weather();
                if next_w != c.weather_str {
                    c.weather_str = next_w;
                    update_clock(c);
                    render_bar();
                }
                return 0;
            }
            if l_param != 0 {
                let snap = Box::from_raw(l_param as *mut NetBtSnapshot);
                if snap.op_gen >= c.last_net_gen {
                    c.last_net_gen = snap.op_gen;
                    c.wifi_radio_on = snap.wifi_radio_on;
                    c.wifi_connected = snap.wifi_connected;
                    c.wifi_ssid = snap.wifi_ssid;
                    c.wifi_sig = snap.wifi_sig;
                    c.wifi_nets = snap.wifi_nets;
                    c.bt_radio_on = snap.bt_radio_on;
                    let prev_bt_conn = c.bt_devs.iter().filter(|d| d.connected).count();
                    let next_bt_conn = snap.bt_devs.iter().filter(|d| d.connected).count();
                    c.bt_devs = snap.bt_devs;
                    if next_bt_conn != prev_bt_conn {
                        // BT headphone/device connect state changed: re-poll active audio
                        // endpoints across staggered retries so A2DP appears reliably.
                        schedule_audio_rebind(hwnd);
                    }
                    refresh_bt_mismatch(c);
                    if let Some(nb) = snap.bt_nearby {
                        c.bt_nearby = nb;
                        c.bt_scanning = false;
    c.bt_scan_started_ms = 0.0;
                    }
                    if let Some(st) = snap.status {
                        let now = qpc_now_ms();
                        match snap.status_scope {
                            sys::StatusScope::Bt => c.statuses.set_bt(st, now, STATUS_TTL_MS),
                            sys::StatusScope::Airplane => c.statuses.set_airplane(st, "", now, STATUS_TTL_MS),
                            sys::StatusScope::Wifi => c.statuses.set_wifi(st, now, STATUS_TTL_MS),
                        }
                    }
                    render_bar();
                    if matches!(c.popup, PopupKind::Wifi | PopupKind::Bluetooth | PopupKind::ControlCenter) {
                        render_popup();
                    }
                }
            }
            0
        }
        WM_APP_CAFFEINE_EXPIRED => {
            // Keep-awake timer expired on the persistent thread: reflect Off in UI.
            if c.caffeine_state != 0 {
                c.caffeine_state = 0;
                c.caffeine_deadline_ms = 0.0;
                CAFFEINE_MODE.store(0, Ordering::Relaxed);
                CAFFEINE_DEADLINE.store(0, Ordering::Relaxed);
                caffeine_clear_es();
                render_popup();
            }
            0
        }
        WM_APP_AIRPLANE_DONE => {
            let on = (l_param & 1) != 0;
            let ok = w_param == 0; // 0 = switched OK, 10/11/12/2 = error/blocked
            let wifi_final = (l_param >> 1) & 1 != 0;
            let bt_final = (l_param >> 2) & 1 != 0;
            let was_pending = c.airplane_pending;
            c.airplane_pending = false;
            let now = qpc_now_ms();
            if was_pending && ok {
                c.airplane_mode = on;
                c.wifi_radio_on = wifi_final;
                c.bt_radio_on = bt_final;
                c.statuses.set_airplane(
                    if on { "Airplane Mode on — radios off" } else { "Airplane Mode off — radios restored" },
                    "",
                    now,
                    STATUS_TTL_MS,
                );
            } else if was_pending {
                let detail = AIRPLANE_LAST_DETAIL.lock().map(|g| g.clone()).unwrap_or_default();
                let (msg, uri) = format_airplane_failure(w_param as u32, &detail);
                c.statuses.set_airplane(msg, uri, now, 5000.0);
            }
            render_popup();
            0
        }
        WM_APP_FORGET_DONE => {
            if l_param != 0 {
                let msg = Box::from_raw(l_param as *mut ForgetDoneMsg);
                let now = qpc_now_ms();
                if msg.is_wifi {
                    c.statuses.set_wifi(
                        if msg.ok { format!("Forgot {}", msg.label) } else { format!("Could not forget {}", msg.label) },
                        now,
                        STATUS_TTL_MS,
                    );
                } else if msg.needs_settings {
                    c.statuses.set_bt(format!("Could not remove {} — use Remove in Settings", msg.label), now, 6000.0);
                } else {
                    c.statuses.set_bt(
                        if msg.ok { format!("Removed {}", msg.label) } else { format!("Could not remove {}", msg.label) },
                        now,
                        STATUS_TTL_MS,
                    );
                }
                if matches!(c.popup, PopupKind::Wifi | PopupKind::Bluetooth) {
                    render_popup();
                }
            }
            0
        }
        WM_APP_SCAN_DONE => {
            if l_param != 0 {
                let msg = Box::from_raw(l_param as *mut ScanDoneMsg);
                let now = qpc_now_ms();
                if msg.is_wifi {
                    c.wifi_scanning = false;
                    c.wifi_nets = msg.wifi_nets;
                    let cnt = c.wifi_nets.len();
                    c.statuses.set_wifi(format!("Found {} network(s)", cnt), now, STATUS_TTL_MS);
                } else {
                    c.bt_scanning = false;
    c.bt_scan_started_ms = 0.0;
                    c.bt_devs = msg.bts;
                    c.bt_nearby = msg.nearby;
                    let cnt = c.bt_nearby.len();
                    c.statuses.set_bt(
                        if cnt > 0 { format!("Found {} nearby device(s)", cnt) } else { "No new devices nearby".to_string() },
                        now,
                        STATUS_TTL_MS,
                    );
                }
                if matches!(c.popup, PopupKind::Wifi | PopupKind::Bluetooth) {
                    render_popup();
                }
            }
            0
        }
        WM_APP_WP_OS_DONE => {
            let tid = w_param as u64;
            if c.wp_pending_path.is_some() && c.wp_transition_id == tid && c.wp_fade_phase >= 1 {
                finish_wp_transition(c);
            }
            0
        }
        WM_APP_WP_TRANS_READY => {
            if l_param != 0 {
                let p = Box::from_raw(l_param as *mut WpTransPayload);
                // Monotonic transition_id guard: ignore stale transitions superseded by a newer pick
                if transition_result_applies(
                    w_param as u64,
                    WALL_TRANS_GEN.load(Ordering::Relaxed) as u64,
                    p.transition_id,
                    c.wp_transition_id,
                ) {
                    let old_bmp = p.old_px.as_ref().and_then(|px| GpuBmp::from_pbgra(px, p.mw, p.mh));
                    let new_bmp = GpuBmp::from_pbgra(&p.new_px, p.mw, p.mh);
                    c.wp_old_bmp = old_bmp;
                    c.wp_new_bmp = new_bmp;
                    c.wp_trans_origin = (p.cx, p.cy);
                    c.wp_pending_path = Some(p.new_path.clone());
                    c.wp_fade_phase = 0;
                    c.wp_os_done_ms = 0.0;
                    c.wp_fade_ms = 0.0;
                    let wpt = WP_TRANS_HWND.load(Ordering::Relaxed) as Hwnd;
                    if !wpt.is_null() && c.wp_new_bmp.is_some() {
                        let mi = primary_monitor_info();
                        let b = wallpaper_overlay_bounds(mi.rc_monitor);
                        let ow = (b.right - b.left).max(640);
                        let oh = (b.bottom - b.top).max(400);
                        c.wp_trans_surf.set_transform(1.0, 1.0, ow as f32 * 0.5, oh as f32 * 0.5, 0.0, 0.0);
                        // Hide any stale border before placing the wallpaper overlay.
                        c.wm.hide_border_clean();
                        insert_above_desktop_hwnd(wpt, b.left, b.top, ow, oh);
                        render_wp_trans_frame(c, 0.0);
                        let t0 = qpc_now_ms();
                        c.wp_trans_ms = t0;
                        c.wp_last_step_ms = t0;
                        c.wp_progress = 0.0;
                        c.wp_os_confirmed = false;
                        // Swap real OS wallpaper asynchronously and confirm ACTUAL Progman/WorkerW
                        // desktop pixels changed before releasing WP_TRANS_HWND (eliminates revert flashes).
                        let bg_path = p.new_path.clone();
                        let tid = p.transition_id;
                        let old_os = resolve_wallpaper_path(None);
                        let same_path = old_os.as_ref()
                            .map(|op| op.to_string_lossy().eq_ignore_ascii_case(&bg_path.to_string_lossy()))
                            .unwrap_or(false);
                        let prev_sig = transcoded_wallpaper_sig();
                        let pre_px_sig = if same_path { None } else { desktop_surface_sig() };
                        WP_OS_DONE_GEN.store(0, Ordering::Release);
                        thread::spawn(move || {
                            set_desktop_wallpaper_only(&bg_path);
                            let t_start = std::time::Instant::now();
                            const MAX_FILE_WAIT_MS: u64 = 2400;
                            while !wallpaper_wait_ready(same_path, prev_sig, transcoded_wallpaper_sig(), t_start.elapsed().as_millis() as u64, MAX_FILE_WAIT_MS) {
                                thread::sleep(Duration::from_millis(60));
                            }
                            if !same_path {
                                if let Some(base_px) = pre_px_sig {
                                    let t_px = std::time::Instant::now();
                                    let mut changed = false;
                                    while t_px.elapsed().as_millis() < 2400 {
                                        if let Some(cur_px) = desktop_surface_sig() {
                                            if cur_px != base_px {
                                                changed = true;
                                                break;
                                            }
                                        }
                                        thread::sleep(Duration::from_millis(120));
                                    }
                                    // Brief settle after WorkerW/Progman pixel signature flips.
                                    thread::sleep(Duration::from_millis(if changed { 300 } else { 400 }));
                                } else {
                                    thread::sleep(Duration::from_millis(1400));
                                }
                            }
                            dwm_flush();
                            dwm_flush();
                            WP_OS_DONE_GEN.store(tid, Ordering::Release);
                            let mh_hwnd = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                            if !mh_hwnd.is_null() {
                                unsafe { let _ = PostMessageW(mh_hwnd, WM_APP_WP_OS_DONE, tid as Wparam, 0); }
                            }
                        });
                        refresh_hires_timer(c);
                    } else {
                        c.wp_pending_path = None;
                        set_desktop_wallpaper_only(&p.new_path);
                    }
                }
            }
            // Wallpaper switch invalidates the focus cache: re-evaluate strictly
            // against active_ws (hides border and keeps "Desktop" on empty WS).
            let cfg = c.cfg.clone();
            c.wm.update_border_target(&cfg, false);
            render_bar();
            0
        }
        WM_APP_RESIZE_COALESCED => {
            // Coalesced resize handler: reconcile layout once per burst
            let cfg = c.cfg.clone();
            let dl = dock_reserve_left(c);
            c.wm.scan_and_reconcile(&cfg, dl, true);
            render_bar();
            render_dock();
            c.wm.update_border_target(&cfg, false);
            0
        }
        WM_APP_TRAY_MENU_READY => {
            // Read mirrored #32768 menu items and show Caelestia tray context menu
            if let Some(ref target) = c.tray_menu_target {
                if let Some(items) = read_menu_items(target.hwnd) {
                    c.tray_menu_items = items;
                }
                open_popup(PopupKind::TrayContextMenu, None);
            }
            0
        }
        WM_APP_FFM_HOVER => {
            let _ = SetTimer(hwnd, TIMER_FFM, get_ffm_delay_ms(), null_mut());
            0
        }
        WM_APP_ALTTAB_STEP => {
            check_fullscreen_snip(c);
            if !should_allow_alttab_switcher(c.suppressed_hide, is_fullscreen_or_snip_active()) {
                cancel_switcher(c);
                return 0;
            }
            let items = c.wm.collect_dock_apps(true);
            let forward = w_param != 0;
            let was_vis = c.sw_visible;
            let now = qpc_now_ms();
            if !was_vis {
                c.sw_items = items;
                c.sw_sel = if c.sw_items.len() > 1 { if forward { 1 } else { c.sw_items.len() - 1 } } else { 0 };
                c.sw_sel_cur = c.sw_sel as f32;
                c.sw_sel_start = c.sw_sel_cur;
                c.sw_sel_ms = now;
                c.sw_visible = true;
                c.sw_anim_ms = now;
                SWITCHER_OPEN_FLAG.store(true, Ordering::Relaxed);
            } else if !c.sw_items.is_empty() {
                let n = c.sw_items.len();
                c.sw_sel = if forward { (c.sw_sel + 1) % n } else if c.sw_sel == 0 { n - 1 } else { c.sw_sel - 1 };
                c.sw_sel_start = c.sw_sel_cur;
                c.sw_sel_ms = now;
            }
            let sw = SWITCHER_HWND.load(Ordering::Relaxed) as Hwnd;
            if !sw.is_null() {
                let mi = primary_monitor_info();
                let m = mi.rc_monitor;
                let cnt = c.sw_items.len().clamp(1, 6) as i32;
                let w = if c.sw_items.is_empty() { 268 } else { 24 + cnt * 144 };
                let h = 152;
                let x = m.left + (m.right - m.left - w) / 2;
                let y = m.top + (m.bottom - m.top - h) / 2;
                let _ = SetWindowPos(sw, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                render_switcher_gpu(&c.sw_surf, w, h, c.pal, c.wm.active_ws, c.sw_sel, c.sw_sel_cur, &c.sw_items, &mut c.icons);
                if c.cfg.enable_animations {
                    if !was_vis {
                        c.sw_surf.set_transform(0.05, 0.93, w as f32 * 0.5, h as f32 * 0.5, 0.0, 10.0);
                    }
                    c.sw_animating = true;
                    refresh_hires_timer(c);
                } else {
                    c.sw_sel_cur = c.sw_sel as f32;
                    c.sw_animating = false;
                    c.sw_surf.set_transform(1.0, 1.0, w as f32 * 0.5, h as f32 * 0.5, 0.0, 0.0);
                }
                let _ = SetTimer(sw, TIMER_SW_ALT_GUARD, 40, null_mut());
            }
            0
        }
        WM_APP_ALTTAB_COMMIT | WM_APP_ALTTAB_CANCEL => {
            let was_vis = c.sw_visible;
            let sel_app = if msg == WM_APP_ALTTAB_COMMIT && was_vis && should_allow_alttab_switcher(c.suppressed_hide, is_fullscreen_or_snip_active()) {
                c.sw_items.get(c.sw_sel).cloned()
            } else {
                None
            };
            cancel_switcher(c);
            if let Some(app) = sel_app {
                let old_ws = c.wm.active_ws;
                let cfg = c.cfg.clone();
                let dl = dock_reserve_left(c);
                c.wm.focus_or_switch_to(app.hwnd, &cfg, dl);
                sync_ws_pill_anim(c, old_ws);
                c.dock_apps = c.wm.collect_dock_apps(false);
                check_fullscreen_snip(c);
                if !c.suppressed_hide {
                    render_bar();
                    render_dock();
                }
            }
            refresh_hires_timer(c);
            0
        }
        WM_APP_BRIGHTNESS_CHANGED => {
            let pct = (w_param as u32).min(100);
            let now_ms = qpc_now_ms();
            let replace_osd = config::get_config_snapshot().hardware_keys.replace_native_osd;
            if replace_osd {
                // Immediately hide Explorer's Windows 11 HardwareConfirmator flyout and
                // re-sweep twice (40ms, 110ms) to catch async ShowBrightnessAsync creation.
                suppress_native_osd_windows();
                OSD_SUPPRESS_PASS.store(1, Ordering::Relaxed);
                let _ = SetTimer(hwnd, TIMER_OSD_SUPPRESS, 40, null_mut());
            }
            if should_emit_external_brightness_ui(last_self_brightness_ms(), now_ms, c.bright_pct, pct) {
                c.bright_pct = Some(pct);
                if c.popup == PopupKind::ControlCenter {
                    render_popup();
                }
                if replace_osd {
                    show_osd(false, pct, false);
                }
            } else {
                c.bright_pct = Some(pct);
            }
            0
        }
        WM_APP_VOLUME_CHANGED => {
            let (vp, vm) = audio_backend().read();
            if should_emit_external_volume_ui(c.vol_pct, c.vol_muted, vp, vm) {
                c.vol_pct = vp;
                c.vol_muted = vm;
                render_bar();
                if matches!(c.popup, PopupKind::Volume | PopupKind::ControlCenter) {
                    render_popup();
                }
                if config::get_config_snapshot().hardware_keys.replace_native_osd {
                    show_osd(true, vp, vm);
                }
            }
            0
        }
        WM_DEVICECHANGE => {
            if matches!(w_param, DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
                schedule_audio_rebind(hwnd);
                // Refresh BT/Wi-Fi bar badge immediately on device arrival/dropout
                // instead of waiting up to 30s for TIMER_NET_SLOW.
                spawn_snapshot_refresh(false);
                let _ = SetTimer(hwnd, TIMER_HEALTH_DEBOUNCE, 2500, null_mut());
            }
            0
        }
        WM_WTSSESSION_CHANGE => {
            if w_param == WTS_SESSION_UNLOCK {
                recover_mouse_input();
                reset_modifier_state();
                request_rehook();
                let _ = SetTimer(hwnd, TIMER_HEALTH_DEBOUNCE, 2500, null_mut());
            }
            0
        }
        WM_POWERBROADCAST => {
            if w_param == PBT_APMRESUMEAUTOMATIC as usize || w_param == PBT_APMRESUMESUSPEND {
                // Wake from sleep: recover cursor/capture, reset hotkeys/modifiers,
                // rescan PnP HID devices, clear stale radio pending flags, refresh SMTC & audio.
                recover_mouse_input();
                reset_modifier_state();
                request_rehook();
                spawn_pnp_hid_rescan();
                reset_pending_flags();
                c.media = get_media_snapshot();
                let (vp, vm) = audio_backend().read();
                c.vol_pct = vp;
                c.vol_muted = vm;
                spawn_snapshot_refresh(false);
                let _ = SetTimer(hwnd, TIMER_HEALTH_DEBOUNCE, 3000, null_mut());
                render_bar();
                if matches!(c.popup, PopupKind::Media | PopupKind::ControlCenter) {
                    render_popup();
                }
                // Re-assert keep-awake state after sleep wake (the persistent
                // caffeine thread also re-asserts within one second).
                if c.caffeine_state != 0 {
                    unsafe { let _ = SetThreadExecutionState(CAFFEINE_ES); }
                }
            }
            0
        }
        WM_DISPLAYCHANGE => {
            recover_mouse_input();
            reset_modifier_state();
            apply_work_area(&c.cfg);
            render_bar();
            render_dock();
            let cfg = c.cfg.clone();
            let dl = dock_reserve_left(c);
            c.wm.scan_and_reconcile(&cfg, dl, false);
            refresh_hires_timer(c);
            // Windows resets the gamma ramp on display change: re-sample the
            // baseline and re-apply Eye Care warmth when active, otherwise drop
            // the stale baseline so the next enable re-samples the new display.
            if c.eye_warm {
                c.saved_gamma = None;
                let _ = set_eye_warm(true, &mut c.saved_gamma);
            } else {
                c.saved_gamma = None;
            }
            panic_sync_eye_warm(c.eye_warm, &c.saved_gamma);
            0
        }
        WM_TIMER => {
            match w_param {
                TIMER_WM_DEBOUNCE => {
                    let _ = KillTimer(hwnd, TIMER_WM_DEBOUNCE);
                    WM_DEBOUNCE_PENDING.store(false, Ordering::Release);
                    check_fullscreen_snip(c);
                    if c.suppressed_hide {
                        return 0;
                    }
                    if c.user_drag_hwnd == 0 {
                        let fg = unsafe { GetForegroundWindow() as isize };
                        if unsafe { GetAsyncKeyState(0x01) < 0 } && c.wm.lock_tiled_drag(fg, false) {
                            refresh_hires_timer(c);
                            return 0;
                        }
                        if let Some(dh) = c.wm.detect_active_mouse_drag() {
                            c.wm.cancel_all_morphs();
                            c.wm.animating = false;
                            c.user_drag_hwnd = dh;
                        }
                    }
                    if c.user_drag_hwnd != 0 {
                        let _ = c.wm.sync_border_to_hwnd_live(c.user_drag_hwnd, c.pal);
                        refresh_hires_timer(c);
                        return 0;
                    }
                    let cfg = c.cfg.clone();
                    let dl = dock_reserve_left(c);
                    c.wm.scan_and_reconcile(&cfg, dl, true);
        if std::mem::take(&mut c.wm.post_spawn_check) {
            POST_SPAWN_STAGE.store(1, Ordering::Relaxed);
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            if !mh.is_null() { unsafe { let _ = SetTimer(mh, TIMER_POST_SPAWN_DRIFT, 450, null_mut()); } }
        }
                    refresh_hires_timer(c);
                    c.dock_apps = c.wm.collect_dock_apps(false);
                    if !c.dock_open && matches!(c.dock_state, DockState::Hidden) {
                        c.dock_target_h = rail_target_height(c.dock_apps.len());
                        c.dock_cur_h = c.dock_target_h;
                    }
                    render_bar();
                    render_dock();
                }
                TIMER_FFM => {
                    let _ = KillTimer(hwnd, TIMER_FFM);
                    // ALWAYS disarm FFM_ARMED so hover-to-focus can never wedge permanently
                    // if TIMER_FFM fires during a mouse press or drag.
                    disarm_ffm();
                    if c.user_drag_hwnd == 0 && GetAsyncKeyState(0x01) >= 0 {
                        perform_ffm_hover();
                    }
                }
                TIMER_FAST_CLOCK => {
                    let old = c.clock_str.clone();
                    update_clock(c);
                    if old != c.clock_str {
                        render_bar();
                    }
                    // Re-align timer to minute boundary when show_seconds == false (saves idle wakeups).
                    schedule_clock_timer(hwnd);
                }
                TIMER_METRICS => {
                    hide_native_taskbar_quick();
                    let prev_m = (c.cpu_pct, c.ram_pct, c.batt_pct, c.batt_charging);
                    update_metrics(c);
                    let cur_m = (c.cpu_pct, c.ram_pct, c.batt_pct, c.batt_charging);
                    let now_ms = qpc_now_ms();
                    check_fullscreen_snip(c);
                    if (!c.wm.animating && (c.wm.has_visible_morph() || c.wm.has_gpu_thumbs()))
                        || c.wm.is_anim_stalled(now_ms, 700.0)
                        || c.wm.is_gpu_thumbs_stalled(now_ms, 600.0)
                    {
                        c.wm.cancel_all_morphs();
                        let cfg = c.cfg.clone();
                        let dl = dock_reserve_left(c);
                        c.wm.apply_layout(&cfg, dl, false);
                        refresh_hires_timer(c);
                    }
                    if c.wp_pending_path.is_some() && (now_ms - c.wp_trans_ms) > 6500.0 {
                        finish_wp_transition(c);
                    }
                    let st_expired = c.statuses.expire(now_ms);
                    if c.bt_scanning && c.bt_scan_started_ms > 0.0 && (now_ms - c.bt_scan_started_ms) > 15_000.0 {
                        c.bt_scanning = false;
                        c.bt_scan_started_ms = 0.0;
                        c.statuses.set_bt("Scan timed out — try again", now_ms, STATUS_TTL_MS);
                        if c.popup == PopupKind::Bluetooth { render_popup(); }
                    }
                    let fg_expired = c.forget_pending.is_some() && (now_ms - c.forget_armed_ms) > 4000.0;
                    if fg_expired {
                        forget_cancel();
                        c.forget_pending = None;
                        c.forget_armed_ms = 0.0;
                    }
                    if (st_expired || fg_expired) && matches!(c.popup, PopupKind::Wifi | PopupKind::Bluetooth | PopupKind::ControlCenter) {
                        render_popup();
                    }
                    let cfg = c.cfg.clone();
                    let dl = dock_reserve_left(c);
                    c.wm.reconcile_active_drift(&cfg, dl);
                    if cur_m != prev_m {
                        render_bar();
                        if c.popup == PopupKind::ControlCenter && c.cc_tab == 0 {
                            render_popup();
                        }
                    }
                }
                TIMER_OSD_SUPPRESS => {
                    suppress_native_osd_windows();
                    let pass = OSD_SUPPRESS_PASS.load(Ordering::Relaxed);
                    if pass == 1 {
                        OSD_SUPPRESS_PASS.store(2, Ordering::Relaxed);
                        let _ = SetTimer(hwnd, TIMER_OSD_SUPPRESS, 70, null_mut());
                    } else {
                        OSD_SUPPRESS_PASS.store(0, Ordering::Relaxed);
                        let _ = KillTimer(hwnd, TIMER_OSD_SUPPRESS);
                    }
                }
                TIMER_HOOK_WATCHDOG => {
                    request_rehook_if_idle();
                }
                TIMER_HEALTH_DEBOUNCE => {
                    let _ = KillTimer(hwnd, TIMER_HEALTH_DEBOUNCE);
                    let hcfg = config::get_config_snapshot().self_heal;
                    health::schedule_health_scan_debounced(hcfg, false, 0);
                }
                TIMER_HEALTH_POLL => {
                    let hcfg = config::get_config_snapshot().self_heal;
                    health::schedule_health_scan_debounced(hcfg, false, 0);
                }
                TIMER_NET_SLOW => {
                    apply_work_area(&c.cfg);
                    c.tray_items.retain(|it| IsWindow(it.hwnd) != 0);
                    let wcfg = config::get_config_snapshot().weather;
                    if wcfg.enabled {
                        weather::maybe_refresh_weather(&wcfg);
                    }
                    update_net_bt(c);
                }
                TIMER_HIDE_TRAY => { let _ = KillTimer(hwnd, TIMER_HIDE_TRAY); hide_native_taskbar_quick(); }
                TIMER_STARTUP_DEFER => {
                    let _ = KillTimer(hwnd, TIMER_STARTUP_DEFER);
                    hide_native_taskbar_quick();
                    apply_work_area(&c.cfg);
                    update_net_bt(c);
                }
                TIMER_AUDIO_REBIND => {
                    let stage = AUDIO_REBIND_STAGE.load(Ordering::Acquire);
                    audio_backend().rebind_endpoint();
                    let switched = sync_output_devices(c, true);
                    if !switched {
                        let (vp, vm) = audio_backend().read();
                        c.vol_pct = vp;
                        c.vol_muted = vm;
                    }
                    render_bar();
                    if matches!(c.popup, PopupKind::Volume | PopupKind::ControlCenter) {
                        render_popup();
                    }
                    if stage == 1 {
                        AUDIO_REBIND_STAGE.store(2, Ordering::Release);
                        let _ = SetTimer(hwnd, TIMER_AUDIO_REBIND, 1000, null_mut());
                    } else if stage == 2 {
                        AUDIO_REBIND_STAGE.store(3, Ordering::Release);
                        let _ = SetTimer(hwnd, TIMER_AUDIO_REBIND, 2400, null_mut());
                    } else {
                        AUDIO_REBIND_STAGE.store(0, Ordering::Release);
                        let _ = KillTimer(hwnd, TIMER_AUDIO_REBIND);
                    }
                }
                TIMER_POST_SPAWN_DRIFT => {
                    let _ = KillTimer(hwnd, TIMER_POST_SPAWN_DRIFT);
                    let cfg = c.cfg.clone();
                    let dl = dock_reserve_left(c);
                    c.wm.scan_and_reconcile(&cfg, dl, false);
                    let p = c.pal;
                    c.wm.render_border(p);
                    if POST_SPAWN_STAGE.load(Ordering::Relaxed) == 1 {
                        POST_SPAWN_STAGE.store(0, Ordering::Relaxed);
                        let _ = SetTimer(hwnd, TIMER_POST_SPAWN_DRIFT, 950, null_mut());
                    }
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            set_hires_timer(false);
            c.wm.restore_all_hidden();
            if c.eye_warm { let _ = set_eye_warm(false, &mut c.saved_gamma); }
            panic_sync_eye_warm(c.eye_warm, &c.saved_gamma);
            // Signal the caffeine thread to stop; it drops the keep-awake state
            // itself as it transitions to Off (woken immediately via condvar).
            {
                let g = caffeine_pair().0.lock().unwrap();
                CAFFEINE_MODE.store(0, Ordering::Release);
                CAFFEINE_STOP.store(true, Ordering::Release);
                drop(g);
            }
            caffeine_pair().1.notify_all();
            caffeine_clear_es(); // harmless belt-and-suspenders on exit
            unregister_appbar();
            let tp = TRAY_PROXY_HWND.swap(0, Ordering::Relaxed) as Hwnd;
            if !tp.is_null() { let _ = DestroyWindow(tp); }
            let tc = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
            if tc != 0 { let _ = PostMessageW(HWND_BROADCAST, tc, 0, 0); }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

fn hit_pill(c: &AppCtx, mx: i32, my: i32) -> Option<(PillKind, bar_ui::RectF)> {
    let fx = mx as f32; let fy = my as f32;
    for p in &c.pills {
        if fx >= p.rect.x && fx <= p.rect.x + p.rect.w && fy >= p.rect.y && fy <= p.rect.y + p.rect.h {
            return Some((p.kind, p.group));
        }
    }
    None
}

unsafe extern "system" fn bar_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    let c = ctx_mut();
    match msg {
        WM_MOUSEMOVE => {
            if !c.tracking_bar {
                let mut tme = TrackMouseEvent { cb_size: size_of::<TrackMouseEvent>() as u32, dw_flags: TME_LEAVE, hwnd_track: hwnd, dw_hover_time: 0 };
                let _ = TrackMouseEvent(&mut tme);
                c.tracking_bar = true;
            }
            let mx = (l_param & 0xFFFF) as i16 as i32;
            let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            let nh = hit_pill(c, mx, my).map(|(k, _)| k);
            if nh != c.hover_pill { c.hover_pill = nh; render_bar(); }
            0
        }
        WM_MOUSELEAVE => { c.tracking_bar = false; if c.hover_pill.is_some() { c.hover_pill = None; render_bar(); } 0 }
        WM_LBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32;
            let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.suppressed_hide || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.bar_rect.right - c.bar_rect.left, c.bar_rect.bottom - c.bar_rect.top) {
                return 0;
            }
            if let Some((kind, g_r)) = hit_pill(c, mx, my) {
                match kind {
                    PillKind::Home => open_popup(PopupKind::Home, Some(g_r)),
                    PillKind::Ws(wi) => dispatch_wm_action(ACT_FOCUS_WS_BASE + wi),
                    PillKind::Search => open_popup(PopupKind::Search, Some(g_r)),
                    PillKind::Walls => open_popup(PopupKind::Wallpapers, Some(g_r)),
                    PillKind::Active => dispatch_wm_action(ACT_TOGGLE_MONOCLE),
                    PillKind::Clock => open_popup(PopupKind::Calendar, Some(g_r)),
                    PillKind::MediaOpen => open_popup(PopupKind::Media, Some(g_r)),
                    PillKind::MediaPrev => enqueue_media_cmd(3),
                    PillKind::MediaPlay => enqueue_media_cmd(1),
                    PillKind::MediaNext => enqueue_media_cmd(2),
                    PillKind::Tray => open_popup(PopupKind::Tray, Some(g_r)),
                    PillKind::Cpu => {}
                    PillKind::Ram => { c.ram_alt = !c.ram_alt; render_bar(); }
                    PillKind::Volume => open_popup(PopupKind::Volume, Some(g_r)),
                    PillKind::Wifi => open_popup(PopupKind::Wifi, Some(g_r)),
                    PillKind::Bt => open_popup(PopupKind::Bluetooth, Some(g_r)),
                    PillKind::Batt => { c.batt_alt = !c.batt_alt; render_bar(); }
                    PillKind::Ctrl => open_popup(PopupKind::ControlCenter, Some(g_r)),
                    PillKind::Power => open_popup(PopupKind::Power, Some(g_r)),
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32;
            let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.suppressed_hide || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.bar_rect.right - c.bar_rect.left, c.bar_rect.bottom - c.bar_rect.top) {
                return 0;
            }
            if let Some((kind, g_r)) = hit_pill(c, mx, my) {
                match kind {
                    PillKind::Walls => {
                        if c.wallpapers.is_empty() { c.wallpapers = scan_wallpapers(); }
                        if !c.wallpapers.is_empty() {
                            let idx = (GetTickCount64() as usize) % c.wallpapers.len();
                            start_wallpaper_transition(c.wallpapers[idx].clone(), (c.bar_rect.left + mx) as f32, (c.bar_rect.top + my) as f32);
                        }
                    }
                    PillKind::Active => { c.active_alt = !c.active_alt; render_bar(); }
                    PillKind::Clock => { c.clock_alt = !c.clock_alt; render_bar(); }
                    PillKind::MediaOpen | PillKind::MediaPrev | PillKind::MediaPlay | PillKind::MediaNext => open_popup(PopupKind::Media, Some(g_r)),
                    PillKind::Volume => { let (pct, muted) = audio_backend().set_mute_verified(!c.vol_muted); c.vol_pct = pct; c.vol_muted = muted; render_bar(); }
                    PillKind::Wifi => { c.wifi_alt = !c.wifi_alt; render_bar(); }
                    PillKind::Bt => { let nxt = !c.bt_radio_on; if bt_toggle(nxt) { c.bt_radio_on = nxt; } render_bar(); }
                    PillKind::Ctrl => { let next = match c.cfg.position { BarPos::Top => BarPos::Bottom, BarPos::Bottom => BarPos::Left, BarPos::Left => BarPos::Right, BarPos::Right => BarPos::Top }; set_bar_pos(next); }
                    _ => {}
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((w_param >> 16) & 0xFFFF) as i16;
            if matches!(c.hover_pill, Some(PillKind::Ws(_))) {
                let d = if delta > 0 { -1 } else { 1 };
                let cfg = c.cfg.clone(); let dl = dock_reserve_left(c);
                let old = c.wm.active_ws;
                c.wm.execute_action(WmAction::CycleWs(d), &cfg, dl);
                if c.wm.active_ws != old {
                    sync_ws_pill_anim(c, old);
                    refresh_hires_timer(c);
                    c.dock_apps = c.wm.collect_dock_apps(false);
                    render_bar(); render_dock();
                }
            } else if matches!(c.hover_pill, Some(PillKind::Volume)) {
                let nxt = if delta > 0 { (c.vol_pct + 2).min(100) } else { c.vol_pct.saturating_sub(2) };
                let (pct, muted) = audio_backend().set_pct_verified(nxt);
                c.vol_pct = pct;
                c.vol_muted = muted;
                render_bar();
                show_osd(true, c.vol_pct, c.vol_muted);
            }
            0
        }
        WM_APP_APPBAR => { if w_param == 2 { apply_work_area(&c.cfg); } 0 }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

fn compute_popup_hover(c: &AppCtx, mx: i32, my: i32) -> i32 {
    let fx = mx as f32; let fy = my as f32;
    let (pw, ph) = if c.popup == PopupKind::ControlCenter && c.cc_tab == 1 {
        (390, popups::output_picker_height(c.output_devices.len(), c.bt_mismatch))
    } else if c.popup == PopupKind::ControlCenter && c.cc_tab == 2 {
        (390, popups::health_panel_height(c.health.active_fault_count()))
    } else {
        popup_dimensions_ext(
            c.popup,
            c.wifi_nets.len(),
            c.wifi_auth_ssid.is_some(),
            c.bt_devs.len(),
            c.bt_nearby.len(),
            c.tray_items.iter().filter(|it| !it.hidden).count(),
        )
    };
    match c.popup {
        PopupKind::Home => {
            if fy >= 12.0 && fy <= 34.0 {
                for ei in 0..4 { let ex = 244.0 + (ei as f32) * 26.0; if fx >= ex && fx <= ex + 24.0 { return 100 + ei; } }
            }
            for i in 0..HOME_ITEMS.len() { let ry = 48.0 + (i as f32) * 34.0; if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= ry && fy <= ry + 30.0 { return i as i32; } }
            let ftop = (ph - 84) as f32; let bw2 = ((pw - 34) as f32) * 0.5;
            for fi in 0..4 {
                let fx0 = 14.0 + ((fi % 2) as f32) * (bw2 + 6.0); let fy0 = ftop + ((fi / 2) as f32) * 34.0;
                if fx >= fx0 && fx <= fx0 + bw2 && fy >= fy0 && fy <= fy0 + 28.0 { return 10 + fi; }
            }
            -1
        }
        PopupKind::Search => {
            // Category pills (hover ids 500..504) & Sort toggle (510) at y = 56..80
            if fy >= 56.0 && fy <= 80.0 {
                let mut cx_p = 14.0f32;
                for (ci, cat) in AppCategory::ALL.iter().enumerate() {
                    let cw_p = match cat {
                        AppCategory::All => 42.0,
                        AppCategory::Pinned => 60.0,
                        AppCategory::Apps => 52.0,
                        AppCategory::System => 62.0,
                        AppCategory::Tools => 54.0,
                    };
                    if fx >= cx_p && fx <= cx_p + cw_p { return 500 + ci as i32; }
                    cx_p += cw_p + 5.0;
                }
                let sort_x = (pw - 98) as f32;
                if fx >= sort_x && fx <= sort_x + 74.0 { return 510; }
                return -1;
            }
            // A-Z jump rail on right edge (hover ids 600+)
            if fx >= (pw - 24) as f32 && fy >= 88.0 && fy <= 421.0 {
                let cat_pool = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, true, None);
                let letters = available_letters(&cat_pool);
                if !letters.is_empty() {
                    let step = (333.0f32 / letters.len() as f32).clamp(11.0, 22.0);
                    let li = ((fy - 88.0) / step).floor() as i32;
                    if li >= 0 && (li as usize) < letters.len() {
                        return 600 + li;
                    }
                }
                return -1;
            }
            let cnt = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, c.search_sort_az, c.search_letter).len();
            let sc = c.search_scroll.min(cnt.saturating_sub(9));
            for ri in 0..cnt.saturating_sub(sc).min(9) {
                let ry = 88.0 + (ri as f32) * 37.0;
                if fx >= 14.0 && fx <= (pw - 28) as f32 && fy >= ry && fy <= ry + 33.0 { return (sc + ri) as i32; }
            }
            -1
        }
        PopupKind::Wallpapers => {
            if fy >= 10.0 && fy <= 150.0 {
                let cx0 = (pw as f32) * 0.5;
                let mut best = (-1i32, 9999.0f32);
                for idx in 0..c.wallpapers.len() {
                    let cx = cx0 + ((idx as f32) - c.wp_scroll_cur) * 204.0;
                    let d = (fx - cx).abs();
                    if d <= 112.0 && d < best.1 { best = (idx as i32, d); }
                }
                return best.0;
            }
            -1
        }
        PopupKind::Calendar => {
            if fy >= 12.0 && fy <= 36.0 {
                if fx >= 212.0 && fx <= 238.0 { return 50; }
                if fx >= 244.0 && fx <= 270.0 { return 51; }
            }
            -1
        }
        PopupKind::Media => {
            let bw3 = ((pw - 44) as f32) / 3.0;
            for i in 0..3 { let bx = 16.0 + (i as f32) * (bw3 + 6.0); if fx >= bx && fx <= bx + bw3 && fy >= 126.0 && fy <= 162.0 { return i; } }
            -1
        }
        PopupKind::Volume => { if fx >= 16.0 && fx <= 46.0 && fy >= 48.0 && fy <= 78.0 { 10 } else { -1 } }
        PopupKind::Wifi => {
            if fx >= (pw - 134) as f32 && fx <= (pw - 86) as f32 && fy >= 11.0 && fy <= 35.0 { return 92; }
            if fx >= (pw - 80) as f32 && fx <= (pw - 16) as f32 && fy >= 11.0 && fy <= 35.0 { return 91; }
            if c.wifi_auth_ssid.is_some() {
                if fx >= (pw - 76) as f32 && fx <= (pw - 24) as f32 && fy >= 97.0 && fy <= 121.0 { return 94; }
                let bw2 = ((pw - 42) as f32) * 0.5;
                if fy >= 142.0 && fy <= 176.0 {
                    if fx >= 16.0 && fx <= 16.0 + bw2 { return 96; }
                    let cx0 = 16.0 + bw2 + 10.0;
                    if fx >= cx0 && fx <= cx0 + bw2 { return 95; }
                }
                return -1;
            }
            let fy_bot = (ph - 40) as f32;
            if fx >= 16.0 && fx <= (pw - 16) as f32 && fy >= fy_bot && fy <= fy_bot + 26.0 { return 91; }
            if c.wifi_radio_on {
                for (ni, net) in c.wifi_nets.iter().take(6).enumerate() {
                    let ry = 66.0 + (ni as f32) * 34.0;
                    let can_forget = net.saved || net.connected;
                    if can_forget && fx >= (pw - 64) as f32 && fx <= (pw - 14) as f32 && fy >= ry + 4.0 && fy <= ry + 26.0 {
                        return 300 + ni as i32;
                    }
                    let row_r = if can_forget { (pw - 68) as f32 } else { (pw - 12) as f32 };
                    if fx >= 12.0 && fx <= row_r && fy >= ry && fy <= ry + 30.0 { return ni as i32; }
                }
            }
            -1
        }
        PopupKind::Bluetooth => {
            if fx >= (pw - 148) as f32 && fx <= (pw - 100) as f32 && fy >= 11.0 && fy <= 35.0 { return 92; }
            if fx >= (pw - 94) as f32 && fx <= (pw - 16) as f32 && fy >= 11.0 && fy <= 35.0 { return 91; }
            let fy_bot = (ph - 36) as f32;
            if fx >= 16.0 && fx <= (pw - 16) as f32 && fy >= fy_bot && fy <= fy_bot + 26.0 { return 91; }
            if c.bt_radio_on {
                let p_cnt = c.bt_devs.len().min(6);
                for bi in 0..p_cnt {
                    let ry = 66.0 + (bi as f32) * 36.0;
                    if fx >= (pw - 64) as f32 && fx <= (pw - 14) as f32 && fy >= ry + 5.0 && fy <= ry + 27.0 {
                        return 400 + bi as i32;
                    }
                    if fx >= 12.0 && fx <= (pw - 68) as f32 && fy >= ry && fy <= ry + 32.0 { return bi as i32; }
                }
                if !c.bt_nearby.is_empty() {
                    let nb_hdr_y = 66.0 + (p_cnt.max(1) as f32) * 36.0 + 4.0;
                    for ni in 0..c.bt_nearby.len().min(4) {
                        let ry = nb_hdr_y + 22.0 + (ni as f32) * 34.0;
                        if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= ry && fy <= ry + 30.0 { return 200 + ni as i32; }
                    }
                }
            }
            -1
        }
        PopupKind::Tray => {
            if fx >= (pw - 76) as f32 && fx <= (pw - 16) as f32 && fy >= 11.0 && fy <= 35.0 { return 90; }
            let cnt = c.tray_items.iter().filter(|it| !it.hidden).count().min(10);
            for ti in 0..cnt { let ry = 46.0 + (ti as f32) * 38.0; if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= ry && fy <= ry + 34.0 { return ti as i32; } }
            -1
        }
        PopupKind::ControlCenter => {
            let epw = ((pw - 48) as f32) / 4.0;
            let qtw = ((pw - 44) as f32) / 4.0;
            if c.cc_tab == 2 {
                let (back_r, _title_r, ref_r) = popups::output_picker_header_rects(pw);
                if fy >= back_r.1 && fy <= back_r.1 + back_r.3 && fx >= back_r.0 && fx <= back_r.0 + back_r.2 { return 149; }
                if fy >= ref_r.1 && fy <= ref_r.1 + ref_r.3 && fx >= ref_r.0 - 8.0 && fx <= ref_r.0 + ref_r.2 { return 160; }
                let vis_cnt = c.health.active_fault_count().min(3);
                for vis_i in 0..vis_cnt {
                    let ry = 304.0 + (vis_i as f32) * 30.0;
                    if fy >= ry + 3.0 && fy <= ry + 23.0 {
                        if fx >= (pw - 170) as f32 && fx <= (pw - 78) as f32 { return 170 + vis_i as i32; }
                        if fx >= (pw - 72) as f32 && fx <= (pw - 20) as f32 { return 180 + vis_i as i32; }
                    }
                }
                let by = (ph - 36) as f32;
                if fy >= by && fy <= by + 26.0 && fx >= 16.0 && fx <= 146.0 { return 161; }
            } else if c.cc_tab == 1 {
                // Output Device Picker: <- Back (149), Refresh (148), device rows (150+).
                let (back_r, _title_r, ref_r) = popups::output_picker_header_rects(pw);
                if fy >= back_r.1 && fy <= back_r.1 + back_r.3 && fx >= back_r.0 && fx <= back_r.0 + back_r.2 { return 149; }
                if fy >= ref_r.1 && fy <= ref_r.1 + ref_r.3 && fx >= ref_r.0 && fx <= ref_r.0 + ref_r.2 { return 148; }
                let list_top = if c.bt_mismatch { 80.0 } else { 52.0 };
                for di in 0..c.output_devices.len() {
                    let ry = list_top + (di as f32) * 42.0;
                    if fx >= 16.0 && fx <= (pw - 16) as f32 && fy >= ry && fy <= ry + 34.0 { return 150 + di as i32; }
                }
            } else {
                // System Health header button (hover id 130).
                if fx >= (pw - 110) as f32 && fx <= (pw - 16) as f32 && fy >= 11.0 && fy <= 33.0 { return 130; }
                // Bar position pills (top row; hover ids 110-113).
                if fy >= 58.0 && fy <= 86.0 {
                    for ei in 0..4 { let ex = 16.0 + (ei as f32) * (epw + 4.0); if fx >= ex && fx <= ex + epw { return 110 + ei; } }
                }
                // Quick-toggle grid (hover ids 101-108).
                for ti in 0..8 {
                    let tx = 16.0 + ((ti % 4) as f32) * (qtw + 4.0);
                    let ty = 96.0 + ((ti / 4) as f32) * 44.0;
                    if fx >= tx && fx <= tx + qtw && fy >= ty && fy <= ty + 36.0 { return 101 + ti; }
                }
                // Volume mute icon (hover id 109) & Output picker chevron (100).
                let lay = popups::cc_tab0_layout();
                if fx >= 16.0 && fx <= 38.0 && fy >= lay.vol_ctrl_y - 2.0 && fy <= lay.vol_ctrl_y + 22.0 { return 109; }
                if fx >= (pw - 40) as f32 && fx <= (pw - 12) as f32 && fy >= lay.vol_ctrl_y - 2.0 && fy <= lay.vol_ctrl_y + 22.0 { return 100; }
                // Clickable Airplane / radio warning status banner (hover id 125).
                if !c.statuses.airplane_text(qpc_now_ms()).is_empty()
                    && fx >= 16.0 && fx <= (pw - 16) as f32
                    && fy >= lay.status_y && fy <= lay.status_y + lay.status_h
                { return 125; }
                // QoL chips row (1x4, no duplicates): 201=Mic Mute, 203=Display, 204=Screenshot, 205=Run
                let qol_w = ((pw - 44) as f32) / 4.0;
                let qol_y = lay.qol_y;
                let qol_ids = [201, 203, 204, 205];
                if fy >= qol_y && fy <= qol_y + 30.0 {
                    for (qi, &id) in qol_ids.iter().enumerate() {
                        let tx = 16.0 + (qi as f32) * (qol_w + 4.0);
                        if fx >= tx && fx <= tx + qol_w { return id; }
                    }
                }
                // SMTC Media card buttons (220=Prev, 221=Play/Pause, 222=Next).
                let smtc_btn_y = lay.smtc_btn_y;
                if fy >= smtc_btn_y && fy <= smtc_btn_y + 28.0 {
                    for mi in 0..3 {
                        let bx = 90.0 + (mi as f32) * 38.0;
                        if fx >= bx && fx <= bx + 28.0 { return 220 + mi; }
                    }
                }
                // Bottom quick-action row (310=Files, 311=Wallpaper, 312=Theme).
                let bottom_y = lay.bottom_y;
                let qb_w = ((pw - 48) as f32) / 3.0;
                if fy >= bottom_y && fy <= bottom_y + 28.0 {
                    for qi in 0..3 {
                        let qx = 16.0 + (qi as f32) * (qb_w + 4.0);
                        if fx >= qx && fx <= qx + qb_w { return 310 + qi; }
                    }
                }
            }
            -1
        }
        PopupKind::Power => {
            for pi in 0..5 { let ry = 46.0 + (pi as f32) * 34.0; if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= ry && fy <= ry + 30.0 { return pi; } }
            -1
        }
        PopupKind::TrayContextMenu => {
            // Shell actions at top: y=12..~100, then mirrored items below
            let shell_actions = ["Show Window", "Restore/Minimize", "", "Pin to Bar", "Pin to Overflow", "Open File Location", "End Task"];
            let mut yy = 14.0;
            for (si, lbl) in shell_actions.iter().enumerate() {
                if lbl.is_empty() { yy += 8.0; continue; }
                if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= yy && fy <= yy + 30.0 {
                    return 1000 + si as i32;
                }
                yy += 34.0;
            }
            // Mirrored items start after shell actions
            let mut yy = yy + 8.0;
            for (mi, item) in c.tray_menu_items.iter().enumerate() {
                if item.item_type == MenuItemType::Separator {
                    yy += 8.0;
                    continue;
                }
                if fx >= 12.0 && fx <= (pw - 12) as f32 && fy >= yy && fy <= yy + 30.0 {
                    return 2000 + mi as i32;
                }
                yy += 34.0;
            }
            -1
        }
        PopupKind::Run => {
            // MRU items at y=106 + i*26, starting at x=14
            for i in 0..c.run_mru.len().min(5) {
                let ry = 106.0 + (i as f32) * 26.0;
                if fx >= 14.0 && fx <= (pw - 14) as f32 && fy >= ry && fy <= ry + 22.0 {
                    return 200 + i as i32;
                }
            }
            -1
        }
        PopupKind::None => -1,
    }
}

fn update_slider_from_mouse(c: &mut AppCtx, mx: i32, kind: u8) {
    let (pw, _) = popup_dimensions(c.popup, c.wifi_nets.len(), c.bt_devs.len(), 1);
    let (sx, sw) = if c.popup == PopupKind::Volume {
        (54.0, (pw - 70) as f32)
    } else if c.popup == PopupKind::ControlCenter && kind == 1 {
        (44.0, (pw - 88) as f32)
    } else {
        (16.0, (pw - 32) as f32)
    };
    let pct = (((mx as f32 - sx) / sw).clamp(0.0, 1.0) * 100.0).round() as u32;
    if kind == 1 {
        if pct != c.vol_pct {
            let (vol_pct, muted) = audio_backend().set_pct_verified(pct);
            c.vol_pct = vol_pct;
            c.vol_muted = muted;
            render_bar(); render_popup(); show_osd(true, c.vol_pct, c.vol_muted);
        }
    } else if kind == 2 && c.bright_pct != Some(pct) {
        if set_brightness(pct) {
            mark_self_brightness_set(qpc_now_ms());
            c.bright_pct = Some(pct);
            render_popup();
            suppress_native_osd_windows();
            show_osd(false, pct, false);
        }
    }
}

unsafe extern "system" fn popup_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    let c = ctx_mut();
    match msg {
        WM_MOUSEMOVE => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.slider_drag != 0 { update_slider_from_mouse(c, mx, c.slider_drag); return 0; }
            let h = compute_popup_hover(c, mx, my);
            if c.popup == PopupKind::Search {
                if h >= 0 && c.search_sel != h as usize { c.search_sel = h as usize; render_popup(); }
                return 0;
            }
            if h != c.popup_hover { c.popup_hover = h; render_popup(); }
            0
        }
        WM_LBUTTONDOWN => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.popup == PopupKind::None || matches!(c.popup_state, PopupState::Hidden | PopupState::Closing(_)) || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.popup_w, c.popup_h) {
                return 0;
            }
            let (pw, _) = popup_dimensions(c.popup, c.wifi_nets.len(), c.bt_devs.len(), 1);
            if c.popup == PopupKind::Volume && mx >= 50 && mx <= pw - 12 && my >= 48 && my <= 78 {
                c.slider_drag = 1; update_slider_from_mouse(c, mx, 1);
            } else if c.popup == PopupKind::ControlCenter && c.cc_tab == 0 && mx >= 14 && mx <= pw - 14 {
                let lay = popups::cc_tab0_layout();
                if my >= (lay.vol_ctrl_y - 2.0) as i32 && my <= (lay.vol_ctrl_y + 22.0) as i32 && mx >= 42 && mx <= pw - 40 {
                    c.slider_drag = 1; update_slider_from_mouse(c, mx, 1);
                } else if my >= (lay.bright_slider_y - 6.0) as i32 && my <= (lay.bright_slider_y + 16.0) as i32 {
                    c.slider_drag = 2; update_slider_from_mouse(c, mx, 2);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if c.slider_drag != 0 { c.slider_drag = 0; return 0; }
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.popup == PopupKind::None || matches!(c.popup_state, PopupState::Hidden | PopupState::Closing(_)) || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.popup_w, c.popup_h) {
                return 0;
            }
            let h = compute_popup_hover(c, mx, my);
            match c.popup {
                PopupKind::Home => {
                    if h >= 100 && h <= 103 { execute_home_action(h); }
                    else if h >= 0 && (h as usize) < HOME_ITEMS.len() { close_popup(); execute_home_action(HOME_ITEMS[h as usize].action); }
                    else if h >= 10 && h <= 13 { close_popup(); execute_home_action(h); }
                }
                PopupKind::Search => {
                    if (500..505).contains(&h) {
                        c.search_cat = AppCategory::ALL[(h - 500) as usize];
                        c.search_letter = None;
                        c.search_sel = 0;
                        c.search_scroll = 0;
                        render_popup();
                    } else if h == 510 {
                        c.search_sort_az = !c.search_sort_az;
                        c.search_sel = 0;
                        c.search_scroll = 0;
                        render_popup();
                    } else if h >= 600 {
                        let cat_pool = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, true, None);
                        let letters = available_letters(&cat_pool);
                        if let Some(&ch) = letters.get((h - 600) as usize) {
                            c.search_letter = if c.search_letter == Some(ch) { None } else { Some(ch) };
                            c.search_sel = 0;
                            c.search_scroll = 0;
                            render_popup();
                        }
                    } else {
                        let res = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, c.search_sort_az, c.search_letter);
                        if h >= 0 && (h as usize) < res.len() {
                            let s = res[h as usize].clone();
                            close_popup();
                            if s.target == "RUN_DIALOG" { open_run_dialog(); } else { execute_search_item(&s); }
                        }
                    }
                }
                PopupKind::Wallpapers => {
                    if h >= 0 && (h as usize) < c.wallpapers.len() {
                        c.wp_sel = h as usize;
                        let p = c.wallpapers[h as usize].clone();
                        let ox = (c.popup_rect.left + mx) as f32;
                        let oy = (c.popup_rect.top + my) as f32;
                        close_popup(); start_wallpaper_transition(p, ox, oy);
                    } else { close_popup(); }
                }
                PopupKind::Calendar => {
                    if h == 50 { c.view_month -= 1; if c.view_month < 1 { c.view_month = 12; c.view_year -= 1; } render_popup(); }
                    else if h == 51 { c.view_month += 1; if c.view_month > 12 { c.view_month = 1; c.view_year += 1; } render_popup(); }
                }
                PopupKind::Media => match h { 0 => enqueue_media_cmd(3), 1 => enqueue_media_cmd(1), 2 => enqueue_media_cmd(2), _ => {} },
                PopupKind::Volume => { if h == 10 { let (pct, muted) = audio_backend().set_mute_verified(!c.vol_muted); c.vol_pct = pct; c.vol_muted = muted; render_bar(); render_popup(); } }
                PopupKind::Wifi => {
                    let now_u = qpc_now_ms();
                    if !(300..306).contains(&h) && c.forget_pending.is_some() {
                        forget_cancel();
                        c.forget_pending = None;
                        c.forget_armed_ms = 0.0;
                    }
                    if h == 92 {
                        let next_on = !c.wifi_radio_on;
                        c.wifi_auth_ssid = None;
                        c.wifi_auth_pass.clear();
                        c.statuses.set_wifi(if next_on { "Turning Wi-Fi on..." } else { "Turning Wi-Fi off..." }, now_u, STATUS_TTL_MS);
                        render_popup();
                        if wifi_toggle(next_on) { c.wifi_radio_on = next_on; }
                    } else if h == 91 {
                        c.wifi_auth_ssid = None;
                        c.wifi_auth_pass.clear();
                        if !c.wifi_scanning {
                            c.wifi_scanning = true;
                            c.statuses.set_wifi("Scanning networks...", now_u, 15000.0);
                            render_popup();
                            thread::spawn(|| {
                                wifi_scan();
                                let (_, _, _, nets) = radios::wifi_refresh();
                                let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                                if !mh.is_null() {
                                    let bx = Box::into_raw(Box::new(ScanDoneMsg { is_wifi: true, bts: Vec::new(), nearby: Vec::new(), wifi_nets: nets }));
                                    unsafe {
                                        if PostMessageW(mh, WM_APP_SCAN_DONE, 0, bx as isize) == 0 {
                                            drop(Box::from_raw(bx));
                                        }
                                    }
                                }
                            });
                        }
                    } else if c.wifi_auth_ssid.is_some() {
                        match h {
                            94 => { c.wifi_auth_reveal = !c.wifi_auth_reveal; render_popup(); }
                            96 => { c.wifi_auth_ssid = None; c.wifi_auth_pass.clear(); render_popup(); }
                            95 => {
                                if let Some(ssid) = c.wifi_auth_ssid.take() {
                                    let pass = std::mem::take(&mut c.wifi_auth_pass);
                                    c.wifi_auth_reveal = false;
                                    c.statuses.set_wifi(format!("Joining {}...", ssid), now_u, STATUS_TTL_MS);
                                    render_popup();
                                    if let Some(net) = c.wifi_nets.iter().find(|n| n.ssid == ssid).cloned() {
                                        if wifi_connect_new(&ssid, &pass, net.auth_alg, net.cipher_alg) {
                                            c.statuses.set_wifi(format!("Associating {}...", ssid), now_u, STATUS_TTL_MS);
                                        } else {
                                            c.statuses.set_wifi(format!("Could not connect to {}", ssid), now_u, STATUS_TTL_MS);
                                        }
                                    }
                                    render_popup();
                                }
                            }
                            _ => {}
                        }
                    } else if (300..306).contains(&h) && c.wifi_radio_on {
                        let idx = (h - 300) as usize;
                        if let Some(net) = c.wifi_nets.get(idx).cloned() {
                            let target_key = format!("wifi:{}", net.ssid);
                            let cur_key = c.forget_pending.as_ref().map(|fk| match fk {
                                ForgetKind::Wifi { ssid, .. } => format!("wifi:{}", ssid),
                                ForgetKind::Bt { addr, .. } => format!("bt:{}", addr),
                            });
                            let now = qpc_now_ms();
                            match forget_step(cur_key.as_deref(), &target_key, c.forget_armed_ms, now) {
                                ForgetStep::Armed => {
                                    c.forget_pending = Some(ForgetKind::Wifi { ssid: net.ssid.clone(), profile: net.profile.clone() });
                                    c.forget_armed_ms = now;
                                    c.statuses.set_wifi(format!("Click Sure? to forget {}", net.ssid), now, STATUS_TTL_MS);
                                    render_popup();
                                }
                                ForgetStep::Confirmed => {
                                    c.forget_pending = None;
                                    c.forget_armed_ms = 0.0;
                                    c.statuses.set_wifi(format!("Forgetting {}...", net.ssid), now, 10000.0);
                                    render_popup();
                                    let ssid = net.ssid.clone();
                                    let prof = net.profile.clone();
                                    thread::spawn(move || {
                                        let Some(_g) = ForgetPendingGuard::acquire() else { return; };
                                        let ok = wifi_forget(&ssid, &prof);
                                        let st = if ok { format!("Forgot {}", ssid) } else { format!("Could not forget {}", ssid) };
                                        radios::post_radio_status_snapshot(sys::StatusScope::Wifi, st, false);
                                        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                                        if !mh.is_null() {
                                            let bx = Box::into_raw(Box::new(ForgetDoneMsg { is_wifi: true, ok, needs_settings: false, label: ssid }));
                                            unsafe {
                                                if PostMessageW(mh, WM_APP_FORGET_DONE, 0, bx as isize) == 0 {
                                                    drop(Box::from_raw(bx));
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    } else if h >= 0 && c.wifi_radio_on {
                        if let Some(net) = c.wifi_nets.get(h as usize).cloned() {
                            if net.connected {
                                c.statuses.set_wifi(format!("Disconnecting {}...", net.ssid), now_u, STATUS_TTL_MS);
                                render_popup();
                                let ssid_d = net.ssid.clone();
                                thread::spawn(move || {
                                    let ok = wifi_disconnect();
                                    let st = if ok { format!("Disconnected {}", ssid_d) } else { format!("Could not disconnect {}", ssid_d) };
                                    radios::post_radio_status_snapshot(sys::StatusScope::Wifi, st, false);
                                    thread::sleep(Duration::from_millis(800));
                                    spawn_snapshot_refresh(false);
                                });
                            } else if !net.saved && net.secured {
                                c.wifi_auth_ssid = Some(net.ssid);
                                c.wifi_auth_auth = net.auth_alg;
                                c.wifi_auth_cipher = net.cipher_alg;
                                c.wifi_auth_pass.clear();
                                c.wifi_auth_reveal = false;
                                c.popup_focus_open_ms = qpc_now_ms();
                                let pop = POPUP_HWND.load(Ordering::Relaxed) as Hwnd;
                                if !pop.is_null() {
                                    let ex = GetWindowLongW(pop, GWL_EXSTYLE) as u32;
                                    let _ = SetWindowLongW(pop, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE) as i32);
                                    let _ = SetWindowPos(pop, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
                                    let _ = SetForegroundWindow(pop);
                                    let _ = SetFocus(pop);
                                }
                                render_popup();
                            } else {
                                c.statuses.set_wifi(format!("Connecting to {}...", net.ssid), now_u, 10000.0);
                                render_popup();
                                let prof = net.profile.clone();
                                let ssid = net.ssid.clone();
                                thread::spawn(move || {
                                    let ok = wifi_connect_saved(&prof);
                                    let st = if ok { format!("Associating {}...", ssid) } else { format!("Could not connect to {}", ssid) };
                                    radios::post_radio_status_snapshot(sys::StatusScope::Wifi, st, false);
                                    if ok {
                                        thread::sleep(Duration::from_millis(1400));
                                        spawn_snapshot_refresh(false);
                                        thread::sleep(Duration::from_millis(1800));
                                        spawn_snapshot_refresh(false);
                                    }
                                });
                            }
                        }
                    } else {
                        render_popup();
                    }
                }
                PopupKind::Bluetooth => {
                    let now_u = qpc_now_ms();
                    if !(400..406).contains(&h) && c.forget_pending.is_some() {
                        forget_cancel();
                        c.forget_pending = None;
                        c.forget_armed_ms = 0.0;
                    }
                    if h == 92 {
                        let next_on = !c.bt_radio_on;
                        c.statuses.set_bt(if next_on { "Turning Bluetooth on..." } else { "Turning Bluetooth off..." }, now_u, STATUS_TTL_MS);
                        render_popup();
                        if bt_toggle(next_on) { c.bt_radio_on = next_on; }
                    } else if h == 91 {
                        if !c.bt_scanning {
                            c.bt_scanning = true;
                            c.bt_scan_started_ms = now_u;
                            c.statuses.set_bt("Discovering nearby devices...", now_u, 15000.0);
                            render_popup();
                            thread::spawn(|| {
                                let (bts, nearby) = bt_query_devices(true);
                                let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                                if !mh.is_null() {
                                    let bx = Box::into_raw(Box::new(ScanDoneMsg { is_wifi: false, bts, nearby, wifi_nets: Vec::new() }));
                                    unsafe {
                                        if PostMessageW(mh, WM_APP_SCAN_DONE, 0, bx as isize) == 0 {
                                            drop(Box::from_raw(bx));
                                        }
                                    }
                                }
                            });
                        }
                    } else if h >= 200 && c.bt_radio_on {
                        if let Some(nd) = c.bt_nearby.get((h - 200) as usize).cloned() {
                            c.statuses.set_bt(format!("Pairing {}...", nd.name), now_u, STATUS_TTL_MS);
                            render_popup();
                            if bt_pair(&nd.id) {
                                c.statuses.set_bt(format!("Paired with {}", nd.name), now_u, STATUS_TTL_MS);
                            } else {
                                c.statuses.set_bt(format!("Pairing failed for {}", nd.name), now_u, STATUS_TTL_MS);
                            }
                            let (bts, nearby) = bt_query_devices(true);
                            c.bt_devs = bts;
                            c.bt_nearby = nearby;
                            render_popup();
                        }
                    } else if (400..406).contains(&h) && c.bt_radio_on {
                        let idx = (h - 400) as usize;
                        if let Some(dev) = c.bt_devs.get(idx).cloned() {
                            let target_key = format!("bt:{}", dev.addr);
                            let cur_key = c.forget_pending.as_ref().map(|fk| match fk {
                                ForgetKind::Wifi { ssid, .. } => format!("wifi:{}", ssid),
                                ForgetKind::Bt { addr, .. } => format!("bt:{}", addr),
                            });
                            let now = qpc_now_ms();
                            match forget_step(cur_key.as_deref(), &target_key, c.forget_armed_ms, now) {
                                ForgetStep::Armed => {
                                    c.forget_pending = Some(ForgetKind::Bt { addr: dev.addr, name: dev.name.clone() });
                                    c.forget_armed_ms = now;
                                    c.statuses.set_bt(format!("Click Sure? to unpair {}", dev.name), now, STATUS_TTL_MS);
                                    render_popup();
                                }
                                ForgetStep::Confirmed => {
                                    c.forget_pending = None;
                                    c.forget_armed_ms = 0.0;
                                    c.statuses.set_bt(format!("Removing {}...", dev.name), now, 10000.0);
                                    render_popup();
                                    let addr = dev.addr;
                                    let dev_id = dev.id.clone();
                                    let dname = dev.name.clone();
                                    thread::spawn(move || {
                                        let Some(_g) = ForgetPendingGuard::acquire() else {
                                            radios::post_radio_status_snapshot(
                                                sys::StatusScope::Bt,
                                                "Removal already in progress...".to_string(),
                                                false,
                                            );
                                            return;
                                        };
                                        let res = bt_forget_ex(addr, &dev_id);
                                        let st = match res {
                                            BtForgetResult::Removed => format!("Removed {}", dname),
                                            BtForgetResult::NeedsSettings => format!("Could not remove {} — use Remove in Settings", dname),
                                            BtForgetResult::Failed => format!("Could not remove {}", dname),
                                        };
                                        radios::post_radio_status_snapshot(sys::StatusScope::Bt, st, false);
                                        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                                        if !mh.is_null() {
                                            let bx = Box::into_raw(Box::new(ForgetDoneMsg {
                                                is_wifi: false,
                                                ok: res == BtForgetResult::Removed,
                                                needs_settings: res == BtForgetResult::NeedsSettings,
                                                label: dname,
                                            }));
                                            unsafe {
                                                if PostMessageW(mh, WM_APP_FORGET_DONE, 0, bx as isize) == 0 {
                                                    drop(Box::from_raw(bx));
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    } else if h >= 0 && c.bt_radio_on {
                        if let Some(dev) = c.bt_devs.get(h as usize).cloned() {
                            let nxt_conn = !dev.connected;
                            c.statuses.set_bt(format!("{} {}...", if nxt_conn { "Connecting" } else { "Disconnecting" }, dev.name), now_u, 10000.0);
                            render_popup();
                            let d_name = dev.name.clone();
                            let d_addr = dev.addr;
                            let d_ble = dev.is_ble;
                            thread::spawn(move || {
                                // Multi-tier Bluetooth fallback backend:
                                //   1) Direct enable-only service connect (or IOCTL disconnect)
                                //   2) Classic audio: enable-only A2DP + native SCM service restart + retry
                                //   3) Read-only BTHUSB event diagnosis: auto-cycle radio ONCE on Id=3 timeout,
                                //      or surface honest auth-mismatch (Id=16) guidance.
                                let mut ok = bt_toggle_device(d_addr, nxt_conn);
                                let mut status_override: Option<String> = None;
                                if !ok && nxt_conn && !d_ble {
                                    unsafe { let _ = crate::gpu::gpu_bt_reactivate_a2dp(d_addr); }
                                    let _ = restart_windows_service("BTAGService");
                                    let _ = restart_windows_service("bthavctpsvc");
                                    let _ = restart_windows_service("Audiosrv");
                                    thread::sleep(Duration::from_millis(500));
                                    ok = bt_toggle_device(d_addr, true);
                                    if !ok {
                                        let hint = radios::probe_recent_bthusb_hint(d_addr);
                                        if hint == radios::BtEventHint::AdapterTimeout {
                                            let _ = bt_toggle(false);
                                            thread::sleep(Duration::from_millis(1400));
                                            let _ = bt_toggle(true);
                                            thread::sleep(Duration::from_millis(1800));
                                            ok = bt_toggle_device(d_addr, true);
                                            if !ok {
                                                status_override = Some(radios::bt_fallback_status_message(&d_name, hint));
                                            }
                                        } else {
                                            status_override = Some(radios::bt_fallback_status_message(&d_name, hint));
                                        }
                                    }
                                }
                                let st = status_override
                                    .unwrap_or_else(|| format_bt_toggle_status(&d_name, nxt_conn, ok, d_ble));
                                radios::post_radio_status_snapshot(sys::StatusScope::Bt, st, false);
                                if ok {
                                    thread::sleep(Duration::from_millis(700));
                                    spawn_snapshot_refresh(false);
                                    thread::sleep(Duration::from_millis(1400));
                                    spawn_snapshot_refresh(false);
                                }
                            });
                        }
                    } else {
                        render_popup();
                    }
                }
                PopupKind::Tray => {
                    if h == 90 { refresh_tray_items(&mut c.tray_items); render_popup(); }
                    else if h >= 0 {
                        if let Some(it) = c.tray_items.iter().filter(|i| !i.hidden).nth(h as usize).cloned() {
                            close_popup();
                            activate_tray_item(&it, false);
                            let cfg = c.cfg.clone();
                            let dl = dock_reserve_left(c);
                            c.wm.pull_tray_pid_to_active(it.hwnd as isize, &cfg, dl);
                        }
                    }
                }
                PopupKind::ControlCenter => {
                    match h {
                        // Bar position pills (top row; hover ids 110-113).
                        110 => { set_bar_pos(BarPos::Top); render_popup(); }
                        111 => { set_bar_pos(BarPos::Bottom); render_popup(); }
                        112 => { set_bar_pos(BarPos::Left); render_popup(); }
                        113 => { set_bar_pos(BarPos::Right); render_popup(); }
                        // Quick-toggle grid (hover ids 101-108).
                        101 => { let nxt = !c.wifi_radio_on; if wifi_toggle(nxt) { c.wifi_radio_on = nxt; } render_popup(); }
                        102 => { let nxt = !c.bt_radio_on; if bt_toggle(nxt) { c.bt_radio_on = nxt; } render_popup(); }
                        103 => {
                            if !c.airplane_pending {
                                let next = !c.airplane_mode;
                                c.airplane_pending = true;
                                c.statuses.set_airplane(if next { "Turning Airplane Mode on..." } else { "Turning Airplane Mode off..." }, "", qpc_now_ms(), 20000.0);
                                render_popup();
                                let next_c = next;
                                thread::spawn(move || {
                                    let (rc, wifi_final, bt_final, detail) = radios::airplane_set(next_c);
                                    if let Ok(mut g) = AIRPLANE_LAST_DETAIL.lock() { *g = detail; }
                                    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                                    if !mh.is_null() {
                                        // Pack: bit0 = desired on/off, bit1 = final wifi, bit2 = final bt.
                                        let packed: u32 = (next_c as u32) | ((wifi_final as u32) << 1) | ((bt_final as u32) << 2);
                                        unsafe { let _ = PostMessageW(mh, WM_APP_AIRPLANE_DONE, rc as Wparam, packed as Lparam); }
                                    }
                                });
                            }
                        }
                        104 => {
                            // Cycle Off / 30m / 1h / 2h / ∞; the persistent keep-awake
                            // thread owns SetThreadExecutionState from here on.
                            let nxt = match c.caffeine_state { 0 => 1, 1 => 2, 2 => 3, 3 => 4, _ => 0 };
                            let now = qpc_now_ms();
                            let (mode, deadline): (u8, f64) = match nxt {
                                0 => (0, 0.0),
                                1 => (1, now + 1_800_000.0), // 30m
                                2 => (2, now + 3_600_000.0), // 1h
                                3 => (3, now + 7_200_000.0), // 2h
                                _ => (4, 0.0),             // ∞
                            };
                            c.caffeine_state = nxt;
                            c.caffeine_deadline_ms = deadline;
                            {
                                // Classic condvar protocol: update shared state while
                                // holding the lock so a toggle-ON can never miss a wakeup.
                                let g = caffeine_pair().0.lock().unwrap();
                                CAFFEINE_DEADLINE.store(deadline.to_bits(), Ordering::Release);
                                CAFFEINE_MODE.store(mode, Ordering::Release);
                                drop(g);
                            }
                            caffeine_pair().1.notify_all();
                            render_popup();
                        }
                        105 => { let nv = !c.dnd_enabled; c.dnd_enabled = nv; render_popup(); }
                        106 => {
                            let nv = !c.eye_warm;
                            if set_eye_warm(nv, &mut c.saved_gamma) { c.eye_warm = nv; }
                            // Driver rejected the gamma ramp: degrade to the Windows Night Light settings page.
                            else if nv {
                                c.statuses.set_airplane("Night light rejected — opening Settings", "ms-settings:nightlight", qpc_now_ms(), STATUS_TTL_MS);
                                shell_open("ms-settings:nightlight");
                                close_popup();
                            }
                            panic_sync_eye_warm(c.eye_warm, &c.saved_gamma);
                            render_popup(); render_dock();
                        }
                        107 => { c.high_perf = toggle_power_plan(); render_popup(); render_dock(); }
                        108 => { shell_open("ms-settings:"); close_popup(); }
                        // Volume mute icon -> verified mute across all 3 ERoles.
                        109 => {
                            let (pct, muted) = audio_backend().set_mute_verified(!c.vol_muted);
                            c.vol_pct = pct;
                            c.vol_muted = muted;
                            render_bar();
                            render_popup();
                            show_osd(true, c.vol_pct, c.vol_muted);
                        }
                        // Volume chevron -> open inline output device picker (never toggle BT services on open).
                        100 => {
                            audio_backend().rebind_endpoint();
                            c.cc_tab = 1;
                            sync_output_devices(c, true);
                            let (vp, vm) = audio_backend().read();
                            c.vol_pct = vp;
                            c.vol_muted = vm;
                            render_bar();
                            render_popup();
                        }
                        // Clickable Airplane / radio warning status -> jump straight to Windows Settings and dismiss CC immediately.
                        125 => {
                            let link = c.statuses.airplane_link(qpc_now_ms()).to_string();
                            let uri = if !link.is_empty() {
                                link
                            } else {
                                "ms-settings:network-airplanemode".to_string()
                            };
                            shell_open(&uri);
                            close_popup();
                        }
                        // Picker Refresh button.
                        148 => {
                            audio_backend().rebind_endpoint();
                            sync_output_devices(c, true);
                            trigger_bt_audio_repair_if_stuck(c);
                            let (vp, vm) = audio_backend().read();
                            c.vol_pct = vp;
                            c.vol_muted = vm;
                            render_bar();
                            render_popup();
                        }
                        // Picker <- Back header.
                        149 => { c.cc_tab = 0; render_popup(); }
                        // System Health tab trigger.
                        130 => {
                            c.cc_tab = 2;
                            let hcfg = config::get_config_snapshot().self_heal;
                            health::schedule_health_scan_debounced(hcfg, true, 0);
                            render_popup();
                        }
                        // System Health: Scan Now.
                        160 => {
                            let hcfg = config::get_config_snapshot().self_heal;
                            health::schedule_health_scan_debounced(hcfg, true, 0);
                            render_popup();
                        }
                        // System Health: Reset Hotkeys.
                        161 => {
                            execute_home_action(14);
                            let hcfg = config::get_config_snapshot().self_heal;
                            health::schedule_health_scan_debounced(hcfg, true, 0);
                            render_popup();
                        }
                        // System Health: Repair (Admin) / Fix action button.
                        ri @ 170..=172 => {
                            let vis_i = (ri - 170) as usize;
                            let target = c.health.issues.iter()
                                .filter(|i| !i.dismissed && i.severity.is_active_fault())
                                .nth(vis_i)
                                .map(|i| i.action.clone());
                            if let Some(act) = target {
                                match act {
                                    health::RepairAction::Device { .. } | health::RepairAction::ServiceBundle { .. } => {
                                        let _ = health::launch_elevated_repair(&act);
                                    }
                                    health::RepairAction::ResetHooks => execute_home_action(14),
                                    health::RepairAction::RestartCtfmon | health::RepairAction::BtReconnect { .. } => {
                                        let hcfg = config::get_config_snapshot().self_heal;
                                        health::schedule_health_scan_debounced(hcfg, true, 0);
                                    }
                                    health::RepairAction::None => {}
                                }
                            }
                            render_popup();
                        }
                        // System Health: Dismiss issue.
                        di @ 180..=182 => {
                            let vis_i = (di - 180) as usize;
                            if let Some(key) = c.health.issues.iter()
                                .filter(|i| !i.dismissed && i.severity.is_active_fault())
                                .nth(vis_i)
                                .map(|i| i.key.clone())
                            {
                                health::dismiss_issue(&key);
                                if let Some(it) = c.health.issues.iter_mut().find(|i| i.key == key) {
                                    it.dismissed = true;
                                }
                            }
                            render_popup();
                        }
                        // Picker device rows -> 1-click default-output switch (manual choice respected).
                        d @ 150..=199 => {
                            let idx = (d - 150) as usize;
                            if let Some((dev_id, _, _)) = c.output_devices.get(idx) {
                                if set_default_output(dev_id) {
                                    sync_output_devices(c, false);
                                    let (vp, vm) = audio_backend().read();
                                    c.vol_pct = vp;
                                    c.vol_muted = vm;
                                }
                                render_bar();
                                render_popup();
                            }
                        }
                        // QoL chips (hover ids 201-205), Media card (220-222), Bottom actions (310-312).
                        201 => { let nv = !c.mic_muted; c.mic_muted = nv; render_popup(); }
                        203 => { shell_open("ms-settings:display"); close_popup(); }
                        204 => { shell_open("ms-screenclip:"); close_popup(); }
                        205 => { open_run_dialog(); }
                        220 => { enqueue_media_cmd(3); }
                        221 => {
                            enqueue_media_cmd(1);
                            if !c.media.title.is_empty() {
                                c.media.playing = !c.media.playing;
                                render_bar();
                                render_popup();
                            }
                        }
                        222 => { enqueue_media_cmd(2); }
                        310 => { close_popup(); open_files_app(); }
                        311 => { open_popup(PopupKind::Wallpapers, None); }
                        312 => { close_popup(); trigger_sync_theme(); }
                        _ => {}
                    }
                }
                PopupKind::Power => {
                    close_popup();
                    match h {
                        0 => { let _ = LockWorkStation(); }
                        1 => { let _ = ExitWindowsEx(0, 0); }
                        2 => { let _ = SetSuspendState(0, 0, 0); }
                        3 => spawn_hidden("shutdown.exe", &["/r", "/t", "0"]),
                        4 => spawn_hidden("shutdown.exe", &["/s", "/t", "0"]),
                        _ => {}
                    }
                }
                PopupKind::TrayContextMenu => {
                    close_popup();
                    disarm_menu_popup_hook();
                    set_tray_menu_open(false);
                    if let Some(ref target) = c.tray_menu_target {
                        match h {
                            1000 => { // Show Window
                                let _ = activate_tray_item(target, false);
                            }
                            1001 => { // Restore/Minimize
                                let _ = activate_tray_item(target, false);
                            }
                            1002 => { // Pin to Bar
                                // TODO: implement pin to bar
                            }
                            1003 => { // Pin to Overflow
                                // TODO: implement pin to overflow
                            }
                            1004 => { // Open File Location
                                if !target.exe_path.is_empty() {
                                    shell_open(&format!("/select,\"{}\"", target.exe_path));
                                }
                            }
                            1005 => { // End Task
                                if !target.hwnd.is_null() {
                                    let _ = PostMessageW(target.hwnd, WM_CLOSE, 0, 0);
                                }
                            }
                            _ => {
                                // Mirrored menu item (h >= 2000)
                                let idx = (h as i32) - 2000;
                                if idx >= 0 {
                                    let idx = idx as usize;
                                    if idx < c.tray_menu_items.len() {
                                        let item = &c.tray_menu_items[idx];
                                        if item.enabled && item.item_type == MenuItemType::Regular {
                                            if item.submenu {
                                                // TODO: submenu flyout
                                            } else {
                                                // Forward WM_COMMAND to the target window
                                                let _ = PostMessageW(target.hwnd, target.cb_msg, item.id as usize, 0);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    c.tray_menu_target = None;
                    c.tray_menu_items.clear();
                }
                PopupKind::Run => {
                    if h >= 200 && (h as usize) - 200 < c.run_mru.len() {
                        let item = c.run_mru[(h as usize) - 200].clone();
                        close_popup();
                        run_dialog::set_run_dialog_open(false);
                        match run_dialog::run_command(&item, false) {
                            Ok(msg) => { c.run_error = msg; }
                            Err(err) => { c.run_error = err; }
                        }
                    } else {
                        // Clicking/tapping inside the Run dialog keeps it open and ensures keyboard focus!
                        let _ = SetForegroundWindow(hwnd);
                        let _ = SetFocus(hwnd);
                    }
                }
                PopupKind::None => {}
            }
            0
        }
        WM_RBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            let h = compute_popup_hover(c, mx, my);
            if c.popup == PopupKind::Tray {
                if h >= 0 && h != 90 {
                    if let Some(it) = c.tray_items.iter().filter(|i| !i.hidden).nth(h as usize).cloned() {
                        let mut pt = Point::default();
                        let _ = GetCursorPos(&mut pt);
                        // Keep System Tray alive while opening our custom CaelestiaTrayMenuWnd!
                        open_tray_menu(it, pt.x, pt.y);
                    }
                }
            } else if c.popup == PopupKind::ControlCenter {
                if h == 101 { open_popup(PopupKind::Wifi, Some(c.popup_anchor)); }
                else if h == 102 { open_popup(PopupKind::Bluetooth, Some(c.popup_anchor)); }
            }
            0
        }
        WM_CONTEXTMENU => {
            if c.popup == PopupKind::Tray {
                return 0;
            }
            DefWindowProcW(hwnd, msg, w_param, l_param)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w_param >> 16) & 0xFFFF) as i16;
            if c.popup == PopupKind::Wallpapers && !c.wallpapers.is_empty() {
                let n = c.wallpapers.len();
                let next = if delta > 0 { c.wp_sel.saturating_sub(1) } else { (c.wp_sel + 1).min(n - 1) };
                if next != c.wp_sel {
                    c.wp_sel = next; c.wp_scroll_start = c.wp_scroll_cur; c.wp_scroll_target = next as f32; c.wp_scroll_ms = qpc_now_ms();
                    refresh_hires_timer(c);
                }
            } else if c.popup == PopupKind::Search {
                let res = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, c.search_sort_az, c.search_letter);
                if !res.is_empty() {
                    if delta > 0 { c.search_sel = c.search_sel.saturating_sub(1); } else { c.search_sel = (c.search_sel + 1).min(res.len() - 1); }
                    if c.search_sel < c.search_scroll { c.search_scroll = c.search_sel; } else if c.search_sel >= c.search_scroll + 9 { c.search_scroll = c.search_sel - 8; }
                    render_popup();
                }
            } else if matches!(c.popup, PopupKind::Volume | PopupKind::ControlCenter) {
                let nxt = if delta > 0 { (c.vol_pct + 2).min(100) } else { c.vol_pct.saturating_sub(2) };
                let (vol_pct, muted) = audio_backend().set_pct_verified(nxt);
                c.vol_pct = vol_pct;
                c.vol_muted = muted;
                render_bar(); render_popup(); show_osd(true, c.vol_pct, c.vol_muted);
            }
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = w_param as u32;
            if c.popup == PopupKind::Wifi && c.wifi_auth_ssid.is_some() {
                if vk == 0x1B {
                    c.wifi_auth_ssid = None;
                    c.wifi_auth_pass.clear();
                    c.wifi_auth_reveal = false;
                    render_popup();
                    return 0;
                }
                let ctrl = GetAsyncKeyState(0x11) < 0;
                match vk {
                    0x08 => {
                        if ctrl { c.wifi_auth_pass.clear(); } else { c.wifi_auth_pass.pop(); }
                        render_popup();
                    }
                    0x56 if ctrl => {
                        if OpenClipboard(hwnd) != 0 {
                            let hdata = GetClipboardData(13 /* CF_UNICODETEXT */);
                            if !hdata.is_null() {
                                let ptr = GlobalLock(hdata) as *const u16;
                                if !ptr.is_null() {
                                    let mut len = 0usize;
                                    while *ptr.add(len) != 0 && len < 256 { len += 1; }
                                    let clip = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                                    c.wifi_auth_pass.push_str(clip.trim_end_matches(&['\r', '\n'][..]));
                                    let _ = GlobalUnlock(hdata);
                                }
                            }
                            let _ = CloseClipboard();
                        }
                        render_popup();
                    }
                    0x0D => {
                        if let Some(ssid) = c.wifi_auth_ssid.take() {
                            let pass = std::mem::take(&mut c.wifi_auth_pass);
                            c.wifi_auth_reveal = false;
                            let now_u = qpc_now_ms();
                            c.statuses.set_wifi(format!("Joining {}...", ssid), now_u, STATUS_TTL_MS);
                            render_popup();
                            // Find auth/cipher from nets
                            if let Some(net) = c.wifi_nets.iter().find(|n| n.ssid == ssid).cloned() {
                                if wifi_connect_new(&ssid, &pass, net.auth_alg, net.cipher_alg) {
                                    c.statuses.set_wifi(format!("Associating {}...", ssid), now_u, STATUS_TTL_MS);
                                } else {
                                    c.statuses.set_wifi(format!("Could not connect to {}", ssid), now_u, STATUS_TTL_MS);
                                }
                            }
                            render_popup();
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            if vk == 0x1B { close_popup(); return 0; }
            if c.popup == PopupKind::Wallpapers && !c.wallpapers.is_empty() {
                let n = c.wallpapers.len();
                let nxt = match vk {
                    0x25 | 0x26 => Some(c.wp_sel.saturating_sub(1)),
                    0x27 | 0x28 => Some((c.wp_sel + 1).min(n - 1)),
                    0x24 => Some(0),
                    0x23 => Some(n - 1),
                    0x0D | 0x20 => {
                        let p = c.wallpapers[c.wp_sel.min(n - 1)].clone();
                        let ox = (c.popup_rect.left + c.popup_rect.right) as f32 * 0.5;
                        let oy = (c.popup_rect.top + c.popup_rect.bottom) as f32 * 0.5;
                        close_popup(); start_wallpaper_transition(p, ox, oy); return 0;
                    }
                    _ => None,
                };
                if let Some(nx) = nxt {
                    if nx != c.wp_sel { c.wp_sel = nx; c.wp_scroll_start = c.wp_scroll_cur; c.wp_scroll_target = nx as f32; c.wp_scroll_ms = qpc_now_ms(); refresh_hires_timer(c); }
                }
                return 0;
            }
            if c.popup == PopupKind::Search {
                let res = filter_and_sort_search(&c.search_apps, &c.search_query, c.search_cat, c.search_sort_az, c.search_letter);
                let sync = |c: &mut AppCtx, len: usize| {
                    if len == 0 { c.search_sel = 0; c.search_scroll = 0; return; }
                    c.search_sel = c.search_sel.min(len - 1);
                    if c.search_sel < c.search_scroll { c.search_scroll = c.search_sel; } else if c.search_sel >= c.search_scroll + 9 { c.search_scroll = c.search_sel - 8; }
                };
                match vk {
                    0x28 if !res.is_empty() => { c.search_sel = (c.search_sel + 1) % res.len(); sync(c, res.len()); render_popup(); }
                    0x26 if !res.is_empty() => { c.search_sel = if c.search_sel == 0 { res.len() - 1 } else { c.search_sel - 1 }; sync(c, res.len()); render_popup(); }
                    0x09 => {
                        // Tab cycles Search category filter without dismissing or dropping focus.
                        c.search_cat = c.search_cat.next();
                        c.search_letter = None;
                        c.search_sel = 0;
                        c.search_scroll = 0;
                        render_popup();
                    }
                    0x22 if !res.is_empty() => { c.search_sel = (c.search_sel + 9).min(res.len() - 1); sync(c, res.len()); render_popup(); }
                    0x21 if !res.is_empty() => { c.search_sel = c.search_sel.saturating_sub(9); sync(c, res.len()); render_popup(); }
                    0x0D if !res.is_empty() => {
                        let s = res[c.search_sel.min(res.len() - 1)].clone();
                        close_popup();
                        if s.target == "RUN_DIALOG" { open_run_dialog(); } else { execute_search_item(&s); }
                    }
                    0x08 if !c.search_query.is_empty() => { if GetAsyncKeyState(0x11) < 0 { c.search_query.clear(); } else { c.search_query.pop(); } c.search_sel = 0; c.search_scroll = 0; render_popup(); }
                    0x2E => { c.search_query.clear(); c.search_letter = None; c.search_sel = 0; c.search_scroll = 0; render_popup(); }
                    _ => {}
                }
            }
            // Run dialog key handling (char-safe cursor)
            if c.popup == PopupKind::Run {
                let char_len = c.run_query.chars().count();
                let byte_at = |s: &str, ci: usize| -> usize {
                    s.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(s.len())
                };
                match vk {
                    0x0D => {
                        let elevated = GetAsyncKeyState(0x11) < 0 && GetAsyncKeyState(0xA0) < 0;
                        let cmd = c.run_query.trim().to_string();
                        if !cmd.is_empty() {
                            match run_dialog::run_command(&cmd, elevated) {
                                Ok(msg) => { c.run_error = msg; c.run_query.clear(); c.run_cursor = 0; render_popup(); }
                                Err(err) => { c.run_error = err; render_popup(); }
                            }
                        }
                    }
                    0x1B => { close_popup(); run_dialog::set_run_dialog_open(false); }
                    0x08 if c.run_cursor > 0 && char_len > 0 => {
                        let rm_ci = c.run_cursor - 1;
                        let b = byte_at(&c.run_query, rm_ci);
                        if b < c.run_query.len() {
                            c.run_query.remove(b);
                            c.run_cursor = rm_ci;
                        }
                        render_popup();
                    }
                    0x2E if c.run_cursor < char_len => { // Delete
                        let b = byte_at(&c.run_query, c.run_cursor);
                        if b < c.run_query.len() {
                            c.run_query.remove(b);
                        }
                        render_popup();
                    }
                    0x25 => { // Left
                        c.run_cursor = c.run_cursor.saturating_sub(1);
                        render_popup();
                    }
                    0x27 => { // Right
                        c.run_cursor = (c.run_cursor + 1).min(char_len);
                        render_popup();
                    }
                    0x24 => { c.run_cursor = 0; render_popup(); } // Home
                    0x23 => { c.run_cursor = char_len; render_popup(); } // End
                    0x56 if GetAsyncKeyState(0x11) < 0 => { // Ctrl+V paste
                        if OpenClipboard(hwnd) != 0 {
                            let hdata = GetClipboardData(13 /* CF_UNICODETEXT */);
                            if !hdata.is_null() {
                                let ptr = GlobalLock(hdata) as *const u16;
                                if !ptr.is_null() {
                                    let mut len = 0usize;
                                    while *ptr.add(len) != 0 && len < 512 { len += 1; }
                                    let clip = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                                    let _ = GlobalUnlock(hdata);
                                    for ch in clip.chars().filter(|ch| !ch.is_control()) {
                                        let b = byte_at(&c.run_query, c.run_cursor);
                                        c.run_query.insert(b, ch);
                                        c.run_cursor += 1;
                                    }
                                    c.run_error.clear();
                                    render_popup();
                                }
                            }
                            let _ = CloseClipboard();
                        }
                    }
                    0x26 if !c.run_mru.is_empty() => { // Up: cycle MRU safely
                        let next = c.run_mru.iter().position(|x| x == &c.run_query).map(|i| i.saturating_sub(1)).unwrap_or(0);
                        if let Some(item) = c.run_mru.get(next) {
                            c.run_query = item.clone();
                            c.run_cursor = c.run_query.chars().count();
                        }
                        render_popup();
                    }
                    0x28 if !c.run_mru.is_empty() => { // Down: cycle MRU safely
                        let next = c.run_mru.iter().position(|x| x == &c.run_query).map(|i| (i + 1).min(c.run_mru.len() - 1)).unwrap_or(0);
                        if let Some(item) = c.run_mru.get(next) {
                            c.run_query = item.clone();
                            c.run_cursor = c.run_query.chars().count();
                        }
                        render_popup();
                    }
                    _ => {}
                }
            }
            0
        }
        WM_CHAR => {
            // Suppress stray space character from Alt+Space launcher toggle so it
            // doesn't get typed into the search input.
            if ALT_SPACE_PRESSED.swap(false, Ordering::Relaxed) {
                // Suppressed
            } else if c.popup == PopupKind::Search {
                if let Some(ch) = char::from_u32(w_param as u32) {
                    if !ch.is_control() { c.search_query.push(ch); c.search_sel = 0; c.search_scroll = 0; render_popup(); }
                }
            } else if c.popup == PopupKind::Run {
                if let Some(ch) = char::from_u32(w_param as u32) {
                    if !ch.is_control() {
                        let b = c.run_query.char_indices().nth(c.run_cursor).map(|(i, _)| i).unwrap_or(c.run_query.len());
                        c.run_query.insert(b, ch);
                        c.run_cursor += 1;
                        c.run_error.clear();
                        render_popup();
                    }
                }
            } else if c.popup == PopupKind::Wifi && c.wifi_auth_ssid.is_some() {
                if let Some(ch) = char::from_u32(w_param as u32) {
                    if !ch.is_control() && c.wifi_auth_pass.len() < 128 {
                        c.wifi_auth_pass.push(ch);
                        render_popup();
                    }
                }
            }
            0
        }
        WM_KILLFOCUS => {
            // Do NOT dismiss Search on transient WM_KILLFOCUS caused by background
            // tabs reloading/updating titles; Search closes only on Esc, Enter,
            // Alt+Space toggle, or a real mouse click strictly outside popup_rect.
            if (c.popup == PopupKind::Wallpapers || (c.popup == PopupKind::Wifi && c.wifi_auth_ssid.is_some())) && (qpc_now_ms() - c.popup_focus_open_ms > 220.0) {
                close_popup();
            }
            0
        }
        WM_APP_WALL_READY => {
            if l_param != 0 {
                let b = Box::from_raw(l_param as *mut (usize, Vec<u8>));
                let (idx, pix) = *b;
                if c.popup == PopupKind::Wallpapers && w_param == WALL_GEN.load(Ordering::Relaxed) {
                    if let Some(bmp) = GpuBmp::from_pbgra(&pix, 224, 136) {
                        c.wp_thumbs.insert(idx, bmp);
                        render_popup();
                    }
                }
            }
            0
        }
        WM_TIMER => {
            if w_param == TIMER_OUTSIDE_CLICK {
                if c.popup != PopupKind::None && c.slider_drag == 0 {
                    let down = GetAsyncKeyState(0x01) < 0 || GetAsyncKeyState(0x02) < 0;
                    let mut pt = Point::default();
                    if down && GetCursorPos(&mut pt) != 0 {
                        let r = c.popup_rect; let br = c.bar_rect; let tm = c.tray_menu_rect;
                        let in_p = pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom;
                        let in_b = pt.x >= br.left && pt.x <= br.right && pt.y >= br.top && pt.y <= br.bottom;
                        let in_tm = is_tray_menu_open() && pt.x >= tm.left && pt.x <= tm.right && pt.y >= tm.top && pt.y <= tm.bottom;
                        if !in_p && !in_b && !in_tm {
                            close_tray_menu(c);
                            close_popup();
                        }
                    }
                }
                return 0;
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

fn render_tray_menu(c: &AppCtx) {
    let Some(ref target) = c.tray_menu_target else { return; };
    let entries = tray_menu_entries(target.hidden, c.tray_menu_quit_armed);
    render_tray_menu_gpu(
        &c.tray_menu_surf,
        TRAY_MENU_W,
        TRAY_MENU_H,
        c.pal,
        &entries,
        c.tray_menu_sel,
        &target.title,
    );
}

fn close_tray_menu(c: &mut AppCtx) {
    set_tray_menu_open(false);
    c.tray_menu_sel = -1;
    c.tray_menu_quit_armed = false;
    c.tray_menu_quit_ms = 0.0;
    c.tray_menu_target = None;
    c.tray_menu_rect = Rect::default();
    let tm = TRAY_MENU_HWND.load(Ordering::Relaxed) as Hwnd;
    if !tm.is_null() {
        unsafe { let _ = ShowWindow(tm, SW_HIDE); }
    }
}

fn open_tray_menu(target: TrayItem, ax: i32, ay: i32) {
    let c = ctx_mut();
    let tm = TRAY_MENU_HWND.load(Ordering::Relaxed) as Hwnd;
    if tm.is_null() { return; }
    let wa = primary_monitor_info().rc_work;
    let r = tray_menu_rect_clamped(ax, ay, TRAY_MENU_W, TRAY_MENU_H, wa);
    c.tray_menu_target = Some(target);
    c.tray_menu_rect = r;
    c.tray_menu_sel = 0;
    c.tray_menu_quit_armed = false;
    c.tray_menu_quit_ms = 0.0;
    set_tray_menu_open(true);
    unsafe {
        let _ = SetWindowPos(tm, HWND_TOPMOST, r.left, r.top, TRAY_MENU_W, TRAY_MENU_H, SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(tm);
    }
    render_tray_menu(c);
}

fn execute_tray_menu_action(c: &mut AppCtx, action: i32) {
    let Some(target) = c.tray_menu_target.clone() else {
        close_tray_menu(c);
        return;
    };
    match action {
        TRAY_ACT_OPEN => {
            close_tray_menu(c);
            close_popup();
            activate_tray_item(&target, false);
            let cfg = c.cfg.clone();
            let dl = dock_reserve_left(c);
            c.wm.pull_tray_pid_to_active(target.hwnd as isize, &cfg, dl);
        }
        TRAY_ACT_NATIVE_MENU => {
            unsafe {
                let mut pid = target.pid;
                if pid == 0 && !target.hwnd.is_null() {
                    let _ = GetWindowThreadProcessId(target.hwnd, &mut pid);
                }
                if pid != 0 { let _ = AllowSetForegroundWindow(pid); }
            }
            // Hide both Caelestia windows synchronously BEFORE dispatching the native
            // right-click callback so our topmost popup cannot cover or steal focus
            // from RustyFiles's / app's TrackPopupMenu.
            close_tray_menu(c);
            finish_close_popup(c);
            unsafe {
                if !target.hwnd.is_null() { let _ = SetForegroundWindow(target.hwnd); }
            }
            activate_tray_item(&target, true);
        }
        TRAY_ACT_TOGGLE_HIDE => {
            let id = tray_item_id(&target);
            let mut full = config::get_config_snapshot();
            if let Some(pos) = full.tray.hidden_items.iter().position(|h| h.eq_ignore_ascii_case(&id)) {
                full.tray.hidden_items.remove(pos);
            } else if !id.is_empty() {
                full.tray.hidden_items.push(id);
            }
            config::save_live_config(&full);
            apply_tray_hidden_from_cfg(&mut c.tray_items);
            close_tray_menu(c);
            render_bar();
            if c.popup == PopupKind::Tray {
                render_popup();
            }
        }
        TRAY_ACT_OPEN_LOC => {
            close_tray_menu(c);
            close_popup();
            if !target.exe_path.is_empty() {
                let exe = wide("explorer.exe");
                let op = wide("open");
                let param = wide(&format!("/select,\"{}\"", target.exe_path));
                unsafe {
                    let _ = AllowSetForegroundWindow(u32::MAX);
                    let _ = ShellExecuteW(null_mut(), op.as_ptr(), exe.as_ptr(), param.as_ptr(), null(), SW_SHOWNORMAL);
                }
            }
        }
        TRAY_ACT_QUIT => {
            let (next_armed, quit_now) = tray_quit_confirm_step(c.tray_menu_quit_armed);
            if !quit_now {
                c.tray_menu_quit_armed = next_armed;
                c.tray_menu_quit_ms = qpc_now_ms();
                render_tray_menu(c);
                return;
            }
            close_tray_menu(c);
            close_popup();
            if !target.hwnd.is_null() {
                unsafe { let _ = PostMessageW(target.hwnd, WM_CLOSE, 0, 0); }
            }
            let pid = target.pid;
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(450));
                let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                if !mh.is_null() && pid != 0 {
                    unsafe { let _ = PostMessageW(mh, WM_APP_NET_READY, 0, 0); }
                }
            });
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_menu_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    let c = ctx_mut();
    match msg {
        WM_MOUSEMOVE => {
            let mx = (l_param & 0xFFFF) as i16 as i32;
            let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            let mut tme = TrackMouseEvent {
                cb_size: size_of::<TrackMouseEvent>() as u32,
                dw_flags: TME_LEAVE,
                hwnd_track: hwnd,
                dw_hover_time: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let h = tray_menu_hit_test(mx, my, TRAY_MENU_W, TRAY_MENU_H);
            if h != c.tray_menu_sel {
                c.tray_menu_sel = h;
                if h != TRAY_ACT_QUIT && c.tray_menu_quit_armed {
                    c.tray_menu_quit_armed = false;
                }
                render_tray_menu(c);
            }
            0
        }
        WM_MOUSELEAVE => {
            if c.tray_menu_sel != -1 {
                c.tray_menu_sel = -1;
                render_tray_menu(c);
            }
            0
        }
        WM_LBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32;
            let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            let h = tray_menu_hit_test(mx, my, TRAY_MENU_W, TRAY_MENU_H);
            if h >= 0 {
                execute_tray_menu_action(c, h);
            }
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = w_param as u32;
            let n = TRAY_MENU_ITEM_COUNT as i32;
            match vk {
                0x1B => close_tray_menu(c), // Esc
                0x26 => { // Up
                    c.tray_menu_sel = if c.tray_menu_sel <= 0 { n - 1 } else { c.tray_menu_sel - 1 };
                    render_tray_menu(c);
                }
                0x28 => { // Down
                    c.tray_menu_sel = if c.tray_menu_sel < 0 || c.tray_menu_sel >= n - 1 { 0 } else { c.tray_menu_sel + 1 };
                    render_tray_menu(c);
                }
                0x0D => { // Enter
                    if c.tray_menu_sel >= 0 {
                        execute_tray_menu_action(c, c.tray_menu_sel);
                    }
                }
                _ => {}
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

unsafe extern "system" fn dock_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    let c = ctx_mut();
    match msg {
        WM_MOUSEMOVE => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.suppressed_hide || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.dock_cur_w, c.dock_cur_h) {
                return 0;
            }
            let mut tme = TrackMouseEvent { cb_size: size_of::<TrackMouseEvent>() as u32, dw_flags: TME_LEAVE, hwnd_track: hwnd, dw_hover_time: 0 };
            let _ = TrackMouseEvent(&mut tme);
            let (z, item, cls) = hit_test_dock(mx, my, c.dock_cur_w, c.dock_cur_h, c.dock_apps.len());
            if (z, item, cls) != (c.dock_hov_zone, c.dock_hov_item, c.dock_hov_close) {
                c.dock_hov_zone = z; c.dock_hov_item = item; c.dock_hov_close = cls; render_dock();
            }
            0
        }
        WM_MOUSELEAVE => {
            if c.dock_hov_zone != 0 || c.dock_hov_item != -1 {
                c.dock_hov_zone = 0; c.dock_hov_item = -1; c.dock_hov_close = false; render_dock();
            }
            0
        }
        WM_LBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.suppressed_hide || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.dock_cur_w, c.dock_cur_h) {
                return 0;
            }
            let (z, item, cls) = hit_test_dock(mx, my, c.dock_cur_w, c.dock_cur_h, c.dock_apps.len());
            match z {
                1 => set_dock_open(!c.dock_open),
                5 => { c.dock_pinned = !c.dock_pinned; render_dock(); }
                6 => set_dock_open(false),
                2 => {
                    if !c.dock_open {
                        match item {
                            0 => launch_alacritty(false),
                            1 => open_files_app(),
                            2 => open_browser_app(),
                            3 => launch_alacritty(true),
                            _ => {}
                        }
                    } else {
                        match item {
                            0 => launch_alacritty(false),
                            1 => launch_alacritty(true),
                            2 => open_files_app(),
                            3 => shell_open("ms-screenclip:"),
                            4 => { c.high_perf = toggle_power_plan(); render_dock(); }
                            5 => { let nv = !c.eye_warm; if set_eye_warm(nv, &mut c.saved_gamma) { c.eye_warm = nv; } panic_sync_eye_warm(c.eye_warm, &c.saved_gamma); render_dock(); }
                            _ => {}
                        }
                    }
                }
                4 => match item {
                    0 => { c.high_perf = toggle_power_plan(); render_dock(); }
                    1 => { let nv = !c.eye_warm; if set_eye_warm(nv, &mut c.saved_gamma) { c.eye_warm = nv; } panic_sync_eye_warm(c.eye_warm, &c.saved_gamma); render_dock(); }
                    2 => dispatch_wm_action(ACT_TOGGLE_MONOCLE),
                    3 => dispatch_wm_action(ACT_RETILE),
                    4 => { let _ = LockWorkStation(); }
                    _ => {}
                },
                7 => match item {
                    0 => dispatch_wm_action(ACT_RETILE),
                    1 => dispatch_wm_action(ACT_TOGGLE_MONOCLE),
                    2 => dispatch_wm_action(ACT_TOGGLE_FLOAT),
                    3 => trigger_sync_theme(),
                    _ => {}
                },
                3 | 8 if item >= 0 => {
                    if let Some(app) = c.dock_apps.get(item as usize).cloned() {
                        if cls {
                            let _ = PostMessageW(app.hwnd, WM_CLOSE, 0, 0);
                        } else {
                            if !c.dock_pinned { set_dock_open(false); }
                            let old_ws = c.wm.active_ws;
                            let cfg = c.cfg.clone(); let dl = dock_reserve_left(c);
                            c.wm.focus_or_switch_to(app.hwnd, &cfg, dl);
                            sync_ws_pill_anim(c, old_ws);
                            refresh_hires_timer(c);
                            render_bar();
                        }
                    }
                }
                9 => match item {
                    0 => dispatch_wm_action(ACT_RETILE),
                    1 => shell_open(r"C:\Program Files\Zen Browser\zen.exe"),
                    _ => { let _ = LockWorkStation(); }
                },
                _ => {}
            }
            0
        }
        WM_RBUTTONUP | WM_MBUTTONUP => {
            let mx = (l_param & 0xFFFF) as i16 as i32; let my = ((l_param >> 16) & 0xFFFF) as i16 as i32;
            if c.suppressed_hide || IsWindowVisible(hwnd) == 0 || !point_in_window_rect(mx, my, c.dock_cur_w, c.dock_cur_h) {
                return 0;
            }
            let (z, item, _) = hit_test_dock(mx, my, c.dock_cur_w, c.dock_cur_h, c.dock_apps.len());
            if z == 2 && item == 0 { launch_alacritty(true); }
            else if (z == 3 || z == 8) && item >= 0 {
                if let Some(app) = c.dock_apps.get(item as usize).cloned() {
                    let _ = PostMessageW(app.hwnd, WM_CLOSE, 0, 0);
                }
            }
            0
        }
        WM_TIMER => {
            if w_param == TIMER_DOCK_OUTSIDE && c.dock_open && !c.dock_pinned {
                let mut pt = Point::default(); let mut r = Rect::default();
                if GetCursorPos(&mut pt) != 0 && GetWindowRect(hwnd, &mut r) != 0 {
                    let lbtn = GetAsyncKeyState(0x01) < 0;
                    if lbtn && (pt.x < r.left - 8 || pt.x > r.right + 8 || pt.y < r.top - 8 || pt.y > r.bottom + 8) {
                        set_dock_open(false);
                    }
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

unsafe extern "system" fn switcher_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if msg == WM_TIMER && w_param == TIMER_SW_ALT_GUARD {
        let c = ctx_mut();
        if c.sw_visible && GetAsyncKeyState(0xA4) >= 0 && GetAsyncKeyState(0xA5) >= 0 {
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            if !mh.is_null() { let _ = PostMessageW(mh, WM_APP_ALTTAB_COMMIT, 0, 0); }
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, w_param, l_param)
}

unsafe extern "system" fn osd_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if msg == WM_TIMER && w_param == TIMER_OSD_HIDE {
        let c = ctx_mut();
        let _ = KillTimer(hwnd, TIMER_OSD_HIDE);
        if c.cfg.enable_animations {
            c.osd_phase = 2;
            c.osd_anim_ms = qpc_now_ms();
            c.osd_animating = true;
            refresh_hires_timer(c);
        } else {
            c.osd_phase = 0;
            c.osd_animating = false;
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, w_param, l_param)
}

unsafe extern "system" fn border_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT;
    }
    DefWindowProcW(hwnd, msg, w_param, l_param)
}

unsafe extern "system" fn wp_trans_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT;
    }
    DefWindowProcW(hwnd, msg, w_param, l_param)
}

unsafe extern "system" fn tray_proxy_wnd_proc(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult {
    if msg == WM_COPYDATA {
        let c = ctx_mut();
        if handle_tray_copydata(&mut c.tray_items, &mut c.icons, l_param) {
            apply_tray_hidden_from_cfg(&mut c.tray_items);
            render_bar();
            if c.popup == PopupKind::Tray { render_popup(); }
        }
        let real = REAL_TRAY_HWND.load(Ordering::Relaxed) as Hwnd;
        if !real.is_null() && real != hwnd {
            let mut res = 0usize;
            let _ = SendMessageTimeoutW(real, msg, w_param, l_param, 2, 80, &mut res);
            return res as Lresult;
        }
        return 1;
    }
    DefWindowProcW(hwnd, msg, w_param, l_param)
}

fn reg_class(inst: Hinstance, name: &str, proc_fn: unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult, cursor: Handle) {
    let wname = wide(name);
    unsafe {
        RegisterClassExW(&WndClassExW {
            cb_size: size_of::<WndClassExW>() as u32,
            style: 0, lpfn_wnd_proc: proc_fn, cb_cls_extra: 0, cb_wnd_extra: 0,
            h_instance: inst, h_icon: null_mut(), h_cursor: cursor, hbr_background: null_mut(),
            lpsz_menu_name: null(), lpsz_class_name: wname.as_ptr(), h_icon_sm: null_mut(),
        });
    }
}

fn main() {
    // Tier 2 one-shot elevated repair / read-only audit CLI mode bypasses the
    // single-instance mutex and exits immediately without starting the WM UI.
    if let Some(code) = health::run_cli_repair_if_requested() {
        std::process::exit(code);
    }

    // Panic hook: always drop the keep-awake execution state and restore the
    // gamma baseline (if Eye Care is active) before the abort. The previous hook
    // is captured *before* set_hook and invoked last; Eye Care state is read
    // from a panic-safe snapshot rather than borrowing CTX_PTR.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        unsafe { let _ = SetThreadExecutionState(ES_CONTINUOUS); }
        if PANIC_EYE_WARM.load(Ordering::Relaxed) {
            if let Some(gamma) = *PANIC_SAVED_GAMMA.lock().unwrap() {
                let mut g = Some(gamma);
                let _ = set_eye_warm(false, &mut g);
            }
        }
        prev_hook(info);
    }));

    unsafe {
        let _ = CoInitializeEx(null_mut(), 2); // COINIT_APARTMENTTHREADED
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);

        let mutex_n = wide(r"Local\CaelestiaWmUnifiedMutex");
        let _mtx = CreateMutexW(null_mut(), 1, mutex_n.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS { return; }

        let mut freq = 1i64;
        let _ = QueryPerformanceFrequency(&mut freq);
        QPC_FREQ.store(freq as isize, Ordering::Relaxed);

        if !init_gpu() { return; }

        let hinst = GetModuleHandleW(null());
        let cursor = LoadCursorW(null_mut(), 32512);

        reg_class(hinst, "CaelestiaMainMsgWnd", main_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaBarWnd", bar_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaBarPopupWnd", popup_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaTrayMenuWnd", tray_menu_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaSideDockWnd", dock_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaSwitcherWnd", switcher_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaOsdWnd", osd_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaBorderWnd", border_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaMorphWnd", border_wnd_proc, cursor);
        reg_class(hinst, "CaelestiaWpTransWnd", wp_trans_wnd_proc, cursor);

        let h_main = CreateWindowExW(0, wide("CaelestiaMainMsgWnd").as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), hinst, null_mut());
        MAIN_HWND.store(h_main as usize, Ordering::Relaxed);

        let h_bar = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, wide("CaelestiaBarWnd").as_ptr(), wide("CaelestiaBarWnd").as_ptr(), WS_POPUP, 0, 5, 1300, 34, null_mut(), null_mut(), hinst, null_mut());
        BAR_HWND.store(h_bar as usize, Ordering::Relaxed);

        let h_pop = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, wide("CaelestiaBarPopupWnd").as_ptr(), wide("CaelestiaBarPopupWnd").as_ptr(), WS_POPUP, 40, 46, 300, 300, null_mut(), null_mut(), hinst, null_mut());
        POPUP_HWND.store(h_pop as usize, Ordering::Relaxed);
        let h_tray_menu = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, wide("CaelestiaTrayMenuWnd").as_ptr(), wide("CaelestiaTrayMenuWnd").as_ptr(), WS_POPUP, 40, 46, TRAY_MENU_W, TRAY_MENU_H, null_mut(), null_mut(), hinst, null_mut());
        TRAY_MENU_HWND.store(h_tray_menu as usize, Ordering::Relaxed);
        // Disable DWM transition fade on popup windows to prevent shell-menu
        // close double-flash (stale backbuffer retention).
        let _ = DwmSetWindowAttribute(h_pop, DWMWA_TRANSITIONS_FORCEDISABLED, &1u32 as *const u32 as *const c_void, 4);

        let h_dock = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, wide("CaelestiaSideDockWnd").as_ptr(), wide("CaelestiaSideDockWnd").as_ptr(), WS_POPUP, 6, 200, RAIL_W, 420, null_mut(), null_mut(), hinst, null_mut());
        DOCK_HWND.store(h_dock as usize, Ordering::Relaxed);

        let h_sw = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, wide("CaelestiaSwitcherWnd").as_ptr(), wide("CaelestiaSwitcherWnd").as_ptr(), WS_POPUP, 200, 200, 300, 152, null_mut(), null_mut(), hinst, null_mut());
        SWITCHER_HWND.store(h_sw as usize, Ordering::Relaxed);

        let h_osd = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, wide("CaelestiaOsdWnd").as_ptr(), wide("CaelestiaOsdWnd").as_ptr(), WS_POPUP, 500, 680, 250, 40, null_mut(), null_mut(), hinst, null_mut());
        OSD_HWND.store(h_osd as usize, Ordering::Relaxed);

        let h_border = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, wide("CaelestiaBorderWnd").as_ptr(), wide("CaelestiaBorderWnd").as_ptr(), WS_POPUP, 0, 0, 200, 200, null_mut(), null_mut(), hinst, null_mut());
        BORDER_HWND.store(h_border as usize, Ordering::Relaxed);

        let mi0 = primary_monitor_info();
        let mw0 = (mi0.rc_monitor.right - mi0.rc_monitor.left).max(640);
        let mh0 = (mi0.rc_monitor.bottom - mi0.rc_monitor.top).max(400);
        let h_gpu_anim = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, wide("CaelestiaWpTransWnd").as_ptr(), wide("CaelestiaGpuAnimWnd").as_ptr(), WS_POPUP, mi0.rc_monitor.left, mi0.rc_monitor.top, mw0, mh0, null_mut(), null_mut(), hinst, null_mut());
        GPU_ANIM_HWND.store(h_gpu_anim as usize, Ordering::Relaxed);
        let h_wp_trans = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, wide("CaelestiaWpTransWnd").as_ptr(), wide("CaelestiaWpTransWnd").as_ptr(), WS_POPUP, mi0.rc_monitor.left, mi0.rc_monitor.top, mw0, mh0, null_mut(), null_mut(), hinst, null_mut());
        WP_TRANS_HWND.store(h_wp_trans as usize, Ordering::Relaxed);

        // Save Explorer real tray before registering proxy
        let tray_cls = wide("Shell_TrayWnd");
        let real_tray = FindWindowW(tray_cls.as_ptr(), null());
        if !real_tray.is_null() { REAL_TRAY_HWND.store(real_tray as usize, Ordering::Relaxed); }
        let tc = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        TASKBAR_CREATED_MSG.store(tc, Ordering::Relaxed);
        reg_class(hinst, "Shell_TrayWnd", tray_proxy_wnd_proc, cursor);
        let h_proxy = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, tray_cls.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null_mut());
        if !h_proxy.is_null() {
            let _ = ChangeWindowMessageFilterEx(h_proxy, WM_COPYDATA, MSGFLT_ALLOW, null_mut());
        }
        TRAY_PROXY_HWND.store(h_proxy as usize, Ordering::Relaxed);

        let cfg = load_config();
        let mut wm = WmEngine::new();
        wm.border_hwnd = h_border;
        wm.gpu_anim_hwnd = h_gpu_anim;
        wm.border_surf = Some(GpuSurface::create(h_border, 200, 200));
        for _ in 0..4 {
            let h_morph = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, wide("CaelestiaMorphWnd").as_ptr(), wide("CaelestiaMorphWnd").as_ptr(), WS_POPUP, 0, 0, 200, 200, null_mut(), null_mut(), hinst, null_mut());
            let m_surf = GpuSurface::create(h_morph, 1, 1);
            m_surf.release_backing();
            wm.morph_pool.push((h_morph, m_surf));
        }

        let (vp, vm) = audio_backend().read();
        let init_pal = read_palette();
        let init_outputs = list_output_devices();
        let init_output_ids: HashSet<String> = init_outputs.iter().map(|(id, _, _)| id.to_ascii_lowercase()).collect();
        let mut ctx = Box::new(AppCtx {
            cfg: cfg.clone(),
            pal: init_pal,
            pal_from: init_pal,
            pal_to: init_pal,
            pal_anim_ms: 0.0,
            pal_animating: false,
            icons: IconCache::new(),
            media_art: MediaArtCache::new(),
            media: MediaSnapshot::default(),
            wm,
            bar_surf: GpuSurface::create(h_bar, 1300, 34),
            pop_surf: GpuSurface::create(h_pop, 300, 300),
            dock_surf: GpuSurface::create(h_dock, RAIL_W, 420),
            sw_surf: GpuSurface::create(h_sw, 300, 152),
            osd_surf: GpuSurface::create(h_osd, 250, 40),
            bar_rect: Rect::default(),
            dock_rect: Rect::default(),
            pills: Vec::with_capacity(28),
            hover_pill: None,
            tracking_bar: false,
            ws_anim_pos: 0.0,
            ws_pill_anim: animation::AnimatedValue::settled(0.0),
            last_frame_inst: None,
            active_title: String::from("Desktop"),
            active_mode: String::from("BSP"),
            active_alt: false,
            suppressed_hide: false,
            user_drag_hwnd: 0,
            clock_str: String::new(),
            clock_alt_str: String::new(),
            clock_alt: false,
            year: 2026, month: 12, day: 17, view_year: 2026, view_month: 12,
            prev_idle: 0, prev_kern: 0, prev_user: 0,
            cpu_pct: 0, ram_pct: 0, ram_used_gb: 0.0, ram_alt: false,
            vol_pct: vp, vol_muted: vm,
            bright_pct: read_brightness(),
            high_perf: is_high_perf_plan(),
            eye_warm: false, saved_gamma: None,
            batt_present: false, batt_pct: 100, batt_charging: false, batt_secs: 0, batt_alt: false,
            wifi_connected: false, wifi_radio_on: true, wifi_ssid: String::new(), wifi_sig: 0, wifi_alt: false,
            wifi_nets: Vec::new(), wifi_auth_ssid: None, wifi_auth_pass: String::new(), wifi_auth_auth: 7, wifi_auth_cipher: 4, wifi_auth_reveal: false, forget_pending: None, forget_armed_ms: 0.0, statuses: ScopedStatuses::new(), wifi_scanning: false,
            bt_radio_on: true, bt_devs: Vec::new(), bt_nearby: Vec::new(), bt_scanning: false, bt_scan_started_ms: 0.0,
            airplane_mode: false,
            caffeine_state: 0, caffeine_deadline_ms: 0.0,
            dnd_enabled: false,
            power_mode: 1,
            mic_muted: false,
            cc_tab: 0,
            output_devices: init_outputs,
            health: health::HealthSnapshot::default(),
            known_output_ids: init_output_ids,
            bt_mismatch: false,
            airplane_pending: false,
            last_net_gen: 0, last_drag_end_hwnd: 0, last_drag_end_ms: 0.0, tray_items: Vec::new(),
            tray_menu_items: Vec::new(), tray_menu_target: None,
            tray_menu_surf: GpuSurface::create(h_tray_menu, TRAY_MENU_W, TRAY_MENU_H),
            tray_menu_rect: Rect::default(),
            tray_menu_sel: -1,
            tray_menu_quit_armed: false,
            tray_menu_quit_ms: 0.0,
            prev_fg_elevated: false,
            weather_str: String::new(),
            popup: PopupKind::None, popup_rect: Rect::default(),
            popup_anchor: bar_ui::RectF { x: 8.0, y: 0.0, w: 34.0, h: 34.0 },
            popup_state: PopupState::Hidden, popup_gen: 0, popup_w: 300, popup_h: 300,
            popup_hover: -1, popup_focus_open_ms: 0.0, slider_drag: 0,
            search_query: String::new(), search_apps: Vec::new(), search_sel: 0, search_scroll: 0, search_cat: AppCategory::All, search_sort_az: false, search_letter: None,
            run_query: String::new(), run_mru: Vec::new(), run_error: String::new(), run_cursor: 0,
            wallpapers: Vec::new(), wp_thumbs: HashMap::new(), wp_sel: 0,
            wp_scroll_cur: 0.0, wp_scroll_target: 0.0, wp_scroll_start: 0.0, wp_scroll_ms: 0.0, wp_loading: false,
            dock_open: false, dock_pinned: false,
            dock_cur_w: RAIL_W, dock_cur_h: 400, dock_target_h: 400, dock_state: DockState::Hidden, dock_anim_ms: 0.0,
            dock_hov_zone: 0, dock_hov_item: -1, dock_hov_close: false, dock_apps: Vec::new(),
            sw_items: Vec::new(), sw_sel: 0, sw_sel_cur: 0.0, sw_sel_start: 0.0, sw_sel_ms: 0.0, sw_visible: false, sw_anim_ms: 0.0, sw_animating: false,
            osd_is_vol: true, osd_pct: vp, osd_pct_cur: vp as f32, osd_pct_start: vp as f32, osd_fill_ms: 0.0, osd_muted: vm, osd_anim_ms: 0.0, osd_phase: 0, osd_animating: false,
            wp_trans_surf: GpuSurface::create(h_wp_trans, mw0, mh0),
            wp_old_bmp: None, wp_new_bmp: None, wp_trans_ms: 0.0, wp_last_step_ms: 0.0, wp_progress: 0.0, wp_os_done_ms: 0.0, wp_fade_ms: 0.0, wp_fade_phase: 0, wp_os_confirmed: false, wp_pending_palette: false,
            wp_trans_origin: (mw0 as f32 * 0.5, mh0 as f32 * 0.5), wp_pending_path: None, wp_trans_mode: 0,
            wp_transition_id: 0,
            wp_thumb_lru: Vec::new(),
            wp_thumb_lru_order: Vec::new(),
            last_frame_dt: 0.0,
        });
        update_clock(&mut ctx);
        update_metrics(&mut ctx);
        CTX_PTR = Box::into_raw(ctx);

        let full_init = config::get_config_snapshot();
        sync_hook_table(&full_init);
        set_native_snap_enabled(!full_init.general.suppress_native_snap);
        hide_native_taskbar_quick();
        apply_work_area(&cfg);
        broadcast_taskbar_created();

        let vsync_jh = spawn_vsync_thread();
        let hook_jh = spawn_hooks_thread(hinst as usize);
        // Persistent keep-awake thread for Caffeine (lives for the whole session).
        let _ = std::thread::spawn(caffeine_thread);
        // RegisterHotKey for Win+Alt+R (Run dialog) as primary; hook is fallback.
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            let _ = RegisterHotKey(mh, 1, 0x0001 | 0x0004, 0x52); // MOD_ALT | MOD_WIN, 'R'
            register_session_notify(mh);
        }
        let ev_hook = SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let ev_cloak_hook = SetWinEventHook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let ev_name_hook = SetWinEventHook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let fg_hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let ds_hook = SetWinEventHook(EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let mv_hook = SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let loc_hook = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, null_mut(), win_event_cb, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);

        spawn_smtc_thread();
        let _bri_jh = spawn_brightness_watcher();
        spawn_apps_cache_refresh();
        config::spawn_config_watcher();

        let c = ctx_mut();
        let dl = dock_reserve_left(c);
        c.wm.scan_and_reconcile(&cfg, dl, false);
        c.dock_apps = c.wm.collect_dock_apps(false);
        c.dock_cur_h = rail_target_height(c.dock_apps.len());
        c.dock_target_h = c.dock_cur_h;

        let init_fs = is_fullscreen_or_snip_active();
        c.suppressed_hide = init_fs;
        c.wm.suppressed_hide = init_fs;
        SUPPRESSED_HIDE_FLAG.store(init_fs, Ordering::Relaxed);
        if init_fs {
            let _ = ShowWindow(h_bar, SW_HIDE);
        } else {
            let _ = ShowWindow(h_bar, SW_SHOWNOACTIVATE);
            render_bar();
        }
        reveal_dock_startup(c);

        schedule_clock_timer(h_main);
        schedule_watchdog_timer(h_main);
        let _ = SetTimer(h_main, TIMER_METRICS, full_init.stats.poll_ms.clamp(1000, 15000), null_mut());
        let _ = SetTimer(h_main, TIMER_NET_SLOW, 30000, null_mut());
        let _ = SetTimer(h_main, TIMER_HIDE_TRAY, 1500, null_mut());
        let _ = SetTimer(h_main, TIMER_STARTUP_DEFER, 1800, null_mut());
        if full_init.self_heal.enabled {
            let ms = full_init.self_heal.poll_interval_secs.max(15) * 1000;
            let _ = SetTimer(h_main, TIMER_HEALTH_POLL, ms, null_mut());
            // Debounced initial read-only baseline check after startup settles.
            let _ = SetTimer(h_main, TIMER_HEALTH_DEBOUNCE, 4000, null_mut());
        }
        if full_init.weather.enabled {
            weather::maybe_refresh_weather(&full_init.weather);
        }

        let mut msg: Msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }

        VSYNC_STOP.store(true, Ordering::Release);
        stop_brightness_watcher();
        vsync_pair().1.notify_all();
        let _ = vsync_jh.join();
        if !ev_hook.is_null() { let _ = UnhookWinEvent(ev_hook); }
        if !ev_cloak_hook.is_null() { let _ = UnhookWinEvent(ev_cloak_hook); }
        if !ev_name_hook.is_null() { let _ = UnhookWinEvent(ev_name_hook); }
        if !fg_hook.is_null() { let _ = UnhookWinEvent(fg_hook); }
        if !ds_hook.is_null() { let _ = UnhookWinEvent(ds_hook); }
        if !mv_hook.is_null() { let _ = UnhookWinEvent(mv_hook); }
        if !loc_hook.is_null() { let _ = UnhookWinEvent(loc_hook); }
        stop_hooks_thread(hook_jh);
        shutdown_gpu();
    }
}

// ========================================================================
// Unit tests for pure wallpaper-transition logic
// ========================================================================
#[cfg(test)]
mod tests {
    use super::transition_result_applies;

    #[test]
    fn wallpaper_transition_interruption_tests() {
        // Current generation + matching id -> apply
        assert!(transition_result_applies(5, 5, 9, 9));
        // Stale generation (superseded by a newer pick) -> drop
        assert!(!transition_result_applies(4, 5, 9, 9));
        // Stale transition_id (superseded by a newer pick) -> drop
        assert!(!transition_result_applies(5, 5, 8, 9));
        // Both stale -> drop
        assert!(!transition_result_applies(4, 5, 8, 9));
        // Wrapping ids still compare by equality
        assert!(transition_result_applies(u64::MAX, u64::MAX, 0, 0));
    }

    #[test]
    fn wallpaper_transcoded_wait_tests() {
        use super::wallpaper_wait_ready;
        // Same path -> ready immediately
        assert!(wallpaper_wait_ready(true, Some((100, 1)), Some((100, 1)), 0, 2600));
        // Unchanged TranscodedWallpaper before timeout -> KEEP WAITING (prevents ~1s old-wallpaper flash!)
        assert!(!wallpaper_wait_ready(false, Some((100, 1)), Some((100, 1)), 200, 2600));
        // Size or mtime changed -> ready!
        assert!(wallpaper_wait_ready(false, Some((100, 1)), Some((200, 1)), 200, 2600));
        assert!(wallpaper_wait_ready(false, Some((100, 1)), Some((100, 2)), 200, 2600));
        // Timeout ceiling -> never hang forever
        assert!(wallpaper_wait_ready(false, Some((100, 1)), Some((100, 1)), 2600, 2600));
        // Missing previous sig -> ready once new non-empty file exists
        assert!(!wallpaper_wait_ready(false, None, None, 100, 2600));
        assert!(wallpaper_wait_ready(false, None, Some((50, 9)), 100, 2600));
    }

    #[test]
    fn wallpaper_bounds_and_startup_dock_tests() {
        use crate::win32::{startup_dock_visible_state, wallpaper_overlay_bounds, BarPos, Rect};
        let mon = Rect { left: 0, top: 0, right: 1366, bottom: 768 };
        let b = wallpaper_overlay_bounds(mon);
        assert_eq!(b, mon);

        // Bar = Top -> Dock = Left, visible, opaque, zero slide offset, on-screen
        let (show_t, rect_t, op_t, dx_t) = startup_dock_visible_state(true, false, BarPos::Top, mon, 34, 5, 34, 414);
        assert!(show_t);
        assert_eq!(op_t, 1.0);
        assert_eq!(dx_t, 0.0);
        assert!(rect_t.left >= mon.left && rect_t.left < 64 && rect_t.right - rect_t.left == 34);
        assert!(rect_t.top >= 39 && rect_t.bottom <= mon.bottom);

        // Bar = Left -> Dock = Right, visible, on-screen
        let (show_l, rect_l, op_l, _) = startup_dock_visible_state(true, false, BarPos::Left, mon, 34, 5, 34, 414);
        assert!(show_l);
        assert_eq!(op_l, 1.0);
        assert!(rect_l.right <= mon.right && rect_l.right > mon.right - 64);

        // Fullscreen suppresses startup dock visibility
        let (show_fs, _, _, _) = startup_dock_visible_state(true, true, BarPos::Top, mon, 34, 5, 34, 414);
        assert!(!show_fs);
    }
}
