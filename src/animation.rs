#![allow(dead_code)]
//! Zero-allocation, Hyprland-style compositor animation engine.
//!
//! Decouples visual geometry (`current`) from logical tiling `TargetRect` so
//! animating windows never trigger redundant Win32 resize storms. Pre-allocates
//! flat `Vec` slot storage with generational handles, advances on `Instant`
//! deltas in `O(active)`, emits exact outward-rounded union damage rects into
//! a caller-owned buffer, and yields completely (`has_active() == false`) so
//! idle CPU/GPU stays at 0%.

use std::time::Instant;

use crate::win32::Rect as WinRect;

// ============================================================================
// Geometry & Interpolation Primitives
// ============================================================================

/// Logical floating-point rectangle (compositor output space).
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct AnimRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl AnimRect {
    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn from_win32(r: WinRect) -> Self {
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        Self {
            x: r.left as f32,
            y: r.top as f32,
            w: (if w < 0 { 0 } else { w }) as f32,
            h: (if h < 0 { 0 } else { h }) as f32,
        }
    }

    #[inline]
    pub fn to_win32(self) -> WinRect {
        let l = self.x.round() as i32;
        let t = self.y.round() as i32;
        let r = (self.x + self.w).round() as i32;
        let b = (self.y + self.h).round() as i32;
        WinRect {
            left: l,
            top: t,
            right: r.max(l),
            bottom: b.max(t),
        }
    }

    #[inline]
    pub fn translated(self, offset: Vec2) -> Self {
        Self {
            x: self.x + offset.x,
            y: self.y + offset.y,
            w: self.w,
            h: self.h,
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    /// Outward-rounded integer damage rect (floors min edges, ceils max edges)
    /// so subpixel motion never leaves 1px trailing ghosts.
    #[inline]
    pub fn to_damage_rect(self, scale: f32, pad_px: i32) -> DamageRect {
        let x0 = (self.x * scale).floor() as i32 - pad_px;
        let y0 = (self.y * scale).floor() as i32 - pad_px;
        let x1 = ((self.x + self.w) * scale).ceil() as i32 + pad_px;
        let y1 = ((self.y + self.h) * scale).ceil() as i32 + pad_px;
        DamageRect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    /// Edge-locked physical pixel rect so adjacent tiled panes share identical
    /// rounded boundaries without 1px seams or jitter.
    #[inline]
    pub fn to_snapped_physical(self, scale: f32) -> WinRect {
        let l = (self.x * scale).round() as i32;
        let t = (self.y * scale).round() as i32;
        let r = ((self.x + self.w) * scale).round() as i32;
        let b = ((self.y + self.h) * scale).round() as i32;
        WinRect {
            left: l,
            top: t,
            right: r.max(l),
            bottom: b.max(t),
        }
    }
}

impl From<WinRect> for AnimRect {
    #[inline]
    fn from(r: WinRect) -> Self {
        Self::from_win32(r)
    }
}

/// 2D translation offset (used for workspace sliding).
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Integer pixel damage rectangle for minimal redraw/IPC tracking.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Default)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DamageRect {
    #[inline]
    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub fn intersect(self, bounds: Self) -> Option<Self> {
        let x0 = self.x.max(bounds.x);
        let y0 = self.y.max(bounds.y);
        let x1 = (self.x + self.w).min(bounds.x + bounds.w);
        let y1 = (self.y + self.h).min(bounds.y + bounds.h);
        (x1 > x0 && y1 > y0).then_some(Self { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }
}

pub trait Lerp: Copy {
    fn lerp(from: Self, to: Self, t: f32) -> Self;
    fn approx_eq(self, other: Self) -> bool;
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl Lerp for f32 {
    #[inline]
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        lerp_f32(from, to, t)
    }

    #[inline]
    fn approx_eq(self, other: Self) -> bool {
        (self - other).abs() <= 1e-4
    }
}

impl Lerp for Vec2 {
    #[inline]
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        Self {
            x: lerp_f32(from.x, to.x, t),
            y: lerp_f32(from.y, to.y, t),
        }
    }

    #[inline]
    fn approx_eq(self, other: Self) -> bool {
        (self.x - other.x).abs() <= 0.05 && (self.y - other.y).abs() <= 0.05
    }
}

impl Lerp for AnimRect {
    #[inline]
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        // Interpolate edges (not origin + size) so right/bottom edges stay locked.
        let x0 = lerp_f32(from.x, to.x, t);
        let y0 = lerp_f32(from.y, to.y, t);
        let x1 = lerp_f32(from.x + from.w, to.x + to.w, t);
        let y1 = lerp_f32(from.y + from.h, to.y + to.h, t);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    #[inline]
    fn approx_eq(self, other: Self) -> bool {
        (self.x - other.x).abs() <= 0.05
            && (self.y - other.y).abs() <= 0.05
            && (self.w - other.w).abs() <= 0.05
            && (self.h - other.h).abs() <= 0.05
    }
}

// ============================================================================
// Stack-Allocated Cubic Bézier Evaluator
// ============================================================================

/// Precomputed cubic Bézier curve (`x1, x2 ∈ [0, 1]`; `y1, y2` unrestricted
/// for Hyprland-style overshoot).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BezierCurve {
    ax: f32,
    bx: f32,
    cx: f32,
    ay: f32,
    by: f32,
    cy: f32,
    linear: bool,
}

impl BezierCurve {
    pub const LINEAR: Self = Self::new(0.0, 0.0, 1.0, 1.0);
    /// Classic Hyprland subtle-overshoot curve (`bezier = default, 0.05, 0.9, 0.1, 1.05`).
    pub const HYPR_DEFAULT: Self = Self::new(0.05, 0.9, 0.1, 1.05);
    /// Subtle workspace slide curve (gentle settle without extreme edge peek).
    pub const HYPR_WS: Self = Self::new(0.05, 0.9, 0.1, 1.02);
    /// Smooth Hyprland ease-out (silky deceleration, zero frame-1 jump cliff or overshoot).
    pub const HYPR_SMOOTH: Self = Self::new(0.22, 1.0, 0.36, 1.0);
    /// Crisp exponential ease-out with zero overshoot (ideal for tile moves & borders).
    pub const HYPR_SNAPPY: Self = Self::new(0.16, 1.0, 0.3, 1.0);
    /// Material 3 emphasized decelerate.
    pub const EMPHASIZED: Self = Self::new(0.2, 0.0, 0.0, 1.0);

    #[inline]
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        let x1 = if x1 < 0.0 { 0.0 } else if x1 > 1.0 { 1.0 } else { x1 };
        let x2 = if x2 < 0.0 { 0.0 } else if x2 > 1.0 { 1.0 } else { x2 };
        let cx = 3.0 * x1;
        let bx = 3.0 * (x2 - x1) - cx;
        let ax = 1.0 - cx - bx;
        let cy = 3.0 * y1;
        let by = 3.0 * (y2 - y1) - cy;
        let ay = 1.0 - cy - by;
        let linear = (x1 - y1).abs() < 1e-6 && (x2 - y2).abs() < 1e-6;
        Self { ax, bx, cx, ay, by, cy, linear }
    }

    #[inline(always)]
    fn sample_x(&self, u: f32) -> f32 {
        ((self.ax * u + self.bx) * u + self.cx) * u
    }

    #[inline(always)]
    fn sample_dx(&self, u: f32) -> f32 {
        (3.0 * self.ax * u + 2.0 * self.bx) * u + self.cx
    }

    #[inline(always)]
    fn sample_y(&self, u: f32) -> f32 {
        ((self.ay * u + self.by) * u + self.cy) * u
    }

    /// Bracketed Newton-Raphson (6 iters) with bisection fallback (6 iters).
    #[inline]
    pub fn sample(&self, x: f32) -> f32 {
        if x <= 0.0 { return 0.0; }
        if x >= 1.0 { return 1.0; }
        if self.linear { return x; }

        let (mut lo, mut hi, mut u) = (0.0_f32, 1.0_f32, x);
        for _ in 0..6 {
            let err = self.sample_x(u) - x;
            if err.abs() < 1e-5 { return self.sample_y(u); }
            if err < 0.0 { lo = u; } else { hi = u; }
            let dx = self.sample_dx(u);
            if dx.abs() >= 1e-6 {
                let next = u - err / dx;
                if next > lo && next < hi {
                    u = next;
                    continue;
                }
            }
            u = 0.5 * (lo + hi);
        }
        for _ in 0..6 {
            let err = self.sample_x(u) - x;
            if err.abs() < 1e-5 || (hi - lo) < 1e-5 { break; }
            if err < 0.0 { lo = u; } else { hi = u; }
            u = 0.5 * (lo + hi);
        }
        self.sample_y(u)
    }
}

// ============================================================================
// AnimatedValue<T>
// ============================================================================

#[derive(Copy, Clone, Debug)]
pub struct AnimatedValue<T: Lerp> {
    pub prev: T,
    pub current: T,
    pub target: T,
    from: T,
    elapsed: f32,
    duration: f32,
    curve: BezierCurve,
    active: bool,
    snap_dirty: bool,
}

impl<T: Lerp> AnimatedValue<T> {
    #[inline]
    pub const fn settled(value: T) -> Self {
        Self {
            prev: value,
            current: value,
            target: value,
            from: value,
            elapsed: 0.0,
            duration: 0.0,
            curve: BezierCurve::LINEAR,
            active: false,
            snap_dirty: false,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active || self.snap_dirty
    }

    #[inline]
    pub fn is_animating(&self) -> bool {
        self.active
    }

    /// Snaps immediately without marking `snap_dirty` (for initializing a
    /// freshly seeded starting value before `retarget` or WS-switch slides).
    #[inline]
    pub fn snap_silent(&mut self, value: T) {
        self.prev = value;
        self.current = value;
        self.from = value;
        self.target = value;
        self.elapsed = 0.0;
        self.duration = 0.0;
        self.active = false;
        self.snap_dirty = false;
    }

    #[inline]
    pub fn snap(&mut self, value: T) {
        let changed = !self.current.approx_eq(value);
        self.prev = self.current;
        self.current = value;
        self.from = value;
        self.target = value;
        self.elapsed = 0.0;
        self.duration = 0.0;
        self.active = false;
        self.snap_dirty = changed;
    }

    /// Smooth C0 retargeting: unchanged targets are no-ops; mid-flight targets
    /// start from `self.current`.
    #[inline]
    pub fn retarget(&mut self, new_target: T, duration_secs: f32, curve: BezierCurve) -> bool {
        if self.active && new_target.approx_eq(self.target) { return true; }
        if !self.active && new_target.approx_eq(self.current) { return self.snap_dirty; }
        if duration_secs <= 0.0 || !duration_secs.is_finite() {
            self.snap(new_target);
            return self.snap_dirty;
        }
        self.from = self.current;
        self.target = new_target;
        self.elapsed = 0.0;
        self.duration = duration_secs;
        self.curve = curve;
        self.active = true;
        self.snap_dirty = false;
        true
    }

    /// Advances by `dt_secs`; snaps bit-exact to `target` on completion.
    #[inline]
    pub fn tick(&mut self, dt_secs: f32) -> bool {
        if self.snap_dirty {
            self.snap_dirty = false;
            return !self.prev.approx_eq(self.current);
        }
        self.prev = self.current;
        if !self.active { return false; }
        self.elapsed += dt_secs.max(0.0);
        if self.elapsed >= self.duration {
            self.current = self.target;
            self.elapsed = self.duration;
            self.active = false;
            return true;
        }
        let u = (self.elapsed / self.duration).clamp(0.0, 1.0);
        self.current = T::lerp(self.from, self.target, self.curve.sample(u));
        true
    }
}

// ============================================================================
// Generational Handle & State Records
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct WindowAnimId {
    index: u32,
    generation: u32,
}

#[derive(Copy, Clone, Debug)]
pub struct WindowVisual {
    pub rect: AnimRect,
    pub opacity: f32,
    pub workspace: usize,
    pub workspace_offset: Vec2,
    pub screen_rect: AnimRect,
    pub mid_resize: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct WindowAnimState {
    pub rect: AnimatedValue<AnimRect>,
    pub opacity: AnimatedValue<f32>,
    pub workspace: usize,
}

struct WindowSlot {
    generation: u32,
    occupied: bool,
    in_active_list: bool,
    next_free: Option<u32>,
    state: WindowAnimState,
}

impl WindowSlot {
    const fn empty(generation: u32) -> Self {
        Self {
            generation,
            occupied: false,
            in_active_list: false,
            next_free: None,
            state: WindowAnimState {
                rect: AnimatedValue::settled(AnimRect::new(0.0, 0.0, 0.0, 0.0)),
                opacity: AnimatedValue::settled(1.0),
                workspace: 0,
            },
        }
    }

    #[inline]
    fn is_active(&self) -> bool {
        self.state.rect.is_active() || self.state.opacity.is_active()
    }
}

#[derive(Copy, Clone, Debug)]
pub struct WorkspaceAnimState {
    pub offset: AnimatedValue<Vec2>,
    pub opacity: AnimatedValue<f32>,
    pub visible: bool,
    in_active_list: bool,
}

impl WorkspaceAnimState {
    const fn hidden() -> Self {
        Self {
            offset: AnimatedValue::settled(Vec2::ZERO),
            opacity: AnimatedValue::settled(0.0),
            visible: false,
            in_active_list: false,
        }
    }

    #[inline]
    fn is_active(&self) -> bool {
        self.offset.is_active() || self.opacity.is_active()
    }
}

#[derive(Copy, Clone, Debug)]
pub struct AnimationConfig {
    pub enabled: bool,
    pub window_move_secs: f32,
    pub window_move_curve: BezierCurve,
    pub window_fade_secs: f32,
    pub window_fade_curve: BezierCurve,
    pub workspace_secs: f32,
    pub workspace_curve: BezierCurve,
    pub max_dt_secs: f32,
    pub output_scale: f32,
    pub damage_pad_px: i32,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            window_move_secs: 0.20,
            window_move_curve: BezierCurve::HYPR_SMOOTH,
            window_fade_secs: 0.20,
            window_fade_curve: BezierCurve::HYPR_SMOOTH,
            workspace_secs: 0.28,
            workspace_curve: BezierCurve::HYPR_SMOOTH,
            max_dt_secs: 0.05,
            output_scale: 1.0,
            damage_pad_px: 2,
        }
    }
}

// ============================================================================
// AnimationEngine
// ============================================================================

pub struct AnimationEngine {
    pub config: AnimationConfig,
    slots: Vec<WindowSlot>,
    free_head: Option<u32>,
    active_windows: Vec<u32>,
    workspaces: Vec<WorkspaceAnimState>,
    active_workspaces: Vec<usize>,
    active_ws: usize,
    last_tick: Option<Instant>,
}

impl AnimationEngine {
    pub fn with_capacity(
        max_windows: usize,
        workspace_count: usize,
        active_ws: usize,
        config: AnimationConfig,
    ) -> Self {
        let ws_len = workspace_count.max(1);
        let mut workspaces = vec![WorkspaceAnimState::hidden(); ws_len];
        let clamped_ws = active_ws.min(ws_len - 1);
        workspaces[clamped_ws].visible = true;
        workspaces[clamped_ws].opacity = AnimatedValue::settled(1.0);
        Self {
            config,
            slots: Vec::with_capacity(max_windows),
            free_head: None,
            active_windows: Vec::with_capacity(max_windows),
            workspaces,
            active_workspaces: Vec::with_capacity(ws_len),
            active_ws: clamped_ws,
            last_tick: None,
        }
    }

    #[inline]
    pub fn active_workspace(&self) -> usize {
        self.active_ws
    }

    #[inline]
    pub fn has_active(&self) -> bool {
        !self.active_windows.is_empty() || !self.active_workspaces.is_empty()
    }

    #[inline]
    pub fn is_workspace_visible(&self, ws: usize) -> bool {
        self.workspaces.get(ws).is_some_and(|w| w.visible)
    }

    #[inline]
    pub fn workspace_offset(&self, ws: usize) -> Vec2 {
        self.workspaces.get(ws).map_or(Vec2::ZERO, |w| w.offset.current)
    }

    #[inline]
    pub fn workspace_opacity(&self, ws: usize) -> f32 {
        self.workspaces.get(ws).map_or(0.0, |w| w.opacity.current)
    }

    /// Resets the delta-time anchor (called right after a settle delay ends so
    /// frame 1 begins cleanly at `dt = 0`).
    #[inline]
    pub fn reset_clock(&mut self, now: Instant) {
        if self.has_active() {
            self.last_tick = Some(now);
        } else {
            self.last_tick = None;
        }
    }

    /// Stops all active window animations immediately while keeping workspace
    /// offsets intact (safe for rapid workspace bounce-back).
    pub fn cancel_windows(&mut self) {
        for &idx in &self.active_windows {
            let slot = &mut self.slots[idx as usize];
            slot.state.rect.snap_silent(slot.state.rect.target);
            slot.state.opacity.snap_silent(slot.state.opacity.target);
            slot.in_active_list = false;
        }
        self.active_windows.clear();
        if !self.has_active() {
            self.last_tick = None;
        }
    }

    /// Settles all active window and workspace animations immediately so
    /// `has_active()` is guaranteed `false`.
    pub fn cancel_all(&mut self) {
        self.cancel_windows();
        for &wi in &self.active_workspaces {
            let ws = &mut self.workspaces[wi];
            ws.offset.snap_silent(if wi == self.active_ws { Vec2::ZERO } else { ws.offset.target });
            ws.opacity.snap_silent(if wi == self.active_ws { 1.0 } else { 0.0 });
            ws.visible = wi == self.active_ws;
            ws.in_active_list = false;
        }
        self.active_workspaces.clear();
        self.last_tick = None;
    }

    pub fn insert_window(
        &mut self,
        workspace: usize,
        initial_rect: AnimRect,
        fade_in: bool,
        now: Instant,
    ) -> WindowAnimId {
        let ws = workspace.min(self.workspaces.len() - 1);
        let idx = if let Some(free_idx) = self.free_head {
            let slot = &mut self.slots[free_idx as usize];
            self.free_head = slot.next_free;
            slot.next_free = None;
            slot.occupied = true;
            slot.in_active_list = false;
            slot.state = WindowAnimState {
                rect: AnimatedValue::settled(initial_rect),
                opacity: AnimatedValue::settled(if fade_in && self.config.enabled { 0.0 } else { 1.0 }),
                workspace: ws,
            };
            free_idx
        } else {
            let idx = self.slots.len() as u32;
            let mut slot = WindowSlot::empty(0);
            slot.occupied = true;
            slot.state = WindowAnimState {
                rect: AnimatedValue::settled(initial_rect),
                opacity: AnimatedValue::settled(if fade_in && self.config.enabled { 0.0 } else { 1.0 }),
                workspace: ws,
            };
            self.slots.push(slot);
            idx
        };

        let id = WindowAnimId {
            index: idx,
            generation: self.slots[idx as usize].generation,
        };
        if fade_in && self.config.enabled {
            self.set_window_opacity(id, 1.0, now);
        }
        id
    }

    pub fn remove_window(&mut self, id: WindowAnimId) {
        let Some(slot) = self.slots.get_mut(id.index as usize) else { return };
        if !slot.occupied || slot.generation != id.generation { return; }
        slot.occupied = false;
        slot.generation = slot.generation.wrapping_add(1);
        slot.next_free = self.free_head;
        self.free_head = Some(id.index);
        if slot.in_active_list {
            slot.in_active_list = false;
            if let Some(pos) = self.active_windows.iter().position(|&i| i == id.index) {
                self.active_windows.swap_remove(pos);
            }
        }
        if !self.has_active() {
            self.last_tick = None;
        }
    }

    #[inline]
    fn get_slot_mut(&mut self, id: WindowAnimId) -> Option<&mut WindowSlot> {
        let slot = self.slots.get_mut(id.index as usize)?;
        (slot.occupied && slot.generation == id.generation).then_some(slot)
    }

    #[inline]
    fn mark_window_active(&mut self, index: u32, now: Instant) {
        let was_idle = !self.has_active();
        let slot = &mut self.slots[index as usize];
        if !slot.in_active_list {
            slot.in_active_list = true;
            self.active_windows.push(index);
        }
        if was_idle {
            self.last_tick = Some(now);
        }
    }

    #[inline]
    fn mark_ws_active(&mut self, ws: usize, now: Instant) {
        let was_idle = !self.has_active();
        let st = &mut self.workspaces[ws];
        if !st.in_active_list {
            st.in_active_list = true;
            self.active_workspaces.push(ws);
        }
        if was_idle {
            self.last_tick = Some(now);
        }
    }

    pub fn set_window_target(&mut self, id: WindowAnimId, target: AnimRect, now: Instant) -> bool {
        let dur = if self.config.enabled { self.config.window_move_secs } else { 0.0 };
        let curve = self.config.window_move_curve;
        let Some(slot) = self.get_slot_mut(id) else { return false };
        let active = slot.state.rect.retarget(target, dur, curve);
        if active {
            self.mark_window_active(id.index, now);
        }
        active
    }

    /// Starts a tile move from `from` (only snapped if currently idle) to `to`,
    /// preserving mid-flight `current` if already animating.
    pub fn set_window_move_from(
        &mut self,
        id: WindowAnimId,
        from: AnimRect,
        to: AnimRect,
        duration_secs: f32,
        curve: BezierCurve,
        now: Instant,
    ) -> bool {
        let dur = if self.config.enabled { duration_secs } else { 0.0 };
        let Some(slot) = self.get_slot_mut(id) else { return false };
        if !slot.state.rect.is_animating() {
            slot.state.rect.snap_silent(from);
        }
        let active = slot.state.rect.retarget(to, dur, curve);
        if active {
            self.mark_window_active(id.index, now);
        }
        active
    }

    pub fn set_window_opacity_from(
        &mut self,
        id: WindowAnimId,
        from: f32,
        to: f32,
        duration_secs: f32,
        curve: BezierCurve,
        now: Instant,
    ) -> bool {
        let dur = if self.config.enabled { duration_secs } else { 0.0 };
        let Some(slot) = self.get_slot_mut(id) else { return false };
        slot.state.opacity.snap_silent(from.clamp(0.0, 1.0));
        let active = slot.state.opacity.retarget(to.clamp(0.0, 1.0), dur, curve);
        if active {
            self.mark_window_active(id.index, now);
        }
        active
    }

    pub fn snap_window_silent(&mut self, id: WindowAnimId, rect: AnimRect, opacity: f32) {
        let Some(slot) = self.get_slot_mut(id) else { return };
        slot.state.rect.snap_silent(rect);
        slot.state.opacity.snap_silent(opacity.clamp(0.0, 1.0));
        if slot.in_active_list && !slot.is_active() {
            slot.in_active_list = false;
            if let Some(pos) = self.active_windows.iter().position(|&i| i == id.index) {
                self.active_windows.swap_remove(pos);
            }
            if !self.has_active() {
                self.last_tick = None;
            }
        }
    }

    pub fn set_window_opacity(&mut self, id: WindowAnimId, target: f32, now: Instant) -> bool {
        let target = target.clamp(0.0, 1.0);
        let dur = if self.config.enabled { self.config.window_fade_secs } else { 0.0 };
        let curve = self.config.window_fade_curve;
        let Some(slot) = self.get_slot_mut(id) else { return false };
        let active = slot.state.opacity.retarget(target, dur, curve);
        if active {
            self.mark_window_active(id.index, now);
        }
        active
    }

    pub fn set_window_workspace(&mut self, id: WindowAnimId, workspace: usize) {
        let ws = workspace.min(self.workspaces.len() - 1);
        if let Some(slot) = self.get_slot_mut(id) {
            slot.state.workspace = ws;
        }
    }

    pub fn window_visual(&self, id: WindowAnimId) -> Option<WindowVisual> {
        let slot = self.slots.get(id.index as usize)?;
        if !slot.occupied || slot.generation != id.generation { return None; }
        let ws = slot.state.workspace;
        let ws_off = self.workspace_offset(ws);
        let ws_op = self.workspace_opacity(ws);
        let rect = slot.state.rect.current;
        let target = slot.state.rect.target;
        let mid_resize = slot.state.rect.is_animating()
            && ((rect.w - target.w).abs() > 0.25 || (rect.h - target.h).abs() > 0.25);
        Some(WindowVisual {
            rect,
            opacity: (slot.state.opacity.current * ws_op).clamp(0.0, 1.0),
            workspace: ws,
            workspace_offset: ws_off,
            screen_rect: rect.translated(ws_off),
            mid_resize,
        })
    }

    /// Slides incoming & outgoing workspaces simultaneously. Rapid mid-flight
    /// reversals preserve live `offset.current` instead of teleporting.
    pub fn switch_workspace(&mut self, to_ws: usize, axis_extent: Vec2, now: Instant) {
        if self.workspaces.is_empty() { return; }
        let to_ws = to_ws.min(self.workspaces.len() - 1);
        let from_ws = self.active_ws;
        if to_ws == from_ws { return; }

        let sign = if to_ws > from_ws { 1.0_f32 } else { -1.0_f32 };
        let enter_from = Vec2::new(axis_extent.x * sign, axis_extent.y * sign);
        let exit_to = Vec2::new(-axis_extent.x * sign, -axis_extent.y * sign);
        self.active_ws = to_ws;

        let dur = if self.config.enabled { self.config.workspace_secs } else { 0.0 };
        let curve = self.config.workspace_curve;

        for idx in 0..self.workspaces.len() {
            if idx == to_ws {
                let ws = &mut self.workspaces[idx];
                if !ws.visible {
                    ws.visible = true;
                    ws.offset.snap_silent(enter_from);
                    ws.opacity.snap_silent(0.85);
                }
                let a = ws.offset.retarget(Vec2::ZERO, dur, curve);
                let b = ws.opacity.retarget(1.0, dur, curve);
                if a || b {
                    self.mark_ws_active(idx, now);
                }
            } else if idx == from_ws || self.workspaces[idx].visible {
                let ws = &mut self.workspaces[idx];
                let a = ws.offset.retarget(exit_to, dur, curve);
                let b = ws.opacity.retarget(0.0, dur, curve);
                if dur <= 0.0 {
                    ws.visible = false;
                }
                if a || b {
                    self.mark_ws_active(idx, now);
                }
            }
        }
    }

    /// Advances active animations and fills `damage_out` with screen-space
    /// `union(prev_screen_rect, cur_screen_rect)` rectangles.
    pub fn tick(
        &mut self,
        now: Instant,
        output_bounds: AnimRect,
        damage_out: &mut Vec<DamageRect>,
    ) -> bool {
        damage_out.clear();
        if !self.has_active() {
            self.last_tick = None;
            return false;
        }

        let dt = self
            .last_tick
            .map_or(0.0, |prev| now.saturating_duration_since(prev).as_secs_f32())
            .clamp(0.0, self.config.max_dt_secs);
        self.last_tick = Some(now);

        let scale = self.config.output_scale;
        let pad = self.config.damage_pad_px;
        let bounds_px = output_bounds.to_damage_rect(scale, 0);

        let mut any_changed = false;
        let mut any_ws_moved = false;

        let mut wi = 0;
        while wi < self.active_workspaces.len() {
            let ws_idx = self.active_workspaces[wi];
            let ws = &mut self.workspaces[ws_idx];
            if ws.offset.tick(dt) | ws.opacity.tick(dt) {
                any_changed = true;
                any_ws_moved = true;
            }
            if !ws.is_active() {
                ws.in_active_list = false;
                self.active_workspaces.swap_remove(wi);
            } else {
                wi += 1;
            }
        }

        if any_ws_moved {
            for slot in &self.slots {
                if !slot.occupied || slot.in_active_list { continue; }
                let ws = &self.workspaces[slot.state.workspace];
                if !ws.visible { continue; }
                if !ws.offset.prev.approx_eq(ws.offset.current)
                    || !ws.opacity.prev.approx_eq(ws.opacity.current)
                {
                    let prev_r = slot.state.rect.current.translated(ws.offset.prev);
                    let cur_r = slot.state.rect.current.translated(ws.offset.current);
                    if let Some(d) = prev_r.union(cur_r).to_damage_rect(scale, pad).intersect(bounds_px) {
                        damage_out.push(d);
                    }
                }
            }
        }

        let mut i = 0;
        while i < self.active_windows.len() {
            let slot_idx = self.active_windows[i] as usize;
            let (ws_idx, moved, prev_local, cur_local, still_active) = {
                let slot = &mut self.slots[slot_idx];
                if !slot.occupied {
                    slot.in_active_list = false;
                    self.active_windows.swap_remove(i);
                    continue;
                }
                let rm = slot.state.rect.tick(dt);
                let om = slot.state.opacity.tick(dt);
                (
                    slot.state.workspace,
                    rm || om,
                    slot.state.rect.prev,
                    slot.state.rect.current,
                    slot.is_active(),
                )
            };
            if moved {
                any_changed = true;
                let ws = &self.workspaces[ws_idx];
                if ws.visible {
                    let prev_scr = prev_local.translated(ws.offset.prev);
                    let cur_scr = cur_local.translated(ws.offset.current);
                    if let Some(d) = prev_scr.union(cur_scr).to_damage_rect(scale, pad).intersect(bounds_px) {
                        damage_out.push(d);
                    }
                }
            }
            if !still_active {
                self.slots[slot_idx].in_active_list = false;
                self.active_windows.swap_remove(i);
            } else {
                i += 1;
            }
        }

        if any_ws_moved {
            for (idx, ws) in self.workspaces.iter_mut().enumerate() {
                if idx != self.active_ws && ws.visible && !ws.is_active() {
                    ws.visible = false;
                }
            }
        }

        if !self.has_active() {
            self.last_tick = None;
        }
        any_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn bezier_endpoints_and_overshoot_tests() {
        for c in [
            BezierCurve::LINEAR,
            BezierCurve::HYPR_DEFAULT,
            BezierCurve::HYPR_WS,
            BezierCurve::HYPR_SNAPPY,
            BezierCurve::EMPHASIZED,
        ] {
            assert_eq!(c.sample(0.0), 0.0);
            assert_eq!(c.sample(1.0), 1.0);
            assert_eq!(c.sample(-0.2), 0.0);
            assert_eq!(c.sample(1.2), 1.0);
        }
        let peak = (0..=100)
            .map(|i| BezierCurve::HYPR_DEFAULT.sample(i as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.0 && peak < 1.06);
        let snappy_peak = (0..=100)
            .map(|i| BezierCurve::HYPR_SNAPPY.sample(i as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(snappy_peak <= 1.0001);
    }

    #[test]
    fn mid_flight_retarget_damage_and_cancel_tests() {
        let t0 = Instant::now();
        let out = AnimRect::new(0.0, 0.0, 1366.0, 768.0);
        let mut eng = AnimationEngine::with_capacity(8, 5, 0, AnimationConfig::default());
        let id = eng.insert_window(0, AnimRect::new(46.0, 50.0, 600.0, 700.0), false, t0);
        let mut dmg = Vec::with_capacity(16);

        eng.set_window_target(id, AnimRect::new(700.0, 50.0, 600.0, 700.0), t0);
        assert!(eng.tick(t0 + Duration::from_millis(32), out, &mut dmg));
        let mid_x = eng.window_visual(id).unwrap().rect.x;
        assert!(mid_x > 60.0 && mid_x < 700.0);
        assert!(!dmg.is_empty());

        eng.set_window_target(id, AnimRect::new(200.0, 50.0, 600.0, 700.0), t0 + Duration::from_millis(32));
        assert_eq!(eng.window_visual(id).unwrap().rect.x, mid_x);

        eng.cancel_all();
        assert!(!eng.has_active());
        assert!(!eng.tick(t0 + Duration::from_millis(64), out, &mut dmg));
        assert!(dmg.is_empty());
    }

    #[test]
    fn rapid_workspace_switch_and_handle_reuse_tests() {
        let t0 = Instant::now();
        let out = AnimRect::new(0.0, 0.0, 1366.0, 768.0);
        let mut eng = AnimationEngine::with_capacity(4, 5, 0, AnimationConfig::default());
        let old = eng.insert_window(0, AnimRect::new(46.0, 50.0, 600.0, 700.0), false, t0);
        let mut dmg = Vec::with_capacity(16);

        eng.switch_workspace(1, Vec2::new(84.0, 0.0), t0);
        eng.tick(t0 + Duration::from_millis(32), out, &mut dmg);
        let ws0_mid = eng.workspace_offset(0).x;
        let ws1_mid = eng.workspace_offset(1).x;
        assert!(ws0_mid < 0.0 && ws1_mid > 0.0);

        // Bounce back mid-flight — live offsets preserved, no teleport!
        eng.switch_workspace(0, Vec2::new(84.0, 0.0), t0 + Duration::from_millis(32));
        assert_eq!(eng.workspace_offset(0).x, ws0_mid);
        assert_eq!(eng.workspace_offset(1).x, ws1_mid);

        // Handle generation safety on remove + reuse
        eng.remove_window(old);
        let reused = eng.insert_window(0, AnimRect::new(10.0, 20.0, 100.0, 100.0), false, t0);
        assert_eq!(old.index, reused.index);
        assert_ne!(old.generation, reused.generation);
        assert!(eng.window_visual(old).is_none());

        // Damage union + edge-locked snapping
        let l = AnimRect::new(0.0, 0.0, 500.3, 400.0).to_snapped_physical(1.25);
        let r = AnimRect::new(500.3, 0.0, 500.7, 400.0).to_snapped_physical(1.25);
        assert_eq!(l.right, r.left);
    }
}
