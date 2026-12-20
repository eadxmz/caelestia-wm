#![allow(dead_code)]

use crate::gpu::*;
use crate::smtc::{MediaArtCache, MediaSnapshot};
use crate::sys::TrayItem;
use crate::win32::*;
use crate::wm::WS_COUNT;

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum PillKind {
    Home,
    Ws(usize),
    Search,
    Walls,
    Active,
    Clock,
    MediaPrev,
    MediaPlay,
    MediaNext,
    MediaOpen,
    Tray,
    Cpu,
    Ram,
    Volume,
    Wifi,
    Bt,
    Batt,
    Ctrl,
    Power,
}

#[derive(Copy, Clone)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone)]
pub struct HitPill {
    pub kind: PillKind,
    pub rect: RectF,
    pub group: RectF,
}

pub struct BarRenderState<'a> {
    pub cfg: &'a BarConfig,
    pub bar_rect: Rect,
    pub pal: Palette,
    pub hover: Option<PillKind>,
    pub popup_open_tray: bool,
    pub active_ws: usize,
    pub ws_anim_pos: f32,
    pub ws_populated: [bool; WS_COUNT],
    pub active_title: &'a str,
    pub active_mode: &'a str,
    pub active_alt: bool,
    pub clock_str: &'a str,
    pub clock_alt_str: &'a str,
    pub clock_alt: bool,
    pub media: &'a MediaSnapshot,
    pub media_art: &'a mut MediaArtCache,
    pub tray_items: &'a [TrayItem],
    pub cpu_pct: u32,
    pub ram_pct: u32,
    pub ram_used_gb: f32,
    pub ram_alt: bool,
    pub vol_pct: u32,
    pub vol_muted: bool,
    pub wifi_connected: bool,
    pub wifi_radio_on: bool,
    pub wifi_ssid: &'a str,
    pub wifi_sig: u32,
    pub wifi_alt: bool,
    pub bt_radio_on: bool,
    pub bt_connected_cnt: usize,
    pub batt_present: bool,
    pub batt_pct: u32,
    pub batt_charging: bool,
    pub batt_secs: u32,
    pub batt_alt: bool,
}

pub fn render_bar_gpu(surf: &GpuSurface, bw: i32, bh: i32, st: BarRenderState<'_>, pills: &mut Vec<HitPill>) {
    pills.clear();
    if !surf.begin(bw, bh) { return; }

    let pal = st.pal;
    let primary = 0xFF00_0000 | pal.primary;
    let on_primary = 0xFF00_0000 | pal.on_primary;
    let secondary = 0xFF00_0000 | pal.secondary;
    let tertiary = 0xFF00_0000 | pal.tertiary;
    let fg = 0xFF00_0000 | pal.fg;
    let fg_dim = 0xFFA6_ADC8;
    let rad = st.cfg.pill_radius as f32;
    let gap = 6.0f32;
    let hov = st.hover;

    if !st.cfg.position.is_vert() {
        let h = bh as f32;
        let mut lx = 0.0f32;

        // 1) Home / Menu Pill
        let hw = 34.0f32;
        draw_pill_bg(lx, 0.0, hw, h, rad, hov == Some(PillKind::Home), pal);
        draw_icon(13.0, Align::Center, primary, lx, 0.0, hw, h, "\u{E700}");
        pills.push(HitPill { kind: PillKind::Home, rect: RectF { x: lx, y: 0.0, w: hw, h }, group: RectF { x: lx, y: 0.0, w: hw, h } });
        lx += hw + gap;

        // 2) Animated Sliding Workspaces (1..5)
        let slot_w = 24.0f32;
        let ws_pad = 6.0f32;
        let ww = ws_pad * 2.0 + (WS_COUNT as f32) * slot_w;
        let grp_ws = RectF { x: lx, y: 0.0, w: ww, h };
        let ws_hov = matches!(hov, Some(PillKind::Ws(_)));
        draw_pill_bg(lx, 0.0, ww, h, rad, ws_hov, pal);
        let ws_pos = st.ws_anim_pos.clamp(0.0, (WS_COUNT - 1) as f32);
        let motion = (1.0 - ((ws_pos - ws_pos.round()).abs() * 2.0 - 1.0).abs()).max(0.0);
        let stretch = motion * 8.0;
        let base_w = slot_w - 2.0;
        let pill_w = base_w + stretch;
        let min_px = lx + ws_pad + 1.0;
        let max_px = lx + ws_pad + ((WS_COUNT - 1) as f32) * slot_w + 1.0 + base_w - pill_w;
        let pill_x = (lx + ws_pad + ws_pos * slot_w + 1.0 - stretch * 0.5).clamp(min_px, max_px.max(min_px));
        fill_round(pill_x, 5.0, pill_w, h - 10.0, (h - 10.0) * 0.5, primary);
        for wi in 0..WS_COUNT {
            let sx = lx + ws_pad + (wi as f32) * slot_w;
            let dist = (st.ws_anim_pos - (wi as f32)).abs();
            let act = dist < 0.45;
            let slot_hov = hov == Some(PillKind::Ws(wi));
            if !act && slot_hov {
                fill_round(sx + 2.0, 5.0, slot_w - 4.0, h - 10.0, (h - 10.0) * 0.5, 0x22FF_FFFF);
            }
            let col = if act {
                on_primary
            } else if st.ws_populated[wi] {
                fg
            } else if ws_hov {
                0xFFD0_D5E6
            } else {
                0xFFA6_ADC8
            };
            draw_text(11.5, act || slot_hov, Align::Center, col, sx, 0.0, slot_w, h, &format!("{}", wi + 1));
            if !act && st.ws_populated[wi] {
                fill_circle(sx + slot_w * 0.5, h - 5.5, 1.5, primary);
            }
            pills.push(HitPill { kind: PillKind::Ws(wi), rect: RectF { x: sx, y: 0.0, w: slot_w, h }, group: grp_ws });
        }
        lx += ww + gap;

        // 3) Search & Wallpapers Pills
        let sw = 34.0f32;
        draw_pill_bg(lx, 0.0, sw, h, rad, hov == Some(PillKind::Search), pal);
        draw_icon(12.5, Align::Center, secondary, lx, 0.0, sw, h, "\u{E721}");
        pills.push(HitPill { kind: PillKind::Search, rect: RectF { x: lx, y: 0.0, w: sw, h }, group: RectF { x: lx, y: 0.0, w: sw, h } });
        lx += sw + gap;

        let wpw = 34.0f32;
        draw_pill_bg(lx, 0.0, wpw, h, rad, hov == Some(PillKind::Walls), pal);
        draw_icon(12.5, Align::Center, tertiary, lx, 0.0, wpw, h, "\u{E91B}");
        pills.push(HitPill { kind: PillKind::Walls, rect: RectF { x: lx, y: 0.0, w: wpw, h }, group: RectF { x: lx, y: 0.0, w: wpw, h } });
        lx += wpw + gap;

        // Right-aligned group (from right -> left)
        let mut rx = bw as f32;
        let push_r = |rx: &mut f32, w: f32| -> f32 { let st_x = *rx - w; *rx = st_x - gap; st_x };

        // Power
        let pw_w = 34.0f32;
        let pw_x = push_r(&mut rx, pw_w);
        draw_pill_bg(pw_x, 0.0, pw_w, h, rad, hov == Some(PillKind::Power), pal);
        draw_icon(12.5, Align::Center, 0xFFF3_8BA8, pw_x, 0.0, pw_w, h, "\u{E7E8}");
        pills.push(HitPill { kind: PillKind::Power, rect: RectF { x: pw_x, y: 0.0, w: pw_w, h }, group: RectF { x: pw_x, y: 0.0, w: pw_w, h } });

        // Control Center
        let cc_w = 34.0f32;
        let cc_x = push_r(&mut rx, cc_w);
        draw_pill_bg(cc_x, 0.0, cc_w, h, rad, hov == Some(PillKind::Ctrl), pal);
        draw_icon(13.0, Align::Center, primary, cc_x, 0.0, cc_w, h, "\u{E9E9}");
        pills.push(HitPill { kind: PillKind::Ctrl, rect: RectF { x: cc_x, y: 0.0, w: cc_w, h }, group: RectF { x: cc_x, y: 0.0, w: cc_w, h } });

        // Battery
        if st.batt_present {
            let b_lbl = if st.batt_alt && st.batt_secs < 86400 {
                format!("{}% ({}h{}m)", st.batt_pct, st.batt_secs / 3600, (st.batt_secs % 3600) / 60)
            } else {
                format!("{}%", st.batt_pct)
            };
            let b_tw = measure_text(11.5, true, &b_lbl);
            let bat_w = (36.0 + b_tw).clamp(64.0, 148.0);
            let bat_x = push_r(&mut rx, bat_w);
            let bat_col = if st.batt_charging || st.batt_pct >= 60 { 0xFFA6_E3A1 } else if st.batt_pct <= 20 { 0xFFF3_8BA8 } else { 0xFFF9_E2AF };
            let bat_ico = if st.batt_charging { "\u{EBAB}" } else if st.batt_pct >= 85 { "\u{E859}" } else if st.batt_pct >= 50 { "\u{E856}" } else { "\u{E853}" };
            draw_pill_bg(bat_x, 0.0, bat_w, h, rad, hov == Some(PillKind::Batt), pal);
            draw_icon(12.5, Align::Center, bat_col, bat_x + 7.0, 0.0, 18.0, h, bat_ico);
            draw_text(11.5, true, Align::Left, bat_col, bat_x + 27.0, 0.0, bat_w - 33.0, h, &b_lbl);
            pills.push(HitPill { kind: PillKind::Batt, rect: RectF { x: bat_x, y: 0.0, w: bat_w, h }, group: RectF { x: bat_x, y: 0.0, w: bat_w, h } });
        }

        // Bluetooth
        let bt_w = if st.bt_connected_cnt > 0 { 46.0 } else { 34.0 };
        let bt_x = push_r(&mut rx, bt_w);
        let bt_col = if st.bt_connected_cnt > 0 { primary } else if st.bt_radio_on { secondary } else { 0xFFF3_8BA8 };
        draw_pill_bg(bt_x, 0.0, bt_w, h, rad, hov == Some(PillKind::Bt), pal);
        draw_icon(12.5, Align::Center, bt_col, bt_x + if st.bt_connected_cnt > 0 { 4.0 } else { 0.0 }, 0.0, if st.bt_connected_cnt > 0 { 22.0 } else { bt_w }, h, "\u{E702}");
        if st.bt_connected_cnt > 0 {
            draw_text(11.0, true, Align::Left, fg, bt_x + 26.0, 0.0, 18.0, h, &format!("{}", st.bt_connected_cnt));
        }
        pills.push(HitPill { kind: PillKind::Bt, rect: RectF { x: bt_x, y: 0.0, w: bt_w, h }, group: RectF { x: bt_x, y: 0.0, w: bt_w, h } });

        // Wi-Fi (centered cleanly!)
        let wf_lbl = if st.wifi_alt && !st.wifi_ssid.is_empty() { st.wifi_ssid.to_string() } else { String::new() };
        let wf_tw = if wf_lbl.is_empty() { 0.0 } else { measure_text(11.5, false, &wf_lbl).min(88.0) };
        let wf_w = if wf_tw > 0.0 { 36.0 + wf_tw } else { 34.0 };
        let wf_x = push_r(&mut rx, wf_w);
        let wf_col = if st.wifi_connected { primary } else if st.wifi_radio_on { 0xFFF9_E2AF } else { 0xFFF3_8BA8 };
        let wf_ico = if !st.wifi_connected { "\u{EC3B}" } else if st.wifi_sig >= 75 { "\u{E701}" } else if st.wifi_sig >= 40 { "\u{EC3F}" } else { "\u{EC3E}" };
        draw_pill_bg(wf_x, 0.0, wf_w, h, rad, hov == Some(PillKind::Wifi), pal);
        draw_icon(12.5, Align::Center, wf_col, wf_x + if wf_tw > 0.0 { 6.0 } else { 0.0 }, 0.0, if wf_tw > 0.0 { 22.0 } else { wf_w }, h, wf_ico);
        if wf_tw > 0.0 {
            draw_text(11.5, false, Align::Left, fg, wf_x + 28.0, 0.0, wf_tw + 2.0, h, &wf_lbl);
        }
        pills.push(HitPill { kind: PillKind::Wifi, rect: RectF { x: wf_x, y: 0.0, w: wf_w, h }, group: RectF { x: wf_x, y: 0.0, w: wf_w, h } });

        // Volume
        let v_lbl = if st.vol_muted { "mute".to_string() } else { format!("{}%", st.vol_pct) };
        let v_tw = measure_text(11.5, true, &v_lbl);
        let vol_w = (36.0 + v_tw).clamp(62.0, 90.0);
        let vol_x = push_r(&mut rx, vol_w);
        let vol_ico = if st.vol_muted { "\u{E74F}" } else if st.vol_pct >= 66 { "\u{E995}" } else if st.vol_pct >= 25 { "\u{E994}" } else { "\u{E993}" };
        draw_pill_bg(vol_x, 0.0, vol_w, h, rad, hov == Some(PillKind::Volume), pal);
        draw_icon(12.5, Align::Center, if st.vol_muted { fg_dim } else { fg }, vol_x + 7.0, 0.0, 18.0, h, vol_ico);
        draw_text(11.5, true, Align::Left, if st.vol_muted { fg_dim } else { fg }, vol_x + 27.0, 0.0, vol_w - 33.0, h, &v_lbl);
        pills.push(HitPill { kind: PillKind::Volume, rect: RectF { x: vol_x, y: 0.0, w: vol_w, h }, group: RectF { x: vol_x, y: 0.0, w: vol_w, h } });

        // RAM
        let r_lbl = if st.ram_alt { format!("{:.1}G", st.ram_used_gb) } else { format!("{}%", st.ram_pct) };
        let r_tw = measure_text(11.5, true, &r_lbl);
        let ram_w = (35.0 + r_tw).clamp(60.0, 92.0);
        let ram_x = push_r(&mut rx, ram_w);
        draw_pill_bg(ram_x, 0.0, ram_w, h, rad, hov == Some(PillKind::Ram), pal);
        draw_icon(12.0, Align::Center, tertiary, ram_x + 7.0, 0.0, 18.0, h, "\u{E964}");
        draw_text(11.5, true, Align::Left, tertiary, ram_x + 26.0, 0.0, ram_w - 32.0, h, &r_lbl);
        pills.push(HitPill { kind: PillKind::Ram, rect: RectF { x: ram_x, y: 0.0, w: ram_w, h }, group: RectF { x: ram_x, y: 0.0, w: ram_w, h } });

        // CPU
        let cpu_lbl = format!("{}%", st.cpu_pct);
        let cpu_tw = measure_text(11.5, true, &cpu_lbl);
        let cpu_w = (35.0 + cpu_tw).clamp(58.0, 82.0);
        let cpu_x = push_r(&mut rx, cpu_w);
        draw_pill_bg(cpu_x, 0.0, cpu_w, h, rad, hov == Some(PillKind::Cpu), pal);
        draw_icon(12.0, Align::Center, secondary, cpu_x + 7.0, 0.0, 18.0, h, "\u{E950}");
        draw_text(11.5, true, Align::Left, secondary, cpu_x + 26.0, 0.0, cpu_w - 32.0, h, &cpu_lbl);
        pills.push(HitPill { kind: PillKind::Cpu, rect: RectF { x: cpu_x, y: 0.0, w: cpu_w, h }, group: RectF { x: cpu_x, y: 0.0, w: cpu_w, h } });

        // System Tray Chevron Button
        let vis_tray = st.tray_items.iter().filter(|it| !it.hidden).count();
        let tr_w = 34.0f32;
        let tr_x = push_r(&mut rx, tr_w);
        draw_pill_bg(tr_x, 0.0, tr_w, h, rad, st.popup_open_tray || hov == Some(PillKind::Tray), pal);
        draw_icon(11.5, Align::Center, if st.popup_open_tray || vis_tray > 0 { primary } else { secondary }, tr_x, 0.0, tr_w, h, if st.popup_open_tray { "\u{E70E}" } else { "\u{E70D}" });
        if vis_tray > 0 {
            fill_circle(tr_x + tr_w - 7.5, 7.5, 2.3, primary);
        }
        pills.push(HitPill { kind: PillKind::Tray, rect: RectF { x: tr_x, y: 0.0, w: tr_w, h }, group: RectF { x: tr_x, y: 0.0, w: tr_w, h } });

        // CENTER GROUP: Clock + SMTC Media Pill WITH Cover Art & Inline Controls!
        let clk_s = if st.clock_alt { st.clock_alt_str } else { st.clock_str };
        let clk_tw = measure_text(11.5, true, clk_s);
        let clk_w = (36.0 + clk_tw).clamp(92.0, 195.0);

        let art_bmp = st.media_art.sync_from(st.media);
        let media_label = if !st.media.title.is_empty() {
            if !st.media.artist.is_empty() {
                format!("{} — {}", st.media.title, st.media.artist)
            } else {
                st.media.title.clone()
            }
        } else {
            String::new()
        };
        let has_media = st.media.active && !media_label.is_empty();
        let max_center_avail = (rx - lx - 16.0).max(200.0);
        let med_w = if has_media {
            let text_w = measure_text(11.0, st.media.playing, &media_label).clamp(64.0, 165.0);
            let want = 32.0 + text_w + 68.0; // cover art (24) + padding + label + 3 transport buttons (60)
            want.min((max_center_avail - clk_w - gap - 60.0).max(168.0)).clamp(158.0, 260.0)
        } else {
            84.0f32 // compact inline Prev/Play/Next even when idle!
        };

        let center_total = clk_w + gap + med_w;
        let cx_ideal = ((bw as f32) - center_total) * 0.5;
        let clk_x = cx_ideal.clamp(lx + 10.0, (rx - center_total - 8.0).max(lx));

        draw_pill_bg(clk_x, 0.0, clk_w, h, rad, hov == Some(PillKind::Clock), pal);
        draw_icon(12.0, Align::Center, primary, clk_x + 8.0, 0.0, 18.0, h, "\u{E823}");
        draw_text(11.5, true, Align::Left, primary, clk_x + 28.0, 0.0, clk_w - 34.0, h, clk_s);
        pills.push(HitPill { kind: PillKind::Clock, rect: RectF { x: clk_x, y: 0.0, w: clk_w, h }, group: RectF { x: clk_x, y: 0.0, w: clk_w, h } });

        // Media Pill right beside Clock
        let med_x = clk_x + clk_w + gap;
        let grp_med = RectF { x: med_x, y: 0.0, w: med_w, h };
        let med_hov = matches!(hov, Some(PillKind::MediaOpen | PillKind::MediaPrev | PillKind::MediaPlay | PillKind::MediaNext));
        draw_pill_bg(med_x, 0.0, med_w, h, rad, med_hov, pal);
        if has_media {
            // Rounded 22x22 cover art on left
            let art_x = med_x + 6.0;
            let art_y = (h - 22.0) * 0.5;
            if let Some(bmp) = art_bmp {
                draw_bmp_rounded(bmp, art_x, art_y, 22.0, 22.0, 6.0, 1.0);
                stroke_round(art_x, art_y, 22.0, 22.0, 6.0, 0x5500_0000 | pal.primary, 0.8);
            } else {
                fill_round(art_x, art_y, 22.0, 22.0, 6.0, 0x3300_0000 | pal.primary);
                draw_icon(11.0, Align::Center, primary, art_x, art_y, 22.0, 22.0, "\u{E8D6}");
            }
            let btns_x = med_x + med_w - 64.0;
            let lbl_w = (btns_x - (art_x + 28.0)).max(20.0);
            draw_text(11.0, st.media.playing, Align::Left, if st.media.playing { fg } else { fg_dim }, art_x + 28.0, 0.0, lbl_w, h, &media_label);
            pills.push(HitPill { kind: PillKind::MediaOpen, rect: RectF { x: med_x, y: 0.0, w: btns_x - med_x, h }, group: grp_med });

            let play_ico = if st.media.playing { "\u{E769}" } else { "\u{E768}" };
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaPrev) { primary } else { secondary }, btns_x, 0.0, 18.0, h, "\u{E892}");
            fill_round(btns_x + 19.0, 5.0, 22.0, h - 10.0, 7.0, if hov == Some(PillKind::MediaPlay) { primary } else { 0x2E00_0000 | pal.primary });
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaPlay) { on_primary } else { fg }, btns_x + 19.0, 0.0, 22.0, h, play_ico);
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaNext) { primary } else { secondary }, btns_x + 42.0, 0.0, 18.0, h, "\u{E893}");

            pills.push(HitPill { kind: PillKind::MediaPrev, rect: RectF { x: btns_x, y: 0.0, w: 18.0, h }, group: grp_med });
            pills.push(HitPill { kind: PillKind::MediaPlay, rect: RectF { x: btns_x + 19.0, y: 0.0, w: 22.0, h }, group: grp_med });
            pills.push(HitPill { kind: PillKind::MediaNext, rect: RectF { x: btns_x + 42.0, y: 0.0, w: 20.0, h }, group: grp_med });
        } else {
            // Compact Prev | Play/Pause | Next transport controls on bar + music popup open
            let px = med_x + 6.0;
            draw_icon(11.0, Align::Center, if hov == Some(PillKind::MediaOpen) { primary } else { secondary }, px, 0.0, 20.0, h, "\u{E8D6}");
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaPrev) { primary } else { secondary }, px + 20.0, 0.0, 17.0, h, "\u{E892}");
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaPlay) { primary } else { fg }, px + 37.0, 0.0, 18.0, h, "\u{E768}");
            draw_icon(10.5, Align::Center, if hov == Some(PillKind::MediaNext) { primary } else { secondary }, px + 55.0, 0.0, 17.0, h, "\u{E893}");

            pills.push(HitPill { kind: PillKind::MediaOpen, rect: RectF { x: med_x, y: 0.0, w: 26.0, h }, group: grp_med });
            pills.push(HitPill { kind: PillKind::MediaPrev, rect: RectF { x: px + 20.0, y: 0.0, w: 17.0, h }, group: grp_med });
            pills.push(HitPill { kind: PillKind::MediaPlay, rect: RectF { x: px + 37.0, y: 0.0, w: 18.0, h }, group: grp_med });
            pills.push(HitPill { kind: PillKind::MediaNext, rect: RectF { x: px + 55.0, y: 0.0, w: 22.0, h }, group: grp_med });
        }

        // Active Window & Tiling Mode Pill cleanly filling space between left & clock
        let mut max_aw = (clk_x - lx - 8.0).min(176.0);
        // Non-invasive capture-toolbar yield: compare in bar-local coords relative
        // to st.bar_rect so a visible Recording toolbar compacts only the Active pill
        // without corrupting the Home/WS pills or collapsing on hidden windows.
        if !st.cfg.position.is_vert() {
            if let Some(tr) = crate::win32::recording_toolbar_rect() {
                let tl_x = tr.left - st.bar_rect.left;
                let tr_x = tr.right - st.bar_rect.left;
                let tl_y = tr.top - st.bar_rect.top;
                let tb_y = tr.bottom - st.bar_rect.top;
                if tb_y > 0 && tl_y < bh && tr_x > lx as i32 + 10 && tl_x < clk_x as i32 - 8 {
                    let cap = (tl_x - lx as i32 - 6).max(0) as f32;
                    max_aw = max_aw.min(cap);
                }
            }
        }
        if max_aw >= 68.0 {
            let aw_s = if st.active_alt { st.active_mode } else { st.active_title };
            let aw_tw = measure_text(11.5, true, aw_s);
            let aw_w = (26.0 + aw_tw).clamp(68.0, max_aw);
            draw_pill_bg(lx, 0.0, aw_w, h, rad, hov == Some(PillKind::Active), pal);
            draw_text(11.5, true, Align::Left, fg, lx + 12.0, 0.0, aw_w - 24.0, h, aw_s);
            pills.push(HitPill { kind: PillKind::Active, rect: RectF { x: lx, y: 0.0, w: aw_w, h }, group: RectF { x: lx, y: 0.0, w: aw_w, h } });
        }
    } else {
        // Vertical bar (Left / Right)
        let w = bw as f32;
        let mut ty = 0.0f32;
        draw_pill_bg(0.0, ty, w, 32.0, rad, hov == Some(PillKind::Home), pal);
        draw_icon(13.0, Align::Center, primary, 0.0, ty, w, 32.0, "\u{E700}");
        pills.push(HitPill { kind: PillKind::Home, rect: RectF { x: 0.0, y: ty, w, h: 32.0 }, group: RectF { x: 0.0, y: ty, w, h: 32.0 } });
        ty += 32.0 + gap;

        let slot = 24.0f32;
        let wh = 10.0 + (WS_COUNT as f32) * slot;
        let grp_ws = RectF { x: 0.0, y: ty, w, h: wh };
        let ws_hov = matches!(hov, Some(PillKind::Ws(_)));
        draw_pill_bg(0.0, ty, w, wh, rad, ws_hov, pal);
        let ws_pos = st.ws_anim_pos.clamp(0.0, (WS_COUNT - 1) as f32);
        let motion = (1.0 - ((ws_pos - ws_pos.round()).abs() * 2.0 - 1.0).abs()).max(0.0);
        let stretch = motion * 7.0;
        let base_h = slot - 2.0;
        let pill_h = base_h + stretch;
        let min_py = ty + 5.0 + 1.0;
        let max_py = ty + 5.0 + ((WS_COUNT - 1) as f32) * slot + 1.0 + base_h - pill_h;
        let ay = (ty + 5.0 + ws_pos * slot + 1.0 - stretch * 0.5).clamp(min_py, max_py.max(min_py));
        fill_round(6.0, ay, w - 12.0, pill_h, (rad - 3.0).max(6.0), primary);
        for wi in 0..WS_COUNT {
            let sy = ty + 5.0 + (wi as f32) * slot;
            let act = (st.ws_anim_pos - (wi as f32)).abs() < 0.45;
            let slot_hov = hov == Some(PillKind::Ws(wi));
            if !act && slot_hov {
                fill_round(6.0, sy + 1.0, w - 12.0, slot - 2.0, (rad - 3.0).max(6.0), 0x22FF_FFFF);
            }
            let col = if act {
                on_primary
            } else if st.ws_populated[wi] {
                fg
            } else if ws_hov {
                0xFFD0_D5E6
            } else {
                0xFFA6_ADC8
            };
            draw_text(11.0, act || slot_hov, Align::Center, col, 0.0, sy, w, slot, &format!("{}", wi + 1));
            pills.push(HitPill { kind: PillKind::Ws(wi), rect: RectF { x: 0.0, y: sy, w, h: slot }, group: grp_ws });
        }
        ty += wh + gap;

        for &(pk, ico, col) in &[(PillKind::Search, "\u{E721}", secondary), (PillKind::Walls, "\u{E91B}", tertiary), (PillKind::MediaOpen, "\u{E8D6}", secondary)] {
            draw_pill_bg(0.0, ty, w, 30.0, rad, hov == Some(pk), pal);
            draw_icon(12.5, Align::Center, col, 0.0, ty, w, 30.0, ico);
            pills.push(HitPill { kind: pk, rect: RectF { x: 0.0, y: ty, w, h: 30.0 }, group: RectF { x: 0.0, y: ty, w, h: 30.0 } });
            ty += 30.0 + gap;
        }

        let mut by_c = bh as f32;
        let push_b = |bc: &mut f32, hh: f32| -> f32 { let s = *bc - hh; *bc = s - gap; s };
        for &(pk, ico, col) in &[(PillKind::Power, "\u{E7E8}", 0xFFF3_8BA8), (PillKind::Ctrl, "\u{E9E9}", primary)] {
            let py = push_b(&mut by_c, 30.0);
            draw_pill_bg(0.0, py, w, 30.0, rad, hov == Some(pk), pal);
            draw_icon(12.5, Align::Center, col, 0.0, py, w, 30.0, ico);
            pills.push(HitPill { kind: pk, rect: RectF { x: 0.0, y: py, w, h: 30.0 }, group: RectF { x: 0.0, y: py, w, h: 30.0 } });
        }
        if st.batt_present {
            let py = push_b(&mut by_c, 36.0);
            let col = if st.batt_charging || st.batt_pct >= 60 { 0xFFA6_E3A1 } else { 0xFFF9_E2AF };
            draw_pill_bg(0.0, py, w, 36.0, rad, hov == Some(PillKind::Batt), pal);
            draw_icon(11.0, Align::Center, col, 0.0, py + 3.0, w, 14.0, if st.batt_charging { "\u{EBAB}" } else { "\u{E856}" });
            draw_text(10.0, true, Align::Center, col, 0.0, py + 17.0, w, 15.0, &format!("{}%", st.batt_pct));
            pills.push(HitPill { kind: PillKind::Batt, rect: RectF { x: 0.0, y: py, w, h: 36.0 }, group: RectF { x: 0.0, y: py, w, h: 36.0 } });
        }
        for &(pk, ico, col) in &[
            (PillKind::Bt, "\u{E702}", if st.bt_connected_cnt > 0 { primary } else { secondary }),
            (PillKind::Wifi, if st.wifi_connected { "\u{E701}" } else { "\u{EC3B}" }, if st.wifi_connected { primary } else { 0xFFF3_8BA8 }),
        ] {
            let py = push_b(&mut by_c, 28.0);
            draw_pill_bg(0.0, py, w, 28.0, rad, hov == Some(pk), pal);
            draw_icon(12.0, Align::Center, col, 0.0, py, w, 28.0, ico);
            pills.push(HitPill { kind: pk, rect: RectF { x: 0.0, y: py, w, h: 28.0 }, group: RectF { x: 0.0, y: py, w, h: 28.0 } });
        }
        let vy = push_b(&mut by_c, 36.0);
        draw_pill_bg(0.0, vy, w, 36.0, rad, hov == Some(PillKind::Volume), pal);
        draw_icon(11.0, Align::Center, fg, 0.0, vy + 3.0, w, 14.0, if st.vol_muted { "\u{E74F}" } else { "\u{E995}" });
        draw_text(10.0, true, Align::Center, fg, 0.0, vy + 17.0, w, 15.0, &if st.vol_muted { "M".into() } else { format!("{}%", st.vol_pct) });
        pills.push(HitPill { kind: PillKind::Volume, rect: RectF { x: 0.0, y: vy, w, h: 36.0 }, group: RectF { x: 0.0, y: vy, w, h: 36.0 } });

        let cy = push_b(&mut by_c, 28.0);
        draw_pill_bg(0.0, cy, w, 28.0, rad, st.popup_open_tray || hov == Some(PillKind::Tray), pal);
        draw_icon(11.0, Align::Center, if !st.tray_items.is_empty() { primary } else { secondary }, 0.0, cy, w, 28.0, "\u{E70D}");
        pills.push(HitPill { kind: PillKind::Tray, rect: RectF { x: 0.0, y: cy, w, h: 28.0 }, group: RectF { x: 0.0, y: cy, w, h: 28.0 } });

        let clk_h = 44.0f32;
        let cy_mid = ((ty + by_c - clk_h) * 0.5).clamp(ty + 2.0, (by_c - clk_h - 2.0).max(ty));
        let parts: Vec<&str> = st.clock_str.split(' ').collect();
        draw_pill_bg(0.0, cy_mid, w, clk_h, rad, hov == Some(PillKind::Clock), pal);
        draw_text(10.5, true, Align::Center, primary, 0.0, cy_mid + 5.0, w, 18.0, parts.first().copied().unwrap_or(""));
        draw_text(9.5, false, Align::Center, secondary, 0.0, cy_mid + 22.0, w, 16.0, parts.get(1).copied().unwrap_or(""));
        pills.push(HitPill { kind: PillKind::Clock, rect: RectF { x: 0.0, y: cy_mid, w, h: clk_h }, group: RectF { x: 0.0, y: cy_mid, w, h: clk_h } });
    }

    surf.end();
}
