//! Pure window geometry, 8-way resize hit-zones, smooth scroll, drag tilt,
//! transition canvas, station slide, Dock, and placement/snapshot layout math.

pub mod dock;
pub mod placement;
use crate::models::{GlobalSettings, OrganizerDockEdge};
use crate::{fin_clamp, fin_min, fin_pos};
pub use dock::*;
pub use placement::*;
use serde::{Deserialize, Serialize};
pub_structs! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct RectPx { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct PointPx { pub x: i32, pub y: i32 }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
    pub struct PointDip { pub x: f64, pub y: f64 }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
    pub struct Vec2 { pub x: f32, pub y: f32 }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
    pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct SmoothScrollState { pub current_offset: f64, pub target_offset: f64, pub velocity: f64, pub remainder: i32 }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct TransitionCanvasPlan {
        pub expanded_bounds: RectPx, pub compact_origin: RectPx, pub canvas_bounds: RectPx,
        pub is_union_needed: bool, pub expanded_offset_dip: Vec2, pub expanded_size_dip: Vec2,
        pub compact_offset_dip: Vec2, pub compact_size_dip: Vec2, pub compact_tile_size_dip: f32,
        pub compact_tile_offset_dip: Vec2, pub start_scale: Vec2, pub start_translation_dip: Vec3,
        pub compact_final_translation_dip: Vec3, pub expanded_center_point_dip: Vec3, pub compact_center_point_dip: Vec3,
    }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct StationTransitionFrame {
        pub clip_left: f64, pub clip_top: f64, pub clip_right: f64, pub clip_bottom: f64,
        pub translation_x: f64, pub translation_y: f64, pub opacity: f64,
    }
}
impl RectPx {
    getters! {
        pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self = Self { left, top, right, bottom };
        pub const fn from_xywh(left: i32, top: i32, width: i32, height: i32) -> Self = Self { left, top, right: left + width, bottom: top + height };
        pub const fn width(self) -> i32 = self.right - self.left;
        pub const fn height(self) -> i32 = self.bottom - self.top;
        pub const fn contains_point(self, pt: PointPx) -> bool = pt.x >= self.left && pt.x < self.right && pt.y >= self.top && pt.y < self.bottom;
        pub fn offset(self, dx: i32, dy: i32) -> Self = Self::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy);
        pub fn union(self, o: Self) -> Self = Self::new(self.left.min(o.left), self.top.min(o.top), self.right.max(o.right), self.bottom.max(o.bottom));
    }
}
impl PointPx {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}
impl PointDip {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn distance(self, o: Self) -> f64 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2)).sqrt()
    }
}
impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0 };
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    getters! {
        pub fn is_finite(self) -> bool = self.x.is_finite() && self.y.is_finite();
        pub fn distance_squared(self, o: Self) -> f32 = (self.x - o.x).powi(2) + (self.y - o.y).powi(2);
    }
}
impl Vec3 {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    pub const ONE: Self = Self::new(1.0, 1.0, 1.0);
    getters! {
        pub const fn new(x: f32, y: f32, z: f32) -> Self = Self { x, y, z };
        pub fn is_finite(self) -> bool = self.x.is_finite() && self.y.is_finite() && self.z.is_finite();
        pub fn length_squared(self) -> f32 = self.x * self.x + self.y * self.y + self.z * self.z;
        pub fn dot(self, o: Self) -> f32 = self.x * o.x + self.y * o.y + self.z * o.z;
        pub fn distance_squared(self, o: Self) -> f32 = (self - o).length_squared();
    }
    pub fn normalize(self) -> Self {
        let len = self.length_squared().sqrt();
        if len > 0.0 && len.is_finite() {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            Self::ZERO
        }
    }
}
macro_rules! impl_vec_ops {
    ($($t:ident { $($f:ident),+ };)*) => {$(
        impl std::ops::Add for $t { type Output = Self; fn add(self, r: Self) -> Self { Self { $($f: self.$f + r.$f),+ } } }
        impl std::ops::Sub for $t { type Output = Self; fn sub(self, r: Self) -> Self { Self { $($f: self.$f - r.$f),+ } } }
        impl std::ops::Mul<f32> for $t { type Output = Self; fn mul(self, s: f32) -> Self { Self { $($f: self.$f * s),+ } } }
    )*};
}
impl_vec_ops!(Vec2 { x, y }; Vec3 { x, y, z };);
bitflags_u8!(CanvasResizeEdge {
    NONE = 0, LEFT = 1 << 0, TOP = 1 << 1, RIGHT = 1 << 2, BOTTOM = 1 << 3,
    TOP_LEFT = (1 << 0) | (1 << 1), TOP_RIGHT = (1 << 2) | (1 << 1),
    BOTTOM_LEFT = (1 << 0) | (1 << 3), BOTTOM_RIGHT = (1 << 2) | (1 << 3),
});
impl CanvasResizeEdge {
    pub const fn is_corner(self) -> bool {
        (self.contains(Self::LEFT) || self.contains(Self::RIGHT))
            && (self.contains(Self::TOP) || self.contains(Self::BOTTOM))
    }
}
pub struct CanvasResizeHitZones;
impl CanvasResizeHitZones {
    pub const PANEL_OUTER_TOP_MARGIN_DIP: f64 = 10.0;
    pub const PANEL_EDGE_THICKNESS_DIP: f64 = 8.0;
    pub const PANEL_COMPACT_LEFT_THICKNESS_DIP: f64 = 7.0;
    pub const PANEL_OUTER_RIM_PRIORITY_DIP: f64 = 8.0;
    pub const PANEL_CORNER_REACH_DIP: f64 = 18.0;
    pub const PANEL_CORNER_ARC_REACH_DIP: f64 = 15.0;
    pub fn hit_test_panel(
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        compact_list: bool,
        panel_top_dip: f64,
    ) -> CanvasResizeEdge {
        if w <= 0.0 || h <= 0.0 {
            return CanvasResizeEdge::NONE;
        }
        let pt = fin_clamp(panel_top_dip, 0.0, h, 0.0);
        if x < 0.0 || x > w || y < (pt - Self::PANEL_OUTER_TOP_MARGIN_DIP).max(0.0) || y > h {
            return CanvasResizeEdge::NONE;
        }
        let cap = (w / 3.0).min((h - pt).max(1.0) / 3.0);
        let (c, a, t) = (
            Self::PANEL_CORNER_REACH_DIP.min(cap),
            Self::PANEL_CORNER_ARC_REACH_DIP.min(cap),
            Self::PANEL_EDGE_THICKNESS_DIP,
        );
        let lm = if compact_list {
            Self::PANEL_COMPACT_LEFT_THICKNESS_DIP
        } else {
            t
        };
        let h_edge = |v: CanvasResizeEdge| {
            if x <= c {
                v | CanvasResizeEdge::LEFT
            } else if x >= w - c {
                v | CanvasResizeEdge::RIGHT
            } else {
                v
            }
        };
        let v_edge = |he: CanvasResizeEdge| {
            if y <= pt + c {
                he | CanvasResizeEdge::TOP
            } else if y >= h - c {
                he | CanvasResizeEdge::BOTTOM
            } else {
                he
            }
        };
        if y <= (pt + t).min(h) {
            h_edge(CanvasResizeEdge::TOP)
        } else if y >= (h - t).max(pt) {
            h_edge(CanvasResizeEdge::BOTTOM)
        } else if x <= lm {
            v_edge(CanvasResizeEdge::LEFT)
        } else if x >= (w - t).max(0.0) {
            v_edge(CanvasResizeEdge::RIGHT)
        } else if !compact_list && (y <= pt + a || y >= h - a) {
            let v = if y <= pt + a {
                CanvasResizeEdge::TOP
            } else {
                CanvasResizeEdge::BOTTOM
            };
            if x <= a {
                v | CanvasResizeEdge::LEFT
            } else if x >= w - a {
                v | CanvasResizeEdge::RIGHT
            } else {
                CanvasResizeEdge::NONE
            }
        } else {
            CanvasResizeEdge::NONE
        }
    }
    pub fn hit_test_station(
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        dock_edge: OrganizerDockEdge,
    ) -> CanvasResizeEdge {
        if w <= 0.0 || h <= 0.0 || x < 0.0 || x > w || y < 0.0 || y > h {
            return CanvasResizeEdge::NONE;
        }
        let (al, ar, at, ab) = (
            dock_edge != OrganizerDockEdge::Left,
            dock_edge != OrganizerDockEdge::Right,
            dock_edge != OrganizerDockEdge::Top,
            dock_edge != OrganizerDockEdge::Bottom,
        );
        let (t, cap) = (Self::PANEL_EDGE_THICKNESS_DIP, (w / 3.0).min(h / 3.0));
        let (c, a) = (
            Self::PANEL_CORNER_REACH_DIP.min(cap),
            Self::PANEL_CORNER_ARC_REACH_DIP.min(cap),
        );
        let (ol, or, ot, ob) = (
            al && x <= t,
            ar && x >= (w - t).max(0.0),
            at && y <= t,
            ab && y >= (h - t).max(0.0),
        );
        for (ok, edge, hit) in [
            (
                at && al,
                CanvasResizeEdge::TOP_LEFT,
                (ot && x <= c) || (ol && y <= c) || (x <= a && y <= a),
            ),
            (
                at && ar,
                CanvasResizeEdge::TOP_RIGHT,
                (ot && x >= w - c) || (or && y <= c) || (x >= w - a && y <= a),
            ),
            (
                ab && al,
                CanvasResizeEdge::BOTTOM_LEFT,
                (ob && x <= c) || (ol && y >= h - c) || (x <= a && y >= h - a),
            ),
            (
                ab && ar,
                CanvasResizeEdge::BOTTOM_RIGHT,
                (ob && x >= w - c) || (or && y >= h - c) || (x >= w - a && y >= h - a),
            ),
            (true, CanvasResizeEdge::TOP, ot),
            (true, CanvasResizeEdge::BOTTOM, ob),
            (true, CanvasResizeEdge::LEFT, ol),
            (true, CanvasResizeEdge::RIGHT, or),
        ] {
            if ok && hit {
                return edge;
            }
        }
        CanvasResizeEdge::NONE
    }
}
pub struct OrganizerContentScale;
impl OrganizerContentScale {
    pub fn normalize(scale: f64) -> f64 {
        fin_clamp(scale, 0.1, 4.0, 1.0)
    }
    pub fn compact_left_inset(side_inset: f64, item_scale: f64) -> f64 {
        (side_inset * 2.0 + 8.0 * item_scale) * (2.0 / 3.0) - 4.0 * item_scale
    }
}
pub struct CrossWindowDragMath;
impl CrossWindowDragMath {
    pub fn compute_velocity_tilt_target_deg(velocity_x_px_per_sec: f32, dpi_scale: f64) -> f32 {
        if !velocity_x_px_per_sec.is_finite() {
            return 0.0;
        }
        let vel = (f64::from(velocity_x_px_per_sec) / fin_min(dpi_scale, 1.0, 1.0)) as f32;
        if vel.is_finite() {
            (vel / 240.0).clamp(-8.5, 8.5)
        } else {
            0.0
        }
    }
}
impl SmoothScrollState {
    pub const EMPTY: Self = Self {
        current_offset: 0.0,
        target_offset: 0.0,
        velocity: 0.0,
        remainder: 0,
    };
}
pub struct OrganizerScrollMath;
impl OrganizerScrollMath {
    pub const RESPONSE_SECONDS: f64 = 0.10;
    pub const WHEEL_DELTA_PER_LINE: i32 = 120;
    pub fn consume_wheel_delta(
        state: SmoothScrollState,
        delta: i32,
        row_extent: f64,
        scrollable: f64,
    ) -> SmoothScrollState {
        let s = clamp_scroll(state, scrollable);
        if !row_extent.is_finite() || row_extent <= 0.0 {
            return SmoothScrollState { remainder: 0, ..s };
        }
        let (total, d) = (
            i64::from(s.remainder) + i64::from(delta),
            i64::from(Self::WHEEL_DELTA_PER_LINE),
        );
        clamp_scroll(
            SmoothScrollState {
                target_offset: s.target_offset - f64::from((total / d) as i32) * row_extent,
                remainder: (total % d) as i32,
                ..s
            },
            scrollable,
        )
    }
    pub fn step(
        state: SmoothScrollState,
        dt_secs: f64,
        scrollable: f64,
        reduce_motion: bool,
    ) -> SmoothScrollState {
        let s = clamp_scroll(state, scrollable);
        let snap = |st: SmoothScrollState| SmoothScrollState {
            current_offset: st.target_offset,
            velocity: 0.0,
            ..st
        };
        let max = fin_min(scrollable, 0.0, 0.0);
        if reduce_motion || !dt_secs.is_finite() || dt_secs <= 0.0 || max <= 0.0 {
            return snap(s);
        }
        let (dt, omega) = (dt_secs.clamp(0.0, 0.1), 2.0 / Self::RESPONSE_SECONDS);
        if omega * dt >= 50.0 {
            return snap(s);
        }
        let disp = s.current_offset - s.target_offset;
        let h = s.velocity + omega * disp;
        let decay = (-omega * dt).exp();
        let (cur, vel) = (
            s.target_offset + (disp + h * dt) * decay,
            (s.velocity - omega * h * dt) * decay,
        );
        let stop = (cur <= 0.0 && s.target_offset <= 0.0 && vel <= 0.0)
            || (cur >= max && s.target_offset >= max && vel >= 0.0)
            || ((cur - s.target_offset).abs() < 0.05 && vel.abs() < 0.5);
        if stop {
            snap(s)
        } else {
            clamp_scroll(
                SmoothScrollState {
                    current_offset: cur,
                    velocity: vel,
                    ..s
                },
                scrollable,
            )
        }
    }
}
fn clamp_scroll(st: SmoothScrollState, scrollable: f64) -> SmoothScrollState {
    let max = fin_min(scrollable, 0.0, 0.0);
    if max <= 0.0 {
        return SmoothScrollState {
            current_offset: 0.0,
            target_offset: 0.0,
            velocity: 0.0,
            remainder: st.remainder,
        };
    }
    let cur = fin_clamp(st.current_offset, 0.0, max, 0.0);
    let tgt = fin_clamp(st.target_offset, 0.0, max, cur);
    let mut vel = if st.velocity.is_finite() {
        st.velocity
    } else {
        0.0
    };
    if (cur <= 0.0 && tgt <= 0.0 && vel < 0.0) || (cur >= max && tgt >= max && vel > 0.0) {
        vel = 0.0;
    }
    SmoothScrollState {
        current_offset: cur,
        target_offset: tgt,
        velocity: vel,
        remainder: st.remainder.clamp(-119, 119),
    }
}
pub struct TransitionCanvasMath;
impl TransitionCanvasMath {
    /// Transparent room for the maximum spring excursion. Padding is rounded only
    /// once, in physical pixels. Both endpoint origins stay fixed on the desktop.
    pub const REBOUND_DIP: f32 = 6.;
    pub fn drawer(
        exp: RectPx,
        cmp: RectPx,
        scale: f64,
        tile: f64,
        width: f64,
        height: f64,
        center: Vec2,
    ) -> TransitionCanvasPlan {
        let sc = fin_pos(scale, 1.);
        let mut plan = Self::create_with_tile_center(exp, cmp, sc, tile, width, height, center);
        let pad = (f64::from(Self::REBOUND_DIP) * sc).ceil() as i32;
        let delta = (f64::from(pad) / sc) as f32;
        let r = plan.canvas_bounds;
        plan.canvas_bounds = RectPx::new(r.left - pad, r.top - pad, r.right + pad, r.bottom + pad);
        plan.is_union_needed = true;
        for point in [
            &mut plan.compact_offset_dip,
            &mut plan.compact_tile_offset_dip,
            &mut plan.expanded_offset_dip,
        ] {
            point.x += delta;
            point.y += delta;
        }
        plan
    }

    pub const MINIMUM_START_SCALE: f64 = 0.04;
    pub const MAXIMUM_START_SCALE: f64 = 1.0;
    pub fn create(
        exp: RectPx,
        cmp: RectPx,
        sc: f64,
        ts: f64,
        cw: f64,
        ch: f64,
    ) -> TransitionCanvasPlan {
        let (ts, cw) = (ts.max(1.0), cw.max(1.0));
        let tc = Vec2::new((cw * 0.5) as f32, (ts * 0.5) as f32);
        Self::create_with_tile_center(exp, cmp, sc, ts, cw, ch.max(1.0), tc)
    }
    pub fn create_with_tile_center(
        exp: RectPx,
        cmp: RectPx,
        sc_in: f64,
        ts_in: f64,
        cw_in: f64,
        ch_in: f64,
        tc_in: Vec2,
    ) -> TransitionCanvasPlan {
        let (sc, canvas) = (fin_pos(sc_in, 1.0), exp.union(cmp));
        let dip = |px: i32| (f64::from(px) / sc).max(1.0);
        let (ew, eh, ccw, cch) = (
            dip(exp.width()),
            dip(exp.height()),
            dip(canvas.width()),
            dip(canvas.height()),
        );
        let ts = fin_pos(ts_in, 1.0).max(1.0).min(ccw.min(cch));
        let (cw, ch) = (fin_pos(cw_in, 1.0).max(1.0), fin_pos(ch_in, 1.0).max(1.0));
        let lcx = if tc_in.x.is_finite() {
            f64::from(tc_in.x)
        } else {
            cw * 0.5
        };
        let lcy = if tc_in.y.is_finite() {
            f64::from(tc_in.y)
        } else {
            ch * 0.5
        };
        let off = |r: RectPx| {
            Vec2::new(
                (f64::from(r.left - canvas.left) / sc) as f32,
                (f64::from(r.top - canvas.top) / sc) as f32,
            )
        };
        let (eo, co) = (off(exp), off(cmp));
        let tx = (f64::from(co.x) + lcx - ts * 0.5).clamp(0.0, (ccw - ts).max(0.0));
        let ty = (f64::from(co.y) + lcy - ts * 0.5).clamp(0.0, (cch - ts).max(0.0));
        let cs = |r: f64| r.clamp(Self::MINIMUM_START_SCALE, Self::MAXIMUM_START_SCALE) as f32;
        TransitionCanvasPlan {
            expanded_bounds: exp,
            compact_origin: cmp,
            canvas_bounds: canvas,
            is_union_needed: canvas != exp,
            expanded_offset_dip: eo,
            expanded_size_dip: Vec2::new(ew as f32, eh as f32),
            compact_offset_dip: co,
            compact_size_dip: Vec2::new(cw as f32, ch as f32),
            compact_tile_size_dip: ts as f32,
            compact_tile_offset_dip: Vec2::new(tx as f32, ty as f32),
            start_scale: Vec2::new(cs(ts / ew), cs(ts / eh)),
            start_translation_dip: Vec3::new(
                (tx + ts * 0.5 - (f64::from(eo.x) + ew * 0.5)) as f32,
                (ty + ts * 0.5 - (f64::from(eo.y) + eh * 0.5)) as f32,
                0.0,
            ),
            compact_final_translation_dip: Vec3::new(
                (f64::from(co.x) + cw * 0.5 - ccw * 0.5) as f32,
                (f64::from(co.y) + ch * 0.5 - cch * 0.5) as f32,
                0.0,
            ),
            expanded_center_point_dip: Vec3::new((ew * 0.5) as f32, (eh * 0.5) as f32, 0.0),
            compact_center_point_dip: Vec3::new(lcx as f32, lcy as f32, 0.0),
        }
    }
}
impl StationTransitionFrame {
    getters! {
        pub fn clip_width(&self) -> f64 = (self.clip_right - self.clip_left).max(0.0);
        pub fn clip_height(&self) -> f64 = (self.clip_bottom - self.clip_top).max(0.0);
        pub fn reveal_rect(&self) -> HoverRect = HoverRect::new(self.clip_left as f32, self.clip_top as f32, self.clip_width() as f32, self.clip_height() as f32);
    }
}
pub struct StationTransitionMath;
impl StationTransitionMath {
    pub const CONTENT_TRAVEL_DIP: f64 = 20.0;
    pub const EDGE_TAB_THICKNESS_DIP: f64 = 14.0;
    pub const EDGE_TAB_LENGTH_DIP: f64 = 148.0;
    pub fn get_frame(
        edge: OrganizerDockEdge,
        w: f64,
        h: f64,
        p: f64,
        min_r: f64,
        reduced: bool,
    ) -> StationTransitionFrame {
        let (w, h, p) = (
            fin_min(w, 1.0, 1.0),
            fin_min(h, 1.0, 1.0),
            fin_clamp(p, 0.0, 1.0, 0.0),
        );
        let (cl, ct, cr, cb, tx, ty) = if reduced {
            (0.0, 0.0, w, h, 0.0, 0.0)
        } else {
            let full = if matches!(edge, OrganizerDockEdge::Left | OrganizerDockEdge::Right) {
                w
            } else {
                h
            };
            let mr = fin_clamp(min_r, 0.0, full, 0.0);
            let (rev, tr) = (mr + (full - mr) * p, Self::CONTENT_TRAVEL_DIP * (1.0 - p));
            match edge {
                OrganizerDockEdge::Left => (0.0, 0.0, rev, h, -tr, 0.0),
                OrganizerDockEdge::Top => (0.0, 0.0, w, rev, 0.0, -tr),
                OrganizerDockEdge::Right => (w - rev, 0.0, w, h, tr, 0.0),
                OrganizerDockEdge::Bottom => (0.0, h - rev, w, h, 0.0, tr),
            }
        };
        StationTransitionFrame {
            clip_left: cl,
            clip_top: ct,
            clip_right: cr,
            clip_bottom: cb,
            translation_x: tx,
            translation_y: ty,
            opacity: p,
        }
    }
    pub fn is_pointer_in_activation_band(
        edge: OrganizerDockEdge,
        w: RectPx,
        t: RectPx,
        pt: PointPx,
        dist_dip: i32,
        sc: f64,
    ) -> bool {
        let d = GlobalSettings::normalize_station_activation_distance_dip(dist_dip);
        let b = ((f64::from(d) * fin_pos(sc, 1.0)).round() as i32).max(1);
        let (l, tp, r, bt) = match edge {
            OrganizerDockEdge::Left => (
                w.left.min(t.left),
                (t.top - b).max(w.top),
                (w.left + b.max(t.width())).max(t.right).min(w.right),
                (t.bottom + b).min(w.bottom),
            ),
            OrganizerDockEdge::Right => (
                (w.right - b.max(t.width())).min(t.left).max(w.left),
                (t.top - b).max(w.top),
                w.right.max(t.right),
                (t.bottom + b).min(w.bottom),
            ),
            OrganizerDockEdge::Top => (
                (t.left - b).max(w.left),
                w.top.min(t.top),
                (t.right + b).min(w.right),
                (w.top + b.max(t.height())).max(t.bottom).min(w.bottom),
            ),
            OrganizerDockEdge::Bottom => (
                (t.left - b).max(w.left),
                (w.bottom - b.max(t.height())).min(t.top).max(w.top),
                (t.right + b).min(w.right),
                w.bottom.max(t.bottom),
            ),
        };
        pt.x >= l && pt.x <= r.max(l) && pt.y >= tp && pt.y <= bt.max(tp)
    }
}
