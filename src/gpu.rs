#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;

use crate::win32::*;

extern "C" {
    fn gpu_init() -> i32;
    fn gpu_shutdown();
    fn gpu_create_surface(hwnd: Hwnd, w: i32, h: i32) -> *mut c_void;
    fn gpu_destroy_surface(s: *mut c_void);
    fn gpu_begin_frame(s: *mut c_void, w: i32, h: i32) -> i32;
    fn gpu_end_frame(s: *mut c_void);
    fn gpu_begin_batch();
    fn gpu_end_batch();
    fn gpu_commit();
    fn gpu_set_desktop_wallpaper(path: *const u16) -> i32;
    fn gpu_release_surface_backing(s: *mut c_void);
    fn gpu_wait_vblank() -> i32;
    fn gpu_set_opacity(s: *mut c_void, opacity: f32);
    fn gpu_set_offset(s: *mut c_void, dx: f32, dy: f32);
    fn gpu_set_visual_transform(s: *mut c_void, opacity: f32, scale: f32, cx: f32, cy: f32, dx: f32, dy: f32);

    fn gpu_fill_round_rect(x: f32, y: f32, w: f32, h: f32, r: f32, argb: u32);
    fn gpu_stroke_round_rect(x: f32, y: f32, w: f32, h: f32, r: f32, argb: u32, stroke_w: f32);
    fn gpu_fill_circle(cx: f32, cy: f32, r: f32, argb: u32);
    fn gpu_draw_line(x1: f32, y1: f32, x2: f32, y2: f32, argb: u32, stroke_w: f32);
    fn gpu_push_clip(x: f32, y: f32, w: f32, h: f32);
    fn gpu_pop_clip();

    fn gpu_draw_text(icon: i32, size: f32, bold: i32, align: i32, argb: u32, x: f32, y: f32, w: f32, h: f32, text: *const u16, len: i32);
    fn gpu_measure_text(icon: i32, size: f32, bold: i32, text: *const u16, len: i32) -> f32;

    fn gpu_bmp_from_pbgra(px: *const u8, w: i32, h: i32) -> *mut c_void;
    fn wic_decode_file_pbgra(path: *const u16, tw: i32, th: i32, out_px: *mut u8) -> i32;
    fn wic_decode_winrt_stream_pbgra(ras: *mut c_void, tw: i32, th: i32, out_px: *mut u8) -> i32;
    fn gpu_bmp_from_file(path: *const u16, tw: i32, th: i32) -> *mut c_void;
    fn gpu_bmp_from_winrt_stream(ras: *mut c_void, tw: i32, th: i32) -> *mut c_void;
    fn gpu_bmp_from_hicon(hicon: Hicon) -> *mut c_void;
    fn gpu_capture_hwnd_bmp(hwnd: Hwnd, pad_l: i32, pad_t: i32, cw: i32, ch: i32, use_screen: i32, sx: i32, sy: i32) -> *mut c_void;
    fn gpu_destroy_bmp(b: *mut c_void);
    fn gpu_draw_bmp_rounded(b: *mut c_void, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32);
    fn gpu_draw_bmp_raw_fit(b: *mut c_void, x: f32, y: f32, w: f32, h: f32);
    fn gpu_draw_bmp_raw_alpha(b: *mut c_void, x: f32, y: f32, w: f32, h: f32, opacity: f32);
    fn gpu_draw_wallpaper_transition(old_b: *mut c_void, new_b: *mut c_void, w: f32, h: f32, cx: f32, cy: f32, e: f32, mode: i32, primary_rgb: u32, sec_rgb: u32);
    pub fn gpu_get_radio_states(wifi_on: *mut i32, bt_on: *mut i32) -> i32;
    pub fn gpu_set_radio_state(kind: i32, enable: i32) -> i32;
    pub fn gpu_bt_set_connected(addr: u64, connect: i32) -> i32;
    pub fn gpu_bt_audio_oneshot(addr: u64, reconnect: i32) -> i32;
    pub fn gpu_bt_reactivate_a2dp(addr: u64) -> i32;
    pub fn gpu_bt_query_devices(include_unpaired: i32, cb: unsafe extern "C" fn(*const u16, *const u16, u64, i32, i32, i32, *mut c_void), ctx: *mut c_void) -> i32;
    pub fn gpu_bt_pair_device(dev_id: *const u16) -> i32;
    pub fn gpu_bt_unpair_device(dev_id: *const u16) -> i32;
    fn gpu_desktop_surface_sig(out_sig: *mut u64) -> i32;
}

pub fn desktop_surface_sig() -> Option<u64> {
    let mut sig = 0u64;
    if unsafe { gpu_desktop_surface_sig(&mut sig) } != 0 { Some(sig) } else { None }
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum Align {
    Left = 0,
    Center = 1,
    Right = 2,
}

pub fn init_gpu() -> bool {
    unsafe { gpu_init() != 0 }
}

pub fn shutdown_gpu() {
    unsafe { gpu_shutdown(); }
}

pub fn commit_gpu() {
    unsafe { gpu_commit(); }
}

pub fn begin_batch() {
    unsafe { gpu_begin_batch(); }
}

pub fn end_batch() {
    unsafe { gpu_end_batch(); }
}

pub fn set_desktop_wallpaper(path_wide: &[u16]) -> bool {
    unsafe { gpu_set_desktop_wallpaper(path_wide.as_ptr()) != 0 }
}

pub fn wait_vblank() -> bool {
    unsafe { gpu_wait_vblank() != 0 }
}

pub struct GpuSurface {
    ptr: *mut c_void,
}

impl GpuSurface {
    pub fn create(hwnd: Hwnd, w: i32, h: i32) -> Self {
        Self { ptr: unsafe { gpu_create_surface(hwnd, w, h) } }
    }
    pub fn is_valid(&self) -> bool { !self.ptr.is_null() }
    pub fn begin(&self, w: i32, h: i32) -> bool {
        !self.ptr.is_null() && unsafe { gpu_begin_frame(self.ptr, w, h) != 0 }
    }
    pub fn end(&self) {
        if !self.ptr.is_null() { unsafe { gpu_end_frame(self.ptr); } }
    }
    pub fn set_opacity(&self, opacity: f32) {
        if !self.ptr.is_null() { unsafe { gpu_set_opacity(self.ptr, opacity); } }
    }
    pub fn set_offset(&self, dx: f32, dy: f32) {
        if !self.ptr.is_null() { unsafe { gpu_set_offset(self.ptr, dx, dy); } }
    }
    pub fn set_transform(&self, opacity: f32, scale: f32, cx: f32, cy: f32, dx: f32, dy: f32) {
        if !self.ptr.is_null() { unsafe { gpu_set_visual_transform(self.ptr, opacity, scale, cx, cy, dx, dy); } }
    }
    pub fn release_backing(&self) {
        if !self.ptr.is_null() { unsafe { gpu_release_surface_backing(self.ptr); } }
    }
}

impl Drop for GpuSurface {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { gpu_destroy_surface(self.ptr); }
            self.ptr = null_mut();
        }
    }
}

pub struct GpuBmp {
    pub ptr: *mut c_void,
}

impl GpuBmp {
    pub fn from_pbgra(px: &[u8], w: i32, h: i32) -> Option<Self> {
        if px.len() < (w * h * 4) as usize { return None; }
        let ptr = unsafe { gpu_bmp_from_pbgra(px.as_ptr(), w, h) };
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
    pub fn from_file(path: &str, tw: i32, th: i32) -> Option<Self> {
        let wp = wide(path);
        let ptr = unsafe { gpu_bmp_from_file(wp.as_ptr(), tw, th) };
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
    pub fn from_winrt_stream(ras: *mut c_void, tw: i32, th: i32) -> Option<Self> {
        let ptr = unsafe { gpu_bmp_from_winrt_stream(ras, tw, th) };
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
    pub fn from_hicon(hicon: Hicon) -> Option<Self> {
        let ptr = unsafe { gpu_bmp_from_hicon(hicon) };
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
    pub fn capture_hwnd(hwnd: Hwnd, pad: Rect, cw: i32, ch: i32, use_screen: bool, sx: i32, sy: i32) -> Option<Self> {
        let ptr = unsafe { gpu_capture_hwnd_bmp(hwnd, pad.left, pad.top, cw, ch, if use_screen { 1 } else { 0 }, sx, sy) };
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
}

impl Drop for GpuBmp {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { gpu_destroy_bmp(self.ptr); }
            self.ptr = null_mut();
        }
    }
}

pub fn fill_round(x: f32, y: f32, w: f32, h: f32, r: f32, argb: u32) {
    unsafe { gpu_fill_round_rect(x, y, w, h, r, argb); }
}

pub fn stroke_round(x: f32, y: f32, w: f32, h: f32, r: f32, argb: u32, sw: f32) {
    unsafe { gpu_stroke_round_rect(x, y, w, h, r, argb, sw); }
}

pub fn fill_circle(cx: f32, cy: f32, r: f32, argb: u32) {
    unsafe { gpu_fill_circle(cx, cy, r, argb); }
}

pub fn draw_line(x1: f32, y1: f32, x2: f32, y2: f32, argb: u32, sw: f32) {
    unsafe { gpu_draw_line(x1, y1, x2, y2, argb, sw); }
}

pub fn push_clip(x: f32, y: f32, w: f32, h: f32) {
    unsafe { gpu_push_clip(x, y, w, h); }
}

pub fn pop_clip() {
    unsafe { gpu_pop_clip(); }
}

pub fn draw_text(size: f32, bold: bool, align: Align, argb: u32, x: f32, y: f32, w: f32, h: f32, s: &str) {
    if s.is_empty() { return; }
    let wu = wide_slice(s);
    unsafe { gpu_draw_text(0, size, if bold { 1 } else { 0 }, align as i32, argb, x, y, w, h, wu.as_ptr(), wu.len() as i32); }
}

pub fn draw_icon(size: f32, align: Align, argb: u32, x: f32, y: f32, w: f32, h: f32, glyph: &str) {
    if glyph.is_empty() { return; }
    let wu = wide_slice(glyph);
    unsafe { gpu_draw_text(1, size, 0, align as i32, argb, x, y, w, h, wu.as_ptr(), wu.len() as i32); }
}

pub fn measure_text(size: f32, bold: bool, s: &str) -> f32 {
    if s.is_empty() { return 0.0; }
    let wu = wide_slice(s);
    unsafe { gpu_measure_text(0, size, if bold { 1 } else { 0 }, wu.as_ptr(), wu.len() as i32) }
}

pub fn draw_bmp_rounded(b: &GpuBmp, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32) {
    unsafe { gpu_draw_bmp_rounded(b.ptr, x, y, w, h, r, opacity); }
}

pub fn draw_bmp_fit(b: &GpuBmp, x: f32, y: f32, w: f32, h: f32) {
    unsafe { gpu_draw_bmp_raw_fit(b.ptr, x, y, w, h); }
}

pub fn draw_bmp_cover(b: &GpuBmp, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    unsafe { gpu_draw_bmp_raw_alpha(b.ptr, x, y, w, h, opacity); }
}

/// Pure wallpaper animation selector: caps animated modes strictly to the 3
/// cleanest GPU styles (`fade`, `circle`, `wipe`) plus `none` (instant swap).
/// Rejects/maps legacy names such as `blade` / `diamond` / `aperture` safely.
#[inline]
pub fn wallpaper_mode_for_style(style: &str, cycle_idx: i32) -> Option<i32> {
    match style.trim().to_ascii_lowercase().as_str() {
        "none" | "instant" | "off" => None,
        "fade" | "crossfade" => Some(0),
        "circle" | "radial" | "iris" => Some(1),
        "wipe" | "slide" | "curtain" => Some(2),
        "cycle" | "auto" | "" => Some(cycle_idx.rem_euclid(3)),
        _ => Some(0), // safe fallback for removed modes ("blade", "diamond", etc.)
    }
}

#[inline]
pub fn wallpaper_wipe_dir_code(dir: &str) -> i32 {
    match dir.trim().to_ascii_lowercase().as_str() {
        "right_to_left" | "rtl" | "left" => 1,
        "top_to_bottom" | "ttb" | "down" => 2,
        "bottom_to_top" | "btt" | "up" => 3,
        _ => 0, // left_to_right
    }
}

#[inline]
pub fn pack_wallpaper_mode(base_mode: i32, dir_code: i32) -> i32 {
    ((dir_code & 0x3) << 8) | (base_mode.clamp(0, 2) & 0xFF)
}

pub fn draw_wallpaper_transition(old_b: Option<&GpuBmp>, new_b: &GpuBmp, w: f32, h: f32, cx: f32, cy: f32, e: f32, mode: i32, primary_rgb: u32, sec_rgb: u32) {
    let ob = old_b.map(|b| b.ptr).unwrap_or(null_mut());
    unsafe { gpu_draw_wallpaper_transition(ob, new_b.ptr, w, h, cx, cy, e, mode, primary_rgb, sec_rgb); }
}

pub fn draw_pill_bg(x: f32, y: f32, w: f32, h: f32, r: f32, hovered: bool, pal: Palette) {
    let bg = if hovered { 0xEE22_2336 } else { 0xDD14_1522 };
    let border = if hovered { 0x9900_0000 | pal.primary } else { 0x2EBB_C4DC };
    fill_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, bg);
    if hovered {
        fill_round(x + 1.5, y + 1.5, w - 3.0, h - 3.0, (r - 1.0).max(2.0), 0x1800_0000 | pal.primary);
    }
    stroke_round(x + 0.75, y + 0.75, w - 1.5, h - 1.5, (r - 0.5).max(2.0), border, 1.0);
}

pub fn draw_glass_card(x: f32, y: f32, w: f32, h: f32, r: f32, pal: Palette) {
    fill_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, 0xEE13_1420);
    stroke_round(x + 0.75, y + 0.75, w - 1.5, h - 1.5, r, 0x5200_0000 | pal.primary, 1.15);
    stroke_round(x + 1.8, y + 1.8, w - 3.6, h - 3.6, (r - 1.2).max(2.0), 0x16FF_FFFF, 0.75);
}

pub struct IconCache {
    pub path_cache: HashMap<String, Option<GpuBmp>>,
    pub hwnd_cache: HashMap<isize, Option<GpuBmp>>,
}

impl IconCache {
    pub fn new() -> Self {
        Self { path_cache: HashMap::new(), hwnd_cache: HashMap::new() }
    }

    pub fn get_path_icon(&mut self, path: &str) -> Option<&GpuBmp> {
        if path.is_empty() || path.starts_with("ms-settings:") || path.starts_with("shell:") {
            return None;
        }
        if !self.path_cache.contains_key(path) {
            let bmp = extract_path_gpu_bmp(path);
            self.path_cache.insert(path.to_string(), bmp);
        }
        self.path_cache.get(path).and_then(|o| o.as_ref())
    }

    pub fn get_hwnd_icon(&mut self, hwnd: Hwnd, exe_path: &str) -> Option<&GpuBmp> {
        let key = hwnd as isize;
        if !self.hwnd_cache.contains_key(&key) {
            let mut bmp: Option<GpuBmp> = None;
            unsafe {
                let mut hico: Hicon = null_mut();
                let mut res: usize = 0;
                if SendMessageTimeoutW(hwnd, WM_GETICON, 2, 0, 2, 40, &mut res) != 0 && res != 0 {
                    hico = res as Hicon;
                } else if SendMessageTimeoutW(hwnd, WM_GETICON, 1, 0, 2, 40, &mut res) != 0 && res != 0 {
                    hico = res as Hicon;
                } else {
                    let clp = GetClassLongPtrW(hwnd, -14);
                    if clp != 0 { hico = clp as Hicon; }
                }
                if !hico.is_null() {
                    bmp = GpuBmp::from_hicon(hico);
                }
            }
            if bmp.is_none() && !exe_path.is_empty() {
                if let Some(p) = self.get_path_icon(exe_path) {
                    return Some(p);
                }
                return None;
            }
            self.hwnd_cache.insert(key, bmp);
        }
        self.hwnd_cache.get(&key).and_then(|o| o.as_ref())
    }
}

fn extract_path_gpu_bmp(path: &str) -> Option<GpuBmp> {
    let wp = wide(path);
    unsafe {
        let mut sfi: ShFileInfoW = std::mem::zeroed();
        let res = SHGetFileInfoW(wp.as_ptr(), 0, &mut sfi, std::mem::size_of::<ShFileInfoW>() as u32, SHGFI_ICON | SHGFI_LARGEICON);
        if res != 0 && !sfi.h_icon.is_null() {
            let bmp = GpuBmp::from_hicon(sfi.h_icon);
            let _ = DestroyIcon(sfi.h_icon);
            if bmp.is_some() { return bmp; }
        }
        let mut lg: Hicon = null_mut();
        let mut sm: Hicon = null_mut();
        let n = ExtractIconExW(wp.as_ptr(), 0, &mut lg, &mut sm, 1);
        if n > 0 {
            let h = if !lg.is_null() { lg } else { sm };
            let bmp = if !h.is_null() { GpuBmp::from_hicon(h) } else { None };
            if !lg.is_null() { let _ = DestroyIcon(lg); }
            if !sm.is_null() { let _ = DestroyIcon(sm); }
            return bmp;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallpaper_modes_capped_to_three_clean_styles() {
        assert_eq!(wallpaper_mode_for_style("none", 0), None);
        assert_eq!(wallpaper_mode_for_style("instant", 2), None);
        assert_eq!(wallpaper_mode_for_style("fade", 0), Some(0));
        assert_eq!(wallpaper_mode_for_style("circle", 0), Some(1));
        assert_eq!(wallpaper_mode_for_style("wipe", 0), Some(2));
        // Removed legacy heavy modes fall back safely to fade (0)
        assert_eq!(wallpaper_mode_for_style("blade", 0), Some(0));
        assert_eq!(wallpaper_mode_for_style("diamond", 1), Some(0));
        assert_eq!(wallpaper_mode_for_style("aperture", 2), Some(0));
        // Cycle wraps strictly over 0..=2 (max 3 animated modes)
        assert_eq!(wallpaper_mode_for_style("cycle", 0), Some(0));
        assert_eq!(wallpaper_mode_for_style("cycle", 1), Some(1));
        assert_eq!(wallpaper_mode_for_style("cycle", 2), Some(2));
        assert_eq!(wallpaper_mode_for_style("cycle", 3), Some(0));
        // Wipe directions pack cleanly into upper byte
        assert_eq!(pack_wallpaper_mode(2, wallpaper_wipe_dir_code("left_to_right")), 0x0002);
        assert_eq!(pack_wallpaper_mode(2, wallpaper_wipe_dir_code("right_to_left")), 0x0102);
        assert_eq!(pack_wallpaper_mode(2, wallpaper_wipe_dir_code("top_to_bottom")), 0x0202);
        assert_eq!(pack_wallpaper_mode(2, wallpaper_wipe_dir_code("bottom_to_top")), 0x0302);
    }
}
