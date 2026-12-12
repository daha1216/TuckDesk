//! Sparse free-grid slot map, iOS fluid reorder engine, analytical springs, and multi-selection.

pub mod reorder;
pub mod slot_map;
use crate::layout::{PointPx, RectPx, Vec3};
use crate::{fin_clamp, fin_min};
pub use reorder::*;
pub use slot_map::*;
use std::collections::HashSet;
use std::f64::consts::PI;
pub struct ItemMotionMath;
enum Coeffs {
    Done,
    Critical(f64, f64, f64),
    Under(f64, f64, f64, f64, f64, f64),
    Over(f64, f64, f64, f64, f64),
}
impl Coeffs {
    const CUTOFF: f64 = 50.0;
    fn new(dt: f64, omega: f64, zeta: f64) -> Self {
        if (zeta - 1.0).abs() < 0.001 {
            let wdt = omega * dt;
            if wdt >= Self::CUTOFF {
                Self::Done
            } else {
                Self::Critical(dt, omega, (-wdt).exp())
            }
        } else if zeta < 1.0 {
            let zw = zeta * omega;
            if zw * dt >= Self::CUTOFF {
                return Self::Done;
            }
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let (s, c) = (wd * dt).sin_cos();
            Self::Under(zw, omega * omega, 1.0 / wd, (-zw * dt).exp(), c, s)
        } else {
            let sq = (zeta * zeta - 1.0).sqrt();
            let (r1, r2) = (-omega * (zeta - sq), -omega * (zeta + sq));
            if -r1 * dt >= Self::CUTOFF {
                return Self::Done;
            }
            Self::Over(r1, r2, (r1 * dt).exp(), (r2 * dt).exp(), 1.0 / (r2 - r1))
        }
    }
    fn apply(&self, val: &mut f32, vel: &mut f32, tgt: f32) {
        let (x0, v0) = (f64::from(*val) - f64::from(tgt), f64::from(*vel));
        let (nx, nv) = match *self {
            Self::Done => return (*val, *vel) = (tgt, 0.0),
            Self::Critical(dt, w, d) => {
                let c = v0 + w * x0;
                ((x0 + c * dt) * d, (v0 - w * c * dt) * d)
            }
            Self::Under(zw, w2, iwd, e, c, s) => {
                let c2 = (v0 + zw * x0) * iwd;
                (
                    e * (x0 * c + c2 * s),
                    e * (v0 * c - (zw * v0 + w2 * x0) * iwd * s),
                )
            }
            Self::Over(r1, r2, e1, e2, id) => {
                let c2 = (v0 - r1 * x0) * id;
                let c1 = x0 - c2;
                (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
            }
        };
        (*val, *vel) = ((f64::from(tgt) + nx) as f32, nv as f32);
    }
}
impl ItemMotionMath {
    pub const DEFAULT_IOS_RESPONSE_SECONDS: f64 = 0.28;
    pub const DEFAULT_IOS_DAMPING_FRACTION: f64 = 0.84;
    pub fn step_critical_spring(
        val: &mut Vec3,
        vel: &mut Vec3,
        tgt: Vec3,
        dt: f64,
        resp: f64,
        pos_sq: f32,
        vel_sq: f32,
    ) -> bool {
        step_v3(
            val,
            vel,
            tgt,
            dt,
            fin_min(resp, 0.02, 0.14),
            1.0,
            pos_sq,
            vel_sq,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn step_ios_spring(
        val: &mut Vec3,
        vel: &mut Vec3,
        tgt: Vec3,
        dt: f64,
        resp: f64,
        damp: f64,
        pos_sq: f32,
        vel_sq: f32,
    ) -> bool {
        let r = fin_min(resp, 0.05, Self::DEFAULT_IOS_RESPONSE_SECONDS);
        let z = fin_clamp(damp, 0.45, 1.2, Self::DEFAULT_IOS_DAMPING_FRACTION);
        step_v3(val, vel, tgt, dt, r, z, pos_sq, vel_sq)
    }
}
#[allow(clippy::too_many_arguments)]
fn step_v3(
    val: &mut Vec3,
    vel: &mut Vec3,
    tgt: Vec3,
    dt: f64,
    resp: f64,
    zeta: f64,
    pos_sq: f32,
    vel_sq: f32,
) -> bool {
    if !tgt.is_finite() {
        return true;
    }
    if !val.is_finite() {
        (*val, *vel) = (tgt, Vec3::ZERO);
        return true;
    }
    if !vel.is_finite() {
        *vel = Vec3::ZERO;
    }
    let scale = 1.0_f32.max(tgt.x.abs().max(tgt.y.abs()).max(tgt.z.abs()));
    let psq = if pos_sq.is_finite() {
        pos_sq.max(1e-10)
    } else {
        1e-6
    }
    .max((1e-5 * scale).powi(2));
    let vsq = if vel_sq.is_finite() {
        vel_sq.max(1e-8)
    } else {
        1e-4
    }
    .max((1e-4 * scale).powi(2));
    let ok = |v: Vec3, u: Vec3| v.distance_squared(tgt) < psq && u.length_squared() < vsq;
    if !dt.is_finite() || dt <= 0.0 {
        return ok(*val, *vel);
    }
    let c = Coeffs::new(dt, 2.0 * PI / resp, zeta);
    if matches!(c, Coeffs::Done) {
        (*val, *vel) = (tgt, Vec3::ZERO);
        return true;
    }
    c.apply(&mut val.x, &mut vel.x, tgt.x);
    c.apply(&mut val.y, &mut vel.y, tgt.y);
    c.apply(&mut val.z, &mut vel.z, tgt.z);
    if !ok(*val, *vel) {
        return false;
    }
    (*val, *vel) = (tgt, Vec3::ZERO);
    true
}
pub_structs! {
    #[derive(Debug, Default, Clone)]
    pub struct ItemSelectionModel { selected: HashSet<String>, anchor_index: Option<usize> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MarqueeTargetRect<TId> { pub id: TId, pub bounds: RectPx }
}
impl ItemSelectionModel {
    getters! {
        pub fn count(&self) -> usize = self.selected.len();
        pub fn has_selection(&self) -> bool = !self.selected.is_empty();
        pub fn anchor_index(&self) -> Option<usize> = self.anchor_index;
        pub fn contains(&self, name: &str) -> bool = !name.is_empty() && self.selected.contains(&name.to_ascii_lowercase());
        pub fn snapshot(&self) -> Vec<String> = self.selected.iter().cloned().collect();
    }
    pub fn ordered_selection(&self, visible: &[String]) -> Vec<String> {
        if self.selected.is_empty() {
            return Vec::new();
        }
        visible
            .iter()
            .filter(|n| self.contains(n))
            .cloned()
            .collect()
    }
    pub fn clear(&mut self) -> bool {
        let had = !self.selected.is_empty() || self.anchor_index.is_some();
        self.selected.clear();
        self.anchor_index = None;
        had
    }
    pub fn select_single(&mut self, name: &str, index: usize) {
        self.selected.clear();
        if !name.is_empty() {
            self.selected.insert(name.to_ascii_lowercase());
        }
        self.anchor_index = Some(index);
    }
    pub fn handle_click(&mut self, visible: &[String], index: usize, ctrl: bool, shift: bool) {
        if index >= visible.len() {
            if !ctrl {
                self.clear();
            }
            return;
        }
        let tgt = &visible[index];
        if shift && let Some(a) = self.anchor_index.filter(|&a| a < visible.len()) {
            if !ctrl {
                self.selected.clear();
            }
            self.selected.extend(
                visible[a.min(index)..=a.max(index)]
                    .iter()
                    .map(|n| n.to_ascii_lowercase()),
            );
        } else if ctrl {
            let l = tgt.to_ascii_lowercase();
            if !self.selected.remove(&l) {
                self.selected.insert(l);
            }
            self.anchor_index = Some(index);
        } else {
            self.select_single(tgt, index);
        }
    }
    pub fn apply_marquee(&mut self, hits: &[String], ctrl: bool, baseline: Option<&[String]>) {
        self.selected.clear();
        if ctrl && let Some(base) = baseline {
            self.selected
                .extend(base.iter().map(|s| s.to_ascii_lowercase()));
            for h in hits {
                let l = h.to_ascii_lowercase();
                if !self.selected.insert(l.clone()) {
                    self.selected.remove(&l);
                }
            }
        } else {
            self.selected
                .extend(hits.iter().map(|s| s.to_ascii_lowercase()));
        }
    }
    pub fn select_all(&mut self, visible: &[String]) {
        self.selected.clear();
        self.selected
            .extend(visible.iter().map(|s| s.to_ascii_lowercase()));
        self.anchor_index = (!visible.is_empty()).then_some(0);
    }
    pub fn prune(&mut self, valid: &[String]) -> bool {
        if self.selected.is_empty() {
            return false;
        }
        let set: HashSet<String> = valid.iter().map(|n| n.to_ascii_lowercase()).collect();
        let before = self.selected.len();
        self.selected.retain(|n| set.contains(n));
        if self.selected.is_empty() {
            self.anchor_index = None;
        }
        self.selected.len() != before
    }
}
pub struct MarqueeSelectionMath;
impl MarqueeSelectionMath {
    pub const ACTIVATION_THRESHOLD_DIP: f64 = 6.0;
    pub fn is_marquee_active(a: PointPx, b: PointPx, scale: f64) -> bool {
        let th = (Self::ACTIVATION_THRESHOLD_DIP * scale.max(1.0)).max(4.0);
        f64::from(b.x - a.x).powi(2) + f64::from(b.y - a.y).powi(2) >= th * th
    }
    pub const fn normalize_rect(a: PointPx, b: PointPx) -> RectPx {
        RectPx::new(
            if a.x < b.x { a.x } else { b.x },
            if a.y < b.y { a.y } else { b.y },
            if a.x > b.x { a.x } else { b.x },
            if a.y > b.y { a.y } else { b.y },
        )
    }
    pub const fn intersects(a: RectPx, b: RectPx) -> bool {
        a.width() > 0
            && a.height() > 0
            && b.width() > 0
            && b.height() > 0
            && a.left < b.right
            && a.right > b.left
            && a.top < b.bottom
            && a.bottom > b.top
    }
    pub fn find_intersecting_ids<TId: Clone>(
        m: RectPx,
        targets: &[MarqueeTargetRect<TId>],
    ) -> Vec<TId> {
        if m.width() <= 0 || m.height() <= 0 {
            return Vec::new();
        }
        targets
            .iter()
            .filter(|t| Self::intersects(m, t.bounds))
            .map(|t| t.id.clone())
            .collect()
    }
}
