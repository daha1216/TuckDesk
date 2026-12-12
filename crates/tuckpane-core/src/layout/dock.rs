//! Dock bar geometry, cosine hover magnification wave, hover layout poses, and tooltip math.

use crate::grid::ItemMotionMath;
use crate::layout::{RectPx, Vec2, Vec3};
use crate::models::{DockOrientation, GlobalSettings};
use crate::{fin_clamp, fin_clamp32, fin_pos};
use std::f64::consts::PI;
pub_structs! {
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct HoverRect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct HoverLayoutPose { pub scale: f32, pub translation: Vec2, pub bounds: HoverRect }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct DockGeometry {
        pub width: f64, pub height: f64, pub icon_size: f64, pub pitch: f64,
        pub end_inset: f64, pub cross_inset: f64, pub corner_radius: f64,
        pub count: usize, pub orientation: DockOrientation,
    }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct DockTipPlacement { pub bounds: HoverRect, pub side: DockTipSide }
    #[derive(Debug, Default, Clone)]
    pub struct OrganizerHoverWave { pointer: Option<Vec2>, enabled: bool, suspended: bool }
    #[derive(Debug, Default, Clone)]
    struct Spring3 { val: Vec3, vel: Vec3, tgt: Vec3 }
    #[derive(Debug, Clone)]
    pub struct HoverWaveMotion { sp: Spring3 }
    #[derive(Debug, Default, Clone)]
    pub struct HoverAnchorMotion { sp: Spring3, initialized: bool }
    #[derive(Debug, Default, Clone)]
    pub struct DockHoverMotion { anchor: HoverAnchorMotion, strength: HoverWaveMotion }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ItemBounceMotion { elapsed: f64, size: f32, start: f32, offset: f32, active: bool, amplitude_multiplier: f32 }
}
impl Spring3 {
    fn active(&self) -> bool {
        self.val != self.tgt || self.vel != Vec3::ZERO
    }
    fn step(&mut self, dt: f64, pos_sq: f32, vel_sq: f32) -> bool {
        ItemMotionMath::step_critical_spring(
            &mut self.val,
            &mut self.vel,
            self.tgt,
            dt,
            0.14,
            pos_sq,
            vel_sq,
        )
    }
}
impl HoverRect {
    getters! {
        pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self = Self { x, y, width, height };
        pub const fn right(self) -> f32 = self.x + self.width;
        pub const fn bottom(self) -> f32 = self.y + self.height;
        pub const fn center(self) -> Vec2 = Vec2::new(self.x + self.width * 0.5, self.y + self.height * 0.5);
        pub const fn is_empty(self) -> bool = self.width <= 0.0 || self.height <= 0.0;
    }
    pub fn contains(self, p: Vec2) -> bool {
        !self.is_empty()
            && p.is_finite()
            && p.x >= self.x
            && p.x <= self.right()
            && p.y >= self.y
            && p.y <= self.bottom()
    }
    pub fn intersect(self, o: Self) -> Self {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (w, h) = (
            (self.right().min(o.right()) - x).max(0.0),
            (self.bottom().min(o.bottom()) - y).max(0.0),
        );
        Self::new(x, y, w, h)
    }
}
impl DockGeometry {
    const fn horiz(&self) -> bool {
        matches!(self.orientation, DockOrientation::Horizontal)
    }
    getters! {
        pub const fn left_inset(&self) -> f64 = if self.horiz() { self.end_inset } else { self.cross_inset * 1.2 };
        pub const fn right_inset(&self) -> f64 = if self.horiz() { self.end_inset } else { self.cross_inset * 0.8 };
        pub const fn top_inset(&self) -> f64 = if self.horiz() { self.cross_inset * 0.75 } else { self.end_inset };
        pub const fn bottom_inset(&self) -> f64 = if self.horiz() { self.cross_inset * 1.25 } else { self.end_inset };
    }
    pub fn item_center(&self, index: usize) -> Vec2 {
        let m = (self.end_inset + self.icon_size * 0.5 + index as f64 * self.pitch) as f32;
        let c = (if self.horiz() {
            self.top_inset()
        } else {
            self.left_inset()
        } + self.icon_size * 0.5) as f32;
        if self.horiz() {
            Vec2::new(m, c)
        } else {
            Vec2::new(c, m)
        }
    }
    pub fn contains(&self, p: Vec2) -> bool {
        if !p.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return false;
        }
        let r = fin_clamp(
            self.corner_radius,
            0.0,
            (self.width.min(self.height) * 0.5).max(0.0),
            0.0,
        );
        let (px, py) = (f64::from(p.x), f64::from(p.y));
        (px - px.clamp(r, (self.width - r).max(r))).powi(2)
            + (py - py.clamp(r, (self.height - r).max(r))).powi(2)
            <= r * r
    }
    pub fn insertion_index(&self, p: Vec2) -> usize {
        let axis = f64::from(if self.horiz() { p.x } else { p.y });
        let idx = ((axis - self.end_inset - self.icon_size * 0.5) / self.pitch.max(1e-6)).floor()
            as isize
            + 1;
        idx.clamp(0, self.count as isize) as usize
    }
}
pub struct DockLayoutMath;
impl DockLayoutMath {
    getters! {
        pub fn normalize_icon_size(s: f64) -> f64 = if s.is_finite() { ((s / 4.0).round() * 4.0).clamp(32.0, 128.0) } else { 64.0 };
        pub fn normalize_spacing(f: f64) -> f64 = if f.is_finite() { (f.clamp(0.5, 2.0) * 20.0).round() / 20.0 } else { 0.75 };
    }
    pub fn calculate_bounds(g: &DockGeometry, center_dip: Vec2, scale: f64) -> RectPx {
        let (w, h) = (
            ((g.width * scale).round() as i32).max(1),
            ((g.height * scale).round() as i32).max(1),
        );
        let x = (f64::from(center_dip.x) * scale - f64::from(w) * 0.5).round() as i32;
        let y = (f64::from(center_dip.y) * scale - f64::from(h) * 0.5).round() as i32;
        RectPx::from_xywh(x, y, w, h)
    }
    pub fn apply_wheel_delta(size: f64, delta: i32, ctrl: bool, busy: bool, rem: &mut i32) -> f64 {
        if !ctrl || busy {
            *rem = 0;
            return size;
        }
        let acc = i64::from(*rem) + i64::from(delta);
        *rem = (acc % 120) as i32;
        Self::normalize_icon_size(size + ((acc / 120) * 4) as f64)
    }
    pub fn calculate(
        count: usize,
        icon_size: f64,
        orientation: DockOrientation,
        spacing: f64,
    ) -> DockGeometry {
        let size = Self::normalize_icon_size(icon_size);
        let pitch = size + size / 3.0 * Self::normalize_spacing(spacing);
        let horiz = orientation == DockOrientation::Horizontal;
        let mut end_inset = if count > 1 {
            0.5 * pitch + size * 0.125 + 2.0
        } else {
            size * 0.375
        };
        if horiz {
            end_inset *= 0.5;
        }
        let (cross_inset, len) = (
            size / 4.0,
            size + (count.max(1) - 1) as f64 * pitch + 2.0 * end_inset,
        );
        let thick = size + 2.0 * cross_inset;
        let mut corner_radius = size * 0.28125;
        if count <= 1 {
            corner_radius = corner_radius.min(if horiz {
                size * 0.2
            } else {
                end_inset - size * 0.125
            });
        }
        let (width, height) = if horiz { (len, thick) } else { (thick, len) };
        DockGeometry {
            width,
            height,
            icon_size: size,
            pitch,
            end_inset,
            cross_inset,
            corner_radius,
            count,
            orientation,
        }
    }
}
impl OrganizerHoverWave {
    pub const MAXIMUM_SCALE: f32 = 1.25;
    pub const RADIUS: f64 = 1.75;
    getters! {
        pub const fn has_pointer(&self) -> bool = self.pointer.is_some();
        pub const fn pointer(&self) -> Option<Vec2> = self.pointer;
    }
    pub fn leave(&mut self) {
        self.pointer = None;
    }
    pub fn set_availability(&mut self, enabled: bool, suspended: bool) {
        (self.enabled, self.suspended) = (enabled, suspended);
        if !enabled || suspended {
            self.leave();
        }
    }
    pub fn move_pointer(&mut self, p: Vec2) -> bool {
        if !self.enabled || self.suspended || !p.is_finite() {
            return false;
        }
        self.pointer = Some(p);
        true
    }
    pub fn get_target_scale(
        &self,
        center: Vec2,
        pitch: Vec2,
        compact_list: bool,
        max_scale: f64,
    ) -> f32 {
        let Some(p) = self.pointer else { return 1.0 };
        if !center.is_finite() || !pitch.is_finite() || pitch.x <= 0.0 || pitch.y <= 0.0 {
            return 1.0;
        }
        let x = if compact_list {
            0.0
        } else {
            f64::from(p.x - center.x) / f64::from(pitch.x)
        };
        let d = (x * x + (f64::from(p.y - center.y) / f64::from(pitch.y)).powi(2)).sqrt();
        if d >= Self::RADIUS {
            return 1.0;
        }
        let w = (1.0 + (PI * d / Self::RADIUS).cos()) * 0.5;
        (1.0 + (GlobalSettings::normalize_hover_magnification_scale(max_scale) - 1.0) * w) as f32
    }
    pub fn row_magnification_scales(&self, count: usize, row_h: f32, max_scale: f64) -> Vec<f32> {
        if !row_h.is_finite() || row_h <= 0.0 {
            return vec![1.0; count];
        }
        let pitch = Vec2::new(row_h, row_h);
        (0..count)
            .map(|i| {
                self.get_target_scale(
                    Vec2::new(0.0, (i as f32 + 0.5) * row_h),
                    pitch,
                    true,
                    max_scale,
                )
            })
            .collect()
    }
}
impl Default for HoverWaveMotion {
    fn default() -> Self {
        Self {
            sp: Spring3 {
                val: Vec3::ONE,
                vel: Vec3::ZERO,
                tgt: Vec3::ONE,
            },
        }
    }
}
impl HoverWaveMotion {
    getters! {
        pub const fn scale(&self) -> f32 = self.sp.val.x;
        pub const fn velocity(&self) -> f32 = self.sp.vel.x;
        pub const fn target(&self) -> f32 = self.sp.tgt.x;
        pub fn is_active(&self) -> bool = self.sp.active();
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn retarget(&mut self, target: f32) {
        let b = fin_clamp32(target, 0.97, OrganizerHoverWave::MAXIMUM_SCALE, 1.0);
        self.sp.tgt = Vec3::new(b, b, 1.0);
    }
    pub fn step(&mut self, seconds: f64) -> bool {
        if !self.is_active() {
            return true;
        }
        if !seconds.is_finite() || seconds <= 0.0 {
            return false;
        }
        let min = if self.sp.tgt.x < 1.0 || self.sp.val.x < 1.0 {
            0.97
        } else {
            1.0
        };
        let settled = self.sp.step(seconds, 1e-6, 1e-4);
        let b = self.sp.val.x.clamp(min, OrganizerHoverWave::MAXIMUM_SCALE);
        if b != self.sp.val.x {
            self.sp.val = Vec3::new(b, b, 1.0);
            if (b <= min && self.sp.vel.x < 0.0)
                || (b >= OrganizerHoverWave::MAXIMUM_SCALE && self.sp.vel.x > 0.0)
            {
                self.sp.vel = Vec3::ZERO;
            }
        }
        settled || !self.is_active()
    }
}
impl HoverAnchorMotion {
    getters! {
        pub const fn position(&self) -> Vec2 = Vec2::new(self.sp.val.x, self.sp.val.y);
        pub const fn target(&self) -> Vec2 = Vec2::new(self.sp.tgt.x, self.sp.tgt.y);
        pub fn is_active(&self) -> bool = self.sp.active();
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn retarget(&mut self, pos: Vec2, at_rest: bool) {
        if !pos.is_finite() {
            return;
        }
        self.sp.tgt = Vec3::new(pos.x, pos.y, 0.0);
        if !self.initialized || at_rest {
            (self.sp.val, self.sp.vel, self.initialized) = (self.sp.tgt, Vec3::ZERO, true);
        }
    }
    pub fn step(&mut self, seconds: f64) -> bool {
        if !self.initialized || !self.is_active() {
            return true;
        }
        seconds.is_finite() && seconds > 0.0 && self.sp.step(seconds, 4e-4, 0.01)
    }
}
impl DockHoverMotion {
    pub fn new() -> Self {
        Self::default()
    }
    getters! {
        pub const fn position(&self) -> Vec2 = self.anchor.position();
        pub const fn scale(&self) -> f32 = self.strength.scale();
        pub fn is_active(&self) -> bool = self.anchor.is_active() || self.strength.is_active();
    }
    pub fn reset(&mut self) {
        self.anchor.reset();
        self.strength.reset();
    }
    pub fn retarget(&mut self, pointer: Option<Vec2>, max_scale: f32) {
        if let Some(pos) = pointer.filter(|p| p.is_finite()) {
            let rest = (self.scale() - 1.0).abs() <= 1e-6 && !self.strength.is_active();
            self.anchor.retarget(pos, rest);
            let sc =
                GlobalSettings::normalize_hover_magnification_scale(f64::from(max_scale)) as f32;
            self.strength.retarget(sc);
        } else {
            self.strength.retarget(1.0);
        }
    }
    pub fn step(&mut self, seconds: f64) -> bool {
        let (a, s) = (self.anchor.step(seconds), self.strength.step(seconds));
        a && s
    }
    pub fn calculate_poses(&self, g: &DockGeometry, count: usize) -> Vec<HoverLayoutPose> {
        if count == 0 {
            return Vec::new();
        }
        let horiz = g.orientation == DockOrientation::Horizontal;
        let (icon, half) = (g.icon_size as f32, g.icon_size as f32 * 0.5);
        let resting = !self.anchor.initialized || self.scale() <= 1.0 + 1e-5;
        let cross = if horiz {
            g.height as f32
        } else {
            g.width as f32
        };
        let cap = if cross > 0.0 && icon > 0.0 {
            (cross / icon).max(1.0)
        } else {
            OrganizerHoverWave::MAXIMUM_SCALE
        };
        let safe_s = self
            .scale()
            .clamp(1.0, OrganizerHoverWave::MAXIMUM_SCALE)
            .min(cap);
        let rad = f64::from((g.pitch as f32).max(1.0)) * OrganizerHoverWave::RADIUS;
        let (strn, ptr) = (f64::from((safe_s - 1.0).clamp(0.0, 0.25)), self.position());
        let mut poses: Vec<_> = (0..count)
            .map(|i| {
                let c = g.item_center(i);
                let b = HoverRect::new(c.x - half, c.y - half, icon, icon);
                if resting {
                    HoverLayoutPose {
                        scale: 1.0,
                        translation: Vec2::ZERO,
                        bounds: b,
                    }
                } else {
                    eval_dock_pose(b, ptr, rad, strn, horiz)
                }
            })
            .collect();
        if !resting {
            let surf = HoverRect::new(0.0, 0.0, g.width as f32, g.height as f32);
            constrain_dock_poses(&mut poses, surf, g.corner_radius as f32, horiz);
        }
        poses
    }
}
impl Default for ItemBounceMotion {
    fn default() -> Self {
        Self::new()
    }
}
impl ItemBounceMotion {
    pub const TOTAL_DURATION_SECS: f64 = 0.60;
    pub const FIRST_HOP_PEAK_RATIO: f32 = 0.18;
    pub const fn new() -> Self {
        Self {
            elapsed: 0.0,
            size: 0.0,
            start: 0.0,
            offset: 0.0,
            active: false,
            amplitude_multiplier: 1.0,
        }
    }
    getters! {
        pub const fn offset(&self) -> f32 = self.offset;
        pub const fn is_active(&self) -> bool = self.active;
        pub const fn amplitude_multiplier(&self) -> f32 = self.amplitude_multiplier;
    }
    pub fn restart(&mut self, icon_size: f32, is_dock: bool) {
        self.start = self.offset;
        self.amplitude_multiplier = if is_dock { 2.0 } else { 1.0 };
        self.size = if icon_size.is_finite() {
            icon_size.max(0.0) * self.amplitude_multiplier
        } else {
            0.0
        };
        (self.elapsed, self.active) = (0.0, self.size > 0.0);
    }
    pub fn step(&mut self, seconds: f64) -> bool {
        if !self.active {
            return true;
        }
        self.elapsed += if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        if self.elapsed >= Self::TOTAL_DURATION_SECS - 1e-9 {
            self.reset();
            return true;
        }
        let (st, dur, ratio) = if self.elapsed < 0.24 {
            (0.0, 0.24, 0.18_f32)
        } else if self.elapsed < 0.44 {
            (0.24, 0.20, 0.10_f32)
        } else {
            (0.44, 0.16, 0.05_f32)
        };
        let (h, ph, from) = (
            self.size * ratio,
            (self.elapsed - st) / dur,
            if st == 0.0 { self.start } else { 0.0 },
        );
        self.offset = if ph < 0.5 {
            from + (-h - from) * ((1.0 - (ph * 2.0 * PI).cos()) * 0.5) as f32
        } else {
            -h * ((1.0 + ((ph - 0.5) * 2.0 * PI).cos()) * 0.5) as f32
        };
        false
    }
    pub fn reset(&mut self) {
        (self.elapsed, self.offset, self.active) = (0.0, 0.0, false);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn fit_offset_to_bounds(
        offset: f32,
        icon_size: f32,
        scale: f32,
        icon: HoverRect,
        viewport: HoverRect,
        surface: HoverRect,
        radius: f32,
        mult: f32,
    ) -> f32 {
        let r = fin_clamp32(
            radius,
            0.0,
            (surface.width.min(surface.height) * 0.5).max(0.0),
            0.0,
        );
        let cd = ((surface.x + r - icon.x).max(icon.right() - (surface.right() - r))).clamp(0.0, r);
        let inset = r - (r * r - cd * cd).max(0.0).sqrt();
        let headroom = (icon.y - viewport.y.max(surface.y + inset)).max(0.0);
        let peak = icon_size * Self::FIRST_HOP_PEAK_RATIO * mult * scale;
        if peak > 0.0 {
            offset * (headroom / peak).min(1.0)
        } else {
            0.0
        }
    }
}
fn eval_dock_pose(b: HoverRect, ptr: Vec2, rad: f64, strn: f64, horiz: bool) -> HoverLayoutPose {
    let c = b.center();
    let (dx, dy) = (f64::from(c.x - ptr.x), f64::from(c.y - ptr.y));
    let (dist, cross) = if horiz { (dx, dy) } else { (dy, dx) };
    let cw = |d: f64| {
        if d.abs() >= rad {
            0.0
        } else {
            (1.0 + (PI * d / rad).cos()) * 0.5
        }
    };
    let amp = strn * cw(cross);
    let scale = (1.0 + amp * cw(dist)) as f32;
    let bd = if rad.is_finite() && rad > 0.0 {
        dist.clamp(-rad, rad)
    } else {
        0.0
    };
    let sh = if rad > 0.0 {
        (amp * (bd + rad / PI * (PI * bd / rad).sin()) * 0.5) as f32
    } else {
        0.0
    };
    let tr = if horiz {
        Vec2::new(sh, 0.0)
    } else {
        Vec2::new(0.0, sh)
    };
    let bounds = if b.is_empty() {
        HoverRect::default()
    } else {
        let (x, y) = (
            c.x + (b.x - c.x) * scale + tr.x,
            c.y + (b.y - c.y) * scale + tr.y,
        );
        HoverRect::new(x, y, b.width * scale, b.height * scale)
    };
    HoverLayoutPose {
        scale,
        translation: tr,
        bounds,
    }
}
fn constrain_dock_poses(poses: &mut [HoverLayoutPose], surf: HoverRect, radius: f32, horiz: bool) {
    if poses.is_empty() || surf.is_empty() {
        return;
    }
    let (st, en, cs, ce) = if horiz {
        (surf.x, surf.right(), surf.y, surf.bottom())
    } else {
        (surf.y, surf.bottom(), surf.x, surf.right())
    };
    let r = fin_clamp32(
        radius,
        0.0,
        (surf.width.min(surf.height) * 0.5).max(0.0),
        0.0,
    );
    let (mut lo, mut hi) = (f32::NEG_INFINITY, f32::INFINITY);
    for p in poses.iter() {
        let b = p.bounds;
        let (near, far, ml, mh) = if horiz {
            (b.y, b.bottom(), b.x, b.right())
        } else {
            (b.x, b.right(), b.y, b.bottom())
        };
        let dist = ((cs + r - near).max(far - ce + r)).clamp(0.0, r);
        let inset = r - (r * r - dist * dist).max(0.0).sqrt();
        (lo, hi) = (lo.max(st + inset - ml), hi.min(en - inset - mh));
    }
    let sh = if !lo.is_finite() || !hi.is_finite() {
        0.0
    } else if hi - lo >= 0.02 {
        fin_clamp32(0.0, lo + 0.01, hi - 0.01, 0.0)
    } else {
        (lo + hi) * 0.5
    };
    let d = if horiz {
        Vec2::new(sh, 0.0)
    } else {
        Vec2::new(0.0, sh)
    };
    for p in poses.iter_mut() {
        p.translation = p.translation + d;
        (p.bounds.x, p.bounds.y) = (p.bounds.x + d.x, p.bounds.y + d.y);
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockTipSide {
    Top,
    Bottom,
    Left,
    Right,
}
pub struct DockVisualMath;
impl DockVisualMath {
    getters! {
        pub fn vertical_running_dot_center(surf_l: f32, left_in: f32, icon: HoverRect, ty: f32) -> Vec2 = Vec2::new(surf_l + left_in * 0.5, icon.center().y + ty);
        pub fn estimate_tip_size_dip(text: &str) -> Vec2 = Vec2::new((text.chars().map(|c| if c.is_ascii() { 7.4 } else { 13.0 }).sum::<f32>() + 36.0).clamp(80.0, 320.0), 36.0);
        pub fn tip_client_pixels(size: Vec2, scale: f64) -> (i32, i32) = { let s = fin_pos(scale, 1.0); (((f64::from(size.x) * s).ceil() as i32).max(1), ((f64::from(size.y) * s).ceil() as i32).max(1)) };
    }
    pub fn tip_work_area(w: HoverRect) -> HoverRect {
        let (ix, iy) = (
            ((w.width - 1.0) * 0.5).clamp(0.0, 8.0),
            ((w.height - 1.0) * 0.5).clamp(0.0, 8.0),
        );
        HoverRect::new(
            w.x + ix,
            w.y + iy,
            (w.width - 2.0 * ix).max(0.0),
            (w.height - 2.0 * iy).max(0.0),
        )
    }
    pub fn place_tip(
        icon: HoverRect,
        body: Vec2,
        work: HoverRect,
        horiz: bool,
    ) -> DockTipPlacement {
        let a = Self::tip_work_area(work);
        let (w, h) = (
            fin_clamp32(body.x, 0.0, a.width.max(0.0), 0.0),
            fin_clamp32(body.y, 0.0, a.height.max(0.0), 0.0),
        );
        let (mut side, mut x, mut y) = if horiz {
            (
                DockTipSide::Top,
                icon.center().x - w * 0.5,
                icon.y - 24.0 - h,
            )
        } else {
            (
                DockTipSide::Right,
                icon.right() + 12.0,
                icon.center().y - h * 0.5 - 12.0,
            )
        };
        if horiz && y < a.y {
            (side, y) = (DockTipSide::Bottom, icon.bottom() + 12.0);
        }
        if !horiz && x + w > a.right() {
            (side, x) = (DockTipSide::Left, icon.x - 12.0 - w);
        }
        let bx = fin_clamp32(x, a.x, (a.right() - w).max(a.x), a.x);
        let by = fin_clamp32(y, a.y, (a.bottom() - h).max(a.y), a.y);
        DockTipPlacement {
            bounds: HoverRect::new(bx, by, w, h),
            side,
        }
    }
}
