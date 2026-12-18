#![allow(dead_code)]

use crate::gpu::*;
use crate::win32::*;
use crate::wm::DockAppInfo;

pub const RAIL_W: i32 = 34;
pub const DRAWER_W: i32 = 276;
pub const DOCK_MARGIN_LEFT: i32 = 6;

pub fn rail_target_height(app_count: usize) -> i32 {
    let slots = app_count.clamp(1, 5) as i32;
    (168 + slots * 28 + 162).min(640)
}

pub fn drawer_target_height(app_count: usize) -> i32 {
    let rows = app_count.clamp(1, 6) as i32;
    (220 + rows * 32 + 54).min(660)
}

pub fn render_dock_gpu(
    surf: &GpuSurface,
    w: i32,
    h: i32,
    pal: Palette,
    active_ws: usize,
    high_perf: bool,
    eye_warm: bool,
    monocle: bool,
    pinned: bool,
    hov_zone: i32,
    hov_item: i32,
    hov_close: bool,
    apps: &[DockAppInfo],
    icons: &mut IconCache,
) {
    if !surf.begin(w, h) { return; }
    let primary = 0xFF00_0000 | pal.primary;
    let accent_on = 0xFF00_0000 | pal.on_primary;
    let secondary = 0xFF00_0000 | pal.secondary;
    let tertiary = 0xFF00_0000 | pal.tertiary;
    let fg = 0xFF00_0000 | pal.fg;
    let expanded = w > 90;

    draw_glass_card(0.0, 0.0, w as f32, h as f32, 16.0, pal);

    if !expanded {
        let bx = (w as f32 - 26.0) * 0.5;
        fill_round(bx, 10.0, 26.0, 26.0, 8.0, if hov_zone == 1 { primary } else { 0x1EBB_C4DC });
        draw_icon(12.0, Align::Center, if hov_zone == 1 { accent_on } else { primary }, bx, 10.0, 26.0, 26.0, "\u{E700}");

        let launch_icos = [
            ("\u{E756}", primary),
            ("\u{EC50}", secondary),
            ("\u{E774}", tertiary),
            ("\u{E7EF}", 0xFFF5_C2E7),
        ];
        for (i, (ico, col)) in launch_icos.iter().enumerate() {
            let y = 44.0 + (i as f32) * 28.0;
            if hov_zone == 2 && hov_item == i as i32 {
                fill_round(bx, y, 26.0, 24.0, 7.0, 0x3A00_0000 | pal.primary);
            }
            draw_icon(12.5, Align::Center, *col, bx, y, 26.0, 24.0, ico);
        }

        draw_line(7.0, 159.0, w as f32 - 7.0, 159.0, 0x268A_90A8, 1.0);
        let qol_top = (h - 150) as f32;
        draw_line(7.0, qol_top - 7.0, w as f32 - 7.0, qol_top - 7.0, 0x268A_90A8, 1.0);

        let max_slots = (((qol_top - 166.0) / 28.0).floor() as usize).clamp(1, 5);
        for (ai, app) in apps.iter().take(max_slots).enumerate() {
            let y = 166.0 + (ai as f32) * 28.0;
            let hov = hov_zone == 3 && hov_item == ai as i32;
            if app.active {
                fill_round(2.0, y + 5.0, 2.5, 14.0, 1.2, primary);
                fill_round(bx, y, 26.0, 24.0, 7.0, 0x2E00_0000 | pal.primary);
            } else if hov {
                fill_round(bx, y, 26.0, 24.0, 7.0, 0x1EFF_FFFF);
            }
            if let Some(bmp) = icons.get_hwnd_icon(app.hwnd, &app.exe_path) {
                draw_bmp_rounded(bmp, bx + 4.0, y + 3.0, 18.0, 18.0, 4.0, 1.0);
            } else {
                draw_icon(11.0, Align::Center, fg, bx, y, 26.0, 24.0, "\u{E737}");
            }
        }

        let qols = [
            ("\u{E945}", high_perf, primary),
            ("\u{E708}", eye_warm, 0xFFF9_E2AF),
            ("\u{E740}", monocle, secondary),
            ("\u{E777}", false, tertiary),
            ("\u{E72E}", false, 0xFFF3_8BA8),
        ];
        for (qi, (ico, act, col)) in qols.iter().enumerate() {
            let y = qol_top + (qi as f32) * 28.0;
            let hov = hov_zone == 4 && hov_item == qi as i32;
            if *act { fill_round(bx, y, 26.0, 24.0, 7.0, 0x3600_0000 | pal.primary); }
            else if hov { fill_round(bx, y, 26.0, 24.0, 7.0, 0x1EFF_FFFF); }
            draw_icon(12.0, Align::Center, if *act { primary } else { *col }, bx, y, 26.0, 24.0, ico);
        }
    } else {
        draw_text(13.0, true, Align::Left, fg, 14.0, 11.0, 170.0, 20.0, "Caelestia Dock");
        draw_text(10.0, false, Align::Left, primary, 14.0, 31.0, 185.0, 15.0, &format!("WS {} • {}", active_ws + 1, if high_perf { "Ultimate Perf" } else { "Balanced" }));

        fill_round((w - 58) as f32, 11.0, 22.0, 22.0, 6.0, if pinned { 0x3A00_0000 | pal.primary } else if hov_zone == 5 { 0x1EFF_FFFF } else { 0x10FF_FFFF });
        draw_icon(11.0, Align::Center, if pinned { primary } else { secondary }, (w - 58) as f32, 11.0, 22.0, 22.0, "\u{E718}");
        fill_round((w - 32) as f32, 11.0, 22.0, 22.0, 6.0, if hov_zone == 6 { 0x2AFF_FFFF } else { 0x10FF_FFFF });
        draw_icon(10.5, Align::Center, secondary, (w - 32) as f32, 11.0, 22.0, 22.0, "\u{E711}");

        // Quick 3x2 Tiles
        let tiles = [
            ("\u{E756}", "Terminal", false),
            ("\u{E7EF}", "Admin", false),
            ("\u{EC50}", "Files", false),
            ("\u{E7F4}", "Snip", false),
            ("\u{E945}", if high_perf { "Ultimate" } else { "Balanced" }, high_perf),
            ("\u{E708}", "Eye Care", eye_warm),
        ];
        let tw = ((w - 36) as f32) / 3.0;
        for (i, (ico, lbl, on)) in tiles.iter().enumerate() {
            let tx = 12.0 + ((i % 3) as f32) * (tw + 6.0);
            let ty = 54.0 + ((i / 3) as f32) * 34.0;
            let hov = hov_zone == 2 && hov_item == i as i32;
            fill_round(tx, ty, tw, 28.0, 8.0, if *on { primary } else if hov { 0x2AFF_FFFF } else { 0x14FF_FFFF });
            draw_icon(11.0, Align::Center, if *on { accent_on } else { secondary }, tx + 4.0, ty, 16.0, 28.0, ico);
            draw_text(10.0, *on, Align::Left, if *on { accent_on } else { fg }, tx + 21.0, ty, tw - 23.0, 28.0, lbl);
        }

        // WM pills
        let wm_lbls = [("Retile", false), ("Monocle", monocle), ("Float", false), ("Theme", false)];
        let bw4 = ((w - 38) as f32) * 0.25;
        for (i, (lbl, act)) in wm_lbls.iter().enumerate() {
            let bx = 12.0 + (i as f32) * (bw4 + 4.6);
            let hov = hov_zone == 7 && hov_item == i as i32;
            fill_round(bx, 130.0, bw4, 24.0, 7.0, if *act { primary } else if hov { 0x28FF_FFFF } else { 0x14FF_FFFF });
            draw_text(9.8, *act, Align::Center, if *act { accent_on } else { fg }, bx, 130.0, bw4, 24.0, lbl);
        }

        draw_text(11.0, true, Align::Left, secondary, 14.0, 166.0, 230.0, 18.0, &format!("Windows ({})", apps.len()));
        if apps.is_empty() {
            draw_text(10.5, false, Align::Left, 0xFF8C_92AA, 14.0, 192.0, (w - 28) as f32, 22.0, "No visible windows");
        } else {
            let foot_y = (h - 40) as f32;
            let max_rows = (((foot_y - 190.0) / 32.0).floor() as usize).clamp(1, 6);
            for (ri, app) in apps.iter().take(max_rows).enumerate() {
                let ry = 188.0 + (ri as f32) * 32.0;
                let hov = hov_zone == 8 && hov_item == ri as i32;
                fill_round(12.0, ry, (w - 24) as f32, 28.0, 8.0, if app.active { 0x3A00_0000 | pal.primary } else if hov { 0x20FF_FFFF } else { 0x10FF_FFFF });
                if app.active {
                    fill_round(13.5, ry + 5.0, 3.0, 18.0, 1.5, primary);
                }
                if let Some(bmp) = icons.get_hwnd_icon(app.hwnd, &app.exe_path) {
                    draw_bmp_rounded(bmp, 18.0, ry + 5.0, 18.0, 18.0, 4.0, 1.0);
                }
                draw_text(10.0, true, Align::Left, primary, 40.0, ry, 24.0, 28.0, &format!("W{}", app.ws_idx + 1));
                draw_text(10.5, app.active, Align::Left, fg, 64.0, ry, (w - 98) as f32, 28.0, &app.title);
                if hov {
                    draw_icon(10.0, Align::Center, if hov_close { 0xFFF3_8BA8 } else { secondary }, (w - 36) as f32, ry, 20.0, 28.0, "\u{E711}");
                }
            }
        }

        let fy = (h - 38) as f32;
        let fw3 = ((w - 34) as f32) / 3.0;
        for (i, (lbl, dng)) in [("Reload WM", false), ("Browser", false), ("Lock PC", true)].iter().enumerate() {
            let fx = 12.0 + (i as f32) * (fw3 + 5.0);
            let hov = hov_zone == 9 && hov_item == i as i32;
            fill_round(fx, fy, fw3, 26.0, 7.0, if hov && *dng { 0x4CF3_8BA8 } else if hov { 0x3A00_0000 | pal.primary } else { 0x14FF_FFFF });
            draw_text(10.0, true, Align::Center, if *dng { 0xFFF3_8BA8 } else { fg }, fx, fy, fw3, 26.0, lbl);
        }
    }
    surf.end();
}

pub fn render_switcher_gpu(surf: &GpuSurface, w: i32, h: i32, pal: Palette, ws_idx: usize, sel: usize, sel_cur: f32, items: &[DockAppInfo], icons: &mut IconCache) {
    if !surf.begin(w, h) { return; }
    let primary = 0xFF00_0000 | pal.primary;
    let secondary = 0xFF00_0000 | pal.secondary;
    let fg = 0xFF00_0000 | pal.fg;

    draw_glass_card(0.0, 0.0, w as f32, h as f32, 18.0, pal);
    draw_text(12.0, true, Align::Center, primary, 12.0, 12.0, (w - 24) as f32, 20.0, &format!("Workspace {} • Switcher ({})", ws_idx + 1, items.len()));

    let cnt = items.len().min(6);
    if cnt == 0 {
        draw_text(11.5, false, Align::Center, secondary, 20.0, 58.0, (w - 40) as f32, 28.0, "No windows on this workspace");
    } else {
        for (i, app) in items.iter().take(6).enumerate() {
            let cx = 20.0 + (i as f32) * 144.0;
            let is_sel = i == sel;
            fill_round(cx, 44.0, 134.0, 92.0, 12.0, 0x14FF_FFFF);
            stroke_round(cx + 0.5, 44.5, 133.0, 91.0, 12.0, 0x1EFF_FFFF, 0.8);
            if let Some(bmp) = icons.get_hwnd_icon(app.hwnd, &app.exe_path) {
                draw_bmp_rounded(bmp, cx + 49.0, 58.0, 36.0, 36.0, 8.0, if app.minimized { 0.68 } else { 1.0 });
            } else {
                draw_icon(24.0, Align::Center, primary, cx + 43.0, 56.0, 48.0, 40.0, "\u{E737}");
            }
            if app.minimized {
                fill_round(cx + 96.0, 50.0, 30.0, 15.0, 6.0, 0x32FF_FFFF);
                draw_text(8.5, true, Align::Center, secondary, cx + 96.0, 50.0, 30.0, 15.0, "MIN");
            }
            draw_text(10.5, is_sel, Align::Center, if is_sel { primary } else { fg }, cx + 8.0, 102.0, 118.0, 24.0, &app.title);
        }
        // Smooth sliding focus card outline & soft glow overlay
        let max_idx = (cnt - 1) as f32;
        let sx = 20.0 + sel_cur.clamp(0.0, max_idx) * 144.0;
        fill_round(sx, 44.0, 134.0, 92.0, 12.0, 0x2600_0000 | pal.primary);
        stroke_round(sx + 0.5, 44.5, 133.0, 91.0, 12.0, primary, 1.8);
        fill_round(sx + 42.0, 44.0, 50.0, 2.5, 1.2, primary);
    }
    surf.end();
}

pub fn render_osd_gpu(surf: &GpuSurface, w: i32, h: i32, pal: Palette, is_vol: bool, pct: u32, fill_pct: f32, muted: bool) {
    if !surf.begin(w, h) { return; }
    let primary = 0xFF00_0000 | pal.primary;
    let fg = 0xFF00_0000 | pal.fg;
    draw_glass_card(0.0, 0.0, w as f32, h as f32, 16.0, pal);

    let ico = if is_vol {
        if muted { "\u{E74F}" } else { "\u{E995}" }
    } else {
        "\u{E706}"
    };
    let lbl = if is_vol && muted { "Muted".to_string() } else { format!("{}%", pct) };
    draw_icon(14.0, Align::Center, if is_vol && muted { 0xFFF3_8BA8 } else { primary }, 12.0, 0.0, 26.0, h as f32, ico);
    fill_round(44.0, (h as f32 - 8.0) * 0.5, (w - 104) as f32, 8.0, 4.0, 0x2EFF_FFFF);
    let fw = ((w - 104) as f32 * (fill_pct.clamp(0.0, 100.0) / 100.0)).max(6.0);
    fill_round(44.0, (h as f32 - 8.0) * 0.5, fw, 8.0, 4.0, if is_vol && muted { 0xFFF3_8BA8 } else { primary });
    draw_text(11.5, true, Align::Right, fg, (w - 56) as f32, 0.0, 44.0, h as f32, &lbl);
    surf.end();
}

pub fn hit_test_dock(mx: i32, my: i32, w: i32, h: i32, apps_len: usize) -> (i32, i32, bool) {
    let fx = mx as f32;
    let fy = my as f32;
    if w <= 90 {
        if fy >= 8.0 && fy <= 38.0 { return (1, 0, false); }
        for i in 0..4 {
            let y = 44.0 + (i as f32) * 28.0;
            if fy >= y && fy <= y + 25.0 { return (2, i, false); }
        }
        let qol_top = (h - 150) as f32;
        if fy >= 164.0 && fy < qol_top - 4.0 {
            let max_s = (((qol_top - 166.0) / 28.0).floor() as i32).clamp(1, 5);
            let idx = ((fy - 166.0) / 28.0).floor() as i32;
            if idx >= 0 && idx < max_s && (idx as usize) < apps_len { return (3, idx, false); }
        }
        if fy >= qol_top {
            let qi = ((fy - qol_top) / 28.0).floor() as i32;
            if qi >= 0 && qi < 5 { return (4, qi, false); }
        }
        return (0, -1, false);
    }
    if fy >= 8.0 && fy <= 36.0 {
        if fx >= (w - 60) as f32 && fx <= (w - 34) as f32 { return (5, 0, false); }
        if fx >= (w - 34) as f32 && fx <= (w - 8) as f32 { return (6, 0, false); }
    }
    let tw = ((w - 36) as f32) / 3.0;
    for i in 0..6 {
        let tx = 12.0 + ((i % 3) as f32) * (tw + 6.0);
        let ty = 54.0 + ((i / 3) as f32) * 34.0;
        if fx >= tx && fx <= tx + tw && fy >= ty && fy <= ty + 28.0 { return (2, i, false); }
    }
    let bw4 = ((w - 38) as f32) * 0.25;
    for i in 0..4 {
        let bx = 12.0 + (i as f32) * (bw4 + 4.6);
        if fx >= bx && fx <= bx + bw4 && fy >= 130.0 && fy <= 154.0 { return (7, i, false); }
    }
    let foot_y = (h - 40) as f32;
    if fy >= 186.0 && fy < foot_y {
        let max_rows = (((foot_y - 190.0) / 32.0).floor() as i32).clamp(1, 6);
        let ri = ((fy - 188.0) / 32.0).floor() as i32;
        if ri >= 0 && ri < max_rows && (ri as usize) < apps_len {
            let is_cls = fx >= (w - 38) as f32;
            return (8, ri, is_cls);
        }
    }
    let fy2 = (h - 38) as f32;
    let fw3 = ((w - 34) as f32) / 3.0;
    for i in 0..3 {
        let fx0 = 12.0 + (i as f32) * (fw3 + 5.0);
        if fx >= fx0 && fx <= fx0 + fw3 && fy >= fy2 && fy <= fy2 + 26.0 { return (9, i, false); }
    }
    (0, -1, false)
}
