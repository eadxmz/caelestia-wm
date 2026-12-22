#![allow(dead_code, non_snake_case)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::animation::{AnimRect, AnimationConfig, AnimationEngine, BezierCurve, DamageRect, Vec2, WindowAnimId};
use crate::config::get_config_snapshot;
use crate::dock_ui::RAIL_W;
use crate::gpu::{stroke_round, GpuSurface};
use crate::win32::*;

// ============================================================
// Native Hyprland-style BSP Tiling Window Manager
// ============================================================
pub const WS_COUNT: usize = 5;

#[inline]
fn gap_outer() -> i32 {
    crate::config::get_config_snapshot().general.gap_outer
}

#[inline]
fn gap_inner() -> i32 {
    crate::config::get_config_snapshot().general.gap_inner
}

#[inline]
pub fn commit_swp_flags(no_size: bool, async_pos: bool) -> u32 {
    // Omit SWP_NOCOPYBITS so DWM preserves client GPU surfaces across slide/move frames
    // instead of forcing every app to repaint its entire window 60x/second.
    let mut fl = SWP_NOZORDER | SWP_NOACTIVATE;
    if no_size { fl |= SWP_NOSIZE; }
    if async_pos { fl |= SWP_ASYNCWINDOWPOS; }
    fl
}

#[inline]
pub fn unpark_needs_resize(has_os: bool, os_w: i32, os_h: i32, target_w: i32, target_h: i32) -> bool {
    !has_os || (os_w - target_w).abs() > 2 || (os_h - target_h).abs() > 2
}

/// Delayed GPU-composited animation progress:
/// - `elapsed_ms < delay_ms` => `None` (settle phase: lets DWM finish parking/unparking
///   and sizing client textures cleanly BEFORE frame 1 glides — zero hitch / CPU spike).
/// - `delay_ms <= elapsed_ms < delay_ms + dur_ms` => `Some(t)` in `[0.0, 1.0)`.
/// - `elapsed_ms >= delay_ms + dur_ms` => `Some(1.0)` (finish & release thumbnails).
#[inline]
pub fn delayed_gpu_progress(elapsed_ms: f64, delay_ms: f64, dur_ms: f64) -> Option<f32> {
    if elapsed_ms < delay_ms {
        None
    } else if dur_ms <= 0.0 || elapsed_ms >= delay_ms + dur_ms {
        Some(1.0)
    } else {
        Some(((elapsed_ms - delay_ms) / dur_ms).clamp(0.0, 1.0) as f32)
    }
}

/// Balanced grid layout helper: distributes `n` windows cleanly across `bounds`
/// (e.g., 5 windows -> 2 rows of [2, 3]) with strict non-overlapping cells so
/// adding a 5th terminal never squeezes 3 narrow panes into a half-width column
/// or spills across an adjacent column (like `Snipping Tool` in `image_79e176.jpg`).
pub fn compute_balanced_grid_rects(hwnds: &[isize], bounds: Rect, gap: i32) -> Vec<(isize, Rect)> {
    let n = hwnds.len();
    if n == 0 { return Vec::new(); }
    let bw = (bounds.right - bounds.left).max(40);
    let bh = (bounds.bottom - bounds.top).max(40);
    if n == 1 {
        return vec![(hwnds[0], bounds)];
    }
    let rows = if n <= 2 { 1 } else if n <= 6 { 2 } else { ((n as f32).sqrt().ceil() as usize).max(2) };
    let base_cols = n / rows;
    let extra = n % rows;
    let row_avail = (bh - gap * ((rows - 1) as i32)).max(20);
    let mut out = Vec::with_capacity(n);
    let mut idx = 0usize;
    let mut cur_y = bounds.top;
    for r in 0..rows {
        let cols_in_row = base_cols + if r >= rows - extra { 1 } else { 0 };
        let row_h = if r == rows - 1 { bounds.bottom - cur_y } else { row_avail / (rows as i32) };
        let col_avail = (bw - gap * ((cols_in_row.saturating_sub(1)) as i32)).max(20);
        let mut cur_x = bounds.left;
        for c in 0..cols_in_row {
            let col_w = if c == cols_in_row - 1 { bounds.right - cur_x } else { col_avail / (cols_in_row as i32) };
            let cell = Rect {
                left: cur_x,
                top: cur_y,
                right: (cur_x + col_w).min(bounds.right),
                bottom: (cur_y + row_h).min(bounds.bottom),
            };
            out.push((hwnds[idx], cell));
            idx += 1;
            cur_x = cell.right + gap;
        }
        cur_y += row_h + gap;
    }
    out
}

/// Strict cell clamping: a tiled child rect (plus DWM shadow pad) may NEVER
/// exceed its assigned cell bounds (`to`), eliminating cross-column bleed over
/// adjacent windows like `Snipping Tool`.
#[inline]
pub fn clamp_tile_to_cell(to: Rect, pad: Rect, bounds: Rect) -> Rect {
    let min_l = bounds.left - pad.left;
    let max_r = bounds.right + pad.right;
    let min_t = bounds.top - pad.top;
    let max_b = bounds.bottom + pad.bottom;
    Rect {
        left: (to.left - pad.left).max(min_l),
        top: (to.top - pad.top).max(min_t),
        right: (to.right + pad.right).min(max_r),
        bottom: (to.bottom + pad.bottom).min(max_b),
    }
}

pub const WS_ANIM_DELAY_MS: f64 = 0.0;
pub const WS_ANIM_DUR_MS: f64 = 190.0;
pub const TILE_ANIM_DELAY_MS: f64 = 0.0;
pub const TILE_ANIM_DUR_MS: f64 = 180.0;

/// Strict per-workspace close-target guard: `Win+Q` may ONLY close a visible,
/// uncloaked window belonging to `active_ws` (never bleeding to another WS).
#[inline]
pub fn resolve_close_target(
    sys_fg: isize,
    sys_fg_valid_on_active_ws: bool,
    fallback: Option<isize>,
    fallback_valid_on_active_ws: bool,
) -> Option<isize> {
    if sys_fg != 0 && sys_fg_valid_on_active_ws {
        return Some(sys_fg);
    }
    if let Some(fb) = fallback {
        if fb != 0 && fallback_valid_on_active_ws {
            return Some(fb);
        }
    }
    None
}

/// Pure monocle toggle (Hyprland `fullscreen 1`): keeps bar, dock, and focus
/// border visible while maximizing the focused window across the work area.
/// - Pressing `Win+F` enters monocle for `target`.
/// - Focusing a different window while monocle is active switches monocle to it.
/// - Pressing `Win+F` again on the same monocle window exits back to tiling.
#[inline]
/// Pure rule: when a new tiled window opens while monocle (`Win+F`) is active,
/// keep monocle enabled and promote the newly opened window on top instead of
/// dragging the workspace back into a tiled grid.
#[inline]
pub fn monocle_state_on_new_window(cur_monocle: bool, new_hwnd: isize) -> (bool, isize) {
    (cur_monocle, new_hwnd)
}

pub fn toggle_monocle_state(cur_monocle: bool, cur_focused: Option<isize>, target: isize) -> (bool, isize) {
    if cur_monocle && cur_focused == Some(target) {
        (false, target)
    } else {
        (true, target)
    }
}

/// Ensures exiting `Win+F` fullscreen never restores to a monitor-covering rect
/// (which would immediately re-trigger fullscreen detection).
#[inline]
pub fn sanitize_fullscreen_restore_rect(prev_rect: Rect, monitor: Rect, work_bounds: Rect) -> Rect {
    let mw = (monitor.right - monitor.left).max(1);
    let mh = (monitor.bottom - monitor.top).max(1);
    let pw = prev_rect.right - prev_rect.left;
    let ph = prev_rect.bottom - prev_rect.top;
    if pw < 100 || ph < 80 || (pw >= mw - 4 && ph >= mh - 4) {
        work_bounds
    } else {
        prev_rect
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum GpuThumbKind {
    WsSwitch,
    Tile,
}

pub struct GpuThumbItem {
    pub thumb: Handle,
    pub anim_id: WindowAnimId,
    pub start_opacity: u8,
    pub last_rect: Rect,
    pub last_op: u8,
}

/// Pure guard: a window whose WS_THICKFRAME was stripped by Caelestia (or a
/// terminal like alacritty.exe) MUST NOT be misclassified as a fixed-size dialog
/// (which caused all 4 Alacritty terminals to auto-float stacked at 1312x708).
#[inline]
pub fn is_truly_fixed_size(style: u32, already_stripped: bool, is_terminal: bool) -> bool {
    !already_stripped && !is_terminal && (style & WS_THICKFRAME) == 0
}

#[inline]
fn anim_ms() -> f64 {
    let a = crate::config::get_config_snapshot().animations;
    if a.enabled { a.duration_ms.clamp(110.0, 185.0) } else { 0.0 }
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum SplitAxis {
    Vertical,   // left | right (split along X)
    Horizontal, // top / bottom (split along Y)
}

impl SplitAxis {
    fn flip(self) -> Self {
        match self { SplitAxis::Vertical => SplitAxis::Horizontal, SplitAxis::Horizontal => SplitAxis::Vertical }
    }
}

#[derive(Clone)]
pub enum BspNode {
    Leaf(isize),
    Split {
        axis: SplitAxis,
        ratio: f32,
        a: Box<BspNode>,
        b: Box<BspNode>,
    },
}

impl BspNode {
    fn contains(&self, target: isize) -> bool {
        match self {
            BspNode::Leaf(h) => *h == target,
            BspNode::Split { a, b, .. } => a.contains(target) || b.contains(target),
        }
    }

    fn collect_leaves(&self, out: &mut Vec<isize>) {
        match self {
            BspNode::Leaf(h) => out.push(*h),
            BspNode::Split { a, b, .. } => { a.collect_leaves(out); b.collect_leaves(out); }
        }
    }

    fn insert(&mut self, new_hwnd: isize, focus_hwnd: Option<isize>, rect: Rect, gap_in: i32, explicit_axis: Option<SplitAxis>) {
        match self {
            BspNode::Leaf(existing) => {
                let axis = explicit_axis.unwrap_or_else(|| {
                    if (rect.right - rect.left) >= (rect.bottom - rect.top) {
                        SplitAxis::Vertical
                    } else {
                        SplitAxis::Horizontal
                    }
                });
                let old = *existing;
                *self = BspNode::Split {
                    axis,
                    ratio: 0.5,
                    a: Box::new(BspNode::Leaf(old)),
                    b: Box::new(BspNode::Leaf(new_hwnd)),
                };
            }
            BspNode::Split { axis, ratio, a, b } => {
                let (ra, rb) = split_rect(rect, *axis, *ratio, gap_in);
                let lc_a = a.leaf_count();
                let lc_b = b.leaf_count();
                let min_w = 240;
                let min_h = 150;
                if let Some(fh) = focus_hwnd {
                    if a.contains(fh) && (lc_a <= lc_b || explicit_axis.is_some()) && (ra.right - ra.left >= min_w && ra.bottom - ra.top >= min_h) {
                        a.insert(new_hwnd, Some(fh), ra, gap_in, explicit_axis);
                        return;
                    }
                    if b.contains(fh) && (lc_b <= lc_a || explicit_axis.is_some()) && (rb.right - rb.left >= min_w && rb.bottom - rb.top >= min_h) {
                        b.insert(new_hwnd, Some(fh), rb, gap_in, explicit_axis);
                        return;
                    }
                }
                if lc_b <= lc_a {
                    b.insert(new_hwnd, focus_hwnd, rb, gap_in, explicit_axis);
                } else {
                    a.insert(new_hwnd, focus_hwnd, ra, gap_in, explicit_axis);
                }
            }
        }
    }

    fn leaf_count(&self) -> usize {
        match self {
            BspNode::Leaf(_) => 1,
            BspNode::Split { a, b, .. } => a.leaf_count() + b.leaf_count(),
        }
    }

    fn largest_leaf(&self, rect: Rect, gap_in: i32) -> (isize, i64, Rect) {
        match self {
            BspNode::Leaf(h) => {
                let w = (rect.right - rect.left).max(1) as i64;
                let ht = (rect.bottom - rect.top).max(1) as i64;
                (*h, w * ht, rect)
            }
            BspNode::Split { axis, ratio, a, b } => {
                let (ra, rb) = split_rect(rect, *axis, *ratio, gap_in);
                let la = a.largest_leaf(ra, gap_in);
                let lb = b.largest_leaf(rb, gap_in);
                if la.1 >= lb.1 { la } else { lb }
            }
        }
    }

    fn remove(self, target: isize) -> Option<BspNode> {
        match self {
            BspNode::Leaf(h) => if h == target { None } else { Some(BspNode::Leaf(h)) },
            BspNode::Split { axis, ratio, a, b } => {
                let na = a.remove(target);
                let nb = b.remove(target);
                match (na, nb) {
                    (Some(la), Some(lb)) => Some(BspNode::Split { axis, ratio, a: Box::new(la), b: Box::new(lb) }),
                    (Some(la), None) => Some(la),
                    (None, Some(lb)) => Some(lb),
                    (None, None) => None,
                }
            }
        }
    }

    fn swap_leaves(&mut self, h1: isize, h2: isize) {
        match self {
            BspNode::Leaf(h) => {
                if *h == h1 { *h = h2; }
                else if *h == h2 { *h = h1; }
            }
            BspNode::Split { a, b, .. } => {
                a.swap_leaves(h1, h2);
                b.swap_leaves(h1, h2);
            }
        }
    }

    fn promote(&mut self, target: isize) {
        let mut leaves = Vec::new();
        self.collect_leaves(&mut leaves);
        if let Some(&first) = leaves.first() {
            if first != target && leaves.contains(&target) {
                self.swap_leaves(first, target);
            }
        }
    }

    fn flip_at(&mut self, target: Option<isize>) {
        if let BspNode::Split { axis, a, b, .. } = self {
            let mut flipped = false;
            if let Some(t) = target {
                if matches!(&**a, BspNode::Leaf(h) if *h == t) || matches!(&**b, BspNode::Leaf(h) if *h == t) {
                    *axis = axis.flip();
                    return;
                }
                if a.contains(t) { a.flip_at(Some(t)); flipped = true; }
                else if b.contains(t) { b.flip_at(Some(t)); flipped = true; }
            }
            if !flipped {
                *axis = axis.flip();
            }
        }
    }

    fn resize_at(&mut self, target: isize, want_axis: SplitAxis, delta: f32) -> bool {
        match self {
            BspNode::Leaf(_) => false,
            BspNode::Split { axis, ratio, a, b } => {
                let in_a = a.contains(target);
                let in_b = b.contains(target);
                if in_a && a.resize_at(target, want_axis, delta) { return true; }
                if in_b && b.resize_at(target, want_axis, delta) { return true; }
                if *axis == want_axis && (in_a || in_b) {
                    let sign = if in_a { 1.0 } else { -1.0 };
                    *ratio = (*ratio + sign * delta).clamp(0.18, 0.82);
                    return true;
                }
                false
            }
        }
    }

    fn compute_rects(&self, rect: Rect, min_sizes: &HashMap<isize, (i32, i32)>, out: &mut Vec<(isize, Rect)>) {
        let gap = gap_inner();
        match self {
            BspNode::Leaf(h) => out.push((*h, rect)),
            BspNode::Split { axis, ratio, a, b } => {
                let min_a = a.min_extent(*axis, min_sizes, gap);
                let min_b = b.min_extent(*axis, min_sizes, gap);
                let (ra, rb) = split_rect_clamped(rect, *axis, *ratio, gap, min_a, min_b);
                a.compute_rects(ra, min_sizes, out);
                b.compute_rects(rb, min_sizes, out);
            }
        }
    }

    fn min_extent(&self, axis: SplitAxis, min_sizes: &HashMap<isize, (i32, i32)>, gap: i32) -> i32 {
        match self {
            BspNode::Leaf(h) => {
                if let Some(&(mw, mh)) = min_sizes.get(h) {
                    match axis { SplitAxis::Vertical => mw, SplitAxis::Horizontal => mh }
                } else {
                    0
                }
            }
            BspNode::Split { axis: sa, a, b, .. } => {
                let ma = a.min_extent(axis, min_sizes, gap);
                let mb = b.min_extent(axis, min_sizes, gap);
                if *sa == axis {
                    if ma > 0 && mb > 0 { ma + gap + mb } else { ma + mb }
                } else {
                    ma.max(mb)
                }
            }
        }
    }

    fn split_overflow(a: &BspNode, b: &BspNode, axis: SplitAxis, ratio: f32, rect: Rect, min_sizes: &HashMap<isize, (i32, i32)>) -> (i32, Rect, Rect) {
        let gap = gap_inner();
        let min_a = a.min_extent(axis, min_sizes, gap);
        let min_b = b.min_extent(axis, min_sizes, gap);
        let avail = match axis {
            SplitAxis::Vertical => (rect.right - rect.left - gap).max(20),
            SplitAxis::Horizontal => (rect.bottom - rect.top - gap).max(20),
        };
        let split_ov = if min_a > 0 && min_b > 0 { (min_a + min_b - avail).max(0) } else { 0 };
        let (ra, rb) = split_rect_clamped(rect, axis, ratio, gap, min_a, min_b);
        let total = split_ov + a.overflow_sum(ra, min_sizes) + b.overflow_sum(rb, min_sizes);
        (total, ra, rb)
    }

    fn overflow_sum(&self, rect: Rect, min_sizes: &HashMap<isize, (i32, i32)>) -> i32 {
        match self {
            BspNode::Leaf(h) => {
                if let Some(&(mw, mh)) = min_sizes.get(h) {
                    (mw - (rect.right - rect.left)).max(0) + (mh - (rect.bottom - rect.top)).max(0)
                } else {
                    0
                }
            }
            BspNode::Split { axis, ratio, a, b } => Self::split_overflow(a, b, *axis, *ratio, rect, min_sizes).0,
        }
    }

    fn rebalance_for_mins(&mut self, rect: Rect, min_sizes: &HashMap<isize, (i32, i32)>, allow_flip: bool) {
        if let BspNode::Split { axis, ratio, a, b } = self {
            let (mut now_ov, _, _) = Self::split_overflow(a, b, *axis, *ratio, rect, min_sizes);
            if allow_flip && now_ov > 0 {
                // 1) Flip split axis when perpendicular orientation eliminates or reduces min-size conflict
                let alt = axis.flip();
                let (alt_ov, _, _) = Self::split_overflow(a, b, alt, 0.5, rect, min_sizes);
                if alt_ov + 16 < now_ov {
                    *axis = alt;
                    *ratio = 0.5;
                    now_ov = alt_ov;
                }
            }
            if now_ov > 0 {
                // 2) Swap a conflicted leaf across sibling branches (e.g. tall Snipping Tool -> full-height column)
                let mut la = Vec::new();
                let mut lb = Vec::new();
                a.collect_leaves(&mut la);
                b.collect_leaves(&mut lb);
                if la.len() <= 4 && lb.len() <= 4 {
                    let mut best = (now_ov, 0isize, 0isize);
                    for &ha in &la {
                        for &hb in &lb {
                            a.swap_leaves(ha, hb);
                            b.swap_leaves(ha, hb);
                            let (cand_ov, _, _) = Self::split_overflow(a, b, *axis, *ratio, rect, min_sizes);
                            a.swap_leaves(ha, hb);
                            b.swap_leaves(ha, hb);
                            if cand_ov + 16 < best.0 {
                                best = (cand_ov, ha, hb);
                            }
                        }
                    }
                    if best.1 != 0 {
                        a.swap_leaves(best.1, best.2);
                        b.swap_leaves(best.1, best.2);
                    }
                }
            }
            let (_, ra, rb) = Self::split_overflow(a, b, *axis, *ratio, rect, min_sizes);
            a.rebalance_for_mins(ra, min_sizes, true);
            b.rebalance_for_mins(rb, min_sizes, true);
        }
    }
}

fn split_rect(r: Rect, axis: SplitAxis, ratio: f32, gap: i32) -> (Rect, Rect) {
    split_rect_clamped(r, axis, ratio, gap, 0, 0)
}

fn split_rect_clamped(r: Rect, axis: SplitAxis, ratio: f32, gap: i32, min_a: i32, min_b: i32) -> (Rect, Rect) {
    match axis {
        SplitAxis::Vertical => {
            let total = (r.right - r.left).max(40);
            let avail = (total - gap).max(20);
            let floor_w = (avail / 3).min(160).max(10);
            let mut left_w = (avail as f32 * ratio).round() as i32;
            if min_a > 0 || min_b > 0 {
                if min_a + min_b <= avail {
                    left_w = left_w.clamp(min_a, (avail - min_b).max(min_a));
                } else if min_a > 0 && min_b > 0 {
                    let tot = (min_a + min_b).max(1);
                    left_w = (avail * min_a / tot).clamp(floor_w, (avail - floor_w).max(floor_w));
                } else if min_b > 0 && min_b < avail {
                    left_w = left_w.min((avail - min_b).max(floor_w));
                } else if min_a > 0 && min_a < avail {
                    left_w = left_w.max(min_a).min((avail - floor_w).max(min_a));
                }
            }
            left_w = left_w.clamp(10, (avail - 10).max(10));
            let a = Rect { left: r.left, top: r.top, right: r.left + left_w, bottom: r.bottom };
            let b = Rect { left: (a.right + gap).min(r.right - 10), top: r.top, right: r.right, bottom: r.bottom };
            (a, b)
        }
        SplitAxis::Horizontal => {
            let total = (r.bottom - r.top).max(40);
            let avail = (total - gap).max(20);
            let floor_h = (avail / 3).min(140).max(10);
            let mut top_h = (avail as f32 * ratio).round() as i32;
            if min_a > 0 || min_b > 0 {
                if min_a + min_b <= avail {
                    top_h = top_h.clamp(min_a, (avail - min_b).max(min_a));
                } else if min_a > 0 && min_b > 0 {
                    let tot = (min_a + min_b).max(1);
                    top_h = (avail * min_a / tot).clamp(floor_h, (avail - floor_h).max(floor_h));
                } else if min_b > 0 && min_b < avail {
                    top_h = top_h.min((avail - min_b).max(floor_h));
                } else if min_a > 0 && min_a < avail {
                    top_h = top_h.max(min_a).min((avail - floor_h).max(min_a));
                }
            }
            top_h = top_h.clamp(10, (avail - 10).max(10));
            let a = Rect { left: r.left, top: r.top, right: r.right, bottom: r.top + top_h };
            let b = Rect { left: r.left, top: (a.bottom + gap).min(r.bottom - 10), right: r.right, bottom: r.bottom };
            (a, b)
        }
    }
}

#[derive(Clone, Default)]
pub struct Workspace {
    pub tree: Option<BspNode>,
    pub monocle: bool,
    pub axis_locked: bool,
    pub floating: Vec<isize>,
    pub tab_parked: Vec<isize>,
    pub focused: Option<isize>,
}

#[derive(Clone)]
struct AnimPair {
    hwnd: isize,
    from: Rect,
    to: Rect,
    heavy: bool,
    size_applied: bool,
}

#[derive(Clone)]
pub struct DockAppInfo {
    pub hwnd: Hwnd,
    pub title: String,
    pub exe_path: String,
    pub ws_idx: usize,
    pub active: bool,
    pub minimized: bool,
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Copy, Clone)]
pub enum WmAction {
    FocusWs(usize),
    MoveToWs(usize),
    CycleWs(i32),
    FocusDir(Dir),
    MoveDir(Dir),
    CycleFocus(i32),
    Promote,
    FlipAxis(SplitAxis),
    SetSplitAxis(SplitAxis),
    Resize(SplitAxis, f32),
    ToggleFloat,
    ToggleMonocle,
    Retile,
    CloseFocused,
    MinimizeFocused,
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum BorderPhase {
    Idle,
    FadeOut,
    FadeIn,
}

pub struct BorderAnim {
    pub from: Rect,
    pub cur: Rect,
    pub to: Rect,
    pub start_ms: f64,
    pub active: bool,
}

#[derive(Copy, Clone)]
pub struct BorderTarget {
    pub hwnd: isize,
    pub frame: Rect,   // DWM extended frame bounds of the target
    pub rect: Rect,    // outer border rect (with offset, clipped from bar/dock edges)
}

#[derive(Clone, Debug, PartialEq)]
pub struct FullscreenState {
    pub hwnd: isize,
    pub ws_idx: usize,
    pub was_floating: bool,
    pub prev_rect: Rect,
    pub prev_style: u32,
    pub prev_ex_style: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwitchSnapshot {
    pub active_ws: usize,
    pub title: String,
    pub mode: String,
}

pub struct ActiveMorph {
    pub hwnd: isize,
    pub from_er: Rect,
    pub to_er: Rect,
    pub to_wr: Rect,
    pub pad: Rect,
    pub bmp: crate::gpu::GpuBmp,
    pub uncloaked: bool,
    pub is_ala: bool,
    pub ux: i32,
    pub uy: i32,
    pub uw: i32,
    pub uh: i32,
}

pub struct WmEngine {
    pub workspaces: Vec<Workspace>,
    pub active_ws: usize,
    pub paused: bool,
    pub last_rects: HashMap<isize, Rect>,
    pub mru: Vec<isize>,
    pub minimized_ws: HashMap<isize, usize>,
    pub unhide_grace_until: HashMap<isize, f64>,
    pub alacritty_wins: HashSet<isize>,
    pub known_titlebar_stripped: HashMap<isize, bool>,
    pub heavy_cache: HashMap<isize, bool>,
    pub shadow_pad: HashMap<isize, Rect>,
    pub min_sizes: HashMap<isize, (i32, i32)>,
    pub hidden_by_ws: HashSet<isize>,
    pub cloaked_by_us: HashSet<isize>,
    pub monocle_parked: HashSet<isize>,
    pub fullscreen_state: Option<FullscreenState>,
    pub last_ws_switch_ms: f64,
    pub uipi_blocked: HashSet<isize>,
    pub fixed_sizes: HashMap<isize, (i32, i32)>,
    pub auto_floated: HashSet<isize>,
    pub close_to_tray_wins: HashSet<isize>,
    pub rule_float_wins: HashSet<isize>,
    pub nosendchanging_wins: HashSet<isize>,
    pub post_spawn_check: bool,
    pub next_split: Option<SplitAxis>,
    pub morph_pool: Vec<(Hwnd, GpuSurface)>,
    pub morphs: Vec<ActiveMorph>,
    pub morph_cloaked: HashSet<isize>,
    pub pal: Palette,
    anim_list: Vec<AnimPair>,
    last_anim_rects: HashMap<isize, Rect>,
    anim_start_ms: f64,
    anim_step_idx: u32,
    pub animating: bool,
    pub border_hwnd: Hwnd,
    pub gpu_anim_hwnd: Hwnd,
    pub anim: AnimationEngine,
    pub anim_damage: Vec<DamageRect>,
    anim_ids: HashMap<isize, WindowAnimId>,
    anim_batch: Vec<(isize, Rect, bool)>,
    anim_verify_buf: Vec<(isize, Rect, bool)>,
    anim_verify_leaves: Vec<isize>,
    gpu_thumbs: Vec<GpuThumbItem>,
    gpu_anim_kind: GpuThumbKind,
    gpu_anim_start_ms: f64,
    gpu_anim_delay_ms: f64,
    gpu_anim_dur_ms: f64,
    gpu_anim_settled: bool,
    pub border_surf: Option<GpuSurface>,
    pub border_anim: BorderAnim,
    pub border_fg: isize,
    pub border_ws: usize,
    pub border_phase: BorderPhase,
    pub border_opacity: f32,
    pub border_fade_ms: f64,
    last_border_rgn_size: (i32, i32),
    last_border_rect: Rect,
    last_border_color: u32,
    pub suppressed_hide: bool,
    pub pending_swipe_dx: i32,
    pub last_managed_title: String,
}

pub static WM_SELF_MOVING: AtomicBool = AtomicBool::new(false);

impl WmEngine {
    pub fn new() -> Self {
        Self {
            workspaces: (0..WS_COUNT).map(|_| Workspace::default()).collect(),
            active_ws: 0,
            paused: false,
            last_rects: HashMap::new(),
            mru: Vec::new(),
            minimized_ws: HashMap::new(),
            unhide_grace_until: HashMap::new(),
            alacritty_wins: HashSet::new(),
            known_titlebar_stripped: HashMap::new(),
            heavy_cache: HashMap::new(),
            shadow_pad: HashMap::new(),
            min_sizes: HashMap::new(),
            hidden_by_ws: HashSet::new(),
            cloaked_by_us: HashSet::new(),
            monocle_parked: HashSet::new(),
            fullscreen_state: None,
            last_ws_switch_ms: 0.0,
            uipi_blocked: HashSet::new(),
            fixed_sizes: HashMap::new(),
            auto_floated: HashSet::new(),
            close_to_tray_wins: HashSet::new(),
            rule_float_wins: HashSet::new(),
            nosendchanging_wins: HashSet::new(),
            post_spawn_check: false,
            next_split: None,
            morph_pool: Vec::new(),
            morphs: Vec::new(),
            morph_cloaked: HashSet::new(),
            pal: read_palette(),
            anim_list: Vec::new(),
            last_anim_rects: HashMap::new(),
            anim_start_ms: 0.0,
            anim_step_idx: 0,
            animating: false,
            border_hwnd: null_mut(),
            gpu_anim_hwnd: null_mut(),
            anim: AnimationEngine::with_capacity(64, WS_COUNT, 0, AnimationConfig::default()),
            anim_damage: Vec::with_capacity(64),
            anim_ids: HashMap::with_capacity(64),
            anim_batch: Vec::with_capacity(32),
            anim_verify_buf: Vec::with_capacity(16),
            anim_verify_leaves: Vec::with_capacity(16),
            gpu_thumbs: Vec::new(),
            gpu_anim_kind: GpuThumbKind::Tile,
            gpu_anim_start_ms: 0.0,
            gpu_anim_delay_ms: TILE_ANIM_DELAY_MS,
            gpu_anim_dur_ms: TILE_ANIM_DUR_MS,
            gpu_anim_settled: false,
            border_surf: None,
            border_anim: BorderAnim { from: Rect::default(), cur: Rect::default(), to: Rect::default(), start_ms: 0.0, active: false },
            border_fg: 0,
            border_ws: 0,
            border_phase: BorderPhase::Idle,
            border_opacity: 0.0,
            border_fade_ms: 0.0,
            last_border_rgn_size: (0, 0),
            last_border_rect: Rect::default(),
            last_border_color: 0,
            suppressed_hide: false,
            pending_swipe_dx: 0,
            last_managed_title: String::new(),
        }
    }

    pub fn workspace_populated(&self) -> [bool; WS_COUNT] {
        let mut p = [false; WS_COUNT];
        let mut ls = Vec::new();
        for i in 0..WS_COUNT {
            let ws = &self.workspaces[i];
            ls.clear();
            if let Some(ref t) = ws.tree { t.collect_leaves(&mut ls); }
            ls.extend_from_slice(&ws.floating);
            ls.extend_from_slice(&ws.tab_parked);
            p[i] = ls.iter().any(|&hi| hi != 0 && unsafe { IsWindow(hi as Hwnd) != 0 });
        }
        p
    }

    fn prune_dead_hwnds(&mut self) {
        for wi in 0..WS_COUNT {
            let mut dead = Vec::new();
            if let Some(ref t) = self.workspaces[wi].tree {
                let mut ls = Vec::new();
                t.collect_leaves(&mut ls);
                for hi in ls {
                    if hi == 0 || unsafe { IsWindow(hi as Hwnd) == 0 } {
                        dead.push(hi);
                    }
                }
            }
            for dh in dead {
                if let Some(t) = self.workspaces[wi].tree.take() {
                    self.workspaces[wi].tree = t.remove(dh);
                }
                self.forget_hwnd_state(dh);
            }
            let mut dead_extra = Vec::new();
            self.workspaces[wi].floating.retain(|&hi| {
                if hi != 0 && unsafe { IsWindow(hi as Hwnd) != 0 } { true } else { dead_extra.push(hi); false }
            });
            self.workspaces[wi].tab_parked.retain(|&hi| {
                if hi != 0 && unsafe { IsWindow(hi as Hwnd) != 0 } { true } else { dead_extra.push(hi); false }
            });
            for dh in dead_extra {
                self.forget_hwnd_state(dh);
            }
            if let Some(fh) = self.workspaces[wi].focused {
                if fh == 0 || unsafe { IsWindow(fh as Hwnd) == 0 } || self.find_ws_for(fh) != Some(wi) {
                    self.workspaces[wi].focused = None;
                }
            }
        }
    }

    fn is_closeable_on_active_ws(&self, hi: isize) -> bool {
        if hi == 0 { return false; }
        let h = hi as Hwnd;
        if is_caelestia_own_hwnd(h) { return false; }
        if self.find_ws_for(hi) != Some(self.active_ws) { return false; }
        if self.hidden_by_ws.contains(&hi) || self.cloaked_by_us.contains(&hi) || self.monocle_parked.contains(&hi) {
            return false;
        }
        unsafe { IsWindow(h) != 0 && IsWindowVisible(h) != 0 && IsIconic(h) == 0 && !is_window_cloaked(h) }
    }

    pub fn workspace_bounds(&self, cfg: &BarConfig, dock_reserve_left: i32) -> Rect {
        let mi = primary_monitor_info();
        let m = mi.rc_monitor;
        let go = gap_outer();
        let h_res = cfg.thickness + cfg.outer_margin * 2;
        let v_res = 48 + cfg.outer_margin * 2;
        let mut r = Rect {
            left: m.left + go,
            top: m.top + go,
            right: m.right - go,
            bottom: m.bottom - go,
        };
        match cfg.position {
            BarPos::Top => r.top = m.top + h_res + go,
            BarPos::Bottom => r.bottom = m.bottom - h_res - go,
            BarPos::Left => r.left = m.left + v_res + go,
            BarPos::Right => r.right = m.right - v_res - go,
        }
        // Dock reserve is cleared from the vacated edge and applied on the
        // mirrored dock edge (dock_edge != bar_edge is enforced by config).
        match cfg.dock_edge {
            BarPos::Left => r.left = r.left.max(m.left + dock_reserve_left),
            BarPos::Right => r.right = r.right.min(m.right - dock_reserve_left),
            BarPos::Top => r.top = r.top.max(m.top + dock_reserve_left),
            BarPos::Bottom => r.bottom = r.bottom.min(m.bottom - dock_reserve_left),
        }
        r
    }

    fn is_manageable_hwnd(&mut self, hwnd: Hwnd) -> Option<(String, String, bool)> {
        // Canonical classification: capture toolbars/overlays, Snipping Tool,
        // shells, IME/DDE/tooltips and Caelestia's own HWNDs are never managed.
        let class = classify_window(hwnd);
        if class.kind != WinClassKind::Managed {
            return None;
        }
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return None;
            }
            let hi = hwnd as isize;
            let saved_ws = get_ws_prop(hwnd);
            let ws_hidden = self.hidden_by_ws.contains(&hi)
                || self.cloaked_by_us.contains(&hi)
                || self.monocle_parked.contains(&hi)
                || self.morph_cloaked.contains(&hi);
            if !ws_hidden && (IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0) {
                // Never force-re-show hidden-to-tray frames (Metrolist, Cloudflare WARP, dialogs):
                // clear CaelestiaWs property cleanly if non-iconic so sibling panes immediately extend!
                if saved_ws.is_some() && IsWindowVisible(hwnd) == 0 && IsIconic(hwnd) == 0 {
                    clear_ws_prop(hwnd);
                }
                return None;
            }
            if ws_hidden && IsIconic(hwnd) != 0 {
                return None;
            }
            if !ws_hidden && is_window_cloaked(hwnd) {
                return None;
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if (style & WS_CHILD) != 0 || (style & WS_DISABLED) != 0 {
                return None;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 {
                return None;
            }
            let uipi = is_uipi_blocked(hwnd);
            if uipi {
                self.uipi_blocked.insert(hi);
            } else {
                self.uipi_blocked.remove(&hi);
            }
            let cls = class.cls;
            let title = class.title;
            if title.is_empty() { return None; }
            let path = class.exe;
            let exe_low = Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let tlow = title.to_ascii_lowercase();
            if tlow.contains("windows input experience") {
                return None;
            }
            let full_cfg = crate::config::get_config_snapshot();
            let rule = crate::config::match_window_rule(&full_cfg, &path, &cls, &title);
            if let Some(ref rr) = rule {
                if rr.action == crate::config::RuleAction::Ignore {
                    return None;
                }
                if rr.close_to_tray {
                    self.close_to_tray_wins.insert(hi);
                } else {
                    self.close_to_tray_wins.remove(&hi);
                }
            } else {
                self.close_to_tray_wins.remove(&hi);
            }
            if matches!(cls.as_str(), "SunAwtFrame" | "FLUTTER_RUNNER_WIN32_WINDOW") {
                self.close_to_tray_wins.insert(hi);
            }

            let owner = GetWindow(hwnd, GW_OWNER);
            let is_dlg_or_picker = is_dialog_or_picker_window(&cls, style, !owner.is_null(), &title);
            let exe_low_chk = Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let is_term = self.alacritty_wins.contains(&hi) || exe_low_chk == "alacritty.exe";
            let already_stripped = self.known_titlebar_stripped.get(&hi).copied().unwrap_or(false);
            let is_non_resizable_dlg = is_truly_fixed_size(style, already_stripped, is_term);
            if is_non_resizable_dlg {
                let mut fwr = Rect::default();
                if GetWindowRect(hwnd, &mut fwr) != 0 && (fwr.right - fwr.left) >= 120 && (fwr.bottom - fwr.top) >= 80 {
                    self.fixed_sizes.insert(hi, (fwr.right - fwr.left, fwr.bottom - fwr.top));
                }
            } else {
                self.fixed_sizes.remove(&hi);
            }

            let explicit_action = rule.as_ref().map(|r| r.action).unwrap_or(crate::config::RuleAction::Auto);
            let is_dialog = match explicit_action {
                crate::config::RuleAction::Tile => false,
                crate::config::RuleAction::Float => {
                    self.rule_float_wins.insert(hi);
                    true
                }
                _ => {
                    self.rule_float_wins.remove(&hi);
                    // Float UIPI elevated windows, owned dialogs (even if owner is fullscreen/unmanaged),
                    // #32770 / IFileDialog file pickers (even when resizable), and popup pickers so they
                    // never get tiled behind maximized parent windows.
                    if uipi || is_dlg_or_picker {
                        self.rule_float_wins.insert(hi);
                        true
                    } else if !full_cfg.general.tile_system_apps && cls == "ApplicationFrameWindow" {
                        true
                    } else {
                        false
                    }
                }
            };

            let mut wr = Rect::default();
            if GetWindowRect(hwnd, &mut wr) != 0 {
                let w = wr.right - wr.left;
                let h = wr.bottom - wr.top;
                if w < 120 || h < 80 { return None; }
                // Keep already-tracked windows managed (never drop open fullscreen
                // windows like YouTube - Zen Browser from dock/workspace tracking).
                if self.find_ws_for(hi).is_none() && is_true_fullscreen_hwnd(hwnd) && exe_low != "alacritty.exe" {
                    return None;
                }
            }
            Some((cls, path, is_dialog))
        }
    }

    fn is_minimized_manageable(&self, hwnd: Hwnd) -> bool {
        if classify_window(hwnd).kind != WinClassKind::Managed {
            return false;
        }
        unsafe {
            if hwnd.is_null() || IsWindow(hwnd) == 0 {
                return false;
            }
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) == 0 || is_window_cloaked(hwnd) {
                return false;
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if (style & WS_CHILD) != 0 || (style & WS_DISABLED) != 0 { return false; }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 { return false; }
            let title = window_title(hwnd);
            !title.is_empty()
        }
    }

    fn refresh_shadow_pad(&mut self, hwnd: Hwnd) -> bool {
        let hi = hwnd as isize;
        let vright = virtual_screen_right();
        let mut wr = Rect::default();
        let mut er = Rect::default();
        unsafe {
            if !self.morph_cloaked.contains(&hi)
                && IsWindowVisible(hwnd) != 0
                && IsZoomed(hwnd) == 0
                && IsIconic(hwnd) == 0
                && GetWindowRect(hwnd, &mut wr) != 0
                && wr.left < vright - 50
                && DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut er as *mut Rect as *mut c_void, std::mem::size_of::<Rect>() as u32) == 0
            {
                let pad = Rect {
                    left: (er.left - wr.left).clamp(0, 16),
                    top: (er.top - wr.top).clamp(0, 16),
                    right: (wr.right - er.right).clamp(0, 16),
                    bottom: (wr.bottom - er.bottom).clamp(0, 16),
                };
                if self.shadow_pad.get(&hi).copied() != Some(pad) {
                    self.shadow_pad.insert(hi, pad);
                    return true;
                }
            }
        }
        false
    }

    /// Cheap idempotent re-strip guard for EVENT_OBJECT_NAMECHANGE / foreground
    /// switches (1 GetWindowLongW call when already stripped — zero DWM/alloc).
    pub fn ensure_chrome_if_stripped(&self, hwnd: Hwnd) {
        let hi = hwnd as isize;
        if self.known_titlebar_stripped.get(&hi).copied() != Some(true) || self.uipi_blocked.contains(&hi) {
            return;
        }
        // Skip redundant non-client SWP_FRAMECHANGED invalidations during rapid WS switches
        // (eliminates brief white horizontal strip flash on stripped terminals).
        if self.last_ws_switch_ms > 0.0 && (qpc_now_ms() - self.last_ws_switch_ms) < 250.0 {
            return;
        }
        unsafe {
            let st = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if needs_style_strip(st) {
                apply_dark_caption(hwnd);
                let clean = stripped_style_bits(st);
                let _ = SetWindowLongW(hwnd, GWL_STYLE, clean as i32);
                let _ = SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
        }
    }

    fn apply_window_chrome(&mut self, hwnd: Hwnd, cls: &str, path: &str) -> bool {
        let hi = hwnd as isize;
        if let Some(&stripped) = self.known_titlebar_stripped.get(&hi) {
            if stripped && !self.uipi_blocked.contains(&hi) {
                self.ensure_chrome_if_stripped(hwnd);
            }
            return self.refresh_shadow_pad(hwnd);
        }
        apply_rounded_corners(hwnd);
        let exe_low = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        let is_ala = exe_low == "alacritty.exe";
        if is_ala {
            self.alacritty_wins.insert(hi);
        }
        if cls == "MozillaWindowClass" {
            self.nosendchanging_wins.insert(hi);
        }
        let full_cfg = crate::config::get_config_snapshot();
        let title = window_title(hwnd);
        let rule_strip = crate::config::match_window_rule(&full_cfg, path, cls, &title)
            .map(|r| r.strip_titlebar)
            .unwrap_or(crate::config::StripMode::Auto);
        let default_strip = cls == "CabinetWClass"
            || is_ala
            || matches!(
                exe_low.as_str(),
                "notepad.exe" | "cmd.exe" | "powershell.exe" | "pwsh.exe"
                    | "7zfm.exe" | "taskmgr.exe" | "mspaint.exe" | "wordpad.exe"
                    | "regedit.exe" | "mmc.exe" | "control.exe"
            );
        let should_strip = !self.uipi_blocked.contains(&hi) && match rule_strip {
            crate::config::StripMode::Always => true,
            crate::config::StripMode::Never => false,
            crate::config::StripMode::Auto => default_strip,
        };
        self.known_titlebar_stripped.insert(hi, should_strip);
        if should_strip {
            // Force dark DWM caption BEFORE stripping styles so Windows 11 never
            // flashes a bright white caption bar during spawn or cmd.exe title updates.
            apply_dark_caption(hwnd);
            unsafe {
                let st = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                if needs_style_strip(st) {
                    let clean = stripped_style_bits(st);
                    let _ = SetWindowLongW(hwnd, GWL_STYLE, clean as i32);
                    let _ = SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
                }
            }
        }
        self.heavy_cache.insert(hi, false);
        let changed = self.refresh_shadow_pad(hwnd);
        let pad = self.shadow_pad.get(&hi).copied().unwrap_or_default();
        unsafe {
            // Skip advisory WM_GETMINMAXINFO for custom-chrome browsers & UWP frames (e.g. Zen reports 516x503
            // yet cleanly resizes to 350px height via SetWindowPos; real hard clamps are caught by record_actual_min_size).
            let skip_advisory_mmi = matches!(
                cls,
                "MozillaWindowClass" | "Chrome_WidgetWin_1" | "ApplicationFrameWindow"
            );
            if !skip_advisory_mmi && !self.uipi_blocked.contains(&hi) && !self.fixed_sizes.contains_key(&hi) && !self.min_sizes.contains_key(&hi) {
                let mut mmi = MinMaxInfo {
                    pt_max_track_size: Point { x: 9999, y: 9999 },
                    ..Default::default()
                };
                let mut dummy = 0usize;
                if SendMessageTimeoutW(hwnd, WM_GETMINMAXINFO, 0, &mut mmi as *mut MinMaxInfo as isize, 2, 45, &mut dummy) != 0 {
                    let pad_w = pad.left + pad.right;
                    let pad_h = pad.top + pad.bottom;
                    let raw_w = mmi.pt_min_track_size.x - pad_w;
                    let raw_h = mmi.pt_min_track_size.y - pad_h;
                    let mw = if raw_w >= 180 && raw_w <= 1280 { raw_w } else { 0 };
                    let mh = if raw_h >= 180 && raw_h <= 920 { raw_h } else { 0 };
                    if mw > 0 || mh > 0 {
                        self.min_sizes.insert(hi, (mw, mh));
                    }
                }
            }
        }
        changed
    }

    pub fn scan_and_reconcile(&mut self, cfg: &BarConfig, dock_reserve_left: i32, animate: bool) {
        if self.paused || self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
        let was_animating = self.animating;
        let mut structure_changed = false;
        let mut live_map: HashMap<isize, (String, String, bool)> = HashMap::new();
        let mut discovered: Vec<isize> = Vec::new();
        let mut minimized_live: HashSet<isize> = HashSet::new();
        unsafe {
            let mut raw = Vec::<Hwnd>::new();
            unsafe extern "system" fn cb(h: Hwnd, lp: Lparam) -> Bool {
                (*(lp as *mut Vec<Hwnd>)).push(h);
                1
            }
            let _ = EnumWindows(cb, &mut raw as *mut Vec<Hwnd> as Lparam);
            for h in raw {
                if let Some(info) = self.is_manageable_hwnd(h) {
                    let hi = h as isize;
                    live_map.insert(hi, info);
                    discovered.push(hi);
                } else if self.is_minimized_manageable(h) {
                    minimized_live.insert(h as isize);
                }
            }
        }

        // Clear transient min-sizes if any window fell out; track lost active focus for instant 0ms promotion
        let prev_active_focus = self.workspaces[self.active_ws].focused;
        let mut lost_active_focus = false;

        // Apply rounded corners + chrome rules once & detect dynamic DWM pad changes (e.g. Electron/Gecko)
        for (&hi, (cls, path, _)) in &live_map {
            if self.apply_window_chrome(hi as Hwnd, cls, path) && self.find_ws_for(hi) == Some(self.active_ws) {
                structure_changed = true;
            }
        }

        let now = qpc_now_ms();
        self.unhide_grace_until.retain(|_, &mut until| until > now);

        for wi in 0..WS_COUNT {
            let mut dead = Vec::new();
            if let Some(t) = &self.workspaces[wi].tree {
                let mut ls = Vec::new();
                t.collect_leaves(&mut ls);
                for h in ls {
                    if !live_map.contains_key(&h) { dead.push(h); }
                }
            }
            for dh in dead {
                let valid_win = unsafe { IsWindow(dh as Hwnd) != 0 };
                let is_min = valid_win && minimized_live.contains(&dh);
                let keep_missing = valid_win && !is_min && (
                    wi != self.active_ws
                        || self.unhide_grace_until.get(&dh).copied().unwrap_or(0.0) > now
                        || self.morph_cloaked.contains(&dh)
                        || is_true_fullscreen_hwnd(dh as Hwnd)
                );
                if keep_missing { continue; }
                if let Some(t) = self.workspaces[wi].tree.take() {
                    self.workspaces[wi].tree = t.remove(dh);
                }
                if wi == self.active_ws {
                    structure_changed = true;
                    if Some(dh) == prev_active_focus { lost_active_focus = true; }
                }
                if is_min {
                    self.minimized_ws.insert(dh, wi);
                } else {
                    self.forget_hwnd_state(dh);
                }
            }
            let mut dead_float = Vec::new();
            let active_ws = self.active_ws;
            let grace = &self.unhide_grace_until;
            self.workspaces[wi].floating.retain(|h| {
                if live_map.contains_key(h) { return true; }
                let valid_win = unsafe { IsWindow(*h as Hwnd) != 0 };
                let is_min = valid_win && minimized_live.contains(h);
                if valid_win && !is_min && (wi != active_ws || grace.get(h).copied().unwrap_or(0.0) > now || self.morph_cloaked.contains(h) || is_true_fullscreen_hwnd(*h as Hwnd)) {
                    return true;
                }
                dead_float.push(*h);
                false
            });
            for df in dead_float {
                if wi == self.active_ws {
                    structure_changed = true;
                    if Some(df) == prev_active_focus { lost_active_focus = true; }
                }
                if minimized_live.contains(&df) {
                    self.minimized_ws.insert(df, wi);
                } else {
                    self.forget_hwnd_state(df);
                }
            }
            let mut dead_parked = Vec::new();
            let grace = &self.unhide_grace_until;
            self.workspaces[wi].tab_parked.retain(|h| {
                if live_map.contains_key(h) { return true; }
                let valid_win = unsafe { IsWindow(*h as Hwnd) != 0 };
                let is_min = valid_win && minimized_live.contains(h);
                if valid_win && !is_min && (wi != active_ws || grace.get(h).copied().unwrap_or(0.0) > now || self.morph_cloaked.contains(h)) {
                    return true;
                }
                dead_parked.push(*h);
                false
            });
            for dp in dead_parked {
                if minimized_live.contains(&dp) {
                    self.minimized_ws.insert(dp, wi);
                } else {
                    self.forget_hwnd_state(dp);
                }
            }
            if let Some(fh) = self.workspaces[wi].focused {
                if !live_map.contains_key(&fh) && !self.find_ws_for(fh).is_some() {
                    self.workspaces[wi].focused = None;
                    if wi == self.active_ws { lost_active_focus = true; }
                }
            }
        }

        // Keep any newly detected pre-minimized user windows tracked on active workspace
        for &mh in &minimized_live {
            if !self.minimized_ws.contains_key(&mh) && self.find_ws_for(mh).is_none() {
                self.minimized_ws.insert(mh, self.active_ws);
                if !self.mru.contains(&mh) { self.mru.push(mh); }
            }
        }
        // Clean up minimized entries that were closed; remember original workspace of restored ones
        let mut restored_target: HashMap<isize, usize> = HashMap::new();
        self.minimized_ws.retain(|&h, &mut wi| {
            if live_map.contains_key(&h) {
                restored_target.insert(h, wi);
                false
            } else {
                minimized_live.contains(&h) && unsafe { IsWindow(h as Hwnd) != 0 }
            }
        });
        self.mru.retain(|h| live_map.contains_key(h) || self.minimized_ws.contains_key(h));

        // Track foreground MRU on active workspace
        let fg = unsafe { GetForegroundWindow() as isize };
        let fg_changed_to_tiled = live_map.contains_key(&fg) && self.find_ws_for(fg) == Some(self.active_ws);
        if live_map.contains_key(&fg) {
            self.mru.retain(|&x| x != fg);
            self.mru.insert(0, fg);
            if self.mru.len() > 48 { self.mru.truncate(48); }
            let owner_ws = self.find_ws_for(fg);
            if let Some(ows) = owner_ws {
                self.workspaces[ows].focused = Some(fg);
            }
        }

        // Assign newly discovered / restored / reclaimed windows into their workspace
        let mut had_new_spawn = false;
        for &hi in &discovered {
            if self.find_ws_for(hi).is_none() {
                let (_, _, is_dlg) = &live_map[&hi];
                let existing_prop = get_ws_prop(hi as Hwnd);
                let tws = if restored_target.contains_key(&hi) && (hi == fg || animate) {
                    self.active_ws
                } else {
                    restored_target
                        .get(&hi)
                        .copied()
                        .or(existing_prop)
                        .unwrap_or(self.active_ws)
                        .min(WS_COUNT - 1)
                };
                set_ws_prop(hi as Hwnd, tws);
                if restored_target.contains_key(&hi) && tws == self.active_ws { structure_changed = true; }
                let ws_rect = self.workspace_bounds(cfg, dock_reserve_left);
                if self.insert_window_into_ws(tws, hi, ws_rect, *is_dlg, hi == fg) {
                    if tws == self.active_ws { structure_changed = true; had_new_spawn = true; }
                } else if *is_dlg && tws == self.active_ws {
                    structure_changed = true;
                }
                if restored_target.contains_key(&hi) && tws == self.active_ws { structure_changed = true; }
                if tws == self.active_ws { self.post_spawn_check = true; }
            }
        }

        if self.workspaces[self.active_ws].focused.is_none() {
            if let Some(next_fh) = self.valid_ws_focus(self.active_ws) {
                self.workspaces[self.active_ws].focused = Some(next_fh);
                if lost_active_focus {
                    focus_hwnd_clean(next_fh as Hwnd);
                }
            } else if lost_active_focus {
                focus_desktop_clean();
            }
        }

        self.apply_cloak_state();
        let mut drift_fix = false;
        if !self.animating && !structure_changed && (!animate || unsafe { GetAsyncKeyState(0x01) >= 0 }) {
            let mut leaves = Vec::new();
            if let Some(ref t) = self.workspaces[self.active_ws].tree {
                t.collect_leaves(&mut leaves);
            }
            for hi in leaves {
                if let Some(exp) = self.last_rects.get(&hi).copied() {
                    let mut os_r = Rect::default();
                    if unsafe { IsWindowVisible(hi as Hwnd) != 0 && IsZoomed(hi as Hwnd) == 0 && GetWindowRect(hi as Hwnd, &mut os_r) != 0 } {
                        if (os_r.left - exp.left).abs() > 2
                            || (os_r.top - exp.top).abs() > 2
                            || ((os_r.right - os_r.left) - (exp.right - exp.left)).abs() > 2
                            || ((os_r.bottom - os_r.top) - (exp.bottom - exp.top)).abs() > 2
                        {
                            drift_fix = true;
                            break;
                        }
                    }
                }
            }
        }
        if drift_fix {
            self.apply_layout(cfg, dock_reserve_left, false);
        } else if had_new_spawn {
            // Apply dark-caption/stripped chrome first (done above), then glide cleanly
            // with exact final size (SWP_NOSIZE) — Hyprland feel, zero white-bar flash!
            self.apply_layout(cfg, dock_reserve_left, cfg.enable_animations);
        } else if !was_animating || structure_changed || !animate {
            self.apply_layout(cfg, dock_reserve_left, animate);
        } else if fg_changed_to_tiled {
            self.enforce_z_order();
        }
    }

    pub fn find_ws_for(&self, hi: isize) -> Option<usize> {
        for wi in 0..WS_COUNT {
            if self.workspaces[wi].tree.as_ref().map(|t| t.contains(hi)).unwrap_or(false)
                || self.workspaces[wi].floating.contains(&hi)
                || self.workspaces[wi].tab_parked.contains(&hi)
            {
                return Some(wi);
            }
        }
        None
    }

    pub fn apply_cloak_state(&mut self) {
        WM_SELF_MOVING.store(true, Ordering::Relaxed);
        let vright = virtual_screen_right();
        let monocle_focus = if self.workspaces[self.active_ws].monocle {
            self.workspaces[self.active_ws].focused.or_else(|| {
                let mut ls = Vec::new();
                if let Some(t) = &self.workspaces[self.active_ws].tree { t.collect_leaves(&mut ls); }
                ls.first().copied()
            })
        } else {
            None
        };

        // Deterministic TWO-PHASE cloak ordering (zero EnumWindows in hot path):
        //   Phase 1: CLOAK/HIDE ALL outgoing windows (`ws != active_ws` or monocle/tab-parked) FIRST
        //            via DWMWA_CLOAK=1 (checking HRESULT; falling back to offscreen parking only if
        //            DWMWA_CLOAK fails). Guarantees UWP `ApplicationFrameWindow` (Settings) never
        //            bleeds through translucent Alacritty terminals on WS 1.
        //   Phase 2: UNCLOAK/SHOW ALL target windows (`ws == active_ws`) SECOND.
        // Skips DwmSetWindowAttribute calls whenever a window's cloak state hasn't changed.
        let mut to_cloak: Vec<(Hwnd, isize, usize)> = Vec::new();
        let mut to_show: Vec<(Hwnd, isize)> = Vec::new();

        for wi in 0..WS_COUNT {
            let ws_inactive = wi != self.active_ws;
            let mut ws_hwnds = Vec::new();
            if let Some(t) = &self.workspaces[wi].tree {
                t.collect_leaves(&mut ws_hwnds);
            }
            ws_hwnds.extend_from_slice(&self.workspaces[wi].floating);
            ws_hwnds.extend_from_slice(&self.workspaces[wi].tab_parked);
            for hi in ws_hwnds {
                let h = hi as Hwnd;
                if unsafe { IsWindow(h) == 0 } {
                    self.hidden_by_ws.remove(&hi);
                    self.cloaked_by_us.remove(&hi);
                    self.monocle_parked.remove(&hi);
                    continue;
                }
                if self.uipi_blocked.contains(&hi) {
                    continue;
                }
                let is_tab_parked = self.workspaces[wi].tab_parked.contains(&hi);
                let park_on_active = !ws_inactive && ((monocle_focus.is_some() && monocle_focus != Some(hi)) || is_tab_parked);
                if should_cloak_for_ws(wi, self.active_ws, park_on_active) {
                    if ws_inactive { self.hidden_by_ws.insert(hi); } else { self.hidden_by_ws.remove(&hi); }
                    if park_on_active { self.monocle_parked.insert(hi); } else { self.monocle_parked.remove(&hi); }
                    to_cloak.push((h, hi, wi));
                } else {
                    let was_parked = self.hidden_by_ws.remove(&hi) | self.monocle_parked.remove(&hi);
                    if was_parked {
                        self.unhide_grace_until.insert(hi, qpc_now_ms() + 900.0);
                    }
                    to_show.push((h, hi));
                }
            }
        }

        // Phase 1: Cloak all outgoing windows FIRST.
        let mut fallback_park: Vec<(Hwnd, i32, i32)> = Vec::new();
        for (h, hi, wi) in to_cloak {
            let already_cloaked = self.cloaked_by_us.contains(&hi);
            if already_cloaked && is_window_cloaked(h) {
                continue;
            }
            if set_window_cloaked(h, true) && is_window_cloaked(h) {
                self.cloaked_by_us.insert(hi);
            } else {
                // Fallback for non-cloakable/legacy windows: park offscreen.
                let mut wr = Rect::default();
                if unsafe { GetWindowRect(h, &mut wr) != 0 && wr.left < vright + 500 } {
                    let park_x = vright + 2200 + (wi as i32) * 1800;
                    fallback_park.push((h, park_x, wr.top.clamp(40, 220)));
                }
            }
        }
        if !fallback_park.is_empty() {
            unsafe {
                let mut batch_ok = false;
                let hdwp = BeginDeferWindowPos(fallback_park.len() as i32);
                if !hdwp.is_null() {
                    let mut cur = hdwp;
                    let mut ok = true;
                    for &(h, px, py) in &fallback_park {
                        let next = DeferWindowPos(cur, h, null_mut(), px, py, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        if next.is_null() { ok = false; break; }
                        cur = next;
                    }
                    if ok && EndDeferWindowPos(cur) != 0 { batch_ok = true; }
                }
                if !batch_ok {
                    for &(h, px, py) in &fallback_park {
                        let _ = SetWindowPos(h, null_mut(), px, py, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
        }

        // Phase 2: Uncloak/show all incoming active-workspace windows SECOND.
        for (h, hi) in to_show {
            let need_uncloak = self.cloaked_by_us.remove(&hi) || is_window_cloaked(h);
            if need_uncloak {
                let _ = set_window_cloaked(h, false);
            }
            unsafe {
                if IsWindowVisible(h) == 0 && IsIconic(h) == 0 {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
        }
        WM_SELF_MOVING.store(false, Ordering::Relaxed);
    }

    pub fn sync_anim_config(&mut self) {
        let a = get_config_snapshot().animations;
        let speed = a.global_speed.clamp(0.25, 3.0);
        self.anim.config.enabled = a.enabled;
        self.anim.config.window_move_secs = ((a.tiling.duration_ms / 1000.0) / speed).clamp(0.05, 0.6) as f32;
        self.anim.config.window_move_curve = BezierCurve::new(
            a.tiling.bezier[0], a.tiling.bezier[1], a.tiling.bezier[2], a.tiling.bezier[3],
        );
        self.anim.config.window_fade_secs = self.anim.config.window_move_secs;
        self.anim.config.window_fade_curve = self.anim.config.window_move_curve;
        self.anim.config.workspace_secs = ((a.workspace.duration_ms / 1000.0) / speed).clamp(0.06, 0.6) as f32;
        self.anim.config.workspace_curve = BezierCurve::new(
            a.workspace.bezier[0], a.workspace.bezier[1], a.workspace.bezier[2], a.workspace.bezier[3],
        );
    }

    fn ensure_anim_id(&mut self, hi: isize, ws_idx: usize, init: Rect, now: std::time::Instant) -> WindowAnimId {
        if let Some(&id) = self.anim_ids.get(&hi) {
            if self.anim.window_visual(id).is_some() {
                return id;
            }
        }
        let id = self.anim.insert_window(ws_idx, AnimRect::from(init), false, now);
        self.anim_ids.insert(hi, id);
        id
    }

    fn forget_hwnd_state(&mut self, dh: isize) {
        if let Some(id) = self.anim_ids.remove(&dh) {
            self.anim.remove_window(id);
        }
        self.last_rects.remove(&dh);
        self.min_sizes.remove(&dh);
        self.alacritty_wins.remove(&dh);
        self.known_titlebar_stripped.remove(&dh);
        self.heavy_cache.remove(&dh);
        self.shadow_pad.remove(&dh);
        self.unhide_grace_until.remove(&dh);
        self.hidden_by_ws.remove(&dh);
        self.cloaked_by_us.remove(&dh);
        self.monocle_parked.remove(&dh);
        if self.fullscreen_state.as_ref().is_some_and(|fs| fs.hwnd == dh) {
            self.fullscreen_state = None;
        }
        self.uipi_blocked.remove(&dh);
        self.fixed_sizes.remove(&dh);
        self.auto_floated.remove(&dh);
        self.close_to_tray_wins.remove(&dh);
        self.rule_float_wins.remove(&dh);
        self.nosendchanging_wins.remove(&dh);
        self.morph_cloaked.remove(&dh);
        let h = dh as Hwnd;
        if unsafe { IsWindow(h) != 0 } {
            clear_ws_prop(h);
        }
    }

    fn fixed_dialog_fits_in_split(&self, tree: &BspNode, focus_h: Option<isize>, bounds: Rect, fw: i32, fh: i32) -> bool {
        let mut pre = Vec::new();
        tree.compute_rects(bounds, &self.min_sizes, &mut pre);
        if pre.is_empty() { return true; }
        let idx = focus_h.and_then(|f| pre.iter().position(|&(h, _)| h == f)).unwrap_or(0);
        let (sib_h, cell) = pre[idx];
        let cw = cell.right - cell.left;
        let ch = cell.bottom - cell.top;
        let gap = gap_inner();
        let (sib_mw, sib_mh) = self.fixed_sizes.get(&sib_h).copied()
            .or_else(|| self.min_sizes.get(&sib_h).copied())
            .unwrap_or((380, 220));
        if cw >= ch {
            let half_w = (cw - gap) / 2;
            half_w >= fw && ch >= fh && (cw - gap) >= (fw + sib_mw)
        } else {
            let half_h = (ch - gap) / 2;
            cw >= fw && half_h >= fh && (ch - gap) >= (fh + sib_mh)
        }
    }

    fn center_floating_window(&mut self, hi: isize, bounds: Rect) {
        if self.uipi_blocked.contains(&hi) { return; }
        let h = hi as Hwnd;
        let mut wr = Rect::default();
        if unsafe { GetWindowRect(h, &mut wr) == 0 } { return; }
        let w = (wr.right - wr.left).max(160);
        let ht = (wr.bottom - wr.top).max(100);
        let bw = (bounds.right - bounds.left).max(w);
        let bh = (bounds.bottom - bounds.top).max(ht);
        let nx = bounds.left + (bw - w) / 2;
        let ny = bounds.top + (bh - ht) / 2;
        unsafe {
            WM_SELF_MOVING.store(true, Ordering::Relaxed);
            let _ = SetWindowPos(h, HWND_TOP, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
            WM_SELF_MOVING.store(false, Ordering::Relaxed);
        }
        self.last_rects.insert(hi, Rect { left: nx, top: ny, right: nx + w, bottom: ny + ht });
    }

    fn tree_overcrowded(&self, t: &BspNode, bounds: Rect) -> bool {
        const MIN_TILE_W: i32 = 240;
        const MIN_TILE_H: i32 = 170;
        const MAX_READABLE_TILES: usize = 8;
        let mut pre = Vec::new();
        t.compute_rects(bounds, &self.min_sizes, &mut pre);
        if pre.len() > MAX_READABLE_TILES {
            return true;
        }
        if pre.len() > 4 {
            for &(lh, r) in &pre {
                let (mw, mh) = self.min_sizes.get(&lh).copied().unwrap_or((0, 0));
                if (r.right - r.left) < MIN_TILE_W.max(mw) || (r.bottom - r.top) < MIN_TILE_H.max(mh) {
                    return true;
                }
            }
        }
        false
    }

    fn pick_park_victim(&self, wi: usize, t: &BspNode, bounds: Rect, incoming: isize) -> Option<isize> {
        let mut leaves = Vec::new();
        t.collect_leaves(&mut leaves);
        if leaves.len() <= 1 { return None; }
        let focused = self.workspaces[wi].focused;
        let (in_mw, in_mh) = self.min_sizes.get(&incoming).copied().unwrap_or((0, 0));
        let mut rects = Vec::new();
        t.compute_rects(bounds, &self.min_sizes, &mut rects);

        // Count duplicate processes (e.g. burst of 20 Alacritty tabs) so excess duplicates park before unique apps (IDE/browser)
        let mut proc_names: HashMap<isize, String> = HashMap::new();
        let mut proc_counts: HashMap<String, i32> = HashMap::new();
        for &cand in &leaves {
            let exe = if self.alacritty_wins.contains(&cand) {
                "alacritty.exe".to_string()
            } else {
                Path::new(&process_image_path(cand as Hwnd))
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
            };
            *proc_counts.entry(exe.clone()).or_insert(0) += 1;
            proc_names.insert(cand, exe);
        }

        let mut best: Option<(i32, isize)> = None;
        for (idx, &cand) in leaves.iter().enumerate() {
            let mru_pos = self.mru.iter().position(|&h| h == cand).unwrap_or(999) as i32;
            let is_focused = if Some(cand) == focused { 1 } else { 0 };
            let dup_extra = proc_names.get(&cand).and_then(|n| proc_counts.get(n)).copied().unwrap_or(1) - 1;
            let is_dup = if dup_extra > 0 { 1 } else { 0 };
            let has_min = if self.min_sizes.contains_key(&cand) { 1 } else { 0 };
            let cell = rects.iter().find(|&&(h, _)| h == cand).map(|&(_, r)| r).unwrap_or(bounds);
            let fits_in = if (cell.right - cell.left) >= in_mw && (cell.bottom - cell.top) >= in_mh { 0 } else { 1 };
            // Highest score gets parked: never park focused window; park duplicate burst tabs before unique single-instance apps
            let park_score = (1 - is_focused) * 40_000
                + is_dup * 20_000
                + (1 - has_min) * 2_000
                + (1 - fits_in) * 500
                + mru_pos
                + (idx as i32);
            if best.map(|(bs, _)| park_score > bs).unwrap_or(true) {
                best = Some((park_score, cand));
            }
        }
        best.map(|(_, h)| h)
    }

    /// Inserts a window into workspace `wi` (tiling in BSP if readable & fits without overlap; parks displaced excess tab or auto-floats fixed dialogs cleanly). Returns true if the BSP tree changed.
    fn insert_window_into_ws(&mut self, wi: usize, hi: isize, bounds: Rect, force_float: bool, focus_if_float: bool) -> bool {
        let gap_in = gap_inner();
        let auto_float = if force_float || self.rule_float_wins.contains(&hi) {
            true
        } else if let Some(&(fw, fh)) = self.fixed_sizes.get(&hi) {
            if let Some(ref t) = self.workspaces[wi].tree {
                !self.fixed_dialog_fits_in_split(t, self.workspaces[wi].focused, bounds, fw, fh)
            } else {
                false
            }
        } else {
            false
        };
        if auto_float {
            let is_fixed = self.fixed_sizes.contains_key(&hi);
            let ws = &mut self.workspaces[wi];
            if !ws.floating.contains(&hi) {
                ws.floating.push(hi);
            }
            if focus_if_float || ws.focused.is_none() {
                ws.focused = Some(hi);
            }
            if is_fixed || self.rule_float_wins.contains(&hi) {
                self.center_floating_window(hi, bounds);
            }
            return false;
        }
        let explicit_axis = self.next_split.take();
        let focus_h = self.workspaces[wi].focused;
        if let Some(base) = self.workspaces[wi].tree.as_ref() {
            let mut trial = base.clone();
            trial.insert(hi, focus_h, bounds, gap_in, explicit_axis);
            let allow_flip = explicit_axis.is_none() && !self.workspaces[wi].axis_locked;
            trial.rebalance_for_mins(bounds, &self.min_sizes, allow_flip);
            if self.tree_overcrowded(&trial, bounds) {
                if let Some(victim) = self.pick_park_victim(wi, base, bounds, hi) {
                    if let Some(ref mut t) = self.workspaces[wi].tree {
                        t.swap_leaves(victim, hi);
                    }
                    let ws = &mut self.workspaces[wi];
                    if !ws.tab_parked.contains(&victim) {
                        ws.tab_parked.push(victim);
                    }
                    ws.focused = Some(hi);
                    return true;
                }
            }
        }
        let ws = &mut self.workspaces[wi];
        // Keep active monocle (`Win+F`) enabled when a new window opens: insert it
        // into the tree for later un-monocle tiling, and focus it on top in monocle.
        let (keep_monocle, next_focus) = monocle_state_on_new_window(ws.monocle, hi);
        ws.monocle = keep_monocle;
        if let Some(ref mut t) = ws.tree {
            // Keep 2..8 window grids balanced by splitting the largest leaf when
            // no explicit split axis was requested and the tree already has >= 2 panes.
            let target_focus = if explicit_axis.is_none() && t.leaf_count() >= 2 {
                Some(t.largest_leaf(bounds, gap_in).0)
            } else {
                focus_h
            };
            t.insert(hi, target_focus, bounds, gap_in, explicit_axis);
            if explicit_axis.is_some() {
                ws.axis_locked = true;
            }
        } else {
            ws.tree = Some(BspNode::Leaf(hi));
            ws.axis_locked = false;
        }
        ws.focused = Some(next_focus);
        true
    }

    pub fn is_anim_stalled(&self, now_ms: f64, max_ms: f64) -> bool {
        self.animating && (now_ms - self.anim_start_ms) > max_ms
    }

    pub fn has_gpu_thumbs(&self) -> bool {
        !self.gpu_thumbs.is_empty()
    }

    pub fn is_gpu_thumbs_stalled(&self, now_ms: f64, max_ms: f64) -> bool {
        !self.gpu_thumbs.is_empty() && (now_ms - self.gpu_anim_start_ms) > max_ms
    }

    pub fn has_visible_morph(&self) -> bool {
        self.morph_pool.iter().any(|(mph, _)| !mph.is_null() && unsafe { IsWindowVisible(*mph) != 0 })
    }

    pub fn cancel_all_morphs(&mut self) {
        self.clear_gpu_thumbs();
        if self.morphs.is_empty() && self.morph_cloaked.is_empty() && !self.has_visible_morph() {
            return;
        }
        let morphs = std::mem::take(&mut self.morphs);
        let vright = virtual_screen_right();
        WM_SELF_MOVING.store(true, Ordering::Relaxed);
        for m in morphs {
            let h = m.hwnd as Hwnd;
            self.morph_cloaked.remove(&m.hwnd);
            if unsafe { IsWindow(h) != 0 } {
                let w = (m.to_wr.right - m.to_wr.left).max(100);
                let ht = (m.to_wr.bottom - m.to_wr.top).max(80);
                unsafe {
                    let _ = SetWindowPos(h, null_mut(), m.to_wr.left, m.to_wr.top, w, ht, SWP_NOZORDER | SWP_NOACTIVATE);
                    apply_rounded_corners(h);
                    if m.is_ala { set_window_round_rgn(h, w, ht, 9); }
                    let _ = RedrawWindow(h, std::ptr::null(), null_mut(), RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
                }
                self.last_rects.insert(m.hwnd, m.to_wr);
            }
            drop(m.bmp);
        }
        for mh in self.morph_cloaked.drain().collect::<Vec<_>>() {
            let h = mh as Hwnd;
            if unsafe { IsWindow(h) != 0 } {
                let mut r = Rect::default();
                if unsafe { GetWindowRect(h, &mut r) != 0 } && r.left >= vright {
                    let _ = unsafe { SetWindowPos(h, null_mut(), 48, 48, (r.right - r.left).max(400), (r.bottom - r.top).max(300), SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
                }
                apply_rounded_corners(h);
            }
        }
        for (mph, surf) in &self.morph_pool {
            if !mph.is_null() { unsafe { let _ = ShowWindow(*mph, SW_HIDE); } }
            surf.release_backing();
        }
        WM_SELF_MOVING.store(false, Ordering::Relaxed);
    }

    pub fn restore_all_hidden(&mut self) {
        self.cancel_all_morphs();
        if let Some(fs) = self.fullscreen_state.take() {
            self.restore_fullscreen_hwnd(&fs);
        }
        let mut hs: Vec<isize> = self.hidden_by_ws.drain().collect();
        hs.extend(self.monocle_parked.drain());
        hs.extend(self.cloaked_by_us.drain());
        let vright = virtual_screen_right();
        unsafe {
            for hi in hs {
                let h = hi as Hwnd;
                if IsWindow(h) != 0 {
                    let _ = set_window_cloaked(h, false);
                    clear_ws_prop(h);
                    let mut wr = Rect::default();
                    if GetWindowRect(h, &mut wr) != 0 && wr.left >= vright {
                        let _ = SetWindowPos(h, null_mut(), 60, 60, (wr.right - wr.left).max(400), (wr.bottom - wr.top).max(300), SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    if IsWindowVisible(h) == 0 { let _ = ShowWindow(h, SW_SHOWNOACTIVATE); }
                }
            }
        }
    }

    fn fit_auto_float_window(&mut self, hi: isize, bounds: Rect) {
        let h = hi as Hwnd;
        if unsafe { IsWindow(h) == 0 } { return; }
        let _ = self.refresh_shadow_pad(h);
        let pad = self.shadow_pad.get(&hi).copied().unwrap_or_default();
        let mut wr = Rect::default();
        if unsafe { GetWindowRect(h, &mut wr) == 0 } { return; }
        let (mw, mh) = self.min_sizes.get(&hi).copied().unwrap_or((360, 300));
        let bw = (bounds.right - bounds.left).max(400);
        let bh = (bounds.bottom - bounds.top).max(300);
        let vis_w = (wr.right - wr.left - pad.left - pad.right).max(mw);
        let vis_h = (wr.bottom - wr.top - pad.top - pad.bottom).max(mh);
        let tw = vis_w.min((bw - 40).max(mw)).max(mw.min(bw));
        let th = vis_h.min((bh - 36).max(mh)).max(mh.min(bh));
        let nx = bounds.left + (bw - tw) / 2 - pad.left;
        let ny = bounds.top + (bh - th) / 2 - pad.top;
        let ww = tw + pad.left + pad.right;
        let wh = th + pad.top + pad.bottom;
        unsafe {
            WM_SELF_MOVING.store(true, Ordering::Relaxed);
            let _ = SetWindowPos(h, HWND_TOP, nx, ny, ww, wh, SWP_NOACTIVATE);
            let _ = RedrawWindow(h, std::ptr::null(), null_mut(), RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
            WM_SELF_MOVING.store(false, Ordering::Relaxed);
        }
        self.last_rects.insert(hi, Rect { left: nx, top: ny, right: nx + ww, bottom: ny + wh });
    }

    pub fn detect_active_mouse_drag(&self) -> Option<isize> {
        if unsafe { GetAsyncKeyState(0x01) >= 0 } { return None; }
        let ws = &self.workspaces[self.active_ws];
        let mut cands = Vec::new();
        cands.extend_from_slice(&ws.floating);
        let fg = unsafe { GetForegroundWindow() as isize };
        if !crate::config::get_config_snapshot().general.lock_tiled_drag {
            if let Some(ref t) = ws.tree {
                t.collect_leaves(&mut cands);
            }
        }
        if let Some(pos) = cands.iter().position(|&h| h == fg) {
            cands.swap(0, pos);
        }
        for hi in cands {
            let Some(old) = self.last_rects.get(&hi) else { continue; };
            let mut cur = Rect::default();
            if unsafe { GetWindowRect(hi as Hwnd, &mut cur) == 0 } { continue; }
            if (cur.left - old.left).abs() > 3
                || (cur.top - old.top).abs() > 3
                || (cur.right - old.right).abs() > 3
                || (cur.bottom - old.bottom).abs() > 3
            {
                return Some(hi);
            }
        }
        None
    }

    pub fn lock_tiled_drag(&mut self, hi: isize, force_cancel: bool) -> bool {
        if hi == 0 || !crate::config::get_config_snapshot().general.lock_tiled_drag {
            return false;
        }
        let ws = &self.workspaces[self.active_ws];
        if self.find_ws_for(hi) != Some(self.active_ws) || ws.floating.contains(&hi) || self.uipi_blocked.contains(&hi) {
            return false;
        }
        let mut drifted = false;
        if let Some(&target) = self.last_rects.get(&hi) {
            let mut cur = Rect::default();
            if unsafe { GetWindowRect(hi as Hwnd, &mut cur) != 0 }
                && ((cur.left - target.left).abs() > 1
                    || (cur.top - target.top).abs() > 1
                    || (cur.right - target.right).abs() > 1
                    || (cur.bottom - target.bottom).abs() > 1)
            {
                drifted = true;
                unsafe {
                    WM_SELF_MOVING.store(true, Ordering::Relaxed);
                    let _ = SetWindowPos(
                        hi as Hwnd,
                        null_mut(),
                        target.left,
                        target.top,
                        (target.right - target.left).max(60),
                        (target.bottom - target.top).max(60),
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                    );
                    WM_SELF_MOVING.store(false, Ordering::Relaxed);
                }
            }
        }
        if force_cancel || drifted {
            unsafe {
                let _ = PostMessageW(hi as Hwnd, WM_CANCELMODE, 0, 0);
            }
        }
        force_cancel || drifted
    }

    pub fn enforce_z_order(&self) {
        if self.suppressed_hide { return; }
        // Keep an active Win+F fullscreen HWND strictly raised above all peers.
        if let Some(ref fs) = self.fullscreen_state {
            if fs.ws_idx == self.active_ws && unsafe { IsWindow(fs.hwnd as Hwnd) != 0 && IsWindowVisible(fs.hwnd as Hwnd) != 0 } {
                unsafe {
                    WM_SELF_MOVING.store(true, Ordering::Relaxed);
                    let _ = SetWindowPos(fs.hwnd as Hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    WM_SELF_MOVING.store(false, Ordering::Relaxed);
                }
                return;
            }
        }
        let ws = &self.workspaces[self.active_ws];
        let mut floats: Vec<isize> = ws.floating.iter().copied()
            .filter(|&hi| !self.uipi_blocked.contains(&hi) && unsafe { IsWindow(hi as Hwnd) != 0 && IsWindowVisible(hi as Hwnd) != 0 && IsIconic(hi as Hwnd) == 0 })
            .collect();
        let mut tiled = Vec::new();
        if ws.monocle {
            if let Some(fh) = ws.focused {
                if !self.uipi_blocked.contains(&fh) && !floats.contains(&fh) && !ws.tab_parked.contains(&fh) {
                    tiled.push(fh);
                }
            }
        } else if let Some(ref t) = ws.tree {
            t.collect_leaves(&mut tiled);
            tiled.retain(|&hi| !self.uipi_blocked.contains(&hi) && !ws.tab_parked.contains(&hi) && unsafe { IsWindow(hi as Hwnd) != 0 && IsWindowVisible(hi as Hwnd) != 0 && IsIconic(hi as Hwnd) == 0 });
        }
        let fg = unsafe { GetForegroundWindow() as isize };
        if let Some(pos) = floats.iter().position(|&h| h == fg) {
            let fh = floats.remove(pos);
            floats.insert(0, fh);
        } else if let Some(pos) = tiled.iter().position(|&h| h == fg) {
            let th = tiled.remove(pos);
            tiled.insert(0, th);
        }
        // Keep owned dialogs / file pickers strictly above their owner (even when the
        // owner temporarily holds foreground).
        if fg != 0 {
            let mut owned_by_fg = Vec::new();
            floats.retain(|&fh| {
                let owner = unsafe { GetWindow(fh as Hwnd, GW_OWNER) as isize };
                if owner == fg {
                    owned_by_fg.push(fh);
                    false
                } else {
                    true
                }
            });
            for h in owned_by_fg.into_iter().rev() {
                floats.insert(0, h);
            }
        }

        let border = self.border_hwnd;
        let show_border = !border.is_null() && self.border_opacity > 0.02 && self.border_fg != 0 && unsafe { IsWindowVisible(border) != 0 };
        let focused_is_float = floats.contains(&self.border_fg);
        let total = floats.len() + tiled.len() + if show_border { 1 } else { 0 };
        if total == 0 { return; }

        let mut chain: Vec<Hwnd> = Vec::with_capacity(total);
        if show_border && focused_is_float {
            chain.push(border);
        }
        for h in floats {
            chain.push(h as Hwnd);
        }
        if show_border && !focused_is_float {
            chain.push(border);
        }
        for h in tiled {
            chain.push(h as Hwnd);
        }

        unsafe {
            WM_SELF_MOVING.store(true, Ordering::Relaxed);
            let hdwp = BeginDeferWindowPos(chain.len() as i32);
            if !hdwp.is_null() {
                let mut cur = hdwp;
                let mut prev = HWND_TOP;
                for hwnd in chain {
                    let fl = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    let next = DeferWindowPos(cur, hwnd, prev, 0, 0, 0, 0, fl);
                    if !next.is_null() { cur = next; }
                    prev = hwnd;
                }
                let _ = EndDeferWindowPos(cur);
            }
            WM_SELF_MOVING.store(false, Ordering::Relaxed);
        }
    }

    pub fn apply_layout(&mut self, cfg: &BarConfig, dock_reserve_left: i32, animate: bool) {
        self.apply_layout_inner(cfg, dock_reserve_left, animate, true);
    }

    fn apply_layout_inner(&mut self, cfg: &BarConfig, dock_reserve_left: i32, animate: bool, finalize_z: bool) {
        // Clear dead fullscreen state automatically; while an active Win+F fullscreen
        // window covers this workspace, skip re-tiling peers so it can never be buried
        // or displaced behind side-by-side tiled windows.
        if let Some(ref fs) = self.fullscreen_state {
            if unsafe { IsWindow(fs.hwnd as Hwnd) == 0 } {
                self.fullscreen_state = None;
            } else if fs.ws_idx == self.active_ws {
                let h = fs.hwnd as Hwnd;
                let mut mi = MonitorInfo { cb_size: std::mem::size_of::<MonitorInfo>() as u32, rc_monitor: Rect::default(), rc_work: Rect::default(), dw_flags: 0 };
                unsafe {
                    let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
                    if !hmon.is_null() { let _ = GetMonitorInfoW(hmon, &mut mi); }
                }
                let m = mi.rc_monitor;
                if m.right > m.left && m.bottom > m.top {
                    unsafe {
                        WM_SELF_MOVING.store(true, Ordering::Relaxed);
                        let _ = SetWindowPos(h, HWND_TOP, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_SHOWWINDOW | SWP_NOACTIVATE);
                        WM_SELF_MOVING.store(false, Ordering::Relaxed);
                    }
                }
                self.hide_border_clean();
                self.animating = false;
                return;
            }
        }
        self.cancel_all_morphs();
        let bounds = self.workspace_bounds(cfg, dock_reserve_left);
        // Prune dead or orphaned invisible leaves from the active WS tree BEFORE
        // computing rects so closing from 6-8 windows down to 2 always reflows
        // surviving windows across 100% of work_area (never stranded in a corner).
        {
            let now_ms = qpc_now_ms();
            let mut ghost_leaves = Vec::new();
            if let Some(ref t) = self.workspaces[self.active_ws].tree {
                let mut ls = Vec::new();
                t.collect_leaves(&mut ls);
                for hi in ls {
                    let h = hi as Hwnd;
                    let alive = unsafe { IsWindow(h) != 0 };
                    let visible = alive && unsafe { IsWindowVisible(h) != 0 };
                    let protected = self.hidden_by_ws.contains(&hi)
                        || self.monocle_parked.contains(&hi)
                        || self.morph_cloaked.contains(&hi)
                        || self.unhide_grace_until.get(&hi).copied().unwrap_or(0.0) > now_ms;
                    if !alive || (!visible && !protected) {
                        ghost_leaves.push(hi);
                    }
                }
            }
            for gh in ghost_leaves {
                if let Some(t) = self.workspaces[self.active_ws].tree.take() {
                    self.workspaces[self.active_ws].tree = t.remove(gh);
                }
                self.forget_hwnd_state(gh);
            }
            // Clear stale axis lock when <= 2 leaves remain so surviving pair splits evenly.
            if let Some(ref t) = self.workspaces[self.active_ws].tree {
                if t.leaf_count() <= 2 {
                    self.workspaces[self.active_ws].axis_locked = false;
                }
            }
        }
        if !self.workspaces[self.active_ws].monocle {
            // Re-tile auto-floated windows cleanly when another pane closes and opens enough space
            let recheck: Vec<isize> = self.workspaces[self.active_ws]
                .floating
                .iter()
                .copied()
                .filter(|hi| self.auto_floated.contains(hi) && !self.fixed_sizes.contains_key(hi) && !self.uipi_blocked.contains(hi) && unsafe { IsWindow(*hi as Hwnd) != 0 })
                .collect();
            for hi in recheck {
                let fits = if let Some(ref base) = self.workspaces[self.active_ws].tree {
                    let mut trial = base.clone();
                    let gap_in = gap_inner();
                    trial.insert(hi, self.workspaces[self.active_ws].focused, bounds, gap_in, None);
                    trial.rebalance_for_mins(bounds, &self.min_sizes, !self.workspaces[self.active_ws].axis_locked);
                    !self.tree_overcrowded(&trial, bounds) && trial.overflow_sum(bounds, &self.min_sizes) <= 16
                } else {
                    true
                };
                if fits {
                    let focus_h = self.workspaces[self.active_ws].focused;
                    let gap_in = gap_inner();
                    if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                        t.insert(hi, focus_h, bounds, gap_in, None);
                    } else {
                        self.workspaces[self.active_ws].tree = Some(BspNode::Leaf(hi));
                    }
                    self.workspaces[self.active_ws].floating.retain(|&x| x != hi);
                    self.auto_floated.remove(&hi);
                }
            }

            // Re-promote parked tabs when closing/moving a pane freed readable grid capacity
            while let Some(cand) = self.workspaces[self.active_ws].tab_parked.last().copied() {
                if unsafe { IsWindow(cand as Hwnd) == 0 } {
                    self.workspaces[self.active_ws].tab_parked.pop();
                    continue;
                }
                let fits = if let Some(ref base) = self.workspaces[self.active_ws].tree {
                    let mut trial = base.clone();
                    trial.insert(cand, self.workspaces[self.active_ws].focused, bounds, gap_inner(), None);
                    trial.rebalance_for_mins(bounds, &self.min_sizes, !self.workspaces[self.active_ws].axis_locked);
                    !self.tree_overcrowded(&trial, bounds) && trial.overflow_sum(bounds, &self.min_sizes) <= 16
                } else {
                    true
                };
                if !fits { break; }
                self.workspaces[self.active_ws].tab_parked.pop();
                self.monocle_parked.remove(&cand);
                self.unhide_grace_until.insert(cand, qpc_now_ms() + 900.0);
                let focus_h = self.workspaces[self.active_ws].focused;
                if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                    t.insert(cand, focus_h, bounds, gap_inner(), None);
                } else {
                    self.workspaces[self.active_ws].tree = Some(BspNode::Leaf(cand));
                }
            }

            let allow_flip = !self.workspaces[self.active_ws].axis_locked;
            if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                t.rebalance_for_mins(bounds, &self.min_sizes, allow_flip);
            }
            let mut pop_to_float = Vec::new();
            if let Some(ref t) = self.workspaces[self.active_ws].tree {
                let mut pre = Vec::new();
                t.compute_rects(bounds, &self.min_sizes, &mut pre);
                if pre.len() > 1 {
                    for &(hi, r) in &pre {
                        if let Some(&(fw, fh)) = self.fixed_sizes.get(&hi) {
                            if (r.right - r.left) < fw || (r.bottom - r.top) < fh {
                                pop_to_float.push(hi);
                            }
                        }
                    }
                }
            }
            for hi in pop_to_float {
                if let Some(t) = self.workspaces[self.active_ws].tree.take() {
                    self.workspaces[self.active_ws].tree = t.remove(hi);
                }
                if !self.workspaces[self.active_ws].floating.contains(&hi) {
                    self.workspaces[self.active_ws].floating.push(hi);
                }
                self.center_floating_window(hi, bounds);
            }

            // If crowded (> 4 tiles & min-size/floor exceeded), park surplus non-focused tiles into tab_parked cleanly.
            // If small pack (<= 4 tiles, e.g. Calculator + Settings + Paint), auto-float overflowing pane cleanly centered.
            loop {
                let mut leaves = Vec::new();
                if let Some(ref t) = self.workspaces[self.active_ws].tree {
                    t.collect_leaves(&mut leaves);
                }
                if leaves.len() <= 1 { break; }
                let cur_ov = self.workspaces[self.active_ws].tree.as_ref().map(|t| t.overflow_sum(bounds, &self.min_sizes)).unwrap_or(0);
                let crowded = self.workspaces[self.active_ws].tree.as_ref().map(|t| self.tree_overcrowded(t, bounds)).unwrap_or(false);
                if cur_ov <= 16 && !crowded { break; }
                let focused_hi = self.workspaces[self.active_ws].focused;

                if leaves.len() > 4 {
                    let wi = self.active_ws;
                    let victim_opt = self.workspaces[wi].tree.as_ref().and_then(|t| self.pick_park_victim(wi, t, bounds, 0));
                    let Some(victim) = victim_opt else { break; };
                    if let Some(t) = self.workspaces[wi].tree.take() {
                        self.workspaces[wi].tree = t.remove(victim);
                    }
                    if let Some(ref mut t) = self.workspaces[wi].tree {
                        t.rebalance_for_mins(bounds, &self.min_sizes, true);
                    }
                    if !self.workspaces[wi].tab_parked.contains(&victim) {
                        self.workspaces[wi].tab_parked.push(victim);
                    }
                    self.monocle_parked.insert(victim);
                    let vright = virtual_screen_right();
                    let park_x = vright + 2200 + (wi as i32) * 1800;
                    unsafe {
                        WM_SELF_MOVING.store(true, Ordering::Relaxed);
                        let _ = SetWindowPos(victim as Hwnd, null_mut(), park_x, 80, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                        WM_SELF_MOVING.store(false, Ordering::Relaxed);
                    }
                    continue;
                }

                let mut best_cand: Option<(i32, i32, isize)> = None;
                if let Some(ref t) = self.workspaces[self.active_ws].tree {
                    for &cand in &leaves {
                        if let Some(mut rem) = t.clone().remove(cand) {
                            rem.rebalance_for_mins(bounds, &self.min_sizes, true);
                            let rem_ov = rem.overflow_sum(bounds, &self.min_sizes);
                            let prio = if Some(cand) == focused_hi { 0 } else { 1 };
                            if best_cand.map(|(bo, bp, _)| (rem_ov, prio) < (bo, bp)).unwrap_or(true) {
                                best_cand = Some((rem_ov, prio, cand));
                            }
                        }
                    }
                }
                let Some((_, _, victim)) = best_cand else { break; };
                if let Some(t) = self.workspaces[self.active_ws].tree.take() {
                    self.workspaces[self.active_ws].tree = t.remove(victim);
                }
                if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                    t.rebalance_for_mins(bounds, &self.min_sizes, true);
                }
                if !self.workspaces[self.active_ws].floating.contains(&victim) {
                    self.workspaces[self.active_ws].floating.push(victim);
                }
                self.auto_floated.insert(victim);
                self.fit_auto_float_window(victim, bounds);
            }
        }
        let active_ws = self.active_ws;
        let ws_monocle = self.workspaces[active_ws].monocle;
        let ws_focused = self.workspaces[active_ws].focused;
        let mut targets = Vec::<(isize, Rect)>::new();
        if ws_monocle {
            if let Some(fh) = ws_focused {
                if !self.uipi_blocked.contains(&fh) && !self.monocle_parked.contains(&fh) {
                    targets.push((fh, bounds));
                }
            }
        } else if let Some(t) = &self.workspaces[active_ws].tree {
            // If >= 5 windows (or unbalanced BSP split would cramp panes below min_pane),
            // rebalance into a clean balanced grid spanning 100% of `bounds` with zero overlap.
            let mut leaves = Vec::new();
            t.collect_leaves(&mut leaves);
            if leaves.len() >= 5 && !self.workspaces[active_ws].axis_locked {
                targets = compute_balanced_grid_rects(&leaves, bounds, gap_inner());
            } else {
                t.compute_rects(bounds, &self.min_sizes, &mut targets);
            }
        }
        targets.retain(|&(hi, _)| {
            !self.uipi_blocked.contains(&hi)
                && !is_true_fullscreen_hwnd(hi as Hwnd)
                && is_window_shifted_fullscreen(hi as Hwnd).is_none()
        });

        // min_pane readability guardrail: keep terminals tiled cleanly (180px floor)
        // instead of auto-floating/parking them fullscreen!
        let min_pane = get_config_snapshot().general.min_pane;
        let mut too_small = Vec::new();
        for &(hi, r) in &targets {
            let eff_min = if self.alacritty_wins.contains(&hi) { 180 } else { min_pane };
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if w < eff_min || h < eff_min {
                too_small.push(hi);
            }
        }
        for hi in &too_small {
            if let Some(t) = self.workspaces[active_ws].tree.take() {
                self.workspaces[active_ws].tree = t.remove(*hi);
            }
            if !self.workspaces[active_ws].floating.contains(hi) {
                self.workspaces[active_ws].floating.push(*hi);
            }
            self.auto_floated.insert(*hi);
        }
        if !too_small.is_empty() {
            if let Some(ref mut t) = self.workspaces[active_ws].tree {
                t.rebalance_for_mins(bounds, &self.min_sizes, true);
            }
            // Recompute targets after floating small panes
            targets.clear();
            if let Some(t) = &self.workspaces[active_ws].tree {
                t.compute_rects(bounds, &self.min_sizes, &mut targets);
            }
            targets.retain(|&(hi, _)| {
            !self.uipi_blocked.contains(&hi)
                && !is_true_fullscreen_hwnd(hi as Hwnd)
                && is_window_shifted_fullscreen(hi as Hwnd).is_none()
        });
        }

        if targets.is_empty() {
            self.animating = false;
            self.anim_list.clear();
            self.update_border_target(cfg, cfg.enable_animations);
            return;
        }

        if ws_monocle {
            if let Some(fh) = ws_focused {
                if !self.uipi_blocked.contains(&fh) {
                    unsafe { let _ = BringWindowToTop(fh as Hwnd); }
                }
            }
        }

        self.animating = false;
        let vright = virtual_screen_right();
        let _ = std::mem::take(&mut self.pending_swipe_dx);

        if !animate || !cfg.enable_animations {
            self.anim_list.clear();
            let adj: Vec<(isize, Rect)> = targets.iter().map(|&(hi, to)| {
                let r = self.adjusted_target_rect(hi, to, bounds);
                (hi, r)
            }).collect();
            self.commit_window_rects(&adj, true);
            for &(hi, req) in &adj {
                let _ = self.refresh_shadow_pad(hi as Hwnd);
                self.record_actual_min_size(hi, req);
                self.last_rects.insert(hi, req);
            }
            self.update_border_target(cfg, false);
            if finalize_z { self.enforce_z_order(); }
            return;
        }

        // Zero-copy DWM GPU Thumbnail animation path (100% hardware-rendered in dwm.exe):
        // 1) Snapshot previous rects from memory (0 Win32 calls).
        // 2) Place ALL live HWNDs at their exact final rects ONCE (zero per-frame SetWindowPos loop!).
        // 3) Slide/fade DWM GPU thumbnails after a short settle delay (tile: 18ms+115ms, WS: 40ms+220ms).
        let adj: Vec<(isize, Rect)> = targets.iter().map(|&(hi, to)| {
            (hi, self.adjusted_target_rect(hi, to, bounds))
        }).collect();
        let mut thumb_specs: Vec<(isize, Rect, Rect)> = Vec::new();
        for &(hi, to) in &adj {
            if let Some(prev) = self.last_rects.get(&hi).copied() {
                if prev.left < vright - 50
                    && ((prev.left - to.left).abs() > 2
                        || (prev.top - to.top).abs() > 2
                        || ((prev.right - prev.left) - (to.right - to.left)).abs() > 4
                        || ((prev.bottom - prev.top) - (to.bottom - to.top)).abs() > 4)
                {
                    thumb_specs.push((hi, prev, to));
                }
            }
        }
        self.anim_list.clear();
        self.commit_window_rects(&adj, true);
        for &(hi, req) in &adj {
            let _ = self.refresh_shadow_pad(hi as Hwnd);
            self.record_actual_min_size(hi, req);
            self.last_rects.insert(hi, req);
        }
        if !thumb_specs.is_empty() && !self.gpu_anim_hwnd.is_null() {
            self.start_gpu_thumb_anim(GpuThumbKind::Tile, self.active_ws, &thumb_specs);
        } else {
            self.animating = false;
        }
        if finalize_z {
            self.update_border_target(cfg, cfg.enable_animations);
            self.enforce_z_order();
        }
    }

    pub fn clear_gpu_thumbs(&mut self) {
        if !self.gpu_thumbs.is_empty() {
            for item in self.gpu_thumbs.drain(..) {
                if !item.thumb.is_null() {
                    let hide = DwmThumbnailProperties {
                        dw_flags: DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
                        rc_destination: Rect::default(),
                        rc_source: Rect::default(),
                        opacity: 0,
                        f_visible: 0,
                        f_source_client_area_only: 0,
                    };
                    unsafe {
                        let _ = DwmUpdateThumbnailProperties(item.thumb, &hide);
                        let _ = DwmUnregisterThumbnail(item.thumb);
                    }
                }
            }
        }
        self.anim.cancel_windows();
        self.gpu_anim_settled = false;
        if !self.gpu_anim_hwnd.is_null() {
            unsafe { let _ = ShowWindow(self.gpu_anim_hwnd, SW_HIDE); }
        }
    }

    fn start_gpu_thumb_anim(&mut self, kind: GpuThumbKind, ws_idx: usize, specs: &[(isize, Rect, Rect)]) {
        self.clear_gpu_thumbs();
        if self.gpu_anim_hwnd.is_null() || specs.is_empty() {
            self.animating = false;
            return;
        }
        let mi = primary_monitor_info();
        let m = mi.rc_monitor;
        let mw = (m.right - m.left).max(640);
        let mh = (m.bottom - m.top).max(400);
        let acfg = get_config_snapshot().animations;
        let speed = acfg.global_speed.clamp(0.25, 3.0);
        let tile_curve = BezierCurve::new(acfg.tiling.bezier[0], acfg.tiling.bezier[1], acfg.tiling.bezier[2], acfg.tiling.bezier[3]);
        let ws_curve = BezierCurve::new(acfg.workspace.bezier[0], acfg.workspace.bezier[1], acfg.workspace.bezier[2], acfg.workspace.bezier[3]);
        let (delay_ms, dur_ms, start_op) = match kind {
            GpuThumbKind::WsSwitch => (0.0, (acfg.workspace.duration_ms / speed).clamp(80.0, 420.0), 160u8),
            GpuThumbKind::Tile => (0.0, (acfg.tiling.duration_ms / speed).clamp(80.0, 360.0), 210u8),
        };
        let now_inst = std::time::Instant::now();
        let mut created: Vec<GpuThumbItem> = Vec::with_capacity(specs.len().min(8));
        for &(hi, from, to) in specs.iter().take(8) {
            let src = hi as Hwnd;
            if unsafe { IsWindow(src) == 0 } { continue; }
            let mut thumb: Handle = null_mut();
            let hr = unsafe { DwmRegisterThumbnail(self.gpu_anim_hwnd, src, &mut thumb) };
            if hr == 0 && !thumb.is_null() {
                let anim_id = self.ensure_anim_id(hi, ws_idx, from, now_inst);
                self.anim.set_window_workspace(anim_id, ws_idx);
                match kind {
                    GpuThumbKind::WsSwitch => {
                        // Outgoing WS windows stay fixed locally while `ws_idx` slides/fades them
                        // crisply using config cubic-bezier curve (no lingering ghost blend).
                        self.anim.snap_window_silent(anim_id, AnimRect::from(from), 1.0);
                        let _ = ws_curve;
                    }
                    GpuThumbKind::Tile => {
                        let dur_s = (dur_ms / 1000.0) as f32;
                        self.anim.set_window_move_from(anim_id, AnimRect::from(from), AnimRect::from(to), dur_s, tile_curve, now_inst);
                        self.anim.set_window_opacity_from(anim_id, 1.0, 0.0, dur_s, tile_curve, now_inst);
                    }
                }
                let dest = Rect {
                    left: from.left - m.left,
                    top: from.top - m.top,
                    right: from.right - m.left,
                    bottom: from.bottom - m.top,
                };
                let props = DwmThumbnailProperties {
                    dw_flags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
                    rc_destination: dest,
                    rc_source: Rect::default(),
                    opacity: start_op,
                    f_visible: 1,
                    f_source_client_area_only: 0,
                };
                unsafe { let _ = DwmUpdateThumbnailProperties(thumb, &props); }
                created.push(GpuThumbItem { thumb, anim_id, start_opacity: start_op, last_rect: dest, last_op: start_op });
            }
        }
        if created.is_empty() {
            self.animating = false;
            return;
        }
        self.gpu_thumbs = created;
        self.gpu_anim_kind = kind;
        self.gpu_anim_delay_ms = delay_ms;
        self.gpu_anim_dur_ms = dur_ms;
        self.gpu_anim_start_ms = qpc_now_ms();
        self.gpu_anim_settled = delay_ms <= 0.0;
        self.animating = true;
        unsafe {
            // Keep overlay above normal app windows and strictly below bar/dock/border (TOPMOST).
            let _ = SetWindowPos(self.gpu_anim_hwnd, HWND_TOP, m.left, m.top, mw, mh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn adjusted_target_rect(&self, hi: isize, to: Rect, bounds: Rect) -> Rect {
        let pad = self.shadow_pad.get(&hi).copied().unwrap_or_default();
        if let Some(&(fw, fh)) = self.fixed_sizes.get(&hi) {
            let cw = to.right - to.left;
            let ch = to.bottom - to.top;
            let min_l = bounds.left - pad.left;
            let max_l = (bounds.right + pad.right - fw).max(min_l);
            let min_t = bounds.top - pad.top;
            let max_t = (bounds.bottom + pad.bottom - fh).max(min_t);
            let x = (to.left + (cw - fw) / 2).clamp(min_l, max_l);
            let y = (to.top + (ch - fh) / 2).clamp(min_t, max_t);
            return Rect { left: x, top: y, right: x + fw, bottom: y + fh };
        }
        // Strictly clamp every tiled child to its own cell `to` (never expanding across
        // sibling columns like `Snipping Tool` in `image_79e176.jpg`).
        clamp_tile_to_cell(to, pad, bounds)
    }

    fn record_actual_min_size(&mut self, hi: isize, req: Rect) -> bool {
        if self.fixed_sizes.contains_key(&hi) || self.animating { return false; }
        let h = hi as Hwnd;
        if unsafe { IsWindow(h) == 0 || IsZoomed(h) != 0 || IsIconic(h) != 0 } { return false; }
        let mut os_r = Rect::default();
        if unsafe { GetWindowRect(h, &mut os_r) == 0 } { return false; }
        if os_r.left >= virtual_screen_right() - 50 { return false; }
        let pad = self.shadow_pad.get(&hi).copied().unwrap_or_default();
        let req_vis_w = (req.right - req.left - pad.left - pad.right).max(100);
        let req_vis_h = (req.bottom - req.top - pad.top - pad.bottom).max(80);
        let mut er = os_r;
        unsafe {
            let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut er as *mut Rect as *mut c_void, std::mem::size_of::<Rect>() as u32);
        }
        let act_vis_w = (er.right - er.left).max(1);
        let act_vis_h = (er.bottom - er.top).max(1);
        let cur = self.min_sizes.get(&hi).copied().unwrap_or((0, 0));
        let nw = if act_vis_w > req_vis_w + 8 { act_vis_w.min(1280) } else { cur.0 };
        let nh = if act_vis_h > req_vis_h + 8 { act_vis_h.min(920) } else { cur.1 };
        if (nw, nh) != cur {
            self.min_sizes.insert(hi, (nw, nh));
            return true;
        }
        false
    }

    pub fn step_animations(&mut self, cfg: &BarConfig, pal: Palette) -> bool {
        let mut now = qpc_now_ms();
        let mut need_more = false;

        if !self.animating && (!self.morphs.is_empty() || !self.morph_cloaked.is_empty() || self.has_visible_morph()) {
            self.cancel_all_morphs();
        }

        // Pure GPU-composited DWM thumbnail animation tick driven by zero-alloc
        // `AnimationEngine` (0 cross-process SetWindowPos calls, exact damage dedup).
        let now_inst = std::time::Instant::now();
        let mi = primary_monitor_info();
        let m = mi.rc_monitor;
        let mon_anim = AnimRect::from(m);

        if !self.gpu_thumbs.is_empty() {
            let elapsed = now - self.gpu_anim_start_ms;
            if !self.animating {
                self.clear_gpu_thumbs();
            } else if elapsed >= self.gpu_anim_delay_ms + self.gpu_anim_dur_ms + 450.0 {
                // Hard safety ceiling so thumbnails can never strand on stall.
                self.clear_gpu_thumbs();
                self.animating = false;
            } else if elapsed < self.gpu_anim_delay_ms {
                need_more = true;
            } else {
                if !self.gpu_anim_settled {
                    self.gpu_anim_settled = true;
                    self.anim.reset_clock(now_inst);
                }
                let _ = self.anim.tick(now_inst, mon_anim, &mut self.anim_damage);
                let is_ws = self.gpu_anim_kind == GpuThumbKind::WsSwitch;
                let mut any_visible_thumb = false;
                for item in &mut self.gpu_thumbs {
                    let Some(vis) = self.anim.window_visual(item.anim_id) else { continue };
                    let sr = vis.screen_rect.to_snapped_physical(1.0);
                    let (l, t, r, b) = if is_ws {
                        let e_shrink = (1.0 - vis.opacity).clamp(0.0, 1.0);
                        let w = (sr.right - sr.left) as f32;
                        let h = (sr.bottom - sr.top) as f32;
                        let ix = (w * 0.025 * e_shrink).round() as i32;
                        let iy = (h * 0.025 * e_shrink).round() as i32;
                        (sr.left + ix - m.left, sr.top + iy - m.top, sr.right - ix - m.left, sr.bottom - iy - m.top)
                    } else {
                        (sr.left - m.left, sr.top - m.top, sr.right - m.left, sr.bottom - m.top)
                    };
                    let op = ((item.start_opacity as f32) * vis.opacity).round().clamp(0.0, 255.0) as u8;
                    if op > 2 { any_visible_thumb = true; }
                    let cur_r = Rect { left: l, top: t, right: r.max(l), bottom: b.max(t) };
                    if cur_r != item.last_rect || op != item.last_op {
                        item.last_rect = cur_r;
                        item.last_op = op;
                        let props = DwmThumbnailProperties {
                            dw_flags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
                            rc_destination: cur_r,
                            rc_source: Rect::default(),
                            opacity: op,
                            f_visible: if op > 2 { 1 } else { 0 },
                            f_source_client_area_only: 0,
                        };
                        unsafe { let _ = DwmUpdateThumbnailProperties(item.thumb, &props); }
                    }
                }
                if !self.anim.has_active() && !any_visible_thumb {
                    self.clear_gpu_thumbs();
                    self.animating = false;
                } else {
                    need_more = true;
                }
            }
        } else if self.anim.has_active() {
            // Drain any rapid-burst workspace offsets cleanly to idle (0% CPU).
            let _ = self.anim.tick(now_inst, mon_anim, &mut self.anim_damage);
            if self.anim.has_active() {
                need_more = true;
            }
        }

        if self.animating && (!self.anim_list.is_empty() || !self.morphs.is_empty()) {
            let dur = anim_ms().max(1.0);
            if self.anim_step_idx == 0 && (now - self.anim_start_ms) > 22.0 {
                self.anim_start_ms = now - 4.0;
            }
            let p = if (now - self.anim_start_ms) > (dur + 350.0) {
                1.0
            } else {
                ((now - self.anim_start_ms) / dur).clamp(0.0, 1.0) as f32
            };
            let e = BezierCurve::HYPR_SNAPPY.sample(p);
            let mut batch = std::mem::take(&mut self.anim_batch);
            batch.clear();
            let mut tracked_border: Option<Rect> = None;

            for item in &self.anim_list {
                let cur = if p >= 1.0 {
                    item.to
                } else {
                    let l = lerp_i32(item.from.left, item.to.left, e);
                    let t = lerp_i32(item.from.top, item.to.top, e);
                    let r = if item.size_applied { l + (item.to.right - item.to.left) } else { lerp_i32(item.from.right, item.to.right, e) };
                    let b = if item.size_applied { t + (item.to.bottom - item.to.top) } else { lerp_i32(item.from.bottom, item.to.bottom, e) };
                    Rect { left: l, top: t, right: r, bottom: b }
                };
                self.last_rects.insert(item.hwnd, cur);
                // Skip redundant DeferWindowPos calls when rounded rect is unchanged from previous frame.
                let unchanged = p < 1.0 && self.last_anim_rects.get(&item.hwnd).copied() == Some(cur);
                if !unchanged {
                    self.last_anim_rects.insert(item.hwnd, cur);
                    batch.push((item.hwnd, cur, item.size_applied));
                }
                if item.hwnd == self.border_fg && self.border_fg != 0 && self.border_phase != BorderPhase::FadeOut {
                    let pad = self.shadow_pad.get(&item.hwnd).copied().unwrap_or_default();
                    tracked_border = Some(Rect {
                        left: cur.left + pad.left - 4,
                        top: cur.top + pad.top - 4,
                        right: cur.right - pad.right + 4,
                        bottom: cur.bottom - pad.bottom + 4,
                    });
                }
            }

            if !self.morphs.is_empty() {
                WM_SELF_MOVING.store(true, Ordering::Relaxed);
                for idx in 0..self.morphs.len() {
                    let m = &mut self.morphs[idx];
                    let cur_er = if p >= 1.0 {
                        m.to_er
                    } else {
                        Rect {
                            left: lerp_i32(m.from_er.left, m.to_er.left, e),
                            top: lerp_i32(m.from_er.top, m.to_er.top, e),
                            right: lerp_i32(m.from_er.right, m.to_er.right, e),
                            bottom: lerp_i32(m.from_er.bottom, m.to_er.bottom, e),
                        }
                    };
                    let cur_wr = Rect {
                        left: cur_er.left - m.pad.left,
                        top: cur_er.top - m.pad.top,
                        right: cur_er.right + m.pad.right,
                        bottom: cur_er.bottom + m.pad.bottom,
                    };
                    self.last_rects.insert(m.hwnd, cur_wr);
                    if m.hwnd == self.border_fg && self.border_fg != 0 && self.border_phase != BorderPhase::FadeOut {
                        tracked_border = Some(Rect {
                            left: cur_er.left - 4,
                            top: cur_er.top - 4,
                            right: cur_er.right + 4,
                            bottom: cur_er.bottom + 4,
                        });
                    }
                    let h = m.hwnd as Hwnd;
                    let mph = self.morph_pool.get(idx).map(|x| x.0).unwrap_or(null_mut());
                    if unsafe { IsWindow(h) == 0 } {
                        self.morph_cloaked.remove(&m.hwnd);
                        if !mph.is_null() {
                            unsafe { let _ = ShowWindow(mph, SW_HIDE); }
                            if let Some((_, ref surf)) = self.morph_pool.get(idx) {
                                surf.release_backing();
                            }
                        }
                        continue;
                    }
                    if p >= 0.44 && p < 1.0 && !m.uncloaked {
                        // Reveal live resized window behind morph overlay & verify actual size (re-syncing if async resize hadn't landed)
                        unsafe {
                            sync_place_morph_target(h, mph, m.to_wr, true);
                        }
                        m.uncloaked = true;
                        self.morph_cloaked.remove(&m.hwnd);
                    }
                    if p < 1.0 {
                        let fade = if p < 0.44 {
                            1.0
                        } else {
                            (1.0 - ease_out_cubic(((p - 0.44) / 0.56).clamp(0.0, 1.0))).max(0.0)
                        };
                        if let Some((_, ref surf)) = self.morph_pool.get(idx) {
                            if fade <= 0.02 {
                                if !mph.is_null() { unsafe { let _ = ShowWindow(mph, SW_HIDE); } }
                                surf.release_backing();
                            } else if surf.begin(m.uw, m.uh) {
                                crate::gpu::draw_bmp_rounded(
                                    &m.bmp,
                                    (cur_er.left - m.ux) as f32,
                                    (cur_er.top - m.uy) as f32,
                                    (cur_er.right - cur_er.left).max(1) as f32,
                                    (cur_er.bottom - cur_er.top).max(1) as f32,
                                    9.0,
                                    fade,
                                );
                                surf.end();
                            }
                        }
                    }
                }
                WM_SELF_MOVING.store(false, Ordering::Relaxed);
            }

            // Prepare border frame & region BEFORE atomic EndDeferWindowPos so border moves in exact same VSync frame as window!
            if let Some(br) = tracked_border {
                self.border_anim.cur = br;
                self.border_anim.to = br;
                self.border_anim.active = false;
                if !self.border_hwnd.is_null() && !self.suppressed_hide {
                    let bw = br.right - br.left;
                    let bh = br.bottom - br.top;
                    if bw >= 20 && bh >= 20 {
                        let size_or_col = (bw, bh) != self.last_border_rgn_size || self.last_border_color != pal.primary;
                        self.prepare_border_surface(pal, bw, bh);
                        let vis = unsafe { IsWindowVisible(self.border_hwnd) != 0 };
                        if size_or_col || br != self.last_border_rect || !vis {
                            self.last_border_rect = br;
                            batch.push((self.border_hwnd as isize, br, false));
                        }
                    }
                }
            }
            if !batch.is_empty() {
                let t_c0 = qpc_now_ms();
                self.commit_window_rects_mode(&batch, false);
                let t_c1 = qpc_now_ms();
                let dt_commit = t_c1 - t_c0;
                if self.anim_step_idx == 0 && dt_commit > 22.0 && p < 1.0 {
                    self.anim_start_ms = (self.anim_start_ms + dt_commit - 16.67).min(t_c1);
                }
                now = t_c1;
            }
            batch.clear();
            self.anim_batch = batch;
            self.anim_step_idx += 1;
            if tracked_border.is_some() && !self.border_hwnd.is_null() && !self.suppressed_hide {
                unsafe {
                    if IsWindowVisible(self.border_hwnd) == 0 {
                        let _ = ShowWindow(self.border_hwnd, SW_SHOWNOACTIVATE);
                    }
                }
            }
            if p >= 1.0 {
                let mut learned_min = false;
                if !self.morphs.is_empty() {
                    let done_m = std::mem::take(&mut self.morphs);
                    WM_SELF_MOVING.store(true, Ordering::Relaxed);
                    for m in done_m {
                        let h = m.hwnd as Hwnd;
                        self.morph_cloaked.remove(&m.hwnd);
                        if unsafe { IsWindow(h) != 0 } {
                            let w = (m.to_wr.right - m.to_wr.left).max(100);
                            let ht = (m.to_wr.bottom - m.to_wr.top).max(80);
                            unsafe {
                                let mut os_r = Rect::default();
                                let needs_sync = !m.uncloaked
                                    || GetWindowRect(h, &mut os_r) == 0
                                    || (os_r.left - m.to_wr.left).abs() > 2
                                    || (os_r.top - m.to_wr.top).abs() > 2
                                    || (os_r.right - os_r.left - w).abs() > 2
                                    || (os_r.bottom - os_r.top - ht).abs() > 2;
                                if needs_sync {
                                    sync_place_morph_target(h, null_mut(), m.to_wr, true);
                                    let _ = RedrawWindow(h, std::ptr::null(), null_mut(), RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
                                }
                                apply_rounded_corners(h);
                                if m.is_ala { set_window_round_rgn(h, w, ht, 9); }
                            }
                            self.last_rects.insert(m.hwnd, m.to_wr);
                            if self.record_actual_min_size(m.hwnd, m.to_wr) { learned_min = true; }
                        }
                        drop(m.bmp);
                    }
                    for (mph, surf) in &self.morph_pool {
                        if !mph.is_null() { unsafe { let _ = ShowWindow(*mph, SW_HIDE); } }
                        surf.release_backing();
                    }
                    WM_SELF_MOVING.store(false, Ordering::Relaxed);
                }
                let mut done = std::mem::take(&mut self.anim_verify_buf);
                done.clear();
                for i in &self.anim_list {
                    done.push((i.hwnd, i.to, i.size_applied));
                }
                for &(hi, r, was_pure_slide) in &done {
                    if !was_pure_slide {
                        unsafe {
                            let h = hi as Hwnd;
                            let _ = PostMessageW(h, WM_EXITSIZEMOVE, 0, 0);
                        }
                    }
                    let _ = self.refresh_shadow_pad(hi as Hwnd);
                    if self.record_actual_min_size(hi, r) { learned_min = true; }
                }
                done.clear();
                self.anim_list.clear();
                self.last_anim_rects.clear();
                self.animating = false;
                // Re-verify ALL visible tiled leaves against last_rects (catches Gecko/Electron async self-resize or dropped SWP during concurrent launch).
                let mut verify_leaves = std::mem::take(&mut self.anim_verify_leaves);
                verify_leaves.clear();
                if let Some(ref t) = self.workspaces[self.active_ws].tree {
                    t.collect_leaves(&mut verify_leaves);
                }
                for &hi in &verify_leaves {
                    if let Some(exp) = self.last_rects.get(&hi).copied() {
                        let mut os_r = Rect::default();
                        if unsafe { IsWindow(hi as Hwnd) != 0 && IsWindowVisible(hi as Hwnd) != 0 && IsZoomed(hi as Hwnd) == 0 && GetWindowRect(hi as Hwnd, &mut os_r) != 0 } {
                            if (os_r.left - exp.left).abs() > 2
                                || (os_r.top - exp.top).abs() > 2
                                || ((os_r.right - os_r.left) - (exp.right - exp.left)).abs() > 2
                                || ((os_r.bottom - os_r.top) - (exp.bottom - exp.top)).abs() > 2
                            {
                                done.push((hi, exp, false));
                            }
                        }
                    }
                }
                if !done.is_empty() {
                    self.commit_window_rects_mode(&done, false);
                    for &(hi, req, _) in &done {
                        let _ = self.refresh_shadow_pad(hi as Hwnd);
                        if self.record_actual_min_size(hi, req) { learned_min = true; }
                    }
                }
                done.clear();
                self.anim_verify_buf = done;
                verify_leaves.clear();
                self.anim_verify_leaves = verify_leaves;
                if learned_min {
                    let dl = if !self.suppressed_hide && cfg.position != BarPos::Left { 46 } else { 0 };
                    self.apply_layout(cfg, dl, false);
                } else if self.border_phase == BorderPhase::Idle {
                    self.update_border_target(cfg, false);
                } else if let Some((fg, target)) = self.live_border_target() {
                    if fg == self.border_fg {
                        self.border_anim.cur = target;
                        self.border_anim.to = target;
                        self.render_border(pal);
                    }
                }
                self.enforce_z_order();
            } else {
                need_more = true;
            }
        }

        if self.border_phase == BorderPhase::FadeOut {
            let bp = ((now - self.border_fade_ms) / 85.0).clamp(0.0, 1.0) as f32;
            let e = ease_out_expo(bp);
            let op = 1.0 - e;
            let sc = 1.0 - 0.015 * e;
            self.border_opacity = op;
            let w = (self.border_anim.cur.right - self.border_anim.cur.left).max(20) as f32;
            let h = (self.border_anim.cur.bottom - self.border_anim.cur.top).max(20) as f32;
            if let Some(ref s) = self.border_surf {
                s.set_transform(op, sc, w * 0.5, h * 0.5, 0.0, 0.0);
            }
            if bp >= 1.0 {
                if let Some((fg, target)) = self.live_border_target() {
                    self.border_anim = BorderAnim { from: target, cur: target, to: target, start_ms: 0.0, active: true };
                    self.border_fg = fg;
                    self.border_ws = self.active_ws;
                    self.border_phase = BorderPhase::FadeIn;
                    self.border_fade_ms = now;
                    self.border_opacity = 0.0;
                    self.render_border(pal);
                    let nw = (target.right - target.left).max(20) as f32;
                    let nh = (target.bottom - target.top).max(20) as f32;
                    if let Some(ref s) = self.border_surf {
                        s.set_transform(0.0, 0.985, nw * 0.5, nh * 0.5, 0.0, 0.0);
                    }
                    need_more = true;
                } else {
                    self.border_phase = BorderPhase::Idle;
                    self.border_opacity = 0.0;
                    self.border_fg = 0;
                    self.border_anim.active = false;
                    if !self.border_hwnd.is_null() {
                        unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
                        self.last_border_rgn_size = (0, 0);
                    }
                }
            } else {
                need_more = true;
            }
        } else if self.border_phase == BorderPhase::FadeIn {
            let bp = ((now - self.border_fade_ms) / 135.0).clamp(0.0, 1.0) as f32;
            let e = ease_out_expo(bp);
            self.border_opacity = e;
            let sc = 0.985 + 0.015 * e;
            let w = (self.border_anim.cur.right - self.border_anim.cur.left).max(20) as f32;
            let h = (self.border_anim.cur.bottom - self.border_anim.cur.top).max(20) as f32;
            if let Some(ref s) = self.border_surf {
                s.set_transform(e, sc, w * 0.5, h * 0.5, 0.0, 0.0);
            }
            if bp >= 1.0 {
                self.border_opacity = 1.0;
                self.border_phase = BorderPhase::Idle;
                if let Some(ref s) = self.border_surf {
                    s.set_transform(1.0, 1.0, w * 0.5, h * 0.5, 0.0, 0.0);
                }
                if self.border_anim.cur == self.border_anim.to {
                    self.border_anim.active = false;
                }
            } else {
                need_more = true;
            }
        } else if self.border_anim.active {
            let bp = ((now - self.border_anim.start_ms) / 200.0).clamp(0.0, 1.0) as f32;
            let be = BezierCurve::HYPR_SMOOTH.sample(bp);
            let r = crate::animation::Lerp::lerp(
                AnimRect::from(self.border_anim.from),
                AnimRect::from(self.border_anim.to),
                be,
            ).to_snapped_physical(1.0);
            self.border_anim.cur = r;
            self.place_border_fast(pal, r);
            if bp >= 1.0 {
                self.border_anim.cur = self.border_anim.to;
                self.border_anim.active = false;
            } else {
                need_more = true;
            }
        }

        need_more
    }

    fn commit_window_rects(&self, rects: &[(isize, Rect)], force_size: bool) {
        let batch: Vec<(isize, Rect, bool)> = rects.iter().map(|&(h, r)| (h, r, !force_size)).collect();
        self.commit_window_rects_mode(&batch, false);
    }

    fn commit_window_rects_mode(&self, batch: &[(isize, Rect, bool)], async_pos: bool) {
        if batch.is_empty() { return; }
        unsafe {
            WM_SELF_MOVING.store(true, Ordering::Relaxed);
            for &(hi, _, _) in batch {
                let h = hi as Hwnd;
                if IsWindow(h) != 0 && IsZoomed(h) != 0 && !is_true_fullscreen_hwnd(h) && is_window_shifted_fullscreen(h).is_none() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
            }
            let hdwp = BeginDeferWindowPos(batch.len() as i32);
            let mut batch_ok = false;
            if !hdwp.is_null() {
                let mut cur = hdwp;
                let mut ok = true;
                for &(hi, r, no_size) in batch {
                    let h = hi as Hwnd;
                    if IsWindow(h) == 0 || is_true_fullscreen_hwnd(h) || is_window_shifted_fullscreen(h).is_some() { continue; }
                    let req_w = (r.right - r.left).max(100);
                    let req_h = (r.bottom - r.top).max(80);
                    // Skip redundant SetWindowPos/DeferWindowPos calls when the window's
                    // rect is already exact (cuts rapid WS 1 <-> WS 2 CPU spikes massively).
                    let mut cur_r = Rect::default();
                    if GetWindowRect(h, &mut cur_r) != 0
                        && (cur_r.left - r.left).abs() <= 1
                        && (cur_r.top - r.top).abs() <= 1
                        && (no_size || ((cur_r.right - cur_r.left) - req_w).abs() <= 1 && ((cur_r.bottom - cur_r.top) - req_h).abs() <= 1)
                    {
                        continue;
                    }
                    let fl = commit_swp_flags(no_size, async_pos);
                    let next = DeferWindowPos(cur, h, null_mut(), r.left, r.top, req_w, req_h, fl);
                    if next.is_null() {
                        ok = false;
                        break;
                    }
                    cur = next;
                }
                if ok && EndDeferWindowPos(cur) != 0 {
                    batch_ok = true;
                }
            }
            if !batch_ok {
                for &(hi, r, no_size) in batch {
                    let h = hi as Hwnd;
                    if IsWindow(h) == 0 || is_true_fullscreen_hwnd(h) || is_window_shifted_fullscreen(h).is_some() { continue; }
                    let req_w = (r.right - r.left).max(100);
                    let req_h = (r.bottom - r.top).max(80);
                    let mut cur_r = Rect::default();
                    if GetWindowRect(h, &mut cur_r) != 0
                        && (cur_r.left - r.left).abs() <= 1
                        && (cur_r.top - r.top).abs() <= 1
                        && (no_size || ((cur_r.right - cur_r.left) - req_w).abs() <= 1 && ((cur_r.bottom - cur_r.top) - req_h).abs() <= 1)
                    {
                        continue;
                    }
                    let fl = commit_swp_flags(no_size, async_pos);
                    let _ = SetWindowPos(h, null_mut(), r.left, r.top, req_w, req_h, fl);
                }
            }
            // DeferWindowPos rejects SWP_NOSENDCHANGING (0x0400, err 87), so apply it via SetWindowPos for tiled Gecko windows
            // that report an oversized fake minTrack (516x503) when clamped below target on vertical splits.
            if !async_pos {
                for &(hi, r, no_size) in batch {
                    if !no_size && self.nosendchanging_wins.contains(&hi) && !self.workspaces[self.active_ws].floating.contains(&hi) {
                        let h = hi as Hwnd;
                        let req_w = (r.right - r.left).max(100);
                        let req_h = (r.bottom - r.top).max(80);
                        let mut cur_r = Rect::default();
                        if IsWindow(h) != 0 && GetWindowRect(h, &mut cur_r) != 0 {
                            if (cur_r.right - cur_r.left) > req_w + 4 || (cur_r.bottom - cur_r.top) > req_h + 4 {
                                let fl = SWP_NOZORDER | SWP_NOACTIVATE | 0x0400;
                                let _ = SetWindowPos(h, null_mut(), r.left, r.top, req_w, req_h, fl);
                                if GetWindowRect(h, &mut cur_r) != 0 && ((cur_r.right - cur_r.left) > req_w + 4 || (cur_r.bottom - cur_r.top) > req_h + 4) {
                                    let _ = SetWindowPos(h, null_mut(), r.left, r.top, req_w, req_h, fl);
                                }
                            }
                        }
                    }
                }
            }
            WM_SELF_MOVING.store(false, Ordering::Relaxed);
        }
    }

    /// Bar/dock rects for border clipping, computed purely from cfg + monitor.
    fn shell_layout_rects(&self, cfg: &BarConfig) -> (Rect, Rect) {
        let mi = primary_monitor_info();
        let mh = (mi.rc_monitor.bottom - mi.rc_monitor.top).max(1);
        let layout = resolve_shell_layout(cfg.position, mi.rc_monitor, 1.0, cfg.thickness, cfg.outer_margin, RAIL_W, mh);
        (layout.bar_rect, layout.dock_rect)
    }

    /// Check whether `wi` has at least one visible, uncloaked, non-minimized
    /// managed window.
    pub fn ws_has_visible_managed(&self, wi: usize) -> bool {
        if wi >= WS_COUNT { return false; }
        let ws = &self.workspaces[wi];
        let mut hs = Vec::new();
        if let Some(ref t) = ws.tree { t.collect_leaves(&mut hs); }
        hs.extend_from_slice(&ws.floating);
        hs.extend_from_slice(&ws.tab_parked);
        let vright = virtual_screen_right();
        for hi in hs {
            let h = hi as Hwnd;
            if unsafe { IsWindow(h) == 0 || IsWindowVisible(h) == 0 || IsIconic(h) != 0 } {
                continue;
            }
            if is_window_cloaked(h) || self.hidden_by_ws.contains(&hi) || self.monocle_parked.contains(&hi) {
                continue;
            }
            let mut r = Rect::default();
            if unsafe { GetWindowRect(h, &mut r) != 0 } && r.left < vright + 200 {
                return true;
            }
        }
        false
    }

    fn ws_visible_title_for(&mut self, hi: isize) -> Option<(String, String)> {
        let hwnd = hi as Hwnd;
        if hi == 0 || unsafe { IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
            return None;
        }
        if is_window_cloaked(hwnd) || is_caelestia_own_hwnd(hwnd) {
            return None;
        }
        if self.find_ws_for(hi) != Some(self.active_ws) {
            return None;
        }
        if classify_window(hwnd).kind != WinClassKind::Managed {
            return None;
        }
        let raw_t = window_title(hwnd);
        if raw_t.trim().is_empty() { return None; }
        let p = process_image_path(hwnd);
        let proc_n = clean_proc_label(&p, &raw_t);
        let full = clean_window_title(&raw_t, &p);
        self.last_managed_title = full.clone();
        Some((full, proc_n))
    }

    /// Canonical focus-border resolution. Returns None (border hidden, cache
    /// cleared) when the foreground HWND is null, dead, invisible, iconic,
    /// cloaked, a Caelestia overlay, an excluded capture/shell window, the
    /// desktop, or not on the active workspace.
    pub fn resolve_focus_border_target(&self, cfg: &BarConfig, bar_rect: Rect, dock_rect: Rect) -> Option<BorderTarget> {
        if self.suppressed_hide || self.fullscreen_state.is_some() { return None; }
        if !self.ws_has_visible_managed(self.active_ws) { return None; }
        let fg = unsafe { GetForegroundWindow() as isize };
        if self.hidden_by_ws.contains(&fg) || self.cloaked_by_us.contains(&fg) || self.monocle_parked.contains(&fg) {
            return None;
        }
        let hwnd = fg as Hwnd;
        let is_valid = fg != 0 && unsafe { IsWindow(hwnd) != 0 };
        let is_visible = is_valid && unsafe { IsWindowVisible(hwnd) != 0 };
        let is_iconic = is_valid && unsafe { IsIconic(hwnd) != 0 };
        let is_cloaked = is_valid && is_window_cloaked(hwnd);
        let is_own = is_valid && is_caelestia_own_hwnd(hwnd);
        let is_managed = is_valid && matches!(classify_window(hwnd).kind, WinClassKind::Managed);
        let on_active_ws = is_valid && self.find_ws_for(fg) == Some(self.active_ws);
        let ws_nonempty = self.workspaces[self.active_ws].tree.is_some()
            || !self.workspaces[self.active_ws].floating.is_empty()
            || !self.workspaces[self.active_ws].tab_parked.is_empty();
        if !focus_target_allowed(is_valid, is_visible, is_iconic, is_cloaked, is_own, is_managed, on_active_ws, ws_nonempty) {
            return None;
        }
        if is_true_fullscreen_hwnd(hwnd) || is_window_shifted_fullscreen(hwnd).is_some() {
            return None;
        }
        let mut r = Rect::default();
        unsafe {
            if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut Rect as *mut c_void, std::mem::size_of::<Rect>() as u32) != 0 {
                let _ = GetWindowRect(hwnd, &mut r);
            }
        }
        let mi = primary_monitor_info();
        let mon = mi.rc_monitor;
        let vright = virtual_screen_right();
        if r.right - r.left < 60 || r.bottom - r.top < 60 { return None; }
        // Reject parked/offscreen rects so a border can never float over bare wallpaper.
        if r.left >= vright - 50 || r.right <= mon.left + 10 || r.bottom <= mon.top + 10 {
            return None;
        }
        let off = crate::config::get_config_snapshot().border.offset.clamp(0, 12);
        let mut target = Rect { left: r.left - off, top: r.top - off, right: r.right + off, bottom: r.bottom + off };
        // Clip away from the active bar edge.
        match cfg.position {
            BarPos::Top => target.top = target.top.max(bar_rect.bottom.saturating_add(1)),
            BarPos::Bottom => target.bottom = target.bottom.min(bar_rect.top.saturating_sub(1)),
            BarPos::Left => target.left = target.left.max(bar_rect.right.saturating_add(1)),
            BarPos::Right => target.right = target.right.min(bar_rect.left.saturating_sub(1)),
        }
        // Clip away from the active dock edge.
        match cfg.dock_edge {
            BarPos::Left => target.left = target.left.max(dock_rect.right.saturating_add(1)),
            BarPos::Right => target.right = target.right.min(dock_rect.left.saturating_sub(1)),
            BarPos::Top => target.top = target.top.max(dock_rect.bottom.saturating_add(1)),
            BarPos::Bottom => target.bottom = target.bottom.min(dock_rect.top.saturating_sub(1)),
        }
        if target.right - target.left < 60 || target.bottom - target.top < 60 { return None; }
        Some(BorderTarget { hwnd: fg, frame: r, rect: target })
    }

    fn live_border_target(&self) -> Option<(isize, Rect)> {
        let cfg = crate::config::get_config_snapshot().bar.clone();
        let (bar_rect, dock_rect) = self.shell_layout_rects(&cfg);
        self.resolve_focus_border_target(&cfg, bar_rect, dock_rect).map(|t| (t.hwnd, t.rect))
    }

    pub fn update_border_target(&mut self, cfg: &BarConfig, animate: bool) {
        let pal = self.pal;
        let (bar_rect, dock_rect) = self.shell_layout_rects(cfg);
        let live = self.resolve_focus_border_target(cfg, bar_rect, dock_rect);

        if !animate || !cfg.enable_animations {
            if let Some(target) = live {
                self.border_anim = BorderAnim { from: target.rect, cur: target.rect, to: target.rect, start_ms: 0.0, active: false };
                self.border_fg = target.hwnd;
                self.border_ws = self.active_ws;
                self.border_phase = BorderPhase::Idle;
                self.border_opacity = 1.0;
                self.render_border(pal);
                let w = (target.rect.right - target.rect.left).max(20) as f32;
                let h = (target.rect.bottom - target.rect.top).max(20) as f32;
                if let Some(ref s) = self.border_surf { s.set_transform(1.0, 1.0, w * 0.5, h * 0.5, 0.0, 0.0); }
            } else {
                self.border_phase = BorderPhase::Idle;
                self.border_opacity = 0.0;
                self.border_fg = 0;
                self.border_anim.active = false;
                if !self.border_hwnd.is_null() {
                    unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
                    self.last_border_rgn_size = (0, 0);
                }
            }
            return;
        }

        let switched = match live {
            None => self.border_opacity > 0.05,
            Some(t) => t.hwnd != self.border_fg || self.active_ws != self.border_ws || self.border_opacity <= 0.05,
        };

        if switched {
            // Focus/workspace changed: fade out old border ONLY if old window still lives on active workspace;
            // otherwise skip straight to FadeIn on extending/new window so border tracks immediately!
            let old_alive = self.border_fg != 0
                && self.active_ws == self.border_ws
                && self.find_ws_for(self.border_fg) == Some(self.active_ws)
                && unsafe { IsWindow(self.border_fg as Hwnd) != 0 && IsWindowVisible(self.border_fg as Hwnd) != 0 && IsIconic(self.border_fg as Hwnd) == 0 };
            if old_alive && self.border_opacity > 0.05 && self.border_anim.cur.right - self.border_anim.cur.left > 0 {
                if self.border_phase != BorderPhase::FadeOut {
                    self.border_phase = BorderPhase::FadeOut;
                    self.border_fade_ms = qpc_now_ms();
                    self.border_anim.active = true;
                }
            } else if let Some(target) = live {
                self.border_anim = BorderAnim { from: target.rect, cur: target.rect, to: target.rect, start_ms: 0.0, active: true };
                self.border_fg = target.hwnd;
                self.border_ws = self.active_ws;
                self.border_phase = BorderPhase::FadeIn;
                self.border_fade_ms = qpc_now_ms();
                self.border_opacity = 0.0;
                self.render_border(pal);
                let w = (target.rect.right - target.rect.left).max(20) as f32;
                let h = (target.rect.bottom - target.rect.top).max(20) as f32;
                if let Some(ref s) = self.border_surf { s.set_transform(0.0, 0.985, w * 0.5, h * 0.5, 0.0, 0.0); }
            } else {
                self.border_phase = BorderPhase::Idle;
                self.border_opacity = 0.0;
                self.border_fg = 0;
                self.border_anim.active = false;
                if !self.border_hwnd.is_null() {
                    unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
                    self.last_border_rgn_size = (0, 0);
                }
            }
        } else if let Some(target) = live {
            let target = target.rect;
            // Same focused window moving/resizing (e.g. BSP layout or theme refresh)
            if self.border_phase == BorderPhase::FadeOut {
                // Reverted focus back to same window before FadeOut completed -> fade cleanly back in
                self.border_phase = BorderPhase::FadeIn;
                self.border_fade_ms = qpc_now_ms();
                self.border_anim.active = true;
            }
            if !self.animating && self.border_phase == BorderPhase::Idle {
                self.border_anim = BorderAnim { from: target, cur: target, to: target, start_ms: 0.0, active: false };
                self.render_border(pal);
                let w = (target.right - target.left).max(20) as f32;
                let h = (target.bottom - target.top).max(20) as f32;
                if let Some(ref s) = self.border_surf { s.set_transform(1.0, 1.0, w * 0.5, h * 0.5, 0.0, 0.0); }
            } else if self.border_anim.to != target {
                if self.border_phase == BorderPhase::FadeIn {
                    self.border_anim = BorderAnim { from: target, cur: target, to: target, start_ms: 0.0, active: true };
                    self.render_border(pal);
                } else {
                    self.border_anim = BorderAnim { from: self.border_anim.cur, cur: self.border_anim.cur, to: target, start_ms: qpc_now_ms(), active: true };
                }
            }
        }
    }

    fn prepare_border_surface(&mut self, pal: Palette, w: i32, h: i32) {
        if self.border_hwnd.is_null() || w < 20 || h < 20 { return; }
        let bcfg = crate::config::get_config_snapshot().border;
        let bw = bcfg.width.clamp(0.0, 8.0);
        if bw <= 0.1 {
            unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
            return;
        }
        let need_rebuild = (w, h) != self.last_border_rgn_size || self.last_border_color != pal.primary;
        if !need_rebuild { return; }
        self.last_border_rgn_size = (w, h);
        self.last_border_color = pal.primary;
        // CaelestiaBorderWnd uses WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT +
        // HTTRANSPARENT, so DComp handles alpha transparency and click-through on
        // the GPU with zero per-frame GDI CreateRoundRectRgn/SetWindowRgn churn.
        if let Some(ref s) = self.border_surf {
            if s.begin(w, h) {
                let rad_in = bcfg.radius.clamp(2.0, 22.0);
                stroke_round(1.25, 1.25, (w as f32 - 2.5).max(8.0), (h as f32 - 2.5).max(8.0), rad_in + 1.5, 0x4200_0000 | pal.primary, (bw * 0.75).max(1.0));
                stroke_round(2.5, 2.5, (w as f32 - 5.0).max(8.0), (h as f32 - 5.0).max(8.0), rad_in, 0xFF00_0000 | pal.primary, bw);
                s.end();
            }
        }
    }

    fn place_border_fast(&mut self, pal: Palette, r: Rect) {
        if self.border_hwnd.is_null() || self.suppressed_hide { return; }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w < 20 || h < 20 { return; }
        let need_rebuild = (w, h) != self.last_border_rgn_size || self.last_border_color != pal.primary;
        self.prepare_border_surface(pal, w, h);
        if need_rebuild || r != self.last_border_rect {
            self.last_border_rect = r;
            let fl = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER | SWP_NOOWNERZORDER;
            unsafe {
                let _ = SetWindowPos(self.border_hwnd, HWND_TOP, r.left, r.top, w, h, fl);
            }
        }
    }

    pub fn hide_border_clean(&mut self) {
        self.border_phase = BorderPhase::Idle;
        self.border_opacity = 0.0;
        self.border_fg = 0;
        self.border_anim.active = false;
        self.border_anim.cur = Rect::default();
        self.border_anim.to = Rect::default();
        self.last_border_rgn_size = (0, 0);
        self.last_border_rect = Rect::default();
        if !self.border_hwnd.is_null() {
            unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
        }
    }

    pub fn render_border(&mut self, pal: Palette) {
        if self.border_hwnd.is_null() { return; }
        // Gate every border show/repaint through live target resolution so a
        // palette reload or wallpaper completion never paints a stale cached
        // full-work-area border over an empty desktop.
        let cfg = crate::config::get_config_snapshot().bar.clone();
        let (bar_rect, dock_rect) = self.shell_layout_rects(&cfg);
        let live = self.resolve_focus_border_target(&cfg, bar_rect, dock_rect);
        let r = match live {
            Some(t) => t.rect,
            None => {
                self.hide_border_clean();
                return;
            }
        };
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if !should_show_border_for_state(true, self.suppressed_hide, w, h) {
            self.hide_border_clean();
            return;
        }
        self.border_anim.cur = r;
        self.last_border_rect = r;
        self.prepare_border_surface(pal, w, h);
        unsafe {
            let mut fl = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER | SWP_NOOWNERZORDER;
            if POPUP_OPEN_FLAG.load(Ordering::Relaxed) || SWITCHER_OPEN_FLAG.load(Ordering::Relaxed) {
                fl |= SWP_NOZORDER;
            }
            let _ = SetWindowPos(self.border_hwnd, HWND_TOP, r.left, r.top, w, h, fl);
        }
        self.enforce_z_order();
    }

    pub fn execute_action(&mut self, act: WmAction, cfg: &BarConfig, dock_reserve_left: i32) {
        match act {
            WmAction::FocusWs(wi) if wi < WS_COUNT => {
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                if self.active_ws == wi { return; }
                self.prune_dead_hwnds();
                if let Some(fs) = self.fullscreen_state.take() {
                    self.restore_fullscreen_hwnd(&fs);
                }
                let now_sw = qpc_now_ms();
                let rapid_burst = self.last_ws_switch_ms > 0.0 && (now_sw - self.last_ws_switch_ms) < 260.0;
                self.last_ws_switch_ms = now_sw;
                // Hide border IMMEDIATELY before cloaking/uncloaking so an outgoing
                // window's border can never stamp onto the incoming workspace or bare wallpaper.
                self.hide_border_clean();
                let old_ws = self.active_ws;
                let dir: i32 = if wi > old_ws { 1 } else { -1 };
                // Snapshot outgoing visible windows BEFORE switching/parking for zero-copy
                // DWM GPU thumbnail slide-out (skip during rapid WS bursts to cut HD 4400 CPU spikes).
                let mut outgoing_specs: Vec<(isize, Rect, Rect)> = Vec::new();
                if cfg.enable_animations && !rapid_burst && !self.gpu_anim_hwnd.is_null() {
                    let vright = virtual_screen_right();
                    let ws_old = &self.workspaces[old_ws];
                    let mut out_hwnds = Vec::new();
                    if let Some(ref t) = ws_old.tree { t.collect_leaves(&mut out_hwnds); }
                    out_hwnds.extend_from_slice(&ws_old.floating);
                    for hi in out_hwnds.into_iter().take(6) {
                        let mut r = Rect::default();
                        if unsafe { IsWindow(hi as Hwnd) != 0 && IsWindowVisible(hi as Hwnd) != 0 && IsIconic(hi as Hwnd) == 0 && GetWindowRect(hi as Hwnd, &mut r) != 0 } && r.left < vright - 50 {
                            let to = Rect { left: r.left - dir * 84, top: r.top, right: r.right - dir * 84, bottom: r.bottom };
                            outgoing_specs.push((hi, r, to));
                        }
                    }
                }
                self.clear_gpu_thumbs();
                self.cancel_all_morphs();
                self.anim_list.clear();
                self.last_anim_rects.clear();
                self.animating = false;
                self.active_ws = wi;
                self.last_managed_title.clear();
                self.pending_swipe_dx = 0;
                // Two-phase cloak (outgoing cloaked FIRST -> incoming uncloaked SECOND),
                // then place incoming windows without redundant resizes, focus target,
                // and only THEN verify/show the new workspace's focus border.
                self.apply_cloak_state();
                self.apply_layout_inner(cfg, dock_reserve_left, false, false);
                if let Some(fh) = self.valid_ws_focus(wi) {
                    self.workspaces[wi].focused = Some(fh);
                    focus_hwnd_clean(fh as Hwnd);
                } else {
                    focus_desktop_clean();
                }
                self.update_border_target(cfg, false);
                self.enforce_z_order();
                let now_inst = std::time::Instant::now();
                self.sync_anim_config();
                self.anim.switch_workspace(wi, Vec2::new((dir as f32).abs() * 72.0, 0.0), now_inst);
                if !outgoing_specs.is_empty() && get_config_snapshot().animations.workspace.enabled {
                    self.start_gpu_thumb_anim(GpuThumbKind::WsSwitch, old_ws, &outgoing_specs);
                }
            }
            WmAction::CycleWs(delta) => {
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                let next = ((self.active_ws as i32 + delta).rem_euclid(WS_COUNT as i32)) as usize;
                self.execute_action(WmAction::FocusWs(next), cfg, dock_reserve_left);
            }
            WmAction::MoveToWs(target_ws) if target_ws < WS_COUNT => {
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                if target_ws == self.active_ws { return; }
                let fg = self.focused_managed_hwnd();
                if let Some(hi) = fg {
                    let was_float = self.workspaces[self.active_ws].floating.contains(&hi);
                    self.remove_hwnd_everywhere(hi);
                    let r = self.workspace_bounds(cfg, dock_reserve_left);
                    self.insert_window_into_ws(target_ws, hi, r, self.uipi_blocked.contains(&hi) || was_float, true);
                    self.workspaces[target_ws].focused = Some(hi);
                    set_ws_prop(hi as Hwnd, target_ws);

                    let cur_ws = self.active_ws;
                    let next_fh = self.valid_ws_focus(cur_ws);
                    self.workspaces[cur_ws].focused = next_fh;
                    self.apply_cloak_state();
                    self.apply_layout(cfg, dock_reserve_left, true);
                    if let Some(nf) = next_fh {
                        focus_hwnd_clean(nf as Hwnd);
                    } else {
                        focus_desktop_clean();
                    }
                    self.update_border_target(cfg, cfg.enable_animations);
                    self.enforce_z_order();
                }
            }
            WmAction::FocusDir(dir) => {
                if let Some(nb) = self.find_neighbor(dir) {
                    self.workspaces[self.active_ws].focused = Some(nb);
                    if self.workspaces[self.active_ws].monocle {
                        self.apply_cloak_state();
                        self.apply_layout(cfg, dock_reserve_left, false);
                    }
                    focus_hwnd_clean(nb as Hwnd);
                    self.update_border_target(cfg, true);
                    self.enforce_z_order();
                }
            }
            WmAction::MoveDir(dir) => {
                if let (Some(cur), Some(nb)) = (self.focused_managed_hwnd(), self.find_neighbor(dir)) {
                    if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                        t.swap_leaves(cur, nb);
                        self.apply_layout(cfg, dock_reserve_left, true);
                    }
                }
            }
            WmAction::CycleFocus(delta) => {
                let mut leaves = Vec::new();
                if let Some(t) = &self.workspaces[self.active_ws].tree { t.collect_leaves(&mut leaves); }
                if !leaves.is_empty() {
                    let cur = self.focused_managed_hwnd().unwrap_or(leaves[0]);
                    let idx = leaves.iter().position(|&h| h == cur).unwrap_or(0);
                    let nxt = leaves[((idx as i32 + delta).rem_euclid(leaves.len() as i32)) as usize];
                    self.workspaces[self.active_ws].focused = Some(nxt);
                    if self.workspaces[self.active_ws].monocle {
                        self.apply_cloak_state();
                        self.apply_layout(cfg, dock_reserve_left, false);
                    }
                    focus_hwnd_clean(nxt as Hwnd);
                    self.update_border_target(cfg, true);
                    self.enforce_z_order();
                }
            }
            WmAction::Promote => {
                if let Some(cur) = self.focused_managed_hwnd() {
                    if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                        t.promote(cur);
                        self.apply_layout(cfg, dock_reserve_left, true);
                    }
                }
            }
            WmAction::FlipAxis(_axis) => {
                let cur = self.focused_managed_hwnd();
                if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                    t.flip_at(cur);
                    self.workspaces[self.active_ws].axis_locked = true;
                    self.apply_layout(cfg, dock_reserve_left, true);
                }
            }
            WmAction::SetSplitAxis(axis) => {
                self.next_split = Some(axis);
            }
            WmAction::Resize(axis, delta) => {
                if let Some(cur) = self.focused_managed_hwnd() {
                    if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                        if t.resize_at(cur, axis, delta) {
                            self.apply_layout(cfg, dock_reserve_left, false);
                        }
                    }
                }
            }
            WmAction::ToggleFloat => {
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                if let Some(cur) = self.focused_managed_hwnd() {
                    if self.uipi_blocked.contains(&cur) { return; }
                    self.auto_floated.remove(&cur);
                    self.rule_float_wins.remove(&cur);
                    let r = self.workspace_bounds(cfg, dock_reserve_left);
                    let wi = self.active_ws;
                    if let Some(pos) = self.workspaces[wi].floating.iter().position(|&h| h == cur) {
                        self.workspaces[wi].floating.remove(pos);
                        let _ = self.insert_window_into_ws(wi, cur, r, false, true);
                    } else if let Some(t) = self.workspaces[wi].tree.take() {
                        let ws = &mut self.workspaces[wi];
                        ws.tree = t.remove(cur);
                        ws.floating.push(cur);
                        let mi = primary_monitor_info();
                        let m = mi.rc_monitor;
                        let fw = ((m.right - m.left) * 62 / 100).max(520).min((r.right - r.left).max(400));
                        let fh = ((m.bottom - m.top) * 68 / 100).max(400).min((r.bottom - r.top).max(320));
                        let nx = (m.left + (m.right - m.left - fw) / 2).clamp(r.left, (r.right - fw).max(r.left));
                        let ny = (m.top + (m.bottom - m.top - fh) / 2).clamp(r.top, (r.bottom - fh).max(r.top));
                        unsafe {
                            WM_SELF_MOVING.store(true, Ordering::Relaxed);
                            if IsZoomed(cur as Hwnd) != 0 { let _ = ShowWindow(cur as Hwnd, SW_RESTORE); }
                            let _ = SetWindowPos(cur as Hwnd, HWND_TOP, nx, ny, fw, fh, SWP_SHOWWINDOW);
                            WM_SELF_MOVING.store(false, Ordering::Relaxed);
                        }
                        self.last_rects.insert(cur, Rect { left: nx, top: ny, right: nx + fw, bottom: ny + fh });
                    }
                    self.apply_layout(cfg, dock_reserve_left, true);
                    self.enforce_z_order();
                }
            }
            WmAction::ToggleMonocle => {
                // Hyprland-style monocle (`fullscreen 1`): maximizes the active window
                // inside `workspace_bounds` while keeping the bar, side dock, and focus
                // border visible, and cloaking peer windows so they never bleed through
                // translucent terminals or tile side-by-side over the focused pane.
                if let Some(fs) = self.fullscreen_state.take() {
                    self.restore_fullscreen_hwnd(&fs);
                }
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                let fg_hwnd = unsafe { GetForegroundWindow() };
                let fg_is = fg_hwnd as isize;
                if fg_is != 0
                    && !is_caelestia_own_hwnd(fg_hwnd)
                    && self.find_ws_for(fg_is).is_none()
                    && self.is_manageable_hwnd(fg_hwnd).is_some()
                {
                    let bounds = self.workspace_bounds(cfg, dock_reserve_left);
                    set_ws_prop(fg_hwnd, self.active_ws);
                    let _ = self.insert_window_into_ws(self.active_ws, fg_is, bounds, false, true);
                    self.workspaces[self.active_ws].focused = Some(fg_is);
                }
                let target_opt = if fg_is != 0 && self.find_ws_for(fg_is) == Some(self.active_ws) {
                    Some(fg_is)
                } else {
                    self.focused_managed_hwnd()
                };
                let Some(target) = target_opt else { return; };
                let th = target as Hwnd;
                if unsafe { IsWindow(th) == 0 } {
                    return;
                }
                let cur_monocle = self.workspaces[self.active_ws].monocle;
                let cur_focused = self.workspaces[self.active_ws].focused;
                let (next_monocle, next_focused) = toggle_monocle_state(cur_monocle, cur_focused, target);
                self.workspaces[self.active_ws].monocle = next_monocle;
                self.workspaces[self.active_ws].focused = Some(next_focused);
                if next_monocle {
                    unsafe {
                        WM_SELF_MOVING.store(true, Ordering::Relaxed);
                        if IsZoomed(th) != 0 { let _ = ShowWindow(th, SW_RESTORE); }
                        WM_SELF_MOVING.store(false, Ordering::Relaxed);
                    }
                    // Cloak all peer windows on active_ws FIRST, then stretch target to full work area.
                    self.apply_cloak_state();
                    self.apply_layout(cfg, dock_reserve_left, false);
                } else {
                    // Uncloak peers and restore the tiled layout cleanly.
                    self.apply_cloak_state();
                    self.apply_layout(cfg, dock_reserve_left, cfg.enable_animations);
                }
                focus_hwnd_clean(th);
                self.update_border_target(cfg, false);
                self.enforce_z_order();
            }
            WmAction::Retile => {
                if self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
                self.workspaces[self.active_ws].monocle = false;
                self.anim.cancel_windows();
                self.last_rects.clear();
                self.scan_and_reconcile(cfg, dock_reserve_left, true);
            }
            WmAction::CloseFocused => {
                self.prune_dead_hwnds();
                let sys_fg = unsafe { GetForegroundWindow() as isize };
                let sys_ok = self.is_closeable_on_active_ws(sys_fg);
                let fb = self.workspaces[self.active_ws].focused;
                let fb_ok = fb.is_some_and(|h| self.is_closeable_on_active_ws(h));
                let Some(fg) = resolve_close_target(sys_fg, sys_ok, fb, fb_ok) else {
                    return;
                };
                let h = fg as Hwnd;
                let is_tray = self.close_to_tray_wins.contains(&fg)
                    || matches!(window_class(h).as_str(), "FLUTTER_RUNNER_WIN32_WINDOW" | "SunAwtFrame");
                unsafe {
                    let _ = PostMessageW(h, WM_CLOSE, 0, 0);
                }
                if is_tray {
                    // Non-blocking verifier for Flutter/tray apps that ignore WM_CLOSE.
                    let hv = fg;
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(140));
                        unsafe {
                            let hw = hv as Hwnd;
                            if IsWindow(hw) != 0 && IsWindowVisible(hw) != 0 {
                                let _ = PostMessageW(hw, WM_SYSCOMMAND, SC_CLOSE, 0);
                                let _ = ShowWindowAsync(hw, SW_HIDE);
                            }
                        }
                    });
                }
            }
            WmAction::MinimizeFocused => {
                if let Some(cur) = self.focused_managed_hwnd() {
                    self.minimized_ws.insert(cur, self.active_ws);
                    unsafe { let _ = ShowWindowAsync(cur as Hwnd, SW_MINIMIZE); }
                }
            }
            WmAction::FocusWs(_) | WmAction::MoveToWs(_) => {}
        }
    }

    fn valid_ws_focus(&self, wi: usize) -> Option<isize> {
        let ws = &self.workspaces[wi];
        if let Some(f) = ws.focused {
            if self.find_ws_for(f) == Some(wi) && unsafe { IsWindow(f as Hwnd) != 0 && IsIconic(f as Hwnd) == 0 } {
                return Some(f);
            }
        }
        if let Some(t) = &ws.tree {
            let mut ls = Vec::new();
            t.collect_leaves(&mut ls);
            for h in ls {
                if unsafe { IsWindow(h as Hwnd) != 0 && IsIconic(h as Hwnd) == 0 } {
                    return Some(h);
                }
            }
        }
        for &h in &ws.floating {
            if unsafe { IsWindow(h as Hwnd) != 0 && IsIconic(h as Hwnd) == 0 } {
                return Some(h);
            }
        }
        None
    }

    fn focused_managed_hwnd(&self) -> Option<isize> {
        let fg = unsafe { GetForegroundWindow() as isize };
        if self.find_ws_for(fg) == Some(self.active_ws) { return Some(fg); }
        self.workspaces[self.active_ws].focused
    }

    fn remove_hwnd_everywhere(&mut self, hi: isize) {
        for ws in &mut self.workspaces {
            if let Some(t) = ws.tree.take() { ws.tree = t.remove(hi); }
            ws.floating.retain(|&h| h != hi);
            ws.tab_parked.retain(|&h| h != hi);
            if ws.focused == Some(hi) { ws.focused = None; }
        }
    }

    fn find_neighbor(&self, dir: Dir) -> Option<isize> {
        let cur = self.focused_managed_hwnd()?;
        let r0 = self.last_rects.get(&cur).copied()?;
        let cx0 = (r0.left + r0.right) / 2;
        let cy0 = (r0.top + r0.bottom) / 2;

        let mut leaves = Vec::new();
        if let Some(t) = &self.workspaces[self.active_ws].tree { t.collect_leaves(&mut leaves); }
        let mut best: Option<(i32, isize)> = None;
        for h in leaves {
            if h == cur { continue; }
            let Some(r1) = self.last_rects.get(&h) else { continue; };
            let cx1 = (r1.left + r1.right) / 2;
            let cy1 = (r1.top + r1.bottom) / 2;
            let ok = match dir {
                Dir::Left => cx1 < cx0,
                Dir::Right => cx1 > cx0,
                Dir::Up => cy1 < cy0,
                Dir::Down => cy1 > cy0,
            };
            if ok {
                let dx = (cx1 - cx0).abs();
                let dy = (cy1 - cy0).abs();
                let score = match dir {
                    Dir::Left | Dir::Right => dx + dy * 2,
                    Dir::Up | Dir::Down => dy + dx * 2,
                };
                if best.map(|(bs, _)| score < bs).unwrap_or(true) {
                    best = Some((score, h));
                }
            }
        }
        best.map(|x| x.1)
    }

    pub fn collect_dock_apps(&self, same_ws_only: bool) -> Vec<DockAppInfo> {
        let fg = unsafe { GetForegroundWindow() as isize };
        let mut out = Vec::new();
        let mut seen = HashMap::<isize, bool>::new();
        let order: Vec<isize> = self.mru.clone();
        let mut push_h = |hi: isize, wi: usize| {
            if same_ws_only && wi != self.active_ws { return; }
            if seen.insert(hi, true).is_some() { return; }
            let h = hi as Hwnd;
            // Prune ghost / excluded entries before they reach the Dock or Switcher.
            if classify_window(h).kind != WinClassKind::Managed { return; }
            let is_min = unsafe { IsIconic(h) != 0 };
            let path = process_image_path(h);
            let title = clean_window_title(&window_title(h), &path);
            if !title.is_empty() {
                out.push(DockAppInfo { hwnd: h, title, exe_path: path, ws_idx: wi, active: !is_min && hi == fg, minimized: is_min });
            }
        };
        for &hi in &order {
            if let Some(wi) = self.find_ws_for(hi).or_else(|| self.minimized_ws.get(&hi).copied()) {
                push_h(hi, wi);
            }
        }
        for wi in 0..WS_COUNT {
            if let Some(t) = &self.workspaces[wi].tree {
                let mut ls = Vec::new(); t.collect_leaves(&mut ls);
                for hi in ls { push_h(hi, wi); }
            }
            for &hi in &self.workspaces[wi].floating { push_h(hi, wi); }
            for &hi in &self.workspaces[wi].tab_parked { push_h(hi, wi); }
        }
        for (&hi, &wi) in &self.minimized_ws {
            push_h(hi, wi);
        }
        out
    }

    pub fn sync_border_to_hwnd_live(&mut self, hi: isize, pal: Palette) -> bool {
        if hi == 0 || self.animating || self.suppressed_hide || self.border_hwnd.is_null() {
            return false;
        }
        let h = hi as Hwnd;
        if unsafe { IsWindow(h) == 0 || IsWindowVisible(h) == 0 || IsIconic(h) != 0 } {
            return false;
        }
        if classify_window(h).kind != WinClassKind::Managed {
            return false;
        }
        let mut r = Rect::default();
        unsafe {
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut Rect as *mut c_void, std::mem::size_of::<Rect>() as u32) != 0 {
                if GetWindowRect(h, &mut r) == 0 { return false; }
            }
        }
        if r.right - r.left < 60 || r.bottom - r.top < 60 { return false; }
        let off = crate::config::get_config_snapshot().border.offset.clamp(0, 12);
        let target = Rect { left: r.left - off, top: r.top - off, right: r.right + off, bottom: r.bottom + off };
        if target != self.border_anim.cur || self.border_fg != hi {
            self.border_fg = hi;
            self.border_ws = self.active_ws;
            self.border_phase = BorderPhase::Idle;
            self.border_opacity = 1.0;
            self.border_anim = BorderAnim { from: target, cur: target, to: target, start_ms: 0.0, active: false };
            self.render_border(pal);
            let w = (target.right - target.left).max(20) as f32;
            let ht = (target.bottom - target.top).max(20) as f32;
            if let Some(ref s) = self.border_surf {
                s.set_transform(1.0, 1.0, w * 0.5, ht * 0.5, 0.0, 0.0);
            }
        }
        true
    }

    pub fn on_user_drag_end(&mut self, hi: isize, cfg: &BarConfig, dl: i32) {
        if hi == 0 || self.find_ws_for(hi) != Some(self.active_ws) {
            self.update_border_target(cfg, false);
            self.enforce_z_order();
            return;
        }
        let bounds = self.workspace_bounds(cfg, dl);
        if self.workspaces[self.active_ws].floating.contains(&hi) {
            let mut r = Rect::default();
            if unsafe { GetWindowRect(hi as Hwnd, &mut r) != 0 } {
                let pad = self.shadow_pad.get(&hi).copied().unwrap_or_default();
                let min_top = bounds.top - pad.top;
                if r.top < min_top || unsafe { IsZoomed(hi as Hwnd) != 0 } {
                    let w = (r.right - r.left).max(160);
                    let h = (r.bottom - r.top).max(100);
                    let ny = r.top.max(min_top);
                    unsafe {
                        WM_SELF_MOVING.store(true, Ordering::Relaxed);
                        if IsZoomed(hi as Hwnd) != 0 { let _ = ShowWindow(hi as Hwnd, SW_RESTORE); }
                        let _ = SetWindowPos(hi as Hwnd, HWND_TOP, r.left, ny, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                        WM_SELF_MOVING.store(false, Ordering::Relaxed);
                    }
                    r.top = ny;
                    r.bottom = ny + h;
                }
                self.last_rects.insert(hi, r);
            }
            self.update_border_target(cfg, false);
            self.enforce_z_order();
            return;
        }
        // Tiled windows: if lock_tiled_drag is enabled, snap back cleanly; only swap if explicitly unlocked.
        if !self.workspaces[self.active_ws].monocle && !crate::config::get_config_snapshot().general.lock_tiled_drag {
            let mut pt = Point::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            let mut rects = Vec::new();
            if let Some(ref t) = self.workspaces[self.active_ws].tree {
                t.compute_rects(bounds, &self.min_sizes, &mut rects);
            }
            let drop_target = rects.iter()
                .find(|&&(oh, r)| oh != hi && pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom)
                .map(|&(oh, _)| oh);
            if let Some(other) = drop_target {
                if let Some(ref mut t) = self.workspaces[self.active_ws].tree {
                    t.swap_leaves(hi, other);
                }
            }
        }
        self.apply_layout(cfg, dl, false);
        self.update_border_target(cfg, false);
        self.enforce_z_order();
    }

    pub fn pull_tray_pid_to_active(&mut self, owner_hwnd: isize, cfg: &BarConfig, dock_reserve_left: i32) {
        if owner_hwnd == 0 { return; }
        let mut target_pid = 0u32;
        unsafe { let _ = GetWindowThreadProcessId(owner_hwnd as Hwnd, &mut target_pid); }
        if target_pid == 0 { return; }
        let mut found: Option<(usize, isize)> = None;
        for wi in 0..WS_COUNT {
            let mut hs = Vec::new();
            if let Some(t) = &self.workspaces[wi].tree { t.collect_leaves(&mut hs); }
            hs.extend_from_slice(&self.workspaces[wi].floating);
            hs.extend_from_slice(&self.workspaces[wi].tab_parked);
            for h in hs {
                let mut hpid = 0u32;
                unsafe { let _ = GetWindowThreadProcessId(h as Hwnd, &mut hpid); }
                if hpid == target_pid && unsafe { IsWindow(h as Hwnd) != 0 } {
                    found = Some((wi, h));
                    break;
                }
            }
            if found.is_some() { break; }
        }
        if let Some((wi, hi)) = found {
            if wi != self.active_ws {
                self.remove_hwnd_everywhere(hi);
                self.minimized_ws.remove(&hi);
                self.hidden_by_ws.remove(&hi);
                self.monocle_parked.remove(&hi);
                self.unhide_grace_until.insert(hi, qpc_now_ms() + 900.0);
                let bounds = self.workspace_bounds(cfg, dock_reserve_left);
                self.insert_window_into_ws(self.active_ws, hi, bounds, true, false);
                self.workspaces[self.active_ws].focused = Some(hi);
                self.apply_cloak_state();
                self.apply_layout(cfg, dock_reserve_left, false);
            } else {
                self.workspaces[self.active_ws].focused = Some(hi);
            }
            unsafe {
                if IsIconic(hi as Hwnd) != 0 { let _ = ShowWindowAsync(hi as Hwnd, SW_RESTORE); }
                else { let _ = ShowWindowAsync(hi as Hwnd, SW_SHOWNOACTIVATE); }
            }
            focus_hwnd_clean(hi as Hwnd);
            self.update_border_target(cfg, false);
            self.enforce_z_order();
        }
    }

    pub fn reconcile_active_drift(&mut self, cfg: &BarConfig, dock_reserve_left: i32) {
        if self.paused || self.animating || self.suppressed_hide || is_fullscreen_or_snip_active() { return; }
        if unsafe { GetAsyncKeyState(0x01) < 0 } { return; }
        let mut leaves = Vec::new();
        if let Some(ref t) = self.workspaces[self.active_ws].tree {
            t.collect_leaves(&mut leaves);
        }
        for hi in leaves {
            if let Some(exp) = self.last_rects.get(&hi).copied() {
                let mut os_r = Rect::default();
                if unsafe { IsWindowVisible(hi as Hwnd) != 0 && IsZoomed(hi as Hwnd) == 0 && GetWindowRect(hi as Hwnd, &mut os_r) != 0 } {
                    if (os_r.left - exp.left).abs() > 2
                        || (os_r.top - exp.top).abs() > 2
                        || ((os_r.right - os_r.left) - (exp.right - exp.left)).abs() > 2
                        || ((os_r.bottom - os_r.top) - (exp.bottom - exp.top)).abs() > 2
                    {
                        self.apply_layout(cfg, dock_reserve_left, false);
                        return;
                    }
                }
            }
        }
    }

    pub fn focus_or_switch_to(&mut self, hwnd: Hwnd, cfg: &BarConfig, dock_reserve_left: i32) {
        let hi = hwnd as isize;
        let ws_target = self.find_ws_for(hi).or_else(|| self.minimized_ws.remove(&hi));
        // Strictly per-HWND fullscreen detection: never confuse two windows of the same PID
        // and never clamp a fullscreen or shifted-fullscreen window to work_area.top.
        let shifted_mon = is_window_shifted_fullscreen(hwnd);
        let target_is_fs = is_true_fullscreen_hwnd(hwnd) || shifted_mon.is_some();
        let mut need_layout;
        if let Some(wi) = ws_target {
            if wi != self.active_ws && !target_is_fs && (self.suppressed_hide || is_fullscreen_or_snip_active()) {
                return;
            }
            if wi != self.active_ws {
                self.active_ws = wi;
                self.last_managed_title.clear();
                self.apply_cloak_state();
                need_layout = !target_is_fs;
            } else {
                need_layout = !target_is_fs;
            }
            if !target_is_fs {
                if self.workspaces[wi].tab_parked.contains(&hi) {
                    self.workspaces[wi].tab_parked.retain(|&h| h != hi);
                    self.monocle_parked.remove(&hi);
                    self.unhide_grace_until.insert(hi, qpc_now_ms() + 900.0);
                    let bounds = self.workspace_bounds(cfg, dock_reserve_left);
                    self.insert_window_into_ws(wi, hi, bounds, false, true);
                    self.apply_cloak_state();
                    need_layout = true;
                } else if self.find_ws_for(hi).is_none() {
                    let bounds = self.workspace_bounds(cfg, dock_reserve_left);
                    self.insert_window_into_ws(wi, hi, bounds, false, true);
                    need_layout = true;
                }
            }
            self.workspaces[wi].focused = Some(hi);
        } else {
            need_layout = !target_is_fs;
        }
        // Raise & show target BEFORE hiding/focus-changing away from prior fullscreen window
        // so fullscreen-to-fullscreen switches do not flash solid black.
        if target_is_fs {
            let m = shifted_mon.unwrap_or_else(|| {
                let mut mi = MonitorInfo { cb_size: std::mem::size_of::<MonitorInfo>() as u32, rc_monitor: Rect::default(), rc_work: Rect::default(), dw_flags: 0 };
                unsafe {
                    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    if !hmon.is_null() { let _ = GetMonitorInfoW(hmon, &mut mi); }
                }
                mi.rc_monitor
            });
            unsafe {
                WM_SELF_MOVING.store(true, Ordering::Relaxed);
                let _ = SetWindowPos(hwnd, HWND_TOP, m.left, m.top, (m.right - m.left).max(320), (m.bottom - m.top).max(200), SWP_SHOWWINDOW);
                WM_SELF_MOVING.store(false, Ordering::Relaxed);
            }
        }
        focus_hwnd_clean(hwnd);
        if need_layout {
            self.apply_layout(cfg, dock_reserve_left, true);
        }
        if !target_is_fs {
            self.update_border_target(cfg, true);
            self.enforce_z_order();
        } else {
            self.border_fg = 0;
            self.border_opacity = 0.0;
            if !self.border_hwnd.is_null() {
                unsafe { let _ = ShowWindow(self.border_hwnd, SW_HIDE); }
            }
        }
    }

    fn restore_fullscreen_hwnd(&mut self, fs: &FullscreenState) {
        let h = fs.hwnd as Hwnd;
        if unsafe { IsWindow(h) == 0 } {
            return;
        }
        unsafe {
            WM_SELF_MOVING.store(true, Ordering::Relaxed);
            let cur_style = GetWindowLongW(h, GWL_STYLE) as u32;
            let style_changed = cur_style != fs.prev_style;
            if style_changed {
                let _ = SetWindowLongW(h, GWL_STYLE, fs.prev_style as i32);
            }
            let r = fs.prev_rect;
            let w = (r.right - r.left).max(200);
            let ht = (r.bottom - r.top).max(120);
            let mut fl = SWP_SHOWWINDOW | SWP_NOACTIVATE;
            if style_changed { fl |= SWP_FRAMECHANGED; }
            let _ = SetWindowPos(h, HWND_TOP, r.left, r.top, w, ht, fl);
            WM_SELF_MOVING.store(false, Ordering::Relaxed);
        }
        if fs.was_floating && !self.workspaces[fs.ws_idx].floating.contains(&fs.hwnd) {
            if let Some(t) = self.workspaces[fs.ws_idx].tree.take() {
                self.workspaces[fs.ws_idx].tree = t.remove(fs.hwnd);
            }
            self.workspaces[fs.ws_idx].floating.push(fs.hwnd);
        }
    }

    /// Canonical atomic workspace-switch snapshot (`active_ws`, `title`, `mode`).
    pub fn switch_snapshot(&mut self) -> SwitchSnapshot {
        let (title, mode) = self.focus_title_hint();
        SwitchSnapshot { active_ws: self.active_ws, title, mode }
    }

    pub fn focus_title_hint(&mut self) -> (String, String) {
        let mode = {
            let ws = &self.workspaces[self.active_ws];
            if self.fullscreen_state.as_ref().is_some_and(|fs| fs.ws_idx == self.active_ws) {
                "FULL".to_string()
            } else if ws.monocle {
                "MONOCLE".to_string()
            } else if ws.tab_parked.is_empty() {
                "BSP".to_string()
            } else {
                format!("BSP +{}", ws.tab_parked.len())
            }
        };
        // Empty workspace guard: never leak a title from another workspace onto
        // an empty desktop.
        if !self.ws_has_visible_managed(self.active_ws) {
            self.last_managed_title.clear();
            return ("Desktop".to_string(), mode);
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.is_null() && !is_caelestia_own_hwnd(fg) {
            match classify_window(fg).kind {
                WinClassKind::Managed => {
                    // Only show fg's title when fg belongs to active_ws.
                    if let Some((full, proc_n)) = self.ws_visible_title_for(fg as isize) {
                        return (full, format!("{} • {}", proc_n, mode));
                    }
                    // Otherwise fall through to active_ws's focused visible window.
                }
                WinClassKind::DesktopShell => {
                    self.last_managed_title.clear();
                    return ("Desktop".to_string(), mode);
                }
                WinClassKind::Excluded => {
                    // Keep active_ws title when Snipping Tool / Recording toolbar has focus.
                }
            }
        }
        // Strictly prioritize active_ws.focused when GetForegroundWindow() is
        // still on the outgoing workspace during a switch transition.
        if let Some(fh) = self.workspaces[self.active_ws].focused {
            let fg_is_other_ws = !fg.is_null()
                && !is_caelestia_own_hwnd(fg)
                && self.find_ws_for(fg as isize).is_some_and(|wi| wi != self.active_ws);
            if fg_is_other_ws {
                if let Some((full, proc_n)) = self.ws_visible_title_for(fh) {
                    return (full, format!("{} • {}", proc_n, mode));
                }
            }
        }
        // Popup/launcher/excluded overlay holds focus: preserve active_ws's real
        // focused visible managed window title instead of flipping to "Desktop".
        if let Some(fh) = self.workspaces[self.active_ws].focused {
            if let Some((full, proc_n)) = self.ws_visible_title_for(fh) {
                return (full, format!("{} • {}", proc_n, mode));
            }
        }
        // During/right after a workspace switch, never leak a previous workspace's cached title.
        if self.last_ws_switch_ms > 0.0 && (qpc_now_ms() - self.last_ws_switch_ms) < 400.0 {
            return ("Desktop".to_string(), mode);
        }
        if !self.last_managed_title.is_empty() {
            return (self.last_managed_title.clone(), mode);
        }
        ("Desktop".to_string(), mode)
    }
}

fn clean_proc_label(proc_path: &str, raw_title: &str) -> String {
    let tl = raw_title.trim().to_ascii_lowercase();
    if tl == "program manager" {
        return "Desktop".to_string();
    }
    let fname = Path::new(proc_path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    match fname.as_str() {
        "alacritty.exe" | "cmd.exe" | "windowsterminal.exe" | "wt.exe" => "Terminal".to_string(),
        "powershell.exe" | "pwsh.exe" => "PowerShell".to_string(),
        "explorer.exe" => if tl.is_empty() || tl == "program manager" { "Desktop".to_string() } else { "Files".to_string() },
        "rustyfiles.exe" => "Files".to_string(),
        _ => Path::new(proc_path).file_stem().and_then(|s| s.to_str()).unwrap_or("Desktop").to_string(),
    }
}

pub fn clean_window_title(raw: &str, proc_path: &str) -> String {
    let t = raw.trim();
    let tl = t.to_ascii_lowercase();
    let fname = Path::new(proc_path).file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();

    if tl == "program manager" || (fname == "explorer.exe" && t.is_empty()) {
        return "Desktop".to_string();
    }

    let (is_admin, inner) = if let Some(rest) = tl.strip_prefix("administrator:") {
        let off = t.len() - rest.len();
        (true, t[off..].trim())
    } else {
        (false, t)
    };
    let il = inner.to_ascii_lowercase();
    let is_term_proc = matches!(fname.as_str(), "alacritty.exe" | "cmd.exe" | "powershell.exe" | "pwsh.exe" | "windowsterminal.exe" | "wt.exe");

    if is_term_proc
        && (inner.is_empty()
            || il == "alacritty"
            || il == "command prompt"
            || il == r"c:\windows\system32\cmd.exe"
            || il == "cmd.exe"
            || il.ends_with("\\alacritty-init.cmd")
            || il.starts_with(r"c:\windows\system32\windowspowershell")
            || il.starts_with(r"c:\program files\powershell")
            || il == "windows powershell")
    {
        let base = if matches!(fname.as_str(), "powershell.exe" | "pwsh.exe") { "PowerShell" } else { "Terminal" };
        return if is_admin { format!("{} (Admin)", base) } else { base.to_string() };
    }

    if is_term_proc {
        if let Some(idx) = il.find("cmd.exe - ") {
            let after = inner[idx + "cmd.exe - ".len()..].trim();
            if after.is_empty() || after.to_ascii_lowercase().ends_with("\\alacritty-init.cmd") {
                return if is_admin { "Terminal (Admin)".to_string() } else { "Terminal".to_string() };
            }
            return if is_admin { format!("{} (Admin)", after) } else { after.to_string() };
        }
    }

    if t.is_empty() {
        clean_proc_label(proc_path, raw)
    } else {
        t.to_string()
    }
}

pub fn focus_desktop_clean() {
    unsafe {
        let shell = GetShellWindow();
        if !shell.is_null() {
            let _ = SetForegroundWindow(shell);
        }
    }
}

pub fn focus_hwnd_clean(hwnd: Hwnd) {
    if hwnd.is_null() { return; }
    unsafe {
        if IsIconic(hwnd) != 0 { let _ = ShowWindow(hwnd, SW_RESTORE); }
        let _ = BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd) == 0 || GetForegroundWindow() != hwnd {
            pulse_unassigned_vk();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if GetForegroundWindow() != hwnd {
                SwitchToThisWindow(hwnd, 1);
            }
        }
    }
}

unsafe fn sync_place_morph_target(h: Hwnd, insert_after: Hwnd, r: Rect, allow_nosize: bool) {
    let w = (r.right - r.left).max(100);
    let ht = (r.bottom - r.top).max(80);
    let mut cur = Rect::default();
    let size_ok = allow_nosize
        && GetWindowRect(h, &mut cur) != 0
        && (cur.right - cur.left - w).abs() <= 2
        && (cur.bottom - cur.top - ht).abs() <= 2;
    let mut fl = SWP_NOACTIVATE;
    if insert_after.is_null() {
        fl |= SWP_NOZORDER;
    }
    if size_ok {
        fl |= SWP_NOSIZE;
    }
    let _ = SetWindowPos(h, insert_after, r.left, r.top, w, ht, fl);
}

fn lerp_i32(a: i32, b: i32, t: f32) -> i32 {
    (a as f32 + (b - a) as f32 * t).round() as i32
}

/// Pure helper: should a window on `window_ws` be cloaked/parked when `active_ws` is shown?
#[inline]
pub fn should_cloak_for_ws(window_ws: usize, active_ws: usize, is_monocle_hidden: bool) -> bool {
    window_ws != active_ws || is_monocle_hidden
}

/// Pure helper: only defer palette-animation ticks during tiling animations;
/// explicit workspace-switch bar repaints MUST never be deferred.
#[inline]
pub fn should_defer_bar_repaint(is_palette_tick: bool, wm_animating: bool) -> bool {
    is_palette_tick && wm_animating
}

/// Pure predicate: returns true iff a focus border may be shown.
/// Ensures palette reloads / empty workspaces / suppressed overlays never show
/// a stale cached full-work-area border.
#[inline]
pub fn should_show_border_for_state(has_live_target: bool, suppressed_hide: bool, width: i32, height: i32) -> bool {
    has_live_target && !suppressed_hide && width >= 20 && height >= 20
}

/// Pure helper: pick the title pill text immediately after a workspace switch.
#[inline]
pub fn ws_switch_title_text(has_visible_managed: bool, focused_title: Option<&str>) -> String {
    if !has_visible_managed {
        return "Desktop".to_string();
    }
    match focused_title.map(str::trim) {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => "Desktop".to_string(),
    }
}

/// Pure predicate rejecting stale foreground/namechange callbacks from
/// cloaked or outgoing-workspace HWNDs during rapid workspace switching.
#[inline]
pub fn should_reject_stale_ws_event(
    event_ws: Option<usize>,
    active_ws: usize,
    is_cloaked: bool,
    is_hidden_by_ws: bool,
    ms_since_switch: f64,
) -> bool {
    if is_cloaked || is_hidden_by_ws {
        return true;
    }
    if let Some(wi) = event_ws {
        if wi != active_ws && ms_since_switch >= 0.0 && ms_since_switch < 240.0 {
            return true;
        }
    }
    false
}

/// Pure `Win+F` per-HWND fullscreen toggle state transition.
/// Returns `(next_state, exited_state)`.
/// - Pressing `Win+F` on a non-fullscreen window enters fullscreen for that HWND
///   (cleanly restoring any previously fullscreen HWND instead of toggling off
///   and tiling peers side by side).
/// - Pressing `Win+F` again on the same fullscreen HWND exits and restores it.
pub fn toggle_fullscreen_state(
    cur: Option<&FullscreenState>,
    target_hwnd: isize,
    active_ws: usize,
    was_floating: bool,
    prev_rect: Rect,
    prev_style: u32,
    prev_ex_style: u32,
) -> (Option<FullscreenState>, Option<FullscreenState>) {
    if let Some(existing) = cur {
        if existing.hwnd == target_hwnd {
            return (None, Some(existing.clone()));
        }
        let next = FullscreenState {
            hwnd: target_hwnd,
            ws_idx: active_ws,
            was_floating,
            prev_rect,
            prev_style,
            prev_ex_style,
        };
        return (Some(next), Some(existing.clone()));
    }
    let next = FullscreenState {
        hwnd: target_hwnd,
        ws_idx: active_ws,
        was_floating,
        prev_rect,
        prev_style,
        prev_ex_style,
    };
    (Some(next), None)
}

/// Pure focus-border eligibility predicate: rejects dead, hidden, minimized,
/// cloaked, own-shell, excluded/desktop, off-workspace, and empty-WS targets.
#[inline]
pub fn focus_target_allowed(
    is_valid: bool,
    is_visible: bool,
    is_iconic: bool,
    is_cloaked: bool,
    is_own: bool,
    is_managed: bool,
    on_active_ws: bool,
    ws_nonempty: bool,
) -> bool {
    is_valid && is_visible && !is_iconic && !is_cloaked && !is_own && is_managed && on_active_ws && ws_nonempty
}

// ========================================================================
// Unit tests for pure title/window-label logic
// ========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_window_title_tests() {
        // Program manager -> Desktop
        assert_eq!(clean_window_title("Program Manager", ""), "Desktop");

        // Empty explorer title -> Desktop
        assert_eq!(clean_window_title("", "C:\\Windows\\explorer.exe"), "Desktop");

        // Alacritty terminal -> Terminal
        assert_eq!(clean_window_title("alacritty", "C:\\Program Files\\Alacritty\\alacritty.exe"), "Terminal");
        assert_eq!(clean_window_title("", "C:\\Program Files\\Alacritty\\alacritty.exe"), "Terminal");

        // PowerShell - raw title returned as-is
        assert_eq!(clean_window_title("powershell", "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"), "powershell");

        // Admin terminal
        assert_eq!(clean_window_title("administrator:alacritty", "C:\\Program Files\\Alacritty\\alacritty.exe"), "Terminal (Admin)");

        // Regular title preserved
        assert_eq!(clean_window_title("My Document - Notepad", "C:\\Windows\\notepad.exe"), "My Document - Notepad");

        // Empty raw title falls back to proc label
        assert_eq!(clean_window_title("", "C:\\Program Files\\Alacritty\\alacritty.exe"), "Terminal");
    }

    #[test]
    fn clean_proc_label_tests() {
        // Alacritty -> Terminal
        assert_eq!(clean_proc_label("C:\\Program Files\\Alacritty\\alacritty.exe", "alacritty"), "Terminal");
        assert_eq!(clean_proc_label("C:\\Program Files\\Alacritty\\alacritty.exe", ""), "Terminal");

        // PowerShell variants
        assert_eq!(clean_proc_label("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe", "powershell"), "PowerShell");
        assert_eq!(clean_proc_label("C:\\Program Files\\PowerShell\\7\\pwsh.exe", "pwsh"), "PowerShell");

        // Explorer with empty title -> Desktop
        assert_eq!(clean_proc_label("C:\\Windows\\explorer.exe", ""), "Desktop");
        assert_eq!(clean_proc_label("C:\\Windows\\explorer.exe", "Program Manager"), "Desktop");

        // RustyFiles -> Files
        assert_eq!(clean_proc_label("C:\\Users\\user\\rustyfiles\\rustyfiles.exe", "rustyfiles"), "Files");

        // Unknown exe -> file stem
        assert_eq!(clean_proc_label("C:\\Program Files\\FooBar\\foobar.exe", "FooBar"), "foobar");
    }

    #[test]
    fn lerp_i32_tests() {
        assert_eq!(lerp_i32(0, 100, 0.0), 0);
        assert_eq!(lerp_i32(0, 100, 1.0), 100);
        assert_eq!(lerp_i32(0, 100, 0.5), 50);
        assert_eq!(lerp_i32(10, 20, 0.25), 13);
    }

    #[test]
    fn focus_target_allowed_tests() {
        // Normal visible managed window on active non-empty WS -> allowed
        assert!(focus_target_allowed(true, true, false, false, false, true, true, true));
        // Off-workspace window -> rejected (prevents WS 1 border/title leak on WS 2)
        assert!(!focus_target_allowed(true, true, false, false, false, true, false, true));
        // Empty workspace -> rejected (prevents desktop peach border)
        assert!(!focus_target_allowed(true, true, false, false, false, true, true, false));
        // Cloaked / minimized / own / excluded / invisible / dead -> rejected
        assert!(!focus_target_allowed(true, true, false, true, false, true, true, true));
        assert!(!focus_target_allowed(true, true, true, false, false, true, true, true));
        assert!(!focus_target_allowed(true, true, false, false, true, true, true, true));
        assert!(!focus_target_allowed(true, true, false, false, false, false, true, true));
        assert!(!focus_target_allowed(true, false, false, false, false, true, true, true));
        assert!(!focus_target_allowed(false, true, false, false, false, true, true, true));
    }

    #[test]
    fn should_show_border_and_ws_title_tests() {
        // Palette reload on empty desktop (no live target) -> MUST hide border!
        assert!(!should_show_border_for_state(false, false, 1300, 720));
        // Suppressed (fullscreen/snip) -> hide
        assert!(!should_show_border_for_state(true, true, 1300, 720));
        // Degenerate rect -> hide
        assert!(!should_show_border_for_state(true, false, 10, 720));
        // Real visible managed target -> show
        assert!(should_show_border_for_state(true, false, 640, 480));

        // Immediate WS switch title resolution
        assert_eq!(ws_switch_title_text(false, Some("Windows Hyprland Rice")), "Desktop");
        assert_eq!(ws_switch_title_text(true, Some("Zen Browser")), "Zen Browser");
        assert_eq!(ws_switch_title_text(true, Some("   ")), "Desktop");
        assert_eq!(ws_switch_title_text(true, None), "Desktop");
    }

    #[test]
    fn ws_cloak_and_bar_repaint_tests() {
        // Two separate windows sharing the same PID (e.g. two zen.exe windows on WS 1 & WS 5)
        let zen_ws1 = 0usize;
        let zen_ws5 = 4usize;
        assert!(!should_cloak_for_ws(zen_ws1, 0, false));
        assert!(should_cloak_for_ws(zen_ws5, 0, false));
        assert!(should_cloak_for_ws(zen_ws1, 4, false));
        assert!(!should_cloak_for_ws(zen_ws5, 4, false));
        // Empty WS 2 -> BOTH zen windows cloak
        assert!(should_cloak_for_ws(zen_ws1, 1, false));
        assert!(should_cloak_for_ws(zen_ws5, 1, false));
        // Monocle-hidden window on active WS -> cloak
        assert!(should_cloak_for_ws(0, 0, true));

        // Explicit WS-switch bar repaint MUST NEVER be deferred even when animating
        assert!(!should_defer_bar_repaint(false, true));
        assert!(!should_defer_bar_repaint(false, false));
        // Only palette-animation ticks defer during active tiling animation
        assert!(should_defer_bar_repaint(true, true));
        assert!(!should_defer_bar_repaint(true, false));
    }

    #[test]
    fn commit_swp_flags_and_unpark_resize_tests() {
        // Never include SWP_NOCOPYBITS (forces full client repaint on every animation frame!)
        assert_eq!(commit_swp_flags(true, false) & SWP_NOCOPYBITS, 0);
        assert_eq!(commit_swp_flags(false, false) & SWP_NOCOPYBITS, 0);
        assert_eq!(commit_swp_flags(true, true) & SWP_NOCOPYBITS, 0);
        assert_ne!(commit_swp_flags(true, false) & SWP_NOSIZE, 0);
        assert_eq!(commit_swp_flags(false, false) & SWP_NOSIZE, 0);

        // Parked window already matching target size -> skip redundant resize IPC
        assert!(!unpark_needs_resize(true, 640, 700, 640, 700));
        assert!(!unpark_needs_resize(true, 641, 701, 640, 700));
        assert!(unpark_needs_resize(true, 640, 700, 800, 700));
        assert!(unpark_needs_resize(false, 640, 700, 640, 700));
    }

    #[test]
    fn grid_reflow_8_to_2_fills_work_area() {
        let bounds = Rect { left: 46, top: 44, right: 1366, bottom: 768 };
        let gap = gap_inner();
        let mut tree: Option<BspNode> = Some(BspNode::Leaf(1));
        for h in 2..=8isize {
            if let Some(ref mut t) = tree {
                t.insert(h, Some(h - 1), bounds, gap, None);
            }
        }
        // Close 6 windows, leaving only windows 1 and 8.
        for h in 2..=7isize {
            tree = tree.and_then(|t| t.remove(h));
        }
        let t = tree.expect("2 windows remain");
        assert_eq!(t.leaf_count(), 2);
        let mut rects = Vec::new();
        t.compute_rects(bounds, &HashMap::new(), &mut rects);
        assert_eq!(rects.len(), 2);
        let (_, r0) = rects[0];
        let (_, r1) = rects[1];
        // Surviving pair must span 100% of work_area horizontally & vertically with zero overlap.
        assert_eq!(r0.left.min(r1.left), bounds.left);
        assert_eq!(r0.top.min(r1.top), bounds.top);
        assert_eq!(r0.right.max(r1.right), bounds.right);
        assert_eq!(r0.bottom.max(r1.bottom), bounds.bottom);
        let overlap_x = (r0.right.min(r1.right) - r0.left.max(r1.left)).max(0);
        let overlap_y = (r0.bottom.min(r1.bottom) - r0.top.max(r1.top)).max(0);
        assert_eq!(overlap_x * overlap_y, 0);
    }

    #[test]
    fn style_strip_idempotency_tests() {
        let decorated = WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE;
        assert!(needs_style_strip(decorated));
        let clean = stripped_style_bits(decorated);
        assert_eq!(clean & WS_CAPTION, 0);
        assert_eq!(clean & WS_THICKFRAME, 0);
        assert_eq!(clean & WS_VISIBLE, WS_VISIBLE);
        // Second call is a strict no-op (prevents redundant SetWindowLongW/SWP_FRAMECHANGED).
        assert!(!needs_style_strip(clean));
    }

    #[test]
    fn delayed_gpu_anim_and_dwm_struct_tests() {
        // Exact Win32 x64 pack(1) DWM_THUMBNAIL_PROPERTIES ABI size
        assert_eq!(std::mem::size_of::<DwmThumbnailProperties>(), 45);
        // Zero dead stall (0ms delay) for responsive Hyprland feel
        assert_eq!(WS_ANIM_DELAY_MS, 0.0);
        assert_eq!(TILE_ANIM_DELAY_MS, 0.0);
        assert_eq!(delayed_gpu_progress(0.0, WS_ANIM_DELAY_MS, WS_ANIM_DUR_MS), Some(0.0));
        // Progress advances smoothly after delay and clamps at 1.0
        assert!((delayed_gpu_progress(WS_ANIM_DELAY_MS + WS_ANIM_DUR_MS * 0.5, WS_ANIM_DELAY_MS, WS_ANIM_DUR_MS).unwrap() - 0.5).abs() < 0.01);
        assert_eq!(delayed_gpu_progress(WS_ANIM_DELAY_MS + WS_ANIM_DUR_MS, WS_ANIM_DELAY_MS, WS_ANIM_DUR_MS), Some(1.0));
        // Tiling animation is strictly shorter than workspace switch animation
        assert!(TILE_ANIM_DUR_MS < WS_ANIM_DUR_MS);
        // Win+Q never bleeds into another workspace when sys_fg/fallback are off-WS
        assert_eq!(resolve_close_target(101, false, Some(202), false), None);
        assert_eq!(resolve_close_target(101, false, Some(202), true), Some(202));
        assert_eq!(resolve_close_target(101, true, Some(202), true), Some(101));
        // Win+F restore sanitizes monitor-covering rects back to work_bounds
        let mon = Rect { left: 0, top: 0, right: 1366, bottom: 768 };
        let work = Rect { left: 46, top: 52, right: 1358, bottom: 760 };
        let saved = Rect { left: 46, top: 52, right: 698, bottom: 760 };
        assert_eq!(sanitize_fullscreen_restore_rect(mon, mon, work), work);
        assert_eq!(sanitize_fullscreen_restore_rect(saved, mon, work), saved);
        // Win+F monocle toggle keeps bar/dock/border visible inside work area
        assert_eq!(toggle_monocle_state(false, Some(100), 100), (true, 100));
        assert_eq!(toggle_monocle_state(true, Some(100), 100), (false, 100));
        assert_eq!(toggle_monocle_state(true, Some(100), 200), (true, 200));
        // Opening a new window during monocle stays in monocle and puts it on top
        assert_eq!(monocle_state_on_new_window(true, 300), (true, 300));
        assert_eq!(monocle_state_on_new_window(false, 300), (false, 300));

        // Cross-column overlap regression (`image_79e176.jpg`):
        // narrow left-column terminal must stay strictly clamped inside its cell `to`.
        let cell = Rect { left: 46, top: 410, right: 260, bottom: 760 };
        let pad = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        let clamped = clamp_tile_to_cell(cell, pad, work);
        assert_eq!(clamped.right, 260);
        assert!(clamped.right <= cell.right);

        // 5-window balanced grid produces 2+3 non-overlapping panes spanning full work_area.
        let five = compute_balanced_grid_rects(&[1, 2, 3, 4, 5], work, 8);
        assert_eq!(five.len(), 5);
        for i in 0..five.len() {
            for j in (i + 1)..five.len() {
                let a = five[i].1;
                let b = five[j].1;
                let ox = (a.right.min(b.right) - a.left.max(b.left)).max(0);
                let oy = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
                assert_eq!(ox * oy, 0, "balanced grid cells {} and {} overlapped", i, j);
            }
        }
        // Stripped terminals MUST NOT be misclassified as fixed-size dialogs
        assert!(!is_truly_fixed_size(0x1600_0000, true, true));
        assert!(!is_truly_fixed_size(0x1600_0000, true, false));
        assert!(!is_truly_fixed_size(0x1600_0000, false, true));
        assert!(is_truly_fixed_size(0x1600_0000, false, false));
    }

    #[test]
    fn stale_ws_event_and_fullscreen_toggle_tests() {
        // Cloaked or hidden outgoing HWND events are always rejected
        assert!(should_reject_stale_ws_event(Some(0), 1, true, false, 500.0));
        assert!(should_reject_stale_ws_event(Some(0), 1, false, true, 500.0));
        // Outgoing workspace event during switch settle window is rejected
        assert!(should_reject_stale_ws_event(Some(0), 1, false, false, 80.0));
        // After settle window, legitimate uncloaked focus switch to another WS is allowed
        assert!(!should_reject_stale_ws_event(Some(0), 1, false, false, 400.0));
        // Active workspace uncloaked event is allowed immediately
        assert!(!should_reject_stale_ws_event(Some(1), 1, false, false, 10.0));

        // Win+F fullscreen toggle: enter -> switch target -> restore cleanly
        let r1 = Rect { left: 40, top: 50, right: 680, bottom: 750 };
        let (fs1, ex1) = toggle_fullscreen_state(None, 1001, 0, false, r1, 0x1000_0000, 0);
        assert!(ex1.is_none());
        assert_eq!(fs1.as_ref().map(|s| s.hwnd), Some(1001));

        // Opening a new terminal (1002) while 1001 was fullscreen and pressing Win+F
        // MUST fullscreen 1002 and cleanly restore 1001 (NOT turn fullscreen off and tile peers).
        let r2 = Rect { left: 688, top: 50, right: 1358, bottom: 750 };
        let (fs2, ex2) = toggle_fullscreen_state(fs1.as_ref(), 1002, 0, false, r2, 0x1000_0000, 0);
        assert_eq!(ex2.as_ref().map(|s| s.hwnd), Some(1001));
        assert_eq!(fs2.as_ref().map(|s| s.hwnd), Some(1002));

        // Second Win+F on 1002 cleanly exits fullscreen and returns saved bounds/state.
        let (fs3, ex3) = toggle_fullscreen_state(fs2.as_ref(), 1002, 0, false, r2, 0x1000_0000, 0);
        assert!(fs3.is_none());
        assert_eq!(ex3.as_ref().map(|s| s.prev_rect), Some(r2));
    }
}
