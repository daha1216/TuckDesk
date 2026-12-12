//! Analytical spring physics, liquid-glass motion presets, volume-preserving squash/stretch,
//! monotonic morph curves, and cached OS/GPUI reduced-motion policy (strict zero-rAF-at-rest).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, Window};
use tuckpane_core::models::{GlobalSettings, WidgetItemKind};

use crate::controller::AppController;

pub const DT_MIN_SECS: f32 = 1.0 / 240.0;
pub const DT_MAX_SECS: f32 = 1.0 / 30.0;
pub const DT_FIRST_FRAME_MAX_SECS: f32 = 1.0 / 60.0;
pub const DT_INITIAL_SECS: f32 = 1.0 / 120.0;
pub const DPI_DEADBAND_PHYS_PX: f32 = 1.0 / 64.0;
pub const BRIGHTEN_FLOOR: f32 = 0.40;
pub const BULK_REFLOW_MAX_ITEMS: usize = 24;
pub const SEMANTIC_ICON_DURATION_SECS: f32 = 0.22;
pub const RUBBER_BAND_RESISTANCE: f32 = 0.55;
pub const MORPH_SETTLE_EPSILON: f32 = 0.0008;
pub const MORPH_SETTLE_VEL_EPSILON: f32 = 0.004;

macro_rules! motion_fns {
    ($($item:item)*) => { $($item)* };
}
motion_fns! {
    fn fmin(v: f32, lo: f32, fb: f32) -> f32 { if v.is_finite() { v.max(lo) } else { fb } }
    fn fclamp(v: f32, lo: f32, hi: f32, fb: f32) -> f32 { if v.is_finite() { v.clamp(lo, hi) } else { fb } }
    fn safe_scale(s: f32) -> f32 { if s.is_finite() && s > 0.0 { s } else { 1.0 } }
    pub fn clamp_dt(dt: f32) -> f32 { if !dt.is_finite() || dt <= 0.0 { 0.0 } else { dt.clamp(DT_MIN_SECS, DT_MAX_SECS) } }
    pub fn dpi_deadband_dip(scale_factor: f32) -> f32 { DPI_DEADBAND_PHYS_PX / safe_scale(scale_factor) }
    pub fn within_dpi_deadband(a: f32, b: f32, scale: f32)
        -> bool { a.is_finite() && b.is_finite() && ((a - b).abs() * safe_scale(scale)) <= DPI_DEADBAND_PHYS_PX }
    pub fn within_dpi_deadband_2d(a: (f32, f32), b: (f32, f32), scale: f32)
        -> bool { within_dpi_deadband(a.0, b.0, scale) && within_dpi_deadband(a.1, b.1, scale) }
    pub fn brighten_opacity(p: f32) -> f32 { BRIGHTEN_FLOOR + (1.0 - BRIGHTEN_FLOOR) * LiquidMorphCurve::clamp_progress(p) }
    pub fn linear_exit_opacity(p: f32) -> f32 { LiquidMorphCurve::clamp_progress(p) }
    pub fn should_bypass_bulk_reflow(changed: usize, max_dist: f32, viewport: f32) -> bool {
        changed > BULK_REFLOW_MAX_ITEMS || !max_dist.is_finite() || (viewport.is_finite() && viewport > 0.0 && max_dist > viewport * 2.0)
    }
    pub fn compute_lifted_settle_offset(grab: (f32, f32), lift_scale: f32) -> (f32, f32) {
        if !grab.0.is_finite() || !grab.1.is_finite() || !lift_scale.is_finite() || lift_scale <= 0.0 { return (0.0, 0.0); }
        let d = 1.0 - lift_scale; (grab.0 * d, grab.1 * d)
    }
    pub const fn icon_motion_id(tag: &str) -> u64 {
        let (bytes, mut h, mut i) = (tag.as_bytes(), 0xcbf2_9ce4_8422_2325_u64, 0);
        while i < bytes.len() { h = (h ^ bytes[i] as u64).wrapping_mul(0x0100_0000_01b3); i += 1; }
        h
    }
    pub fn is_frame_log_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var("TUCKPANE_FRAME_LOG").ok().is_some_and(|v| parse_frame_log_flag(&v)))
    }
    fn parse_frame_log_flag(raw: &str) -> bool { let t = raw.trim(); ["1", "true", "yes", "on"].iter().any(|k| t.eq_ignore_ascii_case(k)) }
    pub fn record_frame_probe(tag: &'static str, active_animations: bool) {
        if is_frame_log_enabled() { tracing::debug!(target: "tuckpane::frame_probe", tag, active_animations, "frame_probe"); }
    }
    pub fn rubber_band(offset: f32, limit: f32, resistance: f32) -> f32 {
        if !offset.is_finite() || !limit.is_finite() || limit <= 0.0 || offset == 0.0 { return 0.0; }
        let r = fmin(resistance, 0.0, RUBBER_BAND_RESISTANCE);
        offset.signum() * limit * (1.0 - 1.0 / (offset.abs() * r / limit + 1.0))
    }
    pub fn volume_preserving_squash(dx_norm: f32, dy_norm: f32, max_strain: f32) -> (f32, f32) {
        let limit = fclamp(max_strain, 0.0, 0.35, 0.12);
        if limit <= 0.0 { return (1.0, 1.0); }
        let (kx, ky) = (rubber_band(dx_norm.abs(), limit, RUBBER_BAND_RESISTANCE).max(0.0),
            rubber_band(dy_norm.abs(), limit, RUBBER_BAND_RESISTANCE).max(0.0));
        ((1.0 + kx) / (1.0 + ky).sqrt(), (1.0 + ky) / (1.0 + kx).sqrt())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    pub omega: f32,
    pub zeta: f32,
}
impl SpringParams {
    pub const fn new(omega: f32, zeta: f32) -> Self {
        Self { omega, zeta }
    }
    pub fn from_response(response_seconds: f32, damping_ratio: f32) -> Self {
        Self {
            omega: (2.0 * std::f32::consts::PI) / fmin(response_seconds, 0.02, 0.28),
            zeta: fclamp(damping_ratio, 0.1, 2.0, 0.84),
        }
    }
}

pub const HOVER_WOBBLE_X: SpringParams = SpringParams::new(17.0, 0.42);
pub const HOVER_WOBBLE_Y: SpringParams = SpringParams::new(12.0, 0.34);
pub const EXPANSION_SPRING: SpringParams = SpringParams::new(25.0, 0.82);
pub const COLLAPSE_SPRING: SpringParams = SpringParams::new(31.0, 0.90);
/// An edge panel cannot travel past a screen edge. Keep motion responsive
/// on reversal, with a smaller tail than a free-standing drawer.
pub const STATION_OPEN: SpringParams = SpringParams::new(44.0, 0.95);
pub const STATION_CLOSE: SpringParams = SpringParams::new(58.0, 0.95);
pub const SETTLE_SPRING: SpringParams = SpringParams::new(22.439_947, 0.84);
pub const QUICK_UI_SPRING: SpringParams = SpringParams::new(20.0, 0.86);
pub const QUICK_UI_CLOSE_SPRING: SpringParams = SpringParams::new(26.0, 0.90);
pub const SNAPPY_PILL_SPRING: SpringParams = SpringParams::new(26.0, 0.88);
pub const PRESS_SPRING: SpringParams = SpringParams::new(16.0, 0.60);
pub const DRAG_SPRING: SpringParams = SpringParams::new(40.0, 0.999);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LazyFrameClock {
    last_tick: Option<Instant>,
    warmed: bool,
}
impl LazyFrameClock {
    pub const fn new() -> Self {
        Self {
            last_tick: None,
            warmed: false,
        }
    }
    pub const fn is_anchored(&self) -> bool {
        self.last_tick.is_some()
    }
    pub fn step(&mut self) -> f32 {
        self.step_at(Instant::now())
    }
    pub fn step_at(&mut self, now: Instant) -> f32 {
        let Some(prev) = self.last_tick.replace(now) else {
            self.warmed = false;
            return DT_INITIAL_SECS;
        };
        let raw = now.saturating_duration_since(prev).as_secs_f32();
        if !raw.is_finite() || raw <= 0.0 {
            return 0.0;
        }
        let max_dt = if self.warmed {
            DT_MAX_SECS
        } else {
            self.warmed = true;
            DT_FIRST_FRAME_MAX_SECS
        };
        raw.clamp(DT_MIN_SECS, max_dt)
    }
    pub fn reset(&mut self) {
        self.last_tick = None;
        self.warmed = false;
    }
    pub fn reset_if_settled(&mut self, settled: bool) {
        if settled {
            self.reset();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SemanticIconKind {
    Pop,
    Nudge,
    Pulse,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticIconSample {
    pub offset_x_px: f32,
    pub offset_y_px: f32,
    pub scale: f32,
    pub emphasis: f32,
    pub active: bool,
}
impl SemanticIconSample {
    pub const REST: Self = Self {
        offset_x_px: 0.0,
        offset_y_px: 0.0,
        scale: 1.0,
        emphasis: 0.0,
        active: false,
    };
}

#[derive(Debug, Clone, Default)]
pub struct SemanticIconMotion {
    cues: Vec<(u64, SemanticIconKind, Instant, Duration)>,
}
impl SemanticIconMotion {
    pub const fn new() -> Self {
        Self { cues: Vec::new() }
    }
    pub fn trigger_now(&mut self, id: u64, kind: SemanticIconKind) {
        self.trigger(id, kind, Instant::now());
    }
    pub fn trigger(&mut self, id: u64, kind: SemanticIconKind, started_at: Instant) {
        let dur = Duration::from_secs_f32(SEMANTIC_ICON_DURATION_SECS)
            .clamp(Duration::from_millis(60), Duration::from_millis(600));
        if let Some(c) = self.cues.iter_mut().find(|c| c.0 == id) {
            if c.2 != started_at || c.1 != kind {
                *c = (id, kind, started_at, dur);
            }
        } else {
            self.cues.push((id, kind, started_at, dur));
        }
    }
    pub fn sample(&self, id: u64, now: Instant, reduce_motion: bool) -> SemanticIconSample {
        if reduce_motion {
            return SemanticIconSample::REST;
        }
        let Some(&(_, kind, started_at, duration)) = self.cues.iter().find(|c| c.0 == id) else {
            return SemanticIconSample::REST;
        };
        let dur = duration.as_secs_f32();
        let t = now.saturating_duration_since(started_at).as_secs_f32() / dur;
        if !dur.is_finite() || dur <= 0.0 || !t.is_finite() || t >= 1.0 {
            return SemanticIconSample::REST;
        }
        let t = t.max(0.0);
        let env = (std::f32::consts::PI
            * if kind == SemanticIconKind::Nudge {
                t.powf(0.65)
            } else {
                t
            })
        .sin();
        let (ox, oy, scale) = match kind {
            SemanticIconKind::Pop => (0.0, -2.0 * env, 1.0 + 0.18 * env * (1.0 - 0.25 * t)),
            SemanticIconKind::Nudge => (2.5 * env, -env, 1.0 + 0.06 * env),
            SemanticIconKind::Pulse => (0.0, 0.0, 1.0 + 0.12 * env),
        };
        SemanticIconSample {
            offset_x_px: ox,
            offset_y_px: oy,
            scale,
            emphasis: env.clamp(0.0, 1.0),
            active: true,
        }
    }
    pub fn prune_expired(&mut self, now: Instant) -> bool {
        self.cues
            .retain(|c| now.saturating_duration_since(c.2) < c.3);
        !self.cues.is_empty()
    }
    pub fn clear(&mut self) {
        self.cues.clear();
    }
}

motion_fns! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum LaunchStyle { PopLift, OpenExpand, CompactRow }
    impl LaunchStyle {
        pub const ALL: [Self; 3] = [Self::PopLift, Self::OpenExpand, Self::CompactRow];
        pub const fn for_grid_kind(k: WidgetItemKind) -> Self { match k { WidgetItemKind::Folder | WidgetItemKind::Organizer => Self::OpenExpand, _ => Self::PopLift } }
        pub const fn duration_secs(self) -> f32 { 0.310 }
    }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct LaunchPulseSample {
        pub active: bool,
        pub scale: f32,
        pub offset_y: f32,
        pub ring_alpha: f32,
        pub card_flash: f32,
    }
    impl LaunchPulseSample {
        pub const REST: Self = Self {
            active: false, scale: 1.0, offset_y: 0.0, ring_alpha: 0.0, card_flash: 0.0,
        };
        pub const CONFIRMED: Self = Self { ring_alpha: 0.5, ..Self::REST };
    }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct LaunchPulseMotion {
        style: LaunchStyle, elapsed: f32, active: bool, initial: LaunchPulseSample,
    }
    impl Default for LaunchPulseMotion { fn default() -> Self { Self::new(LaunchStyle::PopLift) } }
    impl LaunchPulseMotion {
        pub const fn new(style: LaunchStyle) -> Self {
            Self { style, elapsed: 0.0, active: false, initial: LaunchPulseSample::REST }
        }
        pub const fn style(&self) -> LaunchStyle { self.style }
        pub const fn elapsed(&self) -> f32 { self.elapsed }
        pub const fn is_active(&self) -> bool { self.active }
        pub fn restart(&mut self, style: LaunchStyle, red: bool) {
            self.restart_from_press(style, 0.0, red);
        }
        pub fn restart_from_press(&mut self, style: LaunchStyle, press: f32, red: bool) {
            // Keep the existing pose on a fast second activation. Offset is normalized to 48 DIP.
            self.initial = if self.active {
                self.sample(48.0, false)
            } else {
                let scale = Self::pressed_scale(style, press);
                LaunchPulseSample { scale, ..LaunchPulseSample::REST }
            };
            (self.style, self.elapsed, self.active) = (style, 0.0, !red);
        }
        pub fn pressed_scale(style: LaunchStyle, press: f32) -> f32 {
            let depth = if style == LaunchStyle::CompactRow { 0.025 } else { 0.045 };
            1.0 - depth * fclamp(press, 0.0, 1.0, 0.0)
        }
        pub fn reset(&mut self) { (self.elapsed, self.active) = (0.0, false); }
        pub fn step(&mut self, dt: f32, red: bool) -> bool {
            if !self.active || red { self.reset(); return true; }
            if dt.is_finite() && dt > 0.0 { self.elapsed += dt; }
            if !self.elapsed.is_finite() || self.elapsed >= self.style.duration_secs() { self.reset(); return true; }
            false
        }
        pub fn sample(&self, icon_px: f32, red: bool) -> LaunchPulseSample {
            if !self.active { return LaunchPulseSample::REST; }
            Self::sample_from(self.style, self.elapsed, icon_px, red, self.initial)
        }
        pub fn sample_at(style: LaunchStyle, t: f32, icon_px: f32, red: bool) -> LaunchPulseSample {
            Self::sample_from(style, t, icon_px, red, LaunchPulseSample::REST)
        }
        fn sample_from(style: LaunchStyle, t: f32, icon_px: f32, red: bool, start: LaunchPulseSample) -> LaunchPulseSample {
            if red || !t.is_finite() || t < 0.0 || t >= style.duration_secs() { return LaunchPulseSample::REST; }
            let row = style == LaunchStyle::CompactRow;
            let peak = if row { 1.032 } else { 1.055 };
            let height = if row { -0.85 } else { -1.8 };
            let size = fclamp(icon_px / 48.0, 0.75, 1.15, 1.0);
            let lift = LiquidMorphCurve::ease_out_cubic(t / 0.075);
            let fall = 1.0 - LiquidMorphCurve::smoothstep(0.075, 0.210, t);
            let pose = |base: f32, from: f32, to: f32| base + (from - base + (to - from) * lift) * fall;
            let outline = 1.0 - LiquidMorphCurve::smoothstep(0.055, style.duration_secs(), t);
            LaunchPulseSample {
                active: true,
                scale: pose(1.0, start.scale, peak),
                offset_y: pose(0.0, start.offset_y, height) * size,
                ring_alpha: 0.5 * outline,
                card_flash: 0.065 * outline,
            }
        }
    }
}

macro_rules! spring_accessors {
    ($($name:ident -> $ret:ty : $field:ident;)*) => { $(pub const fn $name(&self) -> $ret { self.$field })* };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidSpring1D {
    value: f32,
    velocity: f32,
    target: f32,
    params: SpringParams,
    settled: bool,
}
impl LiquidSpring1D {
    const ASYMPTOTIC_CUTOFF: f64 = 50.0;

    pub const fn new(initial: f32, params: SpringParams) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            params,
            settled: true,
        }
    }
    spring_accessors! {
        value -> f32 : value; velocity -> f32 : velocity; target -> f32 : target;
        params -> SpringParams : params; is_settled -> bool : settled;
    }
    pub fn set_params(&mut self, params: SpringParams) {
        self.params = params;
    }
    pub fn is_visually_settled(&self, pos_eps: f32, vel_eps: f32) -> bool {
        if self.settled
            || !self.value.is_finite()
            || !self.target.is_finite()
            || !self.velocity.is_finite()
        {
            return true;
        }
        let omega = fmin(self.params.omega, 1.0, 1.0);
        (self.value - self.target).abs() <= fmin(pos_eps, 0.0, 0.0)
            && (self.velocity.abs() / omega) <= fmin(vel_eps, 0.0, 0.0)
    }
    pub fn set_target(&mut self, target: f32) {
        if !target.is_finite() {
            return;
        }
        self.target = target;
        let (pe, ve) = Self::tolerances(target);
        if (self.value - target).abs() <= pe && self.velocity.abs() <= ve {
            self.snap(target);
        } else {
            self.settled = false;
        }
    }
    pub fn set_target_with_params(&mut self, target: f32, params: SpringParams) {
        self.params = params;
        self.set_target(target);
    }
    pub fn snap(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        (self.value, self.target, self.velocity, self.settled) = (v, v, 0.0, true);
    }
    pub fn impulse(&mut self, dv: f32) {
        if dv.is_finite() && dv.abs() > 1e-6 {
            self.velocity += dv;
            self.settled = false;
        }
    }
    pub(crate) fn step_deadband(&mut self, dt: f32, scale: f32) {
        if !self.settled {
            self.step(dt);
            if !self.settled
                && within_dpi_deadband(self.value, self.target, scale)
                && self.velocity.abs() <= 0.1
            {
                self.snap(self.target);
            }
        }
    }
    pub fn step(&mut self, dt_seconds: f32) -> f32 {
        if self.settled || !self.target.is_finite() {
            self.settled = true;
            return self.value;
        }
        if !self.value.is_finite() {
            self.snap(self.target);
            return self.value;
        }
        if !self.velocity.is_finite() {
            self.velocity = 0.0;
        }
        let dt = f64::from(clamp_dt(dt_seconds));
        if dt <= 0.0 {
            return self.value;
        }
        let omega = f64::from(fmin(self.params.omega, 0.5, 20.0));
        let zeta = f64::from(fclamp(self.params.zeta, 0.1, 2.5, 0.85));
        let (x0, v0) = (
            f64::from(self.value) - f64::from(self.target),
            f64::from(self.velocity),
        );

        let (nx, nv) = if (zeta - 1.0).abs() <= 0.0005 {
            if omega * dt >= Self::ASYMPTOTIC_CUTOFF {
                self.snap(self.target);
                return self.value;
            }
            let (decay, c) = ((-(omega * dt)).exp(), v0 + omega * x0);
            ((x0 + c * dt) * decay, (v0 - omega * c * dt) * decay)
        } else if zeta < 1.0 {
            let zw = zeta * omega;
            if zw * dt >= Self::ASYMPTOTIC_CUTOFF {
                self.snap(self.target);
                return self.value;
            }
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let (inv_wd, e, (s, c)) = (1.0 / wd, (-zw * dt).exp(), (wd * dt).sin_cos());
            let c2 = (v0 + zw * x0) * inv_wd;
            (
                e * (x0 * c + c2 * s),
                e * (v0 * c - (zw * v0 + omega * omega * x0) * inv_wd * s),
            )
        } else {
            let sq = (zeta * zeta - 1.0).sqrt();
            let (r1, r2) = (-omega * (zeta - sq), -omega * (zeta + sq));
            if -r1 * dt >= Self::ASYMPTOTIC_CUTOFF {
                self.snap(self.target);
                return self.value;
            }
            let (e1, e2, c2) = ((r1 * dt).exp(), (r2 * dt).exp(), (v0 - r1 * x0) / (r2 - r1));
            let c1 = x0 - c2;
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        };
        (self.value, self.velocity) = ((f64::from(self.target) + nx) as f32, nv as f32);
        let (pe, ve) = Self::tolerances(self.target);
        if (self.value - self.target).abs() < pe && self.velocity.abs() < ve {
            self.snap(self.target);
        }
        self.value
    }
    fn tolerances(target: f32) -> (f32, f32) {
        let s = 1.0_f32.max(target.abs());
        (5e-4 * s, 5e-3 * s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidSpring2D {
    pub x: LiquidSpring1D,
    pub y: LiquidSpring1D,
}
macro_rules! spring2d_ops {
    (const $($get:ident),*; mut $($set:ident($t:ty)),*;) => {
        $(pub const fn $get(&self) -> (f32, f32) { (self.x.$get(), self.y.$get()) })*
        $(pub fn $set(&mut self, x: $t, y: $t) { self.x.$set(x); self.y.$set(y); })*
    };
}
impl LiquidSpring2D {
    pub const fn new(ix: f32, iy: f32, p: SpringParams) -> Self {
        Self {
            x: LiquidSpring1D::new(ix, p),
            y: LiquidSpring1D::new(iy, p),
        }
    }
    pub const fn hover_wobble() -> Self {
        Self {
            x: LiquidSpring1D::new(1.0, HOVER_WOBBLE_X),
            y: LiquidSpring1D::new(1.0, HOVER_WOBBLE_Y),
        }
    }
    pub const fn is_settled(&self) -> bool {
        self.x.is_settled() && self.y.is_settled()
    }
    pub fn step(&mut self, dt: f32) -> (f32, f32) {
        (self.x.step(dt), self.y.step(dt))
    }
    spring2d_ops! {
        const value, velocity, target;
        mut set_target(f32), set_params(SpringParams), snap(f32), impulse(f32);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidMorphCurve {
    pub lead_power: f32,
    pub follow_power: f32,
    pub min_mid_radius_ratio: f32,
}
impl Default for LiquidMorphCurve {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl LiquidMorphCurve {
    pub const DEFAULT: Self = Self {
        lead_power: 1.0,
        follow_power: 1.0,
        min_mid_radius_ratio: 0.0,
    };
    motion_fns! {
        pub fn clamp_progress(p: f32) -> f32 { fclamp(p, 0.0, 1.0, 0.0) }
        pub fn interpolate_bounds_xywh(&self, p: f32, s: (f32, f32, f32, f32), e: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
            let t = Self::clamp_progress(p);
            let (l, top) = (s.0 + (e.0 - s.0) * t, s.1 + (e.1 - s.1) * t);
            let r = (s.0 + s.2.max(0.0)) + ((e.0 + e.2.max(0.0)) - (s.0 + s.2.max(0.0))) * t;
            let b = (s.1 + s.3.max(0.0)) + ((e.1 + e.3.max(0.0)) - (s.1 + s.3.max(0.0))) * t;
            (l, top, (r - l).max(0.0), (b - top).max(0.0))
        }
        pub fn corner_radius(&self, compact_r: f32, expanded_r: f32, p: f32) -> f32 {
            let (c, e) = (fmin(compact_r, 0.0, 0.0), fmin(expanded_r, 0.0, 0.0));
            c + (e - c) * Self::smoothstep(0.0, 1.0, Self::clamp_progress(p))
        }
        fn quad_win(p: f32, a: f32, b: f32) -> f32 { let t = ((Self::clamp_progress(p) - a) / (b - a)).clamp(0.0, 1.0); 1.0 - (1.0 - t) * (1.0 - t) }
        pub fn compact_opacity(&self, p: f32) -> f32 { 1.0 - Self::smoothstep(0.0, 0.34, Self::clamp_progress(p)) }
        pub fn shell_opacity(&self, p: f32) -> f32 { Self::smoothstep(0.0, 0.26, Self::clamp_progress(p)) }
        pub fn content_opacity(&self, p: f32) -> f32 { Self::quad_win(p, 0.20, 0.78) }
        pub fn station_content_opacity(&self, p: f32) -> f32 { Self::quad_win(p, 0.08, 0.82) }
        pub fn station_tab_opacity(&self, p: f32) -> f32 { 1.0 - Self::smoothstep(0.0, 0.28, Self::clamp_progress(p)) }
        pub fn station_shell_opacity(&self, p: f32) -> f32 { Self::smoothstep(0.0, 0.24, Self::clamp_progress(p)) }
        pub fn content_rise_px(&self, p: f32, travel_px: f32)
            -> f32 { let t = ((Self::clamp_progress(p) - 0.10) / 0.65).clamp(0.0, 1.0); (1.0 - Self::ease_out_cubic(t)) * travel_px }
        pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
            if !x.is_finite() || (edge1 - edge0).abs() < 1e-6 { return if x >= edge1 { 1.0 } else { 0.0 }; }
            let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
        pub fn ease_out_cubic(t: f32) -> f32 { let x = 1.0 - Self::clamp_progress(t); 1.0 - x * x * x }
    }
}

const OS_ANIMATION_CACHE_TTL_MS: u64 = 2_000;
static CACHED_OS_ANIM: AtomicBool = AtomicBool::new(true);
static CACHED_OS_ANIM_TS: AtomicU64 = AtomicU64::new(0);
static CACHED_GPUI_REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

motion_fns! {
    fn now_epoch_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }
    pub fn refresh_system_animation_cache() -> bool {
        let enabled = tuckpane_win32::registry::is_client_area_animation_enabled();
        CACHED_OS_ANIM.store(enabled, Ordering::Relaxed);
        CACHED_OS_ANIM_TS.store(now_epoch_ms(), Ordering::Relaxed);
        enabled
    }
    pub fn is_system_animation_enabled() -> bool {
        let (now, last) = (now_epoch_ms(), CACHED_OS_ANIM_TS.load(Ordering::Relaxed));
        if last == 0 || now.saturating_sub(last) >= OS_ANIMATION_CACHE_TTL_MS {
            refresh_system_animation_cache() } else { CACHED_OS_ANIM.load(Ordering::Relaxed) }
    }
    pub fn should_animate_for_settings(settings: &GlobalSettings) -> bool {
        !settings.reduce_motion && is_system_animation_enabled() && !CACHED_GPUI_REDUCE_MOTION.load(Ordering::Relaxed)
    }
    pub fn should_animate(controller: &AppController, _window: &Window) -> bool { should_animate_for_settings(controller.settings()) }
    pub fn should_animate_cx(controller: &AppController, cx: &App) -> bool {
        !cx.reduce_motion() && !controller.settings().reduce_motion && is_system_animation_enabled()
    }
    pub fn sync_gpui_reduce_motion_for_settings(settings: &GlobalSettings, cx: &mut App) {
        let reduce = settings.reduce_motion || !refresh_system_animation_cache();
        CACHED_GPUI_REDUCE_MOTION.store(reduce, Ordering::Relaxed);
        cx.set_reduce_motion(reduce);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn mech_energy(s: &LiquidSpring1D, omega: f64) -> f64 {
        let (x, v) = (
            f64::from(s.value()) - f64::from(s.target()),
            f64::from(s.velocity()),
        );
        0.5 * omega * omega * x * x + 0.5 * v * v
    }

    #[test]
    fn launch_confirms_immediately_then_settles_before_the_outline() {
        let sample = |t| LaunchPulseMotion::sample_at(LaunchStyle::PopLift, t, 48.0, false);
        let first = sample(0.0);
        assert!(
            first.ring_alpha > 0.4,
            "confirmation must be visible on the very first frame"
        );
        assert_eq!((first.scale, first.offset_y), (1.0, 0.0));
        let peak = sample(0.075);
        assert!((peak.scale - 1.055).abs() < 0.001);
        assert!((peak.offset_y + 1.8).abs() < 0.01);
        let landed = sample(0.211);
        assert_eq!((landed.scale, landed.offset_y), (1.0, 0.0));
        assert!(landed.ring_alpha > 0.0 && landed.ring_alpha < first.ring_alpha);
        assert_eq!(sample(0.311), LaunchPulseSample::REST);
        for ms in 0..310 {
            let t = ms as f32 * 0.001;
            let grid = sample(t);
            let row = LaunchPulseMotion::sample_at(LaunchStyle::CompactRow, t, 24.0, false);
            assert!(
                grid.scale >= 1.0 && grid.offset_y <= 0.0,
                "second press must not push down"
            );
            assert!((-0.9..=0.0).contains(&row.offset_y));
            assert!((1.0..=1.04).contains(&row.scale));
        }
    }

    proptest! {
        #[test]
        fn prop_spring_1d_lyapunov_energy_dissipates_and_settles_finitely(
            zeta in 0.25_f32..=2.0,
            omega in 4.0_f32..=60.0,
            init in -500.0_f32..=500.0,
            kick in -1000.0_f32..=1000.0,
            targets in prop::collection::vec(-500.0_f32..=500.0, 1..=4),
            dts in prop::collection::vec((1.0_f32 / 500.0)..=(1.0_f32 / 10.0), 4..=12),
        ) {
            let mut s = LiquidSpring1D::new(init, SpringParams::new(omega, zeta));
            s.impulse(kick);
            for (i, &tgt) in targets.iter().enumerate() {
                s.set_target(tgt);
                for &dt in &dts {
                    let v = s.step(dt);
                    prop_assert!(v.is_finite() && s.velocity().is_finite());
                }
                if i + 1 == targets.len() {
                    let mut prev_e = mech_energy(&s, f64::from(omega));
                    for step in 0..4000 {
                        if s.is_settled() { break; }
                        let dt = dts[step % dts.len()];
                        s.step(dt);
                        prop_assert!(s.value().is_finite() && s.velocity().is_finite());
                        let e = mech_energy(&s, f64::from(omega));
                        prop_assert!(e <= prev_e + 1e-2 * prev_e.max(1.0), "energy grew {prev_e} -> {e}");
                        prev_e = e;
                    }
                    prop_assert!(s.is_settled() && s.value() == tgt && s.velocity() == 0.0);
                }
            }
        }

        #[test]
        fn prop_lazy_clock_and_morph_curve_bounds(
            deltas_ms in prop::collection::vec(0u64..500u64, 1..12),
            p in prop_oneof![-2.0_f32..=3.0, Just(f32::NAN), Just(f32::INFINITY)],
            sx in -1000.0_f32..=1000.0, sy in -1000.0_f32..=1000.0, sw in 1.0_f32..=400.0, sh in 1.0_f32..=400.0,
            ex in -1000.0_f32..=1000.0, ey in -1000.0_f32..=1000.0, ew in 1.0_f32..=800.0, eh in 1.0_f32..=800.0,
        ) {
            let mut clk = LazyFrameClock::new();
            let mut t = Instant::now();
            prop_assert_eq!(clk.step_at(t), DT_INITIAL_SECS);
            prop_assert_eq!(clk.step_at(t), 0.0);
            let mut warmed = false;
            for ms in deltas_ms {
                t += Duration::from_millis(ms);
                let dt = clk.step_at(t);
                if ms == 0 {
                    prop_assert_eq!(dt, 0.0);
                } else if !warmed {
                    warmed = true;
                    prop_assert!((DT_MIN_SECS..=DT_FIRST_FRAME_MAX_SECS).contains(&dt));
                } else {
                    prop_assert!((DT_MIN_SECS..=DT_MAX_SECS).contains(&dt));
                }
            }
            clk.reset_if_settled(true);
            prop_assert!(!clk.is_anchored());

            let (l, top, w, h) = LiquidMorphCurve::DEFAULT.interpolate_bounds_xywh(p, (sx, sy, sw, sh), (ex, ey, ew, eh));
            let (ul, ut, ur, ub) = (sx.min(ex), sy.min(ey), (sx + sw).max(ex + ew), (sy + sh).max(ey + eh));
            prop_assert!(l >= ul - 1e-3 && top >= ut - 1e-3 && l + w <= ur + 1e-3 && top + h <= ub + 1e-3);
        }

        #[test]
        fn prop_launch_pulse_motion_bounds_invariants_and_zero_raf_settle(
            elapsed in 0.0_f32..=2.0, style_idx in 0usize..3, icon_px in 16.0_f32..=160.0,
            reduce_motion in any::<bool>(),
            step_dts in prop::collection::vec((1.0_f32 / 240.0)..=(1.0_f32 / 20.0), 1..=16),
        ) {
            let style = LaunchStyle::ALL[style_idx];
            let s = LaunchPulseMotion::sample_at(style, elapsed, icon_px, reduce_motion);
            prop_assert!(
                s.scale.is_finite() && s.offset_y.is_finite() &&
                    s.ring_alpha.is_finite() && s.card_flash.is_finite()
            );
            prop_assert!((0.85..=1.15).contains(&s.scale) && (0.0..=0.55).contains(&s.ring_alpha));
            prop_assert!((0.0..=0.12).contains(&s.card_flash));
            let max_lift = if style == LaunchStyle::CompactRow { 1.0 } else { 2.1 };
            prop_assert!((-max_lift..=0.0).contains(&s.offset_y));
            if elapsed >= style.duration_secs() || reduce_motion {
                prop_assert_eq!(s, LaunchPulseSample::REST);
            } else {
                prop_assert!(s.active);
            }
            let mut m = LaunchPulseMotion::new(style);
            m.restart(style, reduce_motion);
            let done = reduce_motion || (0..200).any(|i| {
                let smp = m.sample(icon_px, false);
                assert!((0.85..=1.15).contains(&smp.scale) && (0.0..=0.55).contains(&smp.ring_alpha));
                m.step(step_dts[i % step_dts.len()], false)
            });
            prop_assert!(done && !m.is_active() && m.sample(icon_px, false) == LaunchPulseSample::REST);
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
                prop_assert_eq!(LaunchPulseMotion::sample_at(style, bad, icon_px, false), LaunchPulseSample::REST);
            }
            let bad_sz = LaunchPulseMotion::sample_at(style, 0.1, f32::NAN, false);
            prop_assert!(bad_sz.scale.is_finite() && bad_sz.offset_y.is_finite());
        }
    }

    #[test]
    fn spring_2d_deadband_and_semantic_icon_contracts() {
        let mut w = LiquidSpring2D::hover_wobble();
        w.set_target(1.04, 1.04);
        let mut diff = 0.0_f32;
        for _ in 0..120 {
            let (x, y) = w.step(1.0 / 60.0);
            diff = diff.max((x - y).abs());
            if w.is_settled() {
                break;
            }
        }
        assert!(diff > 0.005 && w.is_settled() && w.value() == (1.04, 1.04));
        let (sx, sy) = volume_preserving_squash(0.6, 0.0, 0.15);
        assert!(sx > 1.0 && sx <= 1.15 && sy < 1.0 && sy > 0.85);
        let t0 = Instant::now();
        let mut m = SemanticIconMotion::new();
        let id = icon_motion_id("doc-pin");
        m.trigger(id, SemanticIconKind::Pop, t0);
        assert!(m.sample(id, t0 + Duration::from_millis(110), false).active);
        assert_eq!(
            m.sample(id, t0 + Duration::from_millis(110), true),
            SemanticIconSample::REST
        );
        assert!(!m.prune_expired(t0 + Duration::from_millis(230)));
        assert!(parse_frame_log_flag("true") && !parse_frame_log_flag("0"));
        assert!(within_dpi_deadband(
            100.0,
            100.0 + dpi_deadband_dip(2.0) * 0.5,
            2.0
        ));
        assert!(should_bypass_bulk_reflow(
            BULK_REFLOW_MAX_ITEMS + 1,
            10.0,
            400.0
        ));
        let eq = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let (f, smp) = (LaunchStyle::for_grid_kind, LaunchPulseMotion::sample_at);
        let [pl, oe, cr] = LaunchStyle::ALL;
        assert_eq!(f(WidgetItemKind::Folder), oe);
        assert_eq!(f(WidgetItemKind::Organizer), oe);
        assert_eq!(f(WidgetItemKind::Shortcut), pl);
        let (ex, rn) = (smp(oe, 0.075, 48.0, false), smp(cr, 0.075, 22.0, false));
        assert!(eq(ex.scale, 1.055) && eq(rn.scale, 1.032) && rn.offset_y > ex.offset_y);
        let mut pulse = LaunchPulseMotion::new(pl);
        pulse.restart_from_press(pl, 1.0, false);
        assert!(eq(pulse.sample(48.0, false).scale, 0.955));
        pulse.step(0.048, false);
        let mid = pulse.sample(36.0, false);
        pulse.restart(pl, false);
        let resumed = pulse.sample(36.0, false);
        assert!(eq(mid.scale, resumed.scale) && eq(mid.offset_y, resumed.offset_y));
    }
}
