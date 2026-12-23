#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

use crate::gpu::*;
use crate::smtc::{MediaArtCache, MediaSnapshot};
use crate::sys::{available_letters, filter_and_sort_search, AppCategory, AppEntry, BtItem, NetItem, TrayItem};
use crate::tray_menu::MenuItemType;
use crate::win32::*;

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum PopupKind {
    None,
    Home,
    Search,
    Wallpapers,
    Calendar,
    Media,
    Volume,
    Wifi,
    Bluetooth,
    ControlCenter,
    Power,
    Tray,
    Run,
    TrayContextMenu,
}

pub struct HomeItem {
    pub icon: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub action: i32,
}

pub const HOME_ITEMS: &[HomeItem] = &[
    HomeItem { icon: "\u{E756}", title: "Alacritty Terminal", hint: "Ctrl+Enter", action: 1 },
    HomeItem { icon: "\u{E7EF}", title: "Alacritty (Admin)", hint: "Ctrl+Shift+Enter", action: 2 },
    HomeItem { icon: "\u{EC50}", title: "Files (RustyFiles)", hint: "Win+E", action: 3 },
    HomeItem { icon: "\u{E762}", title: "Run Command Dialog", hint: "Win+Alt+R", action: 9 },
    HomeItem { icon: "\u{E7F4}", title: "Screen Snip", hint: "Win+Shift+S", action: 4 },
    HomeItem { icon: "\u{E7F8}", title: "Project / Display", hint: "Win+P", action: 5 },
    HomeItem { icon: "\u{E713}", title: "Windows Settings", hint: "ms-settings", action: 6 },
    HomeItem { icon: "\u{E790}", title: "Sync Material You Theme", hint: "matugen", action: 7 },
    HomeItem { icon: "\u{E777}", title: "Restore Windows Taskbar", hint: "Safe Revert", action: 8 },
    HomeItem { icon: "\u{E72C}", title: "Reset Hotkeys / Rehook", hint: "Recover", action: 14 },
];

pub struct PopupRenderState<'a> {
    pub kind: PopupKind,
    pub pw: i32,
    pub ph: i32,
    pub cfg: &'a BarConfig,
    pub pal: Palette,
    pub hover: i32,
    pub search_query: &'a str,
    pub search_apps: &'a [AppEntry],
    pub search_sel: usize,
    pub search_scroll: usize,
    pub search_cat: AppCategory,
    pub search_sort_az: bool,
    pub search_letter: Option<char>,
    pub run_query: &'a str,
    pub run_error: &'a str,
    pub run_mru: &'a [String],
    pub run_cursor: usize,
    pub tray_menu_items: &'a [crate::tray_menu::MenuItemInfo],
    pub wallpapers: &'a [PathBuf],
    pub wp_thumbs: &'a HashMap<usize, GpuBmp>,
    pub wp_sel: usize,
    pub wp_scroll_cur: f32,
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub view_year: i32,
    pub view_month: i32,
    pub media: &'a MediaSnapshot,
    pub media_art: &'a mut MediaArtCache,
    pub vol_pct: u32,
    pub vol_muted: bool,
    pub bright_pct: Option<u32>,
    pub wifi_connected: bool,
    pub wifi_radio_on: bool,
    pub wifi_ssid: &'a str,
    pub wifi_sig: u32,
    pub wifi_nets: &'a [NetItem],
    pub wifi_auth_ssid: Option<&'a str>,
    pub wifi_auth_pass: &'a str,
    pub wifi_auth_reveal: bool,
    pub bt_radio_on: bool,
    pub bt_devs: &'a [BtItem],
    pub bt_nearby: &'a [BtItem],
    pub bt_scanning: bool,
    pub wifi_status: &'a str,
    pub bt_status: &'a str,
    pub airplane_status: &'a str,
    pub forget_key: Option<&'a str>,
    pub tray_items: &'a [TrayItem],
    pub cpu_pct: u32,
    pub ram_pct: u32,
    pub batt_pct: u32,
    pub high_perf: bool,
    pub eye_warm: bool,
    pub airplane_mode: bool,
    pub caffeine_state: u8,
    pub caffeine_deadline_ms: f64,
    pub dnd_enabled: bool,
    pub power_mode: u8,
    pub mic_muted: bool,
    pub cc_tab: u8, // 0=Quick toggles, 1=Audio output picker
    pub bt_connected_cnt: usize,
    pub bt_mismatch: bool,
    pub output_devices: &'a [(String, String, bool)], // (id, friendly_name, is_default)
    pub health: &'a crate::health::HealthSnapshot,
    pub icons: &'a mut IconCache,
}

/// Tight height for Control Center `System Health` tab (`cc_tab == 2`).
pub fn health_panel_height(visible_issues: usize) -> i32 {
    let extra = if visible_issues > 0 { 22 + visible_issues.min(3) as i32 * 30 } else { 0 };
    (52 + 5 * 46 + extra + 46).clamp(320, 480)
}

/// Pure layout helper for Output Picker header (`cc_tab == 1`) returning
/// non-overlapping `(back_btn, title_rect, refresh_btn)` rectangles.
pub fn output_picker_header_rects(pw: i32) -> ((f32, f32, f32, f32), (f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let pwf = pw as f32;
    let back = (16.0, 12.0, 72.0, 24.0);
    let refresh = (pwf - 76.0, 12.0, 60.0, 24.0);
    let title_x = back.0 + back.2 + 12.0; // strictly right of Back button
    let title_w = (refresh.0 - 8.0 - title_x).max(60.0);
    (back, (title_x, 12.0, title_w, 24.0), refresh)
}

/// Shared vertical layout geometry for Control Center tab 0 so rendering,
/// hover hit-testing, and slider drag rects stay strictly synchronized with
/// a dedicated status banner row above `Brightness` (zero overlap).
#[derive(Copy, Clone, Debug)]
pub struct CcTab0Layout {
    pub vol_hdr_y: f32,
    pub vol_dev_y: f32,
    pub vol_ctrl_y: f32,
    pub status_y: f32,
    pub status_h: f32,
    pub bright_y: f32,
    pub bright_slider_y: f32,
    pub qol_y: f32,
    pub smtc_y: f32,
    pub smtc_btn_y: f32,
    pub stats_y: f32,
    pub bottom_y: f32,
    pub popup_h: i32,
}

pub fn cc_tab0_layout() -> CcTab0Layout {
    let vol_hdr_y = 184.0;
    let vol_dev_y = 202.0;
    let vol_ctrl_y = 222.0;
    let status_y = 250.0;
    let status_h = 20.0;
    let bright_y = 278.0; // dedicated 8px gap below status banner
    let bright_slider_y = 302.0;
    let qol_y = 326.0;
    let smtc_y = 368.0;
    let smtc_btn_y = 430.0;
    let stats_y = 474.0;
    let bottom_y = 518.0;
    CcTab0Layout {
        vol_hdr_y,
        vol_dev_y,
        vol_ctrl_y,
        status_y,
        status_h,
        bright_y,
        bright_slider_y,
        qol_y,
        smtc_y,
        smtc_btn_y,
        stats_y,
        bottom_y,
        popup_h: 562,
    }
}

/// Clear full action label for Wi-Fi and Bluetooth submenu row hover badges
/// (never abbreviates to `Disc` / `Conn`).
pub fn submenu_action_label(connected: bool, hovered: bool, direct_connect: bool, signal: u32, is_bt: bool) -> String {
    if connected {
        if hovered { "Disconnect".to_string() } else if is_bt { "On".to_string() } else { format!("{}%", signal) }
    } else if hovered {
        if is_bt || direct_connect { "Connect".to_string() } else { "Password".to_string() }
    } else if is_bt {
        "Paired".to_string()
    } else {
        format!("{}%", signal)
    }
}

/// Tight popup height for Output Device Picker (`cc_tab == 1`) so no giant
/// blank block sits below the last audio device row.
pub fn output_picker_height(dev_count: usize, bt_mismatch: bool) -> i32 {
    let list_top = if bt_mismatch { 80 } else { 52 };
    let rows = dev_count.max(1) as i32;
    (list_top + rows * 42 + 14).clamp(112, 520)
}

pub fn popup_dimensions_ext(
    kind: PopupKind,
    wifi_len: usize,
    wifi_auth: bool,
    bt_len: usize,
    bt_nearby_len: usize,
    tray_len: usize,
) -> (i32, i32) {
    let mi = primary_monitor_info();
    let mon_w = (mi.rc_monitor.right - mi.rc_monitor.left).max(800);
    match kind {
        PopupKind::None => (1, 1),
        PopupKind::Home => (368, 480),
        PopupKind::Search => (620, 452),
        PopupKind::Wallpapers => (mon_w, 156),
        PopupKind::Calendar => (284, 276),
        PopupKind::Media => (340, 178),
        PopupKind::Volume => (280, 108),
        PopupKind::Wifi => {
            if wifi_auth {
                (392, 198)
            } else {
                (392, (108 + wifi_len.clamp(1, 6) as i32 * 34 + 34).min(380))
            }
        }
        PopupKind::Bluetooth => {
            let p_rows = bt_len.clamp(1, 6) as i32;
            let nb_rows = bt_nearby_len.min(4) as i32;
            let extra = if nb_rows > 0 { 26 + nb_rows * 34 } else { 0 };
            (392, (72 + p_rows * 36 + extra + 42).min(468))
        }
        PopupKind::ControlCenter => (390, cc_tab0_layout().popup_h),
        PopupKind::Power => (340, 224),
        PopupKind::Tray => (288, 60 + tray_len.clamp(1, 10) as i32 * 38),
        PopupKind::Run => (420, 200),
        PopupKind::TrayContextMenu => (320, 400),
    }
}

pub fn popup_dimensions(kind: PopupKind, wifi_len: usize, bt_len: usize, tray_len: usize) -> (i32, i32) {
    popup_dimensions_ext(kind, wifi_len, false, bt_len, 0, tray_len)
}

fn days_in_month(y: i32, m: i32) -> i32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0) { 29 } else { 28 },
        _ => 30,
    }
}

fn zeller_dow(y: i32, m: i32, d: i32) -> i32 {
    let yy = if m < 3 { y - 1 } else { y };
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    (yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + d) % 7
}

pub fn render_popup_gpu(surf: &GpuSurface, st: PopupRenderState<'_>) {
    if st.kind == PopupKind::None || !surf.begin(st.pw, st.ph) { return; }
    let pw = st.pw;
    let ph = st.ph;
    let pal = st.pal;
    let accent = 0xFF00_0000 | pal.primary;
    let accent_on = 0xFF00_0000 | pal.on_primary;
    let accent_soft = 0x4400_0000 | pal.primary;
    let sec = 0xFF00_0000 | pal.secondary;
    let tert = 0xFF00_0000 | pal.tertiary;
    let fg = 0xFF00_0000 | pal.fg;

    if st.kind != PopupKind::Wallpapers {
        draw_glass_card(0.0, 0.0, pw as f32, ph as f32, 16.0, pal);
    }

    match st.kind {
        PopupKind::Home => {
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 190.0, 24.0, "Caelestia Shell");
            let edges = [("T", BarPos::Top), ("B", BarPos::Bottom), ("L", BarPos::Left), ("R", BarPos::Right)];
            for (ei, (lbl, pos)) in edges.iter().enumerate() {
                let ex = 244.0 + (ei as f32) * 26.0;
                let act = st.cfg.position == *pos;
                fill_round(ex, 12.0, 24.0, 22.0, 6.0, if act { accent } else if st.hover == 100 + ei as i32 { 0x2EFF_FFFF } else { 0x18FF_FFFF });
                draw_text(10.5, true, Align::Center, if act { accent_on } else { fg }, ex, 12.0, 24.0, 22.0, lbl);
            }
            for (i, item) in HOME_ITEMS.iter().enumerate() {
                let ry = 48.0 + (i as f32) * 34.0;
                let hov = st.hover == i as i32;
                if hov {
                    fill_round(12.0, ry, (pw - 24) as f32, 30.0, 8.0, accent_soft);
                    fill_round(14.0, ry + 6.0, 3.0, 18.0, 1.5, accent);
                }
                draw_icon(13.0, Align::Center, if hov { accent } else { sec }, 18.0, ry, 24.0, 30.0, item.icon);
                draw_text(12.0, hov, Align::Left, if hov { accent } else { fg }, 48.0, ry, 200.0, 30.0, item.title);
                draw_text(10.5, false, Align::Right, 0xFF8C_92AA, 252.0, ry, 100.0, 30.0, item.hint);
            }
            let ftop = (ph - 84) as f32;
            draw_line(16.0, ftop - 8.0, (pw - 16) as f32, ftop - 8.0, 0x22FF_FFFF, 1.0);
            let bw2 = ((pw - 34) as f32) * 0.5;
            for (fi, lbl) in ["Lock PC", "Sleep", "Restart", "Shut Down"].iter().enumerate() {
                let fx = 14.0 + ((fi % 2) as f32) * (bw2 + 6.0);
                let fy = ftop + ((fi / 2) as f32) * 34.0;
                let hov = st.hover == (10 + fi as i32);
                let danger = fi == 3;
                fill_round(fx, fy, bw2, 28.0, 8.0, if hov { if danger { 0xFFF3_8BA8 } else { accent } } else { 0x18FF_FFFF });
                draw_text(11.0, true, Align::Center, if hov { accent_on } else if danger { 0xFFF3_8BA8 } else { fg }, fx, fy, bw2, 28.0, lbl);
            }
        }
        PopupKind::Search => {
            fill_round(14.0, 12.0, (pw - 28) as f32, 38.0, 11.0, 0xFF1A_1B2B);
            stroke_round(14.0, 12.0, (pw - 28) as f32, 38.0, 11.0, accent, 1.2);
            draw_icon(13.5, Align::Center, accent, 22.0, 12.0, 24.0, 38.0, "\u{E721}");
            let disp = if st.search_query.is_empty() { "Search apps, =math, >cmd, !kill, ?web...".to_string() } else { format!("{}|", st.search_query) };
            let dcol = if st.search_query.is_empty() { 0xFF7D_8199 } else { fg };
            draw_text(12.5, false, Align::Left, dcol, 50.0, 12.0, (pw - 148) as f32, 38.0, &disp);

            // Category filter pills + A-Z sort toggle (y = 56..80)
            let mut cx_p = 14.0f32;
            for (ci, cat) in AppCategory::ALL.iter().enumerate() {
                let cw_p = match cat {
                    AppCategory::All => 42.0,
                    AppCategory::Pinned => 60.0,
                    AppCategory::Apps => 52.0,
                    AppCategory::System => 62.0,
                    AppCategory::Tools => 54.0,
                };
                let act = st.search_cat == *cat;
                let hov = st.hover == (500 + ci as i32);
                fill_round(cx_p, 56.0, cw_p, 24.0, 7.0, if act { accent } else if hov { 0x2AFF_FFFF } else { 0x16FF_FFFF });
                draw_text(10.5, act, Align::Center, if act { accent_on } else if hov { fg } else { 0xFFA6_ADC8 }, cx_p, 56.0, cw_p, 24.0, cat.label());
                cx_p += cw_p + 5.0;
            }
            let sort_x = (pw - 98) as f32;
            let sort_hov = st.hover == 510;
            let sort_lbl = if st.search_sort_az { "Sort: A-Z" } else { "Sort: Cat" };
            fill_round(sort_x, 56.0, 74.0, 24.0, 7.0, if st.search_sort_az { accent_soft } else if sort_hov { 0x2AFF_FFFF } else { 0x16FF_FFFF });
            draw_text(10.0, true, Align::Center, if st.search_sort_az { accent } else { fg }, sort_x, 56.0, 74.0, 24.0, sort_lbl);

            let results = filter_and_sort_search(st.search_apps, st.search_query, st.search_cat, st.search_sort_az, st.search_letter);
            let cnt_txt = if results.is_empty() {
                "0 matches".to_string()
            } else if st.search_query.trim().is_empty() {
                format!("{} apps", results.len())
            } else {
                format!("{}/{}", st.search_sel.min(results.len() - 1) + 1, results.len())
            };
            draw_text(10.5, false, Align::Right, 0xFF8C_92AA, (pw - 104) as f32, 12.0, 80.0, 38.0, &cnt_txt);

            let list_w = (pw - 42) as f32;
            if results.is_empty() {
                draw_text(12.0, false, Align::Left, 0xFFA6_ADC8, 22.0, 96.0, list_w - 16.0, 30.0, "No matching apps — try ?web search or >cmd");
            } else {
                let max_scroll = results.len().saturating_sub(9);
                let sc = st.search_scroll.min(max_scroll);
                let act_sel = st.search_sel.min(results.len() - 1);
                for (vis_i, item) in results.iter().skip(sc).take(9).enumerate() {
                    let abs_i = sc + vis_i;
                    let ry = 88.0 + (vis_i as f32) * 37.0;
                    let sel = abs_i == act_sel;
                    let hov = st.hover == abs_i as i32;
                    if sel {
                        fill_round(14.0, ry, list_w, 33.0, 9.0, accent_soft);
                        fill_round(16.0, ry + 6.0, 3.0, 21.0, 1.5, accent);
                    } else if hov {
                        fill_round(14.0, ry, list_w, 33.0, 9.0, 0x16FF_FFFF);
                    }
                    if item.kind == 0 {
                        if let Some(bmp) = st.icons.get_path_icon(&item.target) {
                            draw_bmp_rounded(bmp, 22.0, ry + 7.5, 18.0, 18.0, 4.0, 1.0);
                        } else {
                            draw_icon(12.5, Align::Center, accent, 20.0, ry, 22.0, 33.0, "\u{ED35}");
                        }
                    } else {
                        let ico = match item.kind { 1 => "\u{E8EF}", 2 => "\u{E756}", 3 => "\u{E711}", _ => "\u{E774}" };
                        draw_icon(12.5, Align::Center, tert, 20.0, ry, 22.0, 33.0, ico);
                    }
                    draw_text(12.0, sel, Align::Left, if sel { accent } else { fg }, 48.0, ry, list_w - 110.0, 33.0, &item.name);
                    if sel {
                        draw_text(10.0, false, Align::Right, 0xFFA6_ADC8, list_w - 60.0, ry, 62.0, 33.0, "Enter ↵");
                    } else if st.search_cat == AppCategory::All && item.kind == 0 {
                        draw_text(9.5, false, Align::Right, 0xFF7D_8199, list_w - 60.0, ry, 62.0, 33.0, item.category.label());
                    }
                }
            }

            // Slim clickable A-Z jump rail on right edge (showing only present letters)
            let cat_pool = filter_and_sort_search(st.search_apps, st.search_query, st.search_cat, true, None);
            let letters = available_letters(&cat_pool);
            let rail_x = (pw - 22) as f32;
            let rail_top = 88.0f32;
            let rail_h = 333.0f32;
            if !letters.is_empty() {
                let step = (rail_h / letters.len() as f32).clamp(11.0, 22.0);
                for (li, ch) in letters.iter().enumerate() {
                    let ly = rail_top + (li as f32) * step;
                    if ly + step > rail_top + rail_h + 2.0 { break; }
                    let act = st.search_letter == Some(*ch);
                    let hov = st.hover == (600 + li as i32);
                    if act {
                        fill_round(rail_x, ly, 16.0, step.max(12.0), 4.0, accent);
                    } else if hov {
                        fill_round(rail_x, ly, 16.0, step.max(12.0), 4.0, 0x26FF_FFFF);
                    }
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    draw_text(9.0, act, Align::Center, if act { accent_on } else { 0xFFA6_ADC8 }, rail_x, ly, 16.0, step.max(12.0), s);
                }
            }
        }
        PopupKind::Wallpapers => {
            let center_x = (pw as f32) * 0.5;
            let step = 204.0f32;
            let total = st.wallpapers.len();
            let mut order: Vec<usize> = (0..total).collect();
            order.sort_by(|&a, &b| {
                let da = (a as f32 - st.wp_scroll_cur).abs();
                let db = (b as f32 - st.wp_scroll_cur).abs();
                db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
            });
            for idx in order {
                let diff = (idx as f32) - st.wp_scroll_cur;
                let focus = (1.0 - diff.abs()).clamp(0.0, 1.0);
                let cw = 188.0 + 36.0 * focus;
                let ch = 108.0 + 24.0 * focus;
                let cx = center_x + diff * step - cw * 0.5;
                if cx + cw < -10.0 || cx > (pw as f32) + 10.0 { continue; }
                let cy = 12.0 + (132.0 - ch) * 0.5;
                let hov = st.hover == idx as i32;
                let card_r = 12.0 + 2.0 * focus;
                if let Some(bmp) = st.wp_thumbs.get(&idx) {
                    draw_bmp_rounded(bmp, cx, cy, cw, ch, card_r, 1.0);
                } else {
                    fill_round(cx, cy, cw, ch, card_r, 0xFF1E_1F2E);
                }
                let is_spot = idx == st.wp_sel || focus > 0.6;
                let bcol = if is_spot { accent } else if hov { sec } else { 0x4C8A_90A8 };
                let bw_s = if is_spot { 2.0 } else if hov { 1.5 } else { 1.0 };
                stroke_round(cx + 0.5, cy + 0.5, cw - 1.0, ch - 1.0, card_r, bcol, bw_s);
            }
        }
        PopupKind::Calendar => {
            let mons = ["", "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
            let hdr = format!("{} {}", mons.get(st.view_month as usize).unwrap_or(&""), st.view_year);
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 180.0, 24.0, &hdr);
            fill_round(212.0, 12.0, 26.0, 24.0, 7.0, if st.hover == 50 { accent_soft } else { 0x18FF_FFFF });
            draw_icon(11.0, Align::Center, fg, 212.0, 12.0, 26.0, 24.0, "\u{E76B}");
            fill_round(244.0, 12.0, 26.0, 24.0, 7.0, if st.hover == 51 { accent_soft } else { 0x18FF_FFFF });
            draw_icon(11.0, Align::Center, fg, 244.0, 12.0, 26.0, 24.0, "\u{E76C}");

            for (di, dname) in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].iter().enumerate() {
                draw_text(10.5, false, Align::Center, sec, 16.0 + (di as f32) * 36.0, 46.0, 36.0, 20.0, dname);
            }
            let first_dow = zeller_dow(st.view_year, st.view_month, 1);
            let dim = days_in_month(st.view_year, st.view_month);
            for d in 1..=dim {
                let cell = first_dow + d - 1;
                let row = cell / 7;
                let col = cell % 7;
                let cx = 16.0 + (col as f32) * 36.0;
                let cy = 70.0 + (row as f32) * 31.0;
                let is_today = st.view_year == st.year && st.view_month == st.month && d == st.day;
                if is_today { fill_circle(cx + 18.0, cy + 15.0, 13.0, accent); }
                draw_text(11.5, is_today, Align::Center, if is_today { accent_on } else { fg }, cx, cy, 36.0, 30.0, &format!("{}", d));
            }
        }
        PopupKind::Media => {
            let art = st.media_art.sync_from(st.media);
            let src_hdr = if st.media.source_app.is_empty() { "Media Player".to_string() } else { format!("{} • {}", st.media.source_app, if st.media.playing { "Playing" } else { "Paused" }) };
            draw_text(12.0, true, Align::Left, accent, 16.0, 12.0, 260.0, 20.0, &src_hdr);
            if let Some(bmp) = art {
                draw_bmp_rounded(bmp, 16.0, 40.0, 74.0, 74.0, 12.0, 1.0);
                stroke_round(16.0, 40.0, 74.0, 74.0, 12.0, 0x5500_0000 | pal.primary, 1.0);
            } else {
                fill_round(16.0, 40.0, 74.0, 74.0, 12.0, 0x2400_0000 | pal.primary);
                draw_icon(24.0, Align::Center, accent, 16.0, 40.0, 74.0, 74.0, "\u{E8D6}");
            }
            let title = if st.media.title.is_empty() { "No active media" } else { &st.media.title };
            let artist = if st.media.artist.is_empty() { "Play music in Spotify / Browser" } else { &st.media.artist };
            draw_text(13.0, true, Align::Left, fg, 102.0, 44.0, (pw - 118) as f32, 24.0, title);
            draw_text(11.0, false, Align::Left, 0xFFA6_ADC8, 102.0, 70.0, (pw - 118) as f32, 20.0, artist);
            if !st.media.album.is_empty() {
                draw_text(10.0, false, Align::Left, sec, 102.0, 92.0, (pw - 118) as f32, 18.0, &st.media.album);
            }

            let bw3 = ((pw - 44) as f32) / 3.0;
            let play_ico = if st.media.playing { "\u{E769}" } else { "\u{E768}" };
            let btns = [("\u{E892}", "Prev"), (play_ico, if st.media.playing { "Pause" } else { "Play" }), ("\u{E893}", "Next")];
            for (i, (ico, _)) in btns.iter().enumerate() {
                let bx = 16.0 + (i as f32) * (bw3 + 6.0);
                let hov = st.hover == i as i32;
                let primary_btn = i == 1;
                fill_round(bx, 126.0, bw3, 36.0, 10.0, if hov { accent } else if primary_btn { accent_soft } else { 0x18FF_FFFF });
                draw_icon(14.0, Align::Center, if hov { accent_on } else if primary_btn { accent } else { fg }, bx, 126.0, bw3, 36.0, ico);
            }
        }
        PopupKind::Volume => {
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 160.0, 22.0, "Audio Output");
            let vstr = if st.vol_muted { "Muted".to_string() } else { format!("{}%", st.vol_pct) };
            draw_text(12.0, true, Align::Right, fg, 180.0, 12.0, 84.0, 22.0, &vstr);
            fill_round(16.0, 48.0, 30.0, 30.0, 8.0, if st.hover == 10 { accent_soft } else { 0x18FF_FFFF });
            draw_icon(13.0, Align::Center, if st.vol_muted { 0xFFF3_8BA8 } else { accent }, 16.0, 48.0, 30.0, 30.0, if st.vol_muted { "\u{E74F}" } else { "\u{E995}" });
            let sx = 54.0f32;
            let sw = (pw - 70) as f32;
            fill_round(sx, 59.0, sw, 8.0, 4.0, 0x33FF_FFFF);
            let fw = (sw * (st.vol_pct as f32 / 100.0)).max(6.0);
            fill_round(sx, 59.0, fw, 8.0, 4.0, accent);
            fill_circle(sx + fw, 63.0, 7.5, fg);
        }
        PopupKind::Wifi => {
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 150.0, 22.0, "Wi-Fi");
            let r_hov = st.hover == 92;
            let r_bg = if st.wifi_radio_on { if r_hov { accent } else { accent_soft } } else if r_hov { 0x2AFF_FFFF } else { 0x18FF_FFFF };
            let r_fg = if st.wifi_radio_on && r_hov { accent_on } else if st.wifi_radio_on { accent } else { 0xFFF3_8BA8 };
            fill_round((pw - 134) as f32, 11.0, 48.0, 24.0, 7.0, r_bg);
            draw_text(10.5, true, Align::Center, r_fg, (pw - 134) as f32, 11.0, 48.0, 24.0, if st.wifi_radio_on { "On" } else { "Off" });

            fill_round((pw - 80) as f32, 11.0, 64.0, 24.0, 7.0, if st.hover == 91 { accent_soft } else { 0x18FF_FFFF });
            draw_text(10.5, false, Align::Center, fg, (pw - 80) as f32, 11.0, 64.0, 24.0, "Scan");

            let (status, st_col) = if !st.wifi_status.is_empty() {
                (st.wifi_status.to_string(), 0xFFF9_E2AF)
            } else if !st.wifi_radio_on {
                ("Wi-Fi radio is off".to_string(), 0xFFF3_8BA8)
            } else if st.wifi_connected {
                (format!("Connected: {} ({}%)", st.wifi_ssid, st.wifi_sig), 0xFFA6_E3A1)
            } else {
                ("Disconnected — click a network".to_string(), 0xFFA6_ADC8)
            };
            draw_text(10.5, false, Align::Left, st_col, 16.0, 40.0, (pw - 32) as f32, 18.0, &status);

            if let Some(target_ssid) = st.wifi_auth_ssid {
                draw_text(11.5, true, Align::Left, fg, 16.0, 66.0, (pw - 32) as f32, 20.0, &format!("Enter password for \"{}\"", target_ssid));
                fill_round(16.0, 92.0, (pw - 32) as f32, 34.0, 9.0, 0xCC18_1926);
                stroke_round(16.0, 92.0, (pw - 32) as f32, 34.0, 9.0, 0x9900_0000 | accent, 1.15);
                let shown: String = if st.wifi_auth_reveal {
                    st.wifi_auth_pass.to_string()
                } else {
                    "\u{2022}".repeat(st.wifi_auth_pass.chars().count())
                };
                if shown.is_empty() {
                    draw_text(11.5, false, Align::Left, 0xFF7F_849C, 24.0, 92.0, (pw - 96) as f32, 34.0, "Type passphrase or Ctrl+V...");
                } else {
                    draw_text(11.5, false, Align::Left, fg, 24.0, 92.0, (pw - 96) as f32, 34.0, &format!("{}|", shown));
                }
                fill_round((pw - 76) as f32, 97.0, 52.0, 24.0, 6.0, if st.hover == 94 { accent_soft } else { 0x1CFF_FFFF });
                draw_text(10.0, false, Align::Center, sec, (pw - 76) as f32, 97.0, 52.0, 24.0, if st.wifi_auth_reveal { "Hide" } else { "Show" });

                let bw2 = ((pw - 42) as f32) * 0.5;
                fill_round(16.0, 142.0, bw2, 34.0, 9.0, if st.hover == 96 { 0x2EFF_FFFF } else { 0x18FF_FFFF });
                draw_text(11.5, false, Align::Center, fg, 16.0, 142.0, bw2, 34.0, "Cancel");

                let cx0 = 16.0 + bw2 + 10.0;
                fill_round(cx0, 142.0, bw2, 34.0, 9.0, if st.hover == 95 { accent } else { accent_soft });
                draw_text(11.5, true, Align::Center, if st.hover == 95 { accent_on } else { accent }, cx0, 142.0, bw2, 34.0, "Connect");
            } else {
                if !st.wifi_radio_on {
                    draw_text(11.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 74.0, (pw - 32) as f32, 26.0, "Click On above to enable Wi-Fi");
                } else if st.wifi_nets.is_empty() {
                    draw_text(11.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 74.0, (pw - 32) as f32, 26.0, "No networks reported (click Scan)");
                } else {
                    for (ni, net) in st.wifi_nets.iter().take(6).enumerate() {
                        let ry = 66.0 + (ni as f32) * 34.0;
                        let hov = st.hover == ni as i32;
                        let can_forget = net.saved || net.connected;
                        let row_w = if can_forget { (pw - 84) as f32 } else { (pw - 24) as f32 };
                        if net.connected || hov {
                            fill_round(12.0, ry, row_w, 30.0, 8.0, if net.connected { if hov { 0x35F3_8BA8 } else { accent_soft } } else { 0x22FF_FFFF });
                            if net.connected {
                                fill_round(14.0, ry + 7.0, 3.0, 16.0, 1.5, if hov { 0xFFF3_8BA8 } else { accent });
                            }
                        }
                        draw_icon(11.5, Align::Center, if net.connected { accent } else { sec }, 20.0, ry, 20.0, 30.0, if net.secured { "\u{E72E}" } else { "\u{E701}" });
                        let name_w = if can_forget { (pw - 202) as f32 } else { (pw - 138) as f32 };
                        draw_text(11.5, net.connected, Align::Left, fg, 44.0, ry, name_w, 30.0, &net.ssid);
                        let badge = submenu_action_label(net.connected, hov, net.saved || !net.secured, net.signal, false);
                        let bcol = if net.connected {
                            if hov { 0xFFF3_8BA8 } else { accent }
                        } else if hov {
                            if net.saved || !net.secured { 0xFFA6_E3A1 } else { accent }
                        } else {
                            0xFFA6_ADC8
                        };
                        let badge_x = if can_forget { (pw - 150) as f32 } else { (pw - 98) as f32 };
                        let badge_w = if can_forget { 68.0 } else { 76.0 };
                        draw_text(9.8, hov, Align::Right, bcol, badge_x, ry, badge_w, 30.0, &badge);
                        if can_forget {
                            let fkey = format!("wifi:{}", net.ssid);
                            let armed = st.forget_key == Some(fkey.as_str());
                            let fhov = st.hover == 300 + ni as i32;
                            let fbg = if armed { 0xFFF3_8BA8 } else if fhov { 0x35F3_8BA8 } else { 0x18FF_FFFF };
                            let ffg = if armed { 0xFF1E_1E2E } else if fhov { 0xFFF3_8BA8 } else { 0xFFA6_ADC8 };
                            fill_round((pw - 64) as f32, ry + 4.0, 50.0, 22.0, 6.0, fbg);
                            draw_text(9.5, armed || fhov, Align::Center, ffg, (pw - 64) as f32, ry + 4.0, 50.0, 22.0, if armed { "Sure?" } else { "Forget" });
                        }
                    }
                }
                let fy = (ph - 40) as f32;
                fill_round(16.0, fy, (pw - 32) as f32, 26.0, 8.0, if st.hover == 91 { accent_soft } else { 0x18FF_FFFF });
                draw_text(10.5, false, Align::Center, sec, 16.0, fy, (pw - 32) as f32, 26.0, "Scan / Refresh Networks");
            }
        }
        PopupKind::Bluetooth => {
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 150.0, 22.0, "Bluetooth");
            let r_hov = st.hover == 92;
            let r_bg = if st.bt_radio_on { if r_hov { accent } else { accent_soft } } else if r_hov { 0x2AFF_FFFF } else { 0x18FF_FFFF };
            let r_fg = if st.bt_radio_on && r_hov { accent_on } else if st.bt_radio_on { accent } else { 0xFFF3_8BA8 };
            fill_round((pw - 148) as f32, 11.0, 48.0, 24.0, 7.0, r_bg);
            draw_text(10.5, true, Align::Center, r_fg, (pw - 148) as f32, 11.0, 48.0, 24.0, if st.bt_radio_on { "On" } else { "Off" });

            fill_round((pw - 94) as f32, 11.0, 78.0, 24.0, 7.0, if st.hover == 91 { accent_soft } else { 0x18FF_FFFF });
            draw_text(10.5, false, Align::Center, fg, (pw - 94) as f32, 11.0, 78.0, 24.0, if st.bt_scanning { "Scanning..." } else { "Scan New" });

            let (status, st_col) = if !st.bt_status.is_empty() {
                (st.bt_status.to_string(), 0xFFF9_E2AF)
            } else if !st.bt_radio_on {
                ("Bluetooth radio is off".to_string(), 0xFFF3_8BA8)
            } else {
                let conn_cnt = st.bt_devs.iter().filter(|d| d.connected).count();
                if conn_cnt > 0 {
                    (format!("{} device(s) connected — click to toggle", conn_cnt), 0xFFA6_E3A1)
                } else {
                    ("Click paired device or Scan New below".to_string(), 0xFFA6_ADC8)
                }
            };
            draw_text(10.5, false, Align::Left, st_col, 16.0, 40.0, (pw - 32) as f32, 18.0, &status);

            if !st.bt_radio_on {
                draw_text(11.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 72.0, (pw - 32) as f32, 28.0, "Click On above to enable Bluetooth");
            } else if st.bt_devs.is_empty() && st.bt_nearby.is_empty() {
                draw_text(11.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 72.0, (pw - 32) as f32, 28.0, "No paired devices — click Scan New to pair");
            } else {
                let p_count = st.bt_devs.len().min(6);
                if st.bt_devs.is_empty() {
                    draw_text(11.0, false, Align::Left, 0xFFA6_ADC8, 16.0, 70.0, (pw - 32) as f32, 26.0, "No paired devices yet");
                } else {
                    for (bi, dev) in st.bt_devs.iter().take(6).enumerate() {
                        let ry = 66.0 + (bi as f32) * 36.0;
                        let hov = st.hover == bi as i32;
                        let row_w = (pw - 84) as f32;
                        if dev.connected || hov {
                            fill_round(12.0, ry, row_w, 32.0, 8.0, if dev.connected { if hov { 0x35F3_8BA8 } else { accent_soft } } else { 0x20FF_FFFF });
                            if dev.connected {
                                fill_round(14.0, ry + 8.0, 3.0, 16.0, 1.5, if hov { 0xFFF3_8BA8 } else { accent });
                            }
                        }
                        draw_icon(12.5, Align::Center, if dev.connected { accent } else { sec }, 20.0, ry, 22.0, 32.0, "\u{E702}");
                        let label = if dev.is_ble { format!("{} [BLE]", dev.name) } else { dev.name.clone() };
                        draw_text(11.0, dev.connected, Align::Left, fg, 46.0, ry, (pw - 204) as f32, 32.0, &label);
                        let badge = submenu_action_label(dev.connected, hov, true, 0, true);
                        let bcol = if dev.connected {
                            if hov { 0xFFF3_8BA8 } else { 0xFFA6_E3A1 }
                        } else if hov {
                            0xFFA6_E3A1
                        } else {
                            0xFF8C_92AA
                        };
                        draw_text(9.8, hov, Align::Right, bcol, (pw - 150) as f32, ry, 68.0, 32.0, &badge);
                        let fkey = format!("bt:{}", dev.addr);
                        let armed = st.forget_key == Some(fkey.as_str());
                        let fhov = st.hover == 400 + bi as i32;
                        let fbg = if armed { 0xFFF3_8BA8 } else if fhov { 0x35F3_8BA8 } else { 0x18FF_FFFF };
                        let ffg = if armed { 0xFF1E_1E2E } else if fhov { 0xFFF3_8BA8 } else { 0xFFA6_ADC8 };
                        fill_round((pw - 64) as f32, ry + 5.0, 50.0, 22.0, 6.0, fbg);
                        draw_text(9.5, armed || fhov, Align::Center, ffg, (pw - 64) as f32, ry + 5.0, 50.0, 22.0, if armed { "Sure?" } else { "Forget" });
                    }
                }
                if !st.bt_nearby.is_empty() {
                    let nb_hdr_y = 66.0 + (p_count.max(1) as f32) * 36.0 + 4.0;
                    draw_text(10.5, true, Align::Left, sec, 16.0, nb_hdr_y, (pw - 32) as f32, 18.0, "Nearby Unpaired (Click to Pair)");
                    for (ni, nd) in st.bt_nearby.iter().take(4).enumerate() {
                        let ry = nb_hdr_y + 22.0 + (ni as f32) * 34.0;
                        let hov = st.hover == 200 + ni as i32;
                        fill_round(12.0, ry, (pw - 24) as f32, 30.0, 8.0, if hov { accent_soft } else { 0x12FF_FFFF });
                        draw_icon(11.5, Align::Center, tert, 18.0, ry, 20.0, 30.0, "\u{E710}");
                        let lbl = if nd.is_ble { format!("{} [BLE]", nd.name) } else { nd.name.clone() };
                        draw_text(11.0, hov, Align::Left, fg, 42.0, ry, (pw - 122) as f32, 30.0, &lbl);
                        draw_text(10.0, hov, Align::Right, if hov { accent } else { tert }, (pw - 86) as f32, ry, 66.0, 30.0, "Pair");
                    }
                }
            }
            let fy = (ph - 36) as f32;
            fill_round(16.0, fy, (pw - 32) as f32, 26.0, 8.0, if st.hover == 91 { accent_soft } else { 0x18FF_FFFF });
            draw_text(10.5, false, Align::Center, sec, 16.0, fy, (pw - 32) as f32, 26.0, if st.bt_scanning { "Scanning for nearby devices..." } else { "Discover & Pair New Devices" });
        }
        PopupKind::Tray => {
            let vis: Vec<&TrayItem> = st.tray_items.iter().filter(|it| !it.hidden).collect();
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 180.0, 22.0, &format!("System Tray ({})", vis.len()));
            fill_round((pw - 76) as f32, 11.0, 60.0, 24.0, 7.0, if st.hover == 90 { accent_soft } else { 0x18FF_FFFF });
            draw_text(10.5, false, Align::Center, fg, (pw - 76) as f32, 11.0, 60.0, 24.0, "Refresh");
            if vis.is_empty() {
                draw_text(11.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 52.0, (pw - 32) as f32, 26.0, "No active tray apps detected");
            } else {
                for (ti, it) in vis.iter().take(10).enumerate() {
                    let ry = 46.0 + (ti as f32) * 38.0;
                    let hov = st.hover == ti as i32;
                    fill_round(12.0, ry, (pw - 24) as f32, 34.0, 8.0, if hov { accent_soft } else { 0x10FF_FFFF });
                    let tkey = format!("tray:{:?}:{}", it.hwnd, it.uid);
                    if let Some(Some(bmp)) = st.icons.path_cache.get(&tkey) {
                        draw_bmp_rounded(bmp, 20.0, ry + 7.0, 20.0, 20.0, 4.0, 1.0);
                    } else if let Some(bmp) = st.icons.get_path_icon(&it.exe_path) {
                        draw_bmp_rounded(bmp, 20.0, ry + 7.0, 20.0, 20.0, 4.0, 1.0);
                    } else {
                        draw_icon(12.5, Align::Center, sec, 18.0, ry, 24.0, 34.0, "\u{E756}");
                    }
                    draw_text(11.5, hov, Align::Left, if hov { accent } else { fg }, 48.0, ry, (pw - 104) as f32, 34.0, &it.title);
                    draw_text(10.0, false, Align::Right, if hov { accent } else { 0xFF8C_92AA }, (pw - 58) as f32, ry, 38.0, 34.0, if hov { "L / R" } else { "\u{22EE}" });
                }
            }
        }
        PopupKind::ControlCenter => {
            // Header: Control Center title + subtle System Health button (tab 0 only).
            if st.cc_tab == 0 {
                draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 180.0, 22.0, "Control Center");
                let h_has = st.health.has_active_fault();
                let h_hov = st.hover == 130;
                fill_round((pw - 110) as f32, 11.0, 94.0, 22.0, 7.0, if h_hov { accent_soft } else if h_has { 0x2AF9_E2AF } else { 0x18FF_FFFF });
                if h_has {
                    fill_circle((pw - 99) as f32, 22.0, 3.5, 0xFFF9_E2AF);
                } else {
                    fill_circle((pw - 99) as f32, 22.0, 3.5, 0xFFA6_E3A1);
                }
                draw_text(9.8, h_hov || h_has, Align::Left, if h_has { 0xFFF9_E2AF } else if h_hov { accent } else { fg }, (pw - 91) as f32, 11.0, 72.0, 22.0, "Health");
            }

            // T / B / L / R segmented pill (bar position) — hidden in the output picker tab
            if st.cc_tab == 0 {
                draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 16.0, 40.0, 100.0, 18.0, "Bar Position");
                let edges = [("T", BarPos::Top), ("B", BarPos::Bottom), ("L", BarPos::Left), ("R", BarPos::Right)];
                let epw = ((pw - 48) as f32) / 4.0;
                for (ei, (lbl, pos)) in edges.iter().enumerate() {
                    let ex = 16.0 + (ei as f32) * (epw + 4.0);
                    let act = st.cfg.position == *pos;
                    let hov = st.hover == (110 + ei as i32);
                    fill_round(ex, 58.0, epw, 28.0, 10.0, if act { accent } else if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                    draw_text(10.5, true, Align::Center, if act { accent_on } else if hov { accent } else { fg }, ex, 58.0, epw, 28.0, lbl);
                }
            }

            let qt_start_y = 96.0;
            let qt_h = 36.0;

            // Quick-toggle grid (2 rows x 4 cols) — hidden in the output picker tab
            if st.cc_tab == 0 {
            let qt_w = ((pw - 44) as f32) / 4.0;
            // Caffeine tile label with countdown readout when a timer is running.
            let caffeine_lbl = if st.caffeine_state != 0 {
                let remaining = if st.caffeine_state == 4 {
                    None
                } else {
                    let left = st.caffeine_deadline_ms - qpc_now_ms();
                    if left > 0.0 { Some((left / 60000.0).ceil() as u32) } else { None }
                };
                match remaining {
                    Some(m) if m > 0 => format!("Caff {m}m"),
                    Some(_) => "Caffeine".to_string(),
                    None => "Caff ∞".to_string(),
                }
            } else { "Caffeine".to_string() };
            let bt_lit = st.bt_radio_on || st.bt_connected_cnt > 0;
            let qt_toggles = [
                ("\u{E701}", "Wi-Fi", st.wifi_radio_on, 101),
                ("\u{E702}", "Bluetooth", bt_lit, 102),
                ("\u{E709}", "Airplane", st.airplane_mode, 103),
                ("\u{E823}", caffeine_lbl.as_str(), st.caffeine_state != 0, 104),
                ("\u{E708}", "DND", st.dnd_enabled, 105),
                ("\u{E706}", "Eye Care", st.eye_warm, 106),
                ("\u{E945}", if st.high_perf { "Perf" } else { "Balanced" }, st.high_perf, 107),
                ("\u{E713}", "Settings", false, 108),
            ];
            for (ti, (ico, lbl, active, hov_base)) in qt_toggles.iter().enumerate() {
                let tx = 16.0 + ((ti % 4) as f32) * (qt_w + 4.0);
                let ty = qt_start_y + ((ti / 4) as f32) * (qt_h + 8.0);
                let hov = st.hover == *hov_base as i32;
                let on = *active;
                fill_round(tx, ty, qt_w, qt_h, 10.0, if on { accent } else if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                draw_icon(12.0, Align::Center, if on { accent_on } else if hov { accent } else { fg }, tx + 5.0, ty, 18.0, qt_h, ico);
                draw_text(10.0, on, Align::Left, if on { accent_on } else if hov { fg } else { 0xFFD0_D5E6 }, tx + 24.0, ty, qt_w - 28.0, qt_h, lbl);
            }
            }

            // Volume slider (cc_tab 0) / Output Device Picker (cc_tab 1) / System Health (cc_tab 2)
            let sw = (pw - 32) as f32;
            let pwf = pw as f32;
            let lay = cc_tab0_layout();
            if st.cc_tab == 2 {
                let (back_r, title_r, ref_r) = output_picker_header_rects(pw);
                let back_hov = st.hover == 149;
                fill_round(back_r.0, back_r.1, back_r.2, back_r.3, 8.0, if back_hov { accent } else { 0x18FF_FFFF });
                draw_icon(11.0, Align::Center, if back_hov { accent_on } else { fg }, back_r.0 + 4.0, back_r.1, 16.0, back_r.3, "\u{E72B}");
                draw_text(10.5, true, Align::Left, if back_hov { accent_on } else { fg }, back_r.0 + 22.0, back_r.1, back_r.2 - 26.0, back_r.3, "Back");
                draw_text(13.0, true, Align::Left, accent, title_r.0, title_r.1, title_r.2, title_r.3, "System Health");
                let scan_hov = st.hover == 160;
                fill_round(ref_r.0 - 8.0, ref_r.1, ref_r.2 + 8.0, ref_r.3, 8.0, if scan_hov { accent_soft } else { 0x18FF_FFFF });
                draw_text(9.8, scan_hov, Align::Center, if scan_hov { accent } else { fg }, ref_r.0 - 8.0, ref_r.1, ref_r.2 + 8.0, ref_r.3, "Scan Now");

                for (si, sub) in st.health.subsystems.iter().enumerate() {
                    let ry = 48.0 + (si as f32) * 46.0;
                    let dot_col = match sub.severity {
                        crate::health::FaultSeverity::Ok => 0xFFA6_E3A1,
                        crate::health::FaultSeverity::Recovered => 0xFF89_B4FA,
                        crate::health::FaultSeverity::Warning => 0xFFF9_E2AF,
                        crate::health::FaultSeverity::NeedsElevation => 0xFFFAB387,
                        crate::health::FaultSeverity::UserActionRequired => 0xFFF3_8BA8,
                        crate::health::FaultSeverity::Critical => 0xFFF3_8BA8,
                    };
                    fill_round(16.0, ry, (pw - 32) as f32, 40.0, 9.0, 0x14FF_FFFF);
                    fill_circle(28.0, ry + 20.0, 4.0, dot_col);
                    draw_text(10.8, true, Align::Left, fg, 40.0, ry + 4.0, (pw - 132) as f32, 16.0, sub.title);
                    if !sub.last_recovery_ts.is_empty() {
                        draw_text(9.0, false, Align::Right, 0xFF8C_92AA, (pw - 110) as f32, ry + 4.0, 86.0, 16.0, &format!("Fixed {}", sub.last_recovery_ts));
                    } else if !sub.last_error_code.is_empty() {
                        draw_text(9.0, true, Align::Right, dot_col, (pw - 110) as f32, ry + 4.0, 86.0, 16.0, &sub.last_error_code);
                    }
                    draw_text(9.6, false, Align::Left, 0xFFA6_ADC8, 40.0, ry + 21.0, (pw - 64) as f32, 15.0, &sub.status_text);
                }

                let active_issues: Vec<(usize, &crate::health::HealthIssue)> = st
                    .health
                    .issues
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| !i.dismissed && i.severity.is_active_fault())
                    .take(3)
                    .collect();
                let mut fy = 284.0f32;
                if !active_issues.is_empty() {
                    draw_text(9.8, true, Align::Left, 0xFFF9_E2AF, 16.0, fy, (pw - 32) as f32, 16.0, "Actionable Issues");
                    fy += 20.0;
                    for (vis_i, (_raw_i, iss)) in active_issues.iter().enumerate() {
                        let ry = fy + (vis_i as f32) * 30.0;
                        fill_round(16.0, ry, (pw - 32) as f32, 26.0, 7.0, 0x22F9_E2AF);
                        let has_btn = !matches!(iss.action, crate::health::RepairAction::None);
                        let txt_w = if has_btn { (pw - 200) as f32 } else { (pw - 108) as f32 };
                        draw_text(9.5, false, Align::Left, fg, 24.0, ry, txt_w, 26.0, &iss.summary);
                        if has_btn {
                            let lbl = match iss.action {
                                crate::health::RepairAction::Device { .. } | crate::health::RepairAction::ServiceBundle { .. } => "Repair (Admin)",
                                _ => "Fix",
                            };
                            let rhov = st.hover == (170 + vis_i as i32);
                            fill_round((pw - 170) as f32, ry + 3.0, 92.0, 20.0, 5.0, if rhov { accent } else { accent_soft });
                            draw_text(9.0, true, Align::Center, if rhov { accent_on } else { accent }, (pw - 170) as f32, ry + 3.0, 92.0, 20.0, lbl);
                        }
                        let dhov = st.hover == (180 + vis_i as i32);
                        fill_round((pw - 72) as f32, ry + 3.0, 52.0, 20.0, 5.0, if dhov { 0x35FF_FFFF } else { 0x18FF_FFFF });
                        draw_text(9.0, dhov, Align::Center, 0xFFA6_ADC8, (pw - 72) as f32, ry + 3.0, 52.0, 20.0, "Dismiss");
                    }
                }
                let by = (ph - 36) as f32;
                let r_hov = st.hover == 161;
                fill_round(16.0, by, 130.0, 26.0, 7.0, if r_hov { accent } else { 0x18FF_FFFF });
                draw_text(9.8, r_hov, Align::Center, if r_hov { accent_on } else { fg }, 16.0, by, 130.0, 26.0, "Reset Hotkeys");
                let scan_lbl = if st.health.last_scan_ms > 0.0 {
                    format!("Scan: {:.0}ms", st.health.last_scan_ms)
                } else {
                    "Ready".to_string()
                };
                draw_text(9.5, false, Align::Right, 0xFF8C_92AA, 160.0, by, (pw - 176) as f32, 26.0, &scan_lbl);
            } else if st.cc_tab == 1 {
                // Non-overlapping <- Back button, Output Device title, and Refresh button.
                let (back_r, title_r, ref_r) = output_picker_header_rects(pw);
                let back_hov = st.hover == 149;
                fill_round(back_r.0, back_r.1, back_r.2, back_r.3, 8.0, if back_hov { accent } else { 0x18FF_FFFF });
                draw_icon(11.0, Align::Center, if back_hov { accent_on } else { fg }, back_r.0 + 4.0, back_r.1, 16.0, back_r.3, "\u{E72B}");
                draw_text(10.5, true, Align::Left, if back_hov { accent_on } else { fg }, back_r.0 + 22.0, back_r.1, back_r.2 - 26.0, back_r.3, "Back");
                draw_text(13.0, true, Align::Left, accent, title_r.0, title_r.1, title_r.2, title_r.3, "Output Device");
                let ref_hov = st.hover == 148;
                fill_round(ref_r.0, ref_r.1, ref_r.2, ref_r.3, 8.0, if ref_hov { accent_soft } else { 0x18FF_FFFF });
                draw_text(10.0, false, Align::Center, if ref_hov { accent } else { fg }, ref_r.0, ref_r.1, ref_r.2, ref_r.3, "Refresh");
                let mut list_top = 52.0f32;
                if st.bt_mismatch {
                    fill_round(16.0, 46.0, (pw - 32) as f32, 26.0, 8.0, 0x33F9_E2AF);
                    draw_text(10.0, true, Align::Left, 0xFFF9_E2AF, 24.0, 46.0, (pw - 48) as f32, 26.0, "Bluetooth connected — click below to switch audio");
                    list_top = 80.0;
                }
                let devs = st.output_devices;
                if devs.is_empty() {
                    draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 16.0, list_top + 4.0, (pw - 32) as f32, 22.0, "No output devices found");
                } else {
                    for (di, (_id, name, is_default)) in devs.iter().enumerate() {
                        let ry = list_top + (di as f32) * 42.0;
                        if ry + 34.0 > (ph as f32 - 10.0) { break; }
                        let hov = st.hover == 150 + di as i32;
                        let on = *is_default;
                        fill_round(16.0, ry, (pw - 32) as f32, 34.0, 8.0, if on { accent } else if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                        draw_icon(12.5, Align::Center, if on { accent_on } else if hov { fg } else { sec }, 22.0, ry, 24.0, 34.0, "\u{E7F5}");
                        draw_text(10.5, on, Align::Left, if on { accent_on } else if hov { fg } else { 0xFFD0_D5E6 }, 52.0, ry, (pw - 96) as f32, 34.0, name);
                        if on { fill_circle(pwf - 28.0, ry + 17.0, 5.0, accent_on); }
                    }
                }
            } else {
                let def_name = st.output_devices
                    .iter()
                    .find(|(_, _, d)| *d)
                    .or_else(|| st.output_devices.first())
                    .map(|(_, n, _)| n.as_str())
                    .unwrap_or("No output device");
                draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 16.0, lay.vol_hdr_y, 120.0, 18.0, "Audio Output");
                draw_text(10.5, true, Align::Right, accent, pwf - 66.0, lay.vol_hdr_y, 50.0, 18.0, &if st.vol_muted { "muted".to_string() } else { format!("{}%", st.vol_pct) });
                // Dedicated friendly output device name line (auto-elided with ellipsis via DWrite).
                draw_text(10.5, true, Align::Left, fg, 16.0, lay.vol_dev_y, (pw - 32) as f32, 16.0, def_name);
                // Clickable volume/mute icon (hover id 109)
                let mute_hov = st.hover == 109;
                fill_round(16.0, lay.vol_ctrl_y, 22.0, 20.0, 6.0, if st.vol_muted { 0x3AF3_8BA8 } else if mute_hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                let vol_ico = if st.vol_muted { "\u{E74F}" } else if st.vol_pct >= 66 { "\u{E995}" } else if st.vol_pct >= 25 { "\u{E994}" } else { "\u{E993}" };
                draw_icon(11.5, Align::Center, if st.vol_muted { 0xFFF3_8BA8 } else { fg }, 16.0, lay.vol_ctrl_y, 22.0, 20.0, vol_ico);
                let sl_x = 44.0;
                let sl_w = (pw - 88) as f32;
                fill_round(sl_x, lay.vol_ctrl_y + 6.0, sl_w, 8.0, 4.0, 0x30FF_FFFF);
                let vw = (sl_w * (st.vol_pct as f32 / 100.0)).max(6.0);
                fill_round(sl_x, lay.vol_ctrl_y + 6.0, vw, 8.0, 4.0, if st.vol_muted { 0xFFF3_8BA8 } else { accent });
                fill_circle(sl_x + vw, lay.vol_ctrl_y + 10.0, 7.0, fg);
                let vol_chevron = "\u{E72A}";
                fill_round(pwf - 36.0, lay.vol_ctrl_y, 20.0, 20.0, 10.0, if st.hover == 100 { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                draw_icon(10.5, Align::Center, fg, pwf - 36.0, lay.vol_ctrl_y, 20.0, 20.0, vol_chevron);
                // Dedicated Airplane / radio status row with vertical gap above Brightness.
                if !st.airplane_status.is_empty() {
                    let sh = st.hover == 125;
                    fill_round(16.0, lay.status_y, (pw - 32) as f32, lay.status_h, 6.0, if sh { 0x3AF9_E2AF } else { 0x1CF9_E2AF });
                    draw_text(9.8, sh, Align::Left, 0xFFF9_E2AF, 22.0, lay.status_y, (pw - 44) as f32, lay.status_h, st.airplane_status);
                }
            }

            // Brightness slider (cc_tab 0)
            if st.cc_tab == 0 {
                let by = lay.bright_y;
                let br = st.bright_pct.unwrap_or(100);
                draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 16.0, by, 120.0, 18.0, "Brightness");
                draw_text(10.5, true, Align::Right, tert, pwf - 66.0, by, 50.0, 18.0, &format!("{}%", br));
                fill_round(16.0, lay.bright_slider_y, sw, 8.0, 4.0, 0x30FF_FFFF);
                let bw_f = (sw * (br as f32 / 100.0)).max(6.0);
                fill_round(16.0, lay.bright_slider_y, bw_f, 8.0, 4.0, tert);
                fill_circle(16.0 + bw_f, lay.bright_slider_y + 4.0, 7.0, fg);
            }

            let qol_y = lay.qol_y;
            // QoL chips row (1x4, no duplicates with the 2x4 toggle grid) — hidden on picker tab
            if st.cc_tab == 0 {
                let qol_w = ((pw - 44) as f32) / 4.0;
                let qol_items = [
                    (if st.mic_muted { "\u{E74F}" } else { "\u{E720}" }, "Mic Mute", st.mic_muted, 201),
                    ("\u{E7F4}", "Display", false, 203),
                    ("\u{E71A}", "Snip", false, 204),
                    ("\u{E762}", "Run", false, 205),
                ];
                for (qi, (ico, lbl, active, hov_base)) in qol_items.iter().enumerate() {
                    let tx = 16.0 + (qi as f32) * (qol_w + 4.0);
                    let ty = qol_y;
                    let hov = st.hover == *hov_base as i32;
                    let on = *active;
                    fill_round(tx, ty, qol_w, 30.0, 8.0, if on { accent } else if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                    draw_icon(11.0, Align::Center, if on { accent_on } else if hov { accent } else { fg }, tx + 6.0, ty, 16.0, 30.0, ico);
                    draw_text(10.0, on || hov, Align::Left, if on { accent_on } else if hov { fg } else { 0xFFD0_D5E6 }, tx + 25.0, ty, qol_w - 29.0, 30.0, lbl);
                }
            }

            // SMTC Media Card (cc_tab 0)
            let smtc_y = lay.smtc_y;
            if st.cc_tab == 0 {
                fill_round(16.0, smtc_y, (pw - 32) as f32, 96.0, 12.0, 0x18FF_FFFF);
                stroke_round(16.0, smtc_y, (pw - 32) as f32, 96.0, 12.0, 0x26FF_FFFF, 0.8);
                let art = st.media_art.sync_from(st.media);
                if let Some(bmp) = art {
                    draw_bmp_rounded(bmp, 24.0, smtc_y + 18.0, 56.0, 60.0, 10.0, 1.0);
                    stroke_round(24.0, smtc_y + 18.0, 56.0, 60.0, 10.0, 0x5500_0000 | pal.primary, 1.0);
                } else {
                    fill_round(24.0, smtc_y + 18.0, 56.0, 60.0, 10.0, 0x2400_0000 | pal.primary);
                    draw_icon(20.0, Align::Center, accent, 24.0, smtc_y + 18.0, 56.0, 60.0, "\u{E8D6}");
                }
                let mtitle = if !st.media.title.is_empty() { st.media.title.as_str() } else { "No active music" };
                let martist = if !st.media.artist.is_empty() {
                    st.media.artist.as_str()
                } else if !st.media.source_app.is_empty() {
                    st.media.source_app.as_str()
                } else {
                    "Play media to show cover art"
                };
                draw_text(12.0, true, Align::Left, fg, 90.0, smtc_y + 20.0, (pw - 130) as f32, 20.0, mtitle);
                draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 90.0, smtc_y + 42.0, (pw - 130) as f32, 18.0, martist);

                let play_ico = if st.media.playing { "\u{E769}" } else { "\u{E768}" };
                let smtc_btn_y = lay.smtc_btn_y;
                for (mi, ico) in ["\u{E892}", play_ico, "\u{E893}"].iter().enumerate() {
                    let bx = 90.0 + (mi as f32) * 38.0;
                    let hov = st.hover == (220 + mi as i32);
                    fill_round(bx, smtc_btn_y, 28.0, 28.0, 8.0, if hov { accent } else if mi == 1 { accent_soft } else { 0x18FF_FFFF });
                    draw_icon(12.0, Align::Center, if hov { accent_on } else if mi == 1 { accent } else { fg }, bx, smtc_btn_y, 28.0, 28.0, ico);
                }
            }

            // Stats row (CPU, RAM, Battery) — tab 0 only (keeps tab 1 compact).
            if st.cc_tab == 0 {
                let stats_y = lay.stats_y;
                let sw3 = ((pw - 48) as f32) / 3.0;
                let cpu = st.cpu_pct;
                let ram = st.ram_pct;
                let batt = st.batt_pct;
                let stats = [
                    ("\u{E7EA}", "CPU", cpu, 301),
                    ("\u{E7EC}", "RAM", ram, 302),
                    ("\u{E777}", "Batt", batt, 303),
                ];
                for (si, (ico, lbl, val, hov_base)) in stats.iter().enumerate() {
                    let sx = 16.0 + (si as f32) * (sw3 + 4.0);
                    let hov = st.hover == *hov_base as i32;
                    fill_round(sx, stats_y, sw3, 32.0, 8.0, if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                    draw_icon(12.0, Align::Center, sec, sx + 6.0, stats_y, 18.0, 32.0, ico);
                    draw_text(10.5, true, Align::Left, fg, sx + 26.0, stats_y, sw3 - 64.0, 32.0, lbl);
                    draw_text(10.5, true, Align::Right, accent, sx + 4.0, stats_y, sw3 - 12.0, 32.0, &format!("{}%", val));
                }

                // Bottom row: quick actions — tab 0 only.
                let bottom_y = lay.bottom_y;
                let qb_w = ((pw - 48) as f32) / 3.0;
                for (qi, (ico, lbl, hov_base)) in [
                    ("\u{EC50}", "Files", 310),
                    ("\u{E71A}", "Wallpaper", 311),
                    ("\u{E790}", "Theme", 312),
                ].iter().enumerate() {
                    let qx = 16.0 + (qi as f32) * (qb_w + 4.0);
                    let hov = st.hover == *hov_base as i32;
                    fill_round(qx, bottom_y, qb_w, 28.0, 8.0, if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                    draw_icon(11.0, Align::Left, if hov { accent_on } else { fg }, qx + 8.0, bottom_y + 6.0, 16.0, 16.0, ico);
                    draw_text(10.0, true, Align::Left, if hov { accent_on } else { fg }, qx + 28.0, bottom_y + 6.0, qb_w - 40.0, 16.0, lbl);
                }
            }
        }
        PopupKind::Power => {
            draw_text(13.5, true, Align::Left, 0xFFF3_8BA8, 16.0, 12.0, 200.0, 24.0, "Session & Power");
            for (pi, (ico, lbl)) in [("\u{E72E}", "Lock Screen"), ("\u{F3B1}", "Sign Out"), ("\u{E708}", "Sleep PC"), ("\u{E777}", "Restart"), ("\u{E7E8}", "Shut Down")].iter().enumerate() {
                let ry = 46.0 + (pi as f32) * 34.0;
                let hov = st.hover == pi as i32;
                let dng = pi == 4;
                if hov { fill_round(12.0, ry, (pw - 24) as f32, 30.0, 8.0, if dng { 0x44F3_8BA8 } else { accent_soft }); }
                draw_icon(12.5, Align::Center, if dng { 0xFFF3_8BA8 } else { accent }, 18.0, ry, 24.0, 30.0, ico);
                draw_text(12.0, hov, Align::Left, if dng { 0xFFF3_8BA8 } else { fg }, 48.0, ry, 240.0, 30.0, lbl);
            }
        }
        PopupKind::TrayContextMenu => {
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 200.0, 22.0, "Tray Actions");
            let shell_actions = [
                ("Show Window", true),
                ("Restore / Minimize", true),
                ("", false), // separator
                ("Pin to Bar", true),
                ("Pin to Overflow", true),
                ("Open File Location", true),
                ("End Task", true),
            ];
            let mut yy = 44.0;
            for (si, (lbl, enabled)) in shell_actions.iter().enumerate() {
                if lbl.is_empty() {
                    fill_round(12.0, yy + 10.0, (pw - 24) as f32, 2.0, 1.0, 0x22FF_FFFF);
                    yy += 16.0;
                    continue;
                }
                let en = *enabled;
                let hov = st.hover == (1000 + si as i32);
                let act = hov && en;
                if act { fill_round(12.0, yy, (pw - 24) as f32, 30.0, 8.0, accent_soft); }
                draw_text(12.0, hov && en, Align::Left, if act { accent_on } else if en { fg } else { 0xFF6B_7380 }, 48.0, yy, (pw - 100) as f32, 30.0, lbl);
                yy += 34.0;
            }
            yy += 8.0;
            if !st.tray_menu_items.is_empty() {
                draw_text(12.0, false, Align::Left, 0xFFA6_ADC8, 16.0, yy, 120.0, 18.0, "Application Menu");
                yy += 26.0;
            }
            for (mi, item) in st.tray_menu_items.iter().enumerate() {
                if item.item_type == MenuItemType::Separator {
                    fill_round(12.0, yy + 10.0, (pw - 24) as f32, 2.0, 1.0, 0x22FF_FFFF);
                    yy += 16.0;
                    continue;
                }
                let hov = st.hover == (2000 + mi as i32);
                let en = item.enabled;
                let act = hov && en;
                if act { fill_round(12.0, yy, (pw - 24) as f32, 30.0, 8.0, accent_soft); }
                if item.submenu {
                    draw_text(12.0, hov && en, Align::Left, if act { accent_on } else if en { fg } else { 0xFF6B_7380 }, 48.0, yy, (pw - 120) as f32, 30.0, &item.text);
                    draw_text(10.0, false, Align::Right, sec, (pw - 30) as f32, yy, 16.0, 30.0, "\u{25BA}");
                } else {
                    draw_text(12.0, hov && en, Align::Left, if act { accent_on } else if en { fg } else { 0xFF6B_7380 }, 48.0, yy, (pw - 100) as f32, 30.0, &item.text);
                }
                yy += 34.0;
                if yy > (ph - 40) as f32 { break; }
            }
        }
        PopupKind::Run => {
            // Run dialog glassmorphic input
            fill_round(14.0, 14.0, (pw - 28) as f32, 42.0, 11.0, 0xFF1A_1B2B);
            stroke_round(14.0, 14.0, (pw - 28) as f32, 42.0, 11.0, accent, 1.2);
            draw_icon(13.5, Align::Center, accent, 22.0, 14.0, 24.0, 24.0, "\u{E762}");
            let disp = if st.run_query.is_empty() { "Type a command, path, or URL...".to_string() } else { format!("{}|", st.run_query) };
            let dcol = if st.run_query.is_empty() { 0xFF7D_8199 } else { fg };
            draw_text(12.5, false, Align::Left, dcol, 50.0, 14.0, (pw - 100) as f32, 24.0, &disp);

            if !st.run_error.is_empty() {
                draw_text(12.0, false, Align::Left, 0xFFF3_8BA8, 22.0, 56.0, (pw - 44) as f32, 20.0, st.run_error);
            }

            // MRU history
            if !st.run_mru.is_empty() {
                draw_text(12.0, false, Align::Left, 0xFFA6_ADC8, 22.0, 84.0, 100.0, 18.0, "Recent");
                let max_rows = 5;
                let rows = st.run_mru.iter().take(max_rows).enumerate();
                for (i, item) in rows {
                    let ry = 106.0 + (i as f32) * 26.0;
                    let hov = st.hover == (200 + i as i32);
                    if hov { fill_round(14.0, ry, (pw - 28) as f32, 22.0, 7.0, accent_soft); }
                    draw_text(12.0, hov, Align::Left, if hov { accent } else { fg }, 22.0, ry, (pw - 60) as f32, 22.0, item);
                }
            }
        }
        PopupKind::None => {}
    }
    surf.end();
}

#[cfg(test)]
mod tests {
    use super::{cc_tab0_layout, output_picker_header_rects, output_picker_height, submenu_action_label};

    #[test]
    fn output_picker_header_and_height_tests() {
        let (back, title, refresh) = output_picker_header_rects(390);
        // Back button must end strictly left of title start (zero overlap).
        assert!(back.0 + back.2 < title.0, "back overlaps title: {:?} vs {:?}", back, title);
        // Title must end strictly left of Refresh button start (zero overlap).
        assert!(title.0 + title.2 < refresh.0, "title overlaps refresh: {:?} vs {:?}", title, refresh);
        // Height scales tightly to device count (no giant empty void below last row).
        let h2 = output_picker_height(2, false);
        let h2_bt = output_picker_height(2, true);
        assert!(h2 < 200, "expected tight height for 2 devices, got {}", h2);
        assert!(h2_bt > h2, "BT mismatch banner should add vertical room");
        assert!(output_picker_height(0, false) >= 112);

        // Control Center tab 0 status row sits strictly above Brightness with vertical gap.
        let lay = cc_tab0_layout();
        assert!(lay.vol_dev_y >= lay.vol_hdr_y + 16.0);
        assert!(lay.vol_ctrl_y >= lay.vol_dev_y + 16.0);
        assert!(lay.status_y >= lay.vol_ctrl_y + 24.0);
        assert!(lay.status_y + lay.status_h + 6.0 <= lay.bright_y);
        assert!(lay.bottom_y + 32.0 <= lay.popup_h as f32);

        // Hover labels are full words, never abbreviated to Disc / Conn.
        assert_eq!(submenu_action_label(true, true, true, 99, false), "Disconnect");
        assert_eq!(submenu_action_label(false, true, true, 0, true), "Connect");
        assert_eq!(submenu_action_label(true, false, true, 88, false), "88%");
        assert_eq!(submenu_action_label(false, false, true, 0, true), "Paired");
    }
}
