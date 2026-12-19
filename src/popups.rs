#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

use crate::gpu::*;
use crate::smtc::{MediaArtCache, MediaSnapshot};
use crate::sys::{filtered_search, AppEntry, BtItem, NetItem, TrayItem};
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
    pub net_status: &'a str,
    pub tray_items: &'a [TrayItem],
    pub high_perf: bool,
    pub eye_warm: bool,
    pub icons: &'a mut IconCache,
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
        PopupKind::Home => (368, 446),
        PopupKind::Search => (600, 420),
        PopupKind::Wallpapers => (mon_w, 156),
        PopupKind::Calendar => (284, 276),
        PopupKind::Media => (340, 178),
        PopupKind::Volume => (280, 108),
        PopupKind::Wifi => {
            if wifi_auth {
                (336, 198)
            } else {
                (336, (108 + wifi_len.clamp(1, 6) as i32 * 34 + 34).min(380))
            }
        }
        PopupKind::Bluetooth => {
            let p_rows = bt_len.clamp(1, 6) as i32;
            let nb_rows = bt_nearby_len.min(4) as i32;
            let extra = if nb_rows > 0 { 26 + nb_rows * 34 } else { 0 };
            (336, (72 + p_rows * 36 + extra + 42).min(468))
        }
        PopupKind::ControlCenter => (342, 412),
        PopupKind::Power => (340, 224),
        PopupKind::Tray => (288, 60 + tray_len.clamp(1, 10) as i32 * 38),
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
            fill_round(14.0, 14.0, (pw - 28) as f32, 38.0, 11.0, 0xFF1A_1B2B);
            stroke_round(14.0, 14.0, (pw - 28) as f32, 38.0, 11.0, accent, 1.2);
            draw_icon(13.5, Align::Center, accent, 22.0, 14.0, 24.0, 38.0, "\u{E721}");
            let disp = if st.search_query.is_empty() { "Search apps, =math, >cmd, !kill, ?web...".to_string() } else { format!("{}|", st.search_query) };
            let dcol = if st.search_query.is_empty() { 0xFF7D_8199 } else { fg };
            draw_text(12.5, false, Align::Left, dcol, 50.0, 14.0, (pw - 146) as f32, 38.0, &disp);

            let results = filtered_search(st.search_apps, st.search_query);
            let cnt_txt = if results.is_empty() {
                "0 matches".to_string()
            } else if st.search_query.trim().is_empty() {
                format!("{} apps", results.len())
            } else {
                format!("{}/{}", st.search_sel.min(results.len() - 1) + 1, results.len())
            };
            draw_text(10.5, false, Align::Right, 0xFF8C_92AA, (pw - 104) as f32, 14.0, 80.0, 38.0, &cnt_txt);

            if results.is_empty() {
                draw_text(12.0, false, Align::Left, 0xFFA6_ADC8, 22.0, 74.0, (pw - 44) as f32, 30.0, "No matching apps — try ?web search or >cmd");
            } else {
                let max_scroll = results.len().saturating_sub(9);
                let sc = st.search_scroll.min(max_scroll);
                let act_sel = st.search_sel.min(results.len() - 1);
                for (vis_i, item) in results.iter().skip(sc).take(9).enumerate() {
                    let abs_i = sc + vis_i;
                    let ry = 64.0 + (vis_i as f32) * 37.0;
                    let sel = abs_i == act_sel;
                    if sel {
                        fill_round(14.0, ry, (pw - 28) as f32, 33.0, 9.0, accent_soft);
                        fill_round(16.0, ry + 6.0, 3.0, 21.0, 1.5, accent);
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
                    draw_text(12.0, sel, Align::Left, if sel { accent } else { fg }, 48.0, ry, (pw - 126) as f32, 33.0, &item.name);
                    if sel {
                        draw_text(10.5, false, Align::Right, 0xFFA6_ADC8, (pw - 86) as f32, ry, 62.0, 33.0, "Enter ↵");
                    }
                }
                if results.len() > 9 {
                    let track_h = 330.0f32;
                    let thumb_h = ((9.0 / (results.len() as f32)) * track_h).clamp(24.0, track_h);
                    let frac = (sc as f32) / ((results.len() - 9) as f32);
                    let thumb_y = 64.0 + frac * (track_h - thumb_h);
                    fill_round((pw - 8) as f32, 64.0, 3.0, track_h, 1.5, 0x18FF_FFFF);
                    fill_round((pw - 8) as f32, thumb_y, 3.0, thumb_h, 1.5, accent);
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

            let (status, st_col) = if !st.net_status.is_empty() {
                (st.net_status.to_string(), 0xFFF9_E2AF)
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
                        if net.connected || hov {
                            fill_round(12.0, ry, (pw - 24) as f32, 30.0, 8.0, if net.connected { if hov { 0x35F3_8BA8 } else { accent_soft } } else { 0x22FF_FFFF });
                        }
                        draw_icon(11.5, Align::Center, if net.connected { accent } else { sec }, 18.0, ry, 20.0, 30.0, if net.secured { "\u{E72E}" } else { "\u{E701}" });
                        draw_text(11.5, net.connected, Align::Left, fg, 42.0, ry, (pw - 144) as f32, 30.0, &net.ssid);
                        let (badge, bcol) = if net.connected {
                            if hov { ("Disconnect".to_string(), 0xFFF3_8BA8) } else { (format!("{}%", net.signal), accent) }
                        } else if hov {
                            if net.saved || !net.secured { ("Connect".to_string(), 0xFFA6_E3A1) } else { ("Password...".to_string(), accent) }
                        } else {
                            (format!("{}%", net.signal), 0xFFA6_ADC8)
                        };
                        draw_text(10.0, hov, Align::Right, bcol, (pw - 102) as f32, ry, 82.0, 30.0, &badge);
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

            let (status, st_col) = if !st.net_status.is_empty() {
                (st.net_status.to_string(), 0xFFF9_E2AF)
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
                        if dev.connected || hov {
                            fill_round(12.0, ry, (pw - 24) as f32, 32.0, 8.0, if dev.connected { if hov { 0x35F3_8BA8 } else { accent_soft } } else { 0x20FF_FFFF });
                        }
                        draw_icon(12.5, Align::Center, if dev.connected { accent } else { sec }, 18.0, ry, 22.0, 32.0, "\u{E702}");
                        let label = if dev.is_ble { format!("{}  [BLE]", dev.name) } else { dev.name.clone() };
                        draw_text(11.0, dev.connected, Align::Left, fg, 44.0, ry, (pw - 148) as f32, 32.0, &label);
                        let (badge, bcol) = if dev.connected {
                            if hov { ("Disconnect", 0xFFF3_8BA8) } else { ("Connected", 0xFFA6_E3A1) }
                        } else if hov {
                            ("Connect", 0xFFA6_E3A1)
                        } else {
                            ("Paired", 0xFF8C_92AA)
                        };
                        draw_text(10.0, hov, Align::Right, bcol, (pw - 102) as f32, ry, 82.0, 32.0, badge);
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
            draw_text(13.5, true, Align::Left, accent, 16.0, 12.0, 160.0, 22.0, "Control Center");
            let edges = [("T", BarPos::Top), ("B", BarPos::Bottom), ("L", BarPos::Left), ("R", BarPos::Right)];
            for (ei, (lbl, pos)) in edges.iter().enumerate() {
                let ex = 218.0 + (ei as f32) * 27.0;
                let act = st.cfg.position == *pos;
                fill_round(ex, 12.0, 24.0, 22.0, 6.0, if act { accent } else if st.hover == 100 + ei as i32 { 0x30FF_FFFF } else { 0x18FF_FFFF });
                draw_text(10.5, true, Align::Center, if act { accent_on } else { fg }, ex, 12.0, 24.0, 22.0, lbl);
            }

            let bt_conn = st.bt_devs.iter().any(|d| d.connected);
            let wifi_lbl = if st.wifi_connected { "Wi-Fi On" } else if st.wifi_radio_on { "Wi-Fi Ready" } else { "Wi-Fi Off" };
            let bt_lbl = if bt_conn { "BT Active" } else if st.bt_radio_on { "Bluetooth On" } else { "BT Off" };
            let tiles = [
                ("\u{E701}", wifi_lbl, st.wifi_radio_on),
                ("\u{E702}", bt_lbl, st.bt_radio_on),
                ("\u{E945}", if st.high_perf { "Ultimate" } else { "Balanced" }, st.high_perf),
                ("\u{E708}", if st.eye_warm { "Eye Warm" } else { "Eye Care" }, st.eye_warm),
                ("\u{E7F4}", "Display", false),
                ("\u{E790}", "Theme", false),
            ];
            let tw = ((pw - 44) as f32) / 3.0;
            for (ti, (ico, lbl, act)) in tiles.iter().enumerate() {
                let tx = 16.0 + ((ti % 3) as f32) * (tw + 6.0);
                let ty = 46.0 + ((ti / 3) as f32) * 48.0;
                let hov = st.hover == ti as i32;
                fill_round(tx, ty, tw, 42.0, 10.0, if *act { accent } else if hov { 0x2AFF_FFFF } else { 0x18FF_FFFF });
                draw_icon(12.5, Align::Left, if *act { accent_on } else { accent }, tx + 10.0, ty + 5.0, 20.0, 18.0, ico);
                draw_text(10.5, *act, Align::Left, if *act { accent_on } else { fg }, tx + 10.0, ty + 22.0, tw - 16.0, 16.0, lbl);
            }

            // Volume & Brightness Sliders
            let sw = (pw - 32) as f32;
            draw_icon(12.0, Align::Left, sec, 16.0, 152.0, 20.0, 20.0, if st.vol_muted { "\u{E74F}" } else { "\u{E995}" });
            draw_text(11.0, false, Align::Left, fg, 38.0, 152.0, 190.0, 20.0, &if st.vol_muted { "Volume  Muted".into() } else { format!("Volume  {}%", st.vol_pct) });
            fill_round(16.0, 178.0, sw, 8.0, 4.0, 0x30FF_FFFF);
            let vw = (sw * (st.vol_pct as f32 / 100.0)).max(6.0);
            fill_round(16.0, 178.0, vw, 8.0, 4.0, accent);
            fill_circle(16.0 + vw, 182.0, 7.0, fg);

            let br = st.bright_pct.unwrap_or(100);
            draw_icon(12.0, Align::Left, tert, 16.0, 202.0, 20.0, 20.0, "\u{E706}");
            draw_text(11.0, false, Align::Left, fg, 38.0, 202.0, 200.0, 20.0, &format!("Brightness  {}%", br));
            fill_round(16.0, 228.0, sw, 8.0, 4.0, 0x30FF_FFFF);
            let bw_f = (sw * (br as f32 / 100.0)).max(6.0);
            fill_round(16.0, 228.0, bw_f, 8.0, 4.0, tert);
            fill_circle(16.0 + bw_f, 232.0, 7.0, fg);

            // Now Playing SMTC Card WITH Cover Art (`y = 252..344`)
            fill_round(16.0, 252.0, (pw - 32) as f32, 92.0, 12.0, 0x18FF_FFFF);
            stroke_round(16.0, 252.0, (pw - 32) as f32, 92.0, 12.0, 0x26FF_FFFF, 0.8);
            let art = st.media_art.sync_from(st.media);
            if let Some(bmp) = art {
                draw_bmp_rounded(bmp, 24.0, 268.0, 60.0, 60.0, 10.0, 1.0);
                stroke_round(24.0, 268.0, 60.0, 60.0, 10.0, 0x5500_0000 | pal.primary, 1.0);
            } else {
                fill_round(24.0, 268.0, 60.0, 60.0, 10.0, 0x2400_0000 | pal.primary);
                draw_icon(20.0, Align::Center, accent, 24.0, 268.0, 60.0, 60.0, "\u{E8D6}");
            }
            let mtitle = if !st.media.title.is_empty() { st.media.title.as_str() } else { "No active music" };
            let martist = if !st.media.artist.is_empty() {
                st.media.artist.as_str()
            } else if !st.media.source_app.is_empty() {
                st.media.source_app.as_str()
            } else {
                "Play media to show cover art"
            };
            draw_text(12.0, true, Align::Left, fg, 94.0, 262.0, (pw - 118) as f32, 20.0, mtitle);
            draw_text(10.5, false, Align::Left, 0xFFA6_ADC8, 94.0, 282.0, (pw - 118) as f32, 18.0, martist);

            let play_ico = if st.media.playing { "\u{E769}" } else { "\u{E768}" };
            for (mi, ico) in ["\u{E892}", play_ico, "\u{E893}"].iter().enumerate() {
                let bx = 94.0 + (mi as f32) * 38.0;
                let hov = st.hover == (20 + mi as i32);
                fill_round(bx, 306.0, 32.0, 28.0, 8.0, if hov { accent } else if mi == 1 { accent_soft } else { 0x18FF_FFFF });
                draw_icon(12.0, Align::Center, if hov { accent_on } else if mi == 1 { accent } else { fg }, bx, 306.0, 32.0, 28.0, ico);
            }

            // Bottom quick action bar
            let qb_w = ((pw - 44) as f32) / 3.0;
            for (qi, lbl) in ["Files", "Settings", "Lock"].iter().enumerate() {
                let qx = 16.0 + (qi as f32) * (qb_w + 6.0);
                let hov = st.hover == (30 + qi as i32);
                fill_round(qx, 360.0, qb_w, 34.0, 9.0, if hov { if qi == 2 { 0xFFF3_8BA8 } else { accent } } else { 0x18FF_FFFF });
                draw_text(11.0, true, Align::Center, if hov { accent_on } else if qi == 2 { 0xFFF3_8BA8 } else { fg }, qx, 360.0, qb_w, 34.0, lbl);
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
        PopupKind::None => {}
    }
    surf.end();
}
