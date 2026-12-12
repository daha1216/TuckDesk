//! Expanded content views: sparse iOS-style `IconGrid` (free-grid slots, analytical springs,
//! rubber-band marquee, velocity tilt, 2-line UTF-8 labels) and dense `CompactList` (hover wave,
//! sliding highlight pill, drag insertion bar, two-tone filenames, `>250 DIP` `tnum` metadata).

use super::flight::{Entrance, FlightLayer};
use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::ElementExt as _;
use gpui_kit::{
    AnyElement as El, Bounds, Div, FontWeight, HighlightStyle, Hsla, InteractiveElement as _,
    IntoElement, LineCap, LineJoin, MouseButton, MouseDownEvent as MDown, MouseMoveEvent as MMove,
    ParentElement as _, PathBuilder, PathStyle, Pixels, Size, StatefulInteractiveElement as _,
    StrokeOptions, Styled as _, StyledText, Window as W, canvas, div, point, px,
};
use tuckpane_core::grid::{
    FreeGridReorderEngine, FreeGridSlotMap, ItemMotionMath, ItemSelectionModel,
    MarqueeSelectionMath, MarqueeTargetRect, ReorderTargetKind,
};
use tuckpane_core::layout::{
    CrossWindowDragMath, HoverWaveMotion, OrganizerContentScale, OrganizerHoverWave, PointDip,
    PointPx, RectPx, Vec2, Vec3,
};
use tuckpane_core::models::{
    AppLanguage as Lang, OrganizerDefinition as Or, OrganizerPlacementMode as P,
    ThemeBackgroundMode as TBM, WidgetItem as WI, WidgetItemKind as WK,
};

use crate::controller::{DocPreviewMeta, FileQuickMeta};
use crate::motion::{
    DRAG_SPRING, LaunchPulseMotion, LaunchPulseSample, LaunchStyle, LazyFrameClock, LiquidSpring1D,
    LiquidSpring2D, PRESS_SPRING, QUICK_UI_CLOSE_SPRING, QUICK_UI_SPRING, SNAPPY_PILL_SPRING,
    SpringParams, compute_lifted_settle_offset, dpi_deadband_dip, linear_exit_opacity,
    should_bypass_bulk_reflow, within_dpi_deadband, within_dpi_deadband_2d,
};
use crate::organizer::OrganizerWindowView as V;
use crate::organizer::expanded::grid_dimension_bounds;
use crate::organizer::shared::{
    BoundsSlot, ItemVisualData, OrgUiExt as _, Pt, ViewCx as Cx, b_a, bind_rmb, center_box,
    collect_item_visual, empty_drawer, icon_el, item_visual, on_item_clicks, on_lmb_up, pick,
    row_center, set_sp, shadow1, sl_a, snap_deadband, step_sp, step_sp2d, tr_bg, uid, w_a,
};
use crate::theme::{
    ResolvedSurfaceColors as SC, TuckPaneThemeTokens as Tk, mix_premultiplied_srgb, rgba_u8,
    tabular_numerals,
};
use crate::widgets::split_filename_stem_and_ext;

type St<'a> = (&'a SC, &'a Tk);
type OrigMap = HashMap<String, (PointDip, Vec3)>;
type OM = OrigMap;
type SlMap = HashMap<String, i32>;
type SlPair<'a> = (&'a [i32], &'a [i32]);
type GDrag = IconGridDragState;
type Iv = ItemVisualData;
type OpD<'a> = Option<&'a DocPreviewMeta>;
type OpQ<'a> = Option<&'a FileQuickMeta>;
type Mg = (bool, f64);
type GM = IconGridMetrics;
type LM = CompactListMetrics;
type F2 = (f32, f32);
type B3 = (bool, bool, bool);
type Eng = FreeGridReorderEngine;
type Lp = LaunchPulseSample;
type LpMap = HashMap<String, LaunchPulseMotion>;

const VELOCITY_TILT_SPRING: SpringParams = SpringParams::new(24.0, 0.72);
const MAX_VELOCITY_TILT_DEG: f32 = 4.5;

/// Normalizes `canvas_scale` to its canonical `0.1..=1.2` range (default `1.0`).
pub(crate) fn normalized_canvas_scale(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(0.1, 1.2)
    } else {
        1.0
    }
}

/// Maps `canvas_scale` (`0.1..=1.2`) smoothly to a CompactList canvas multiplier (`0.64..=1.08`, exact `1.0` at `1.0`).
pub(crate) fn compact_list_canvas_multiplier(raw: f64) -> f64 {
    0.60 + 0.40 * normalized_canvas_scale(raw)
}

#[derive(Debug, Clone, Copy)]
pub struct IconGridMetrics {
    pub cell_width: f64,
    pub cell_height: f64,
    pub icon_size: f64,
    /// `[card_pad_x, card_pad_y, icon_label_gap]`
    pub card_pad: [f32; 3],
    /// `[label_font_px, line_height_px, label_box_height_px, label_width_px]`
    pub label: [f32; 4],
    pub label_slack: f32,
    pub gap: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub columns: i32,
    pub visible_rows: i32,
    pub total_rows: i32,
    pub content_width: f64,
    pub content_height: f64,
}

impl IconGridMetrics {
    pub fn compute(org: &Or, slots: &[i32], drag_buf: bool) -> Self {
        let (mc, xc, mr, xr) = grid_dimension_bounds(org.placement_mode == P::Station);
        let columns = org.layout.columns.clamp(mc, xc);
        let visible_rows = org.layout.rows.clamp(mr, xr);
        let cs = normalized_canvas_scale(org.canvas_scale);
        let raw = org.item_scale * org.icon_content_scale;
        let sc = pick(raw.is_finite(), raw.clamp(0.45, 3.0), 1.0);
        let icon_size = (44.0 * sc).clamp(25.0, 144.0);
        let lf = (13.0 * sc.sqrt()).clamp(10.25, 17.0) as f32;
        let px_c = ((2.5 * sc) as f32).clamp(1.25, 8.0);
        let py_c = ((4.5 * sc) as f32).clamp(2.5, 11.0);
        let ilg = ((7.0 * sc.sqrt()) as f32).clamp(4.5, 10.0);
        let (lh, lbh) = (lf * 1.30, lf * 2.60 + 3.5);
        let min_h = icon_size + f64::from(py_c * 2.0 + ilg + lbh) + 2.0;
        let spacing = 0.25 + 0.75 * cs;
        let cell_w_scale = 0.85 + 0.15 * cs;
        let extra_h = (cs - 1.0).max(0.0) * 16.0 * sc;
        let cell_height = (94.0 * sc).max(min_h).clamp(min_h, 260.0_f64.max(min_h)) + extra_h;
        let min_w = f64::from(lf) * 5.4 + f64::from(px_c * 2.0) + 2.0;
        let cell_width = (86.0 * sc * cell_w_scale)
            .max(min_w)
            .clamp(min_w.max(60.0), 260.0_f64.max(min_w));
        let lw = (cell_width as f32 - px_c * 2.0 - 2.0).max(16.0);
        let gap = (8.0 * sc * spacing).clamp(1.0, 36.0);
        let pad_x = (14.0 * sc * spacing).clamp(2.0, 48.0);
        let pad_y = (10.0 * sc * spacing).clamp(1.5, 42.0);
        let total_rows = FreeGridSlotMap::total_row_count(slots, columns, visible_rows, drag_buf);
        let cw_gap = f64::from((columns - 1).max(0)) * gap;
        let content_width = pad_x * 2.0 + f64::from(columns) * cell_width + cw_gap;
        let rh_gap = f64::from((total_rows - 1).max(0)) * gap;
        let content_height = pad_y * 2.0 + f64::from(total_rows) * cell_height + rh_gap;
        Self {
            cell_width,
            cell_height,
            icon_size,
            card_pad: [px_c, py_c, ilg],
            label: [lf, lh, lbh, lw],
            label_slack: 0.0,
            gap,
            pad_x,
            pad_y,
            columns,
            visible_rows,
            total_rows,
            content_width,
            content_height,
        }
    }
    pub fn scale_uniformly(&self, ratio: f32) -> Self {
        if (ratio - 1.0).abs() <= 1e-4 {
            return *self;
        }
        let (r, r64) = (ratio.max(0.1), f64::from(ratio.max(0.1)));
        Self {
            cell_width: self.cell_width * r64,
            cell_height: self.cell_height * r64,
            icon_size: self.icon_size * r64,
            card_pad: self.card_pad.map(|x| x * r),
            label: self.label.map(|x| x * r),
            label_slack: 1.0,
            gap: self.gap * r64,
            pad_x: self.pad_x * r64,
            pad_y: self.pad_y * r64,
            content_width: self.content_width * r64,
            content_height: self.content_height * r64,
            ..*self
        }
    }
    pub fn row_extent(&self) -> f64 {
        self.cell_height + self.gap
    }
    pub fn slot_origin(&self, slot: i32) -> PointDip {
        let (c, cw, ch, g) = (self.columns, self.cell_width, self.cell_height, self.gap);
        let raw = FreeGridSlotMap::slot_origin(slot, c, cw, ch, g);
        PointDip::new(raw.x + self.pad_x, raw.y + self.pad_y)
    }
    pub fn to_slot_space(&self, pt: PointDip) -> PointDip {
        PointDip::new((pt.x - self.pad_x).max(0.0), (pt.y - self.pad_y).max(0.0))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SpringOffset {
    pub value: Vec3,
    pub velocity: Vec3,
    pub target: Vec3,
}

impl SpringOffset {
    pub fn step_for_dpi(&mut self, sec: f64, sf: f32, red: bool) -> bool {
        if red {
            (self.value, self.velocity) = (self.target, Vec3::ZERO);
            return true;
        }
        let rp = ItemMotionMath::DEFAULT_IOS_RESPONSE_SECONDS;
        let dp = ItemMotionMath::DEFAULT_IOS_DAMPING_FRACTION;
        let db = dpi_deadband_dip(sf).max(0.05);
        let (v, vl, t) = (&mut self.value, &mut self.velocity, self.target);
        let set = ItemMotionMath::step_ios_spring(v, vl, t, sec, rp, dp, db, 0.25);
        let close = within_dpi_deadband_2d((v.x, v.y), (t.x, t.y), sf);
        if !set && close && vl.length_squared() < 0.25 {
            (*v, *vl) = (t, Vec3::ZERO);
            return true;
        }
        set
    }
}

pub struct IconGridDragState {
    pub source_index: usize,
    pub source_relative_name: String,
    pub start_window_pos: Pt,
    pub prev_window_pos: Pt,
    pub current_window_pos: Pt,
    pub scroll_delta: f32,
    pub grab_offset: (f32, f32),
    pub active: bool,
    pub engine: FreeGridReorderEngine,
    pub last_move_at: Instant,
    pub shift_pressed: bool,
    pub stack_count: usize,
    pub lift_spring: LiquidSpring1D,
    pub tilt_spring: LiquidSpring1D,
}

impl IconGridDragState {
    pub fn new(i: usize, rel: String, p: Pt, g: F2, e: Eng, sh: bool, n: usize) -> Self {
        Self {
            source_index: i,
            source_relative_name: rel,
            start_window_pos: p,
            prev_window_pos: p,
            current_window_pos: p,
            scroll_delta: 0.,
            grab_offset: g,
            active: false,
            engine: e,
            last_move_at: Instant::now(),
            shift_pressed: sh,
            stack_count: n,
            lift_spring: LiquidSpring1D::new(1.0, DRAG_SPRING),
            tilt_spring: LiquidSpring1D::new(0.0, VELOCITY_TILT_SPRING),
        }
    }
    pub fn update_tilt(&mut self, next: Pt, dt: f32, dpi: f64, red: bool) {
        let dx = f32::from(next.x - self.prev_window_pos.x);
        self.prev_window_pos = next;
        if red || dt <= 1e-4 {
            self.tilt_spring.snap(0.0);
            return;
        }
        let vx = dx / dt.max(1.0 / 240.0);
        let deg = CrossWindowDragMath::compute_velocity_tilt_target_deg(vx, dpi);
        let cl = deg.clamp(-MAX_VELOCITY_TILT_DEG, MAX_VELOCITY_TILT_DEG);
        self.tilt_spring.set_target(cl);
    }
}

pub struct MarqueeDragState {
    pub start_content_px: PointPx,
    pub current_content_px: PointPx,
    pub active: bool,
    pub additive_ctrl: bool,
    pub baseline_selection: Vec<String>,
}

pub struct GridSprings {
    pub press: LiquidSpring1D,
    pub ghost_pos: LiquidSpring2D,
    pub ghost_op: LiquidSpring1D,
}
impl Default for GridSprings {
    fn default() -> Self {
        Self {
            press: LiquidSpring1D::new(0.0, PRESS_SPRING),
            ghost_pos: LiquidSpring2D::new(0.0, 0.0, SNAPPY_PILL_SPRING),
            ghost_op: LiquidSpring1D::new(0.0, QUICK_UI_SPRING),
        }
    }
}

#[derive(Default)]
pub struct IconGridState {
    pub reduced_motion: bool,
    pub selection: ItemSelectionModel,
    pub focused_index: Option<usize>,
    pub hovered_name: Option<String>,
    pub pressed_name: Option<String>,
    pub drag: Option<IconGridDragState>,
    pub marquee: Option<MarqueeDragState>,
    pub spring_offsets: HashMap<String, SpringOffset>,
    pub arriving_keys: HashSet<String>,
    pub hover_springs: HashMap<String, LiquidSpring1D>,
    pub sp: GridSprings,
    pub launch_pulses: LpMap,
    pub ghost_swap: bool,
    pub ghost_init: bool,
    pub spring_clock: LazyFrameClock,
    pub viewport_bounds: BoundsSlot,
}

impl IconGridState {
    pub fn viewport_origin(&self) -> Pt {
        self.viewport_bounds.borrow().origin
    }
    pub fn viewport_size(&self) -> Size<Pixels> {
        self.viewport_bounds.borrow().size
    }
    fn vp_extent(&self, m: &IconGridMetrics) -> f32 {
        let vp = self.viewport_size();
        let ms = f32::from(vp.width).max(f32::from(vp.height));
        let fb = (m.content_width as f32).max(m.content_height as f32);
        pick(ms > 1.0, ms, fb)
    }
    pub fn resolve_slots(items: &[WI], org: &Or, fg: bool, filt: bool) -> Vec<i32> {
        if !fg || filt {
            return (0..items.len() as i32).collect();
        }
        let ns: Vec<String> = items.iter().map(|i| i.relative_name.clone()).collect();
        FreeGridSlotMap::resolve_slots(&ns, Some(&org.item_slots))
    }
    pub fn set_hovered(&mut self, rel: &str, ent: bool, red: bool) {
        let key = rel.to_ascii_lowercase();
        let (op, cl) = (Some(QUICK_UI_SPRING), Some(QUICK_UI_CLOSE_SPRING));
        if ent {
            if let Some(prev) = self.hovered_name.as_deref()
                && !prev.eq_ignore_ascii_case(rel)
                && let Some(sp) = self.hover_springs.get_mut(&prev.to_ascii_lowercase())
            {
                set_sp(sp, 0.0, cl, red);
            }
            self.hovered_name = Some(rel.to_string());
            let mk = || LiquidSpring1D::new(0.0, QUICK_UI_SPRING);
            let sp = self.hover_springs.entry(key).or_insert_with(mk);
            set_sp(sp, 1.0, op, red);
        } else {
            let same = self
                .hovered_name
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(rel));
            if same {
                self.hovered_name = None;
            }
            if let Some(sp) = self.hover_springs.get_mut(&key) {
                set_sp(sp, 0.0, cl, red);
            }
        }
    }
    pub fn set_pressed(&mut self, rel: Option<&str>, red: bool) {
        if let Some(n) = rel {
            self.pressed_name = Some(n.to_string());
            set_sp(&mut self.sp.press, 1.0, None, red);
        } else {
            set_sp(&mut self.sp.press, 0.0, None, red);
            if red {
                self.pressed_name = None;
            }
        }
    }
    pub(super) fn press_for(&self, rel: &str) -> f32 {
        if self
            .pressed_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(rel))
        {
            self.sp.press.value().clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
    pub(super) fn take_press(&mut self, rel: &str) -> f32 {
        let press = self.press_for(rel);
        self.set_pressed(None, true);
        press
    }
    pub fn trigger_launch_pulse(&mut self, rel: &str, kind: WK, red: bool) {
        let key = rel.to_ascii_lowercase();
        let press = self.take_press(rel);
        if red {
            self.launch_pulses.remove(&key);
            return;
        }
        let st = LaunchStyle::for_grid_kind(kind);
        let e = self.launch_pulses.entry(key);
        e.or_insert_with(|| LaunchPulseMotion::new(st))
            .restart_from_press(st, press, false);
    }
    fn hide_ghost(&mut self, red: bool) {
        set_sp(&mut self.sp.ghost_op, 0.0, Some(QUICK_UI_CLOSE_SPRING), red);
        if red {
            self.ghost_init = false;
        }
    }
    fn vis_origin(&self, key: &str, base: PointDip) -> (PointDip, Vec3) {
        let p = self.spring_offsets.get(key).copied().unwrap_or_default();
        let pt = PointDip::new(base.x + f64::from(p.value.x), base.y + f64::from(p.value.y));
        (pt, p.velocity)
    }

    pub fn sync_drag_targets(&mut self, items: &[WI], m: &IconGridMetrics, sf: f32, red: bool) {
        let Some(drag) = &self.drag else {
            self.spring_offsets
                .values_mut()
                .for_each(|o| o.target = Vec3::ZERO);
            self.hide_ghost(red);
            return;
        };
        let (mut pend, mut chg, mut md) = (Vec::with_capacity(items.len()), 0usize, 0.0_f32);
        let (cols, cw, ch, gap) = (m.columns, m.cell_width, m.cell_height, m.gap);
        for (idx, it) in items.iter().enumerate() {
            if drag.engine.dragged_stack_indices().contains(&idx) {
                continue;
            }
            let d = drag.engine.get_slot_translation(idx, cols, cw, ch, gap);
            let key = it.relative_name.to_ascii_lowercase();
            let next = Vec3::new(d.x, d.y, 0.0);
            let prev = self.spring_offsets.get(&key).copied().unwrap_or_default();
            if !within_dpi_deadband_2d((prev.target.x, prev.target.y), (next.x, next.y), sf) {
                chg += 1;
                md = md.max((next.x - prev.value.x).hypot(next.y - prev.value.y));
            }
            pend.push((key, next));
        }
        let bypass = red || should_bypass_bulk_reflow(chg, md, self.vp_extent(m));
        for (key, next) in pend {
            if bypass {
                if within_dpi_deadband_2d((next.x, next.y), (0.0, 0.0), sf) {
                    self.spring_offsets.remove(&key);
                } else {
                    let off = SpringOffset {
                        value: next,
                        velocity: Vec3::ZERO,
                        target: next,
                    };
                    self.spring_offsets.insert(key, off);
                }
            } else {
                let e = self.spring_offsets.entry(key).or_default();
                if !within_dpi_deadband_2d((e.target.x, e.target.y), (next.x, next.y), sf) {
                    e.target = next;
                }
            }
        }
        let kind = drag.engine.current_kind();
        if drag.active && kind != ReorderTargetKind::Original {
            let o = m.slot_origin(drag.engine.target_slot());
            let pt = (o.x as f32, o.y as f32);
            self.ghost_swap = kind == ReorderTargetKind::DirectSwap;
            if !self.ghost_init || red {
                self.sp.ghost_pos.snap(pt.0, pt.1);
                self.ghost_init = true;
            } else if !within_dpi_deadband_2d(self.sp.ghost_pos.target(), pt, sf) {
                self.sp.ghost_pos.set_target(pt.0, pt.1);
            }
            set_sp(&mut self.sp.ghost_op, 1.0, Some(QUICK_UI_SPRING), red);
        } else {
            self.hide_ghost(red);
        }
    }

    fn arm_reflow(
        &mut self,
        items: &[WI],
        ns: &[i32],
        m: &IconGridMetrics,
        sf: f32,
        mut src: impl FnMut(usize, &str) -> Option<(f32, f32, Vec3, bool, bool)>,
    ) -> bool {
        let (mut pend, mut chg, mut md) = (Vec::new(), 0usize, 0.0_f32);
        for (idx, it) in items.iter().enumerate() {
            let key = it.relative_name.to_ascii_lowercase();
            let Some((vx, vy, vel, moved, arr)) = src(idx, &key) else {
                continue;
            };
            let no = m.slot_origin(ns.get(idx).copied().unwrap_or(idx as i32));
            let (rx, ry) = (vx - no.x as f32, vy - no.y as f32);
            if !within_dpi_deadband_2d((rx, ry), (0.0, 0.0), sf) || vel.length_squared() > 0.25 {
                if moved {
                    chg += 1;
                }
                md = md.max(rx.hypot(ry));
                let off = SpringOffset {
                    value: Vec3::new(rx, ry, 0.0),
                    velocity: vel,
                    target: Vec3::ZERO,
                };
                pend.push((key, off, arr));
            }
        }
        self.spring_offsets.clear();
        self.arriving_keys.clear();
        if should_bypass_bulk_reflow(chg, md, self.vp_extent(m)) {
            return false;
        }
        for (key, off, arr) in pend {
            if arr {
                self.arriving_keys.insert(key.clone());
            }
            self.spring_offsets.insert(key, off);
        }
        true
    }

    pub fn begin_landing(
        &mut self,
        its: &[WI],
        sl: SlPair<'_>,
        m: &GM,
        d: &GDrag,
        sf: f32,
        red: bool,
    ) {
        if red {
            self.arriving_keys.clear();
            self.spring_offsets.clear();
            self.hide_ghost(true);
            return;
        }
        let (old_s, fin_s) = sl;
        let ddx = f32::from(d.current_window_pos.x - d.start_window_pos.x);
        let ddy = f32::from(d.current_window_pos.y - d.start_window_pos.y) + d.scroll_delta;
        let lift = d.lift_spring.value().clamp(1.0, 1.18);
        let (sdx, sdy) = compute_lifted_settle_offset(d.grab_offset, lift);
        let stack = d.engine.dragged_stack_indices().to_vec();
        let vis = self.snapshot_origins(its, old_s, m);
        let anim = self.arm_reflow(its, fin_s, m, sf, |idx, key| {
            let os = old_s.get(idx).copied().unwrap_or(idx as i32);
            let ns = fin_s.get(idx).copied().unwrap_or(os);
            let is_d = idx == d.source_index || stack.contains(&idx);
            let (vx, vy, vel) = if is_d {
                let oo = m.slot_origin(os);
                (oo.x as f32 + ddx + sdx, oo.y as f32 + ddy + sdy, Vec3::ZERO)
            } else {
                let fb = (m.slot_origin(os), Vec3::ZERO);
                let (pt, v) = vis.get(key).copied().unwrap_or(fb);
                (pt.x as f32, pt.y as f32, v)
            };
            Some((vx, vy, vel, os != ns || is_d, is_d))
        });
        self.hide_ghost(!anim);
    }

    pub fn begin_reflow_slots(&mut self, i: &[WI], o: &SlMap, n: &[i32], m: &GM, s: f32, r: bool) {
        let mk = |it: &WI| {
            let k = it.relative_name.to_ascii_lowercase();
            let oo = m.slot_origin(*o.get(&k)?);
            Some((k.clone(), self.vis_origin(&k, oo)))
        };
        let origins: OrigMap = i.iter().filter_map(mk).collect();
        self.begin_reflow_origins(i, &origins, n, m, s, r);
    }

    pub fn snapshot_origins(&self, items: &[WI], slots: &[i32], m: &IconGridMetrics) -> OrigMap {
        let mk = |(i, it): (usize, &WI)| {
            let b = m.slot_origin(slots.get(i).copied().unwrap_or(i as i32));
            let k = it.relative_name.to_ascii_lowercase();
            let v = self.vis_origin(&k, b);
            (k, v)
        };
        items.iter().enumerate().map(mk).collect()
    }

    pub fn begin_reflow_origins(&mut self, i: &[WI], o: &OM, n: &[i32], m: &GM, s: f32, r: bool) {
        if r {
            self.arriving_keys.clear();
            self.spring_offsets.clear();
            return;
        }
        self.arm_reflow(i, n, m, s, |_, key| {
            let &(ov, vel) = o.get(key)?;
            Some((ov.x as f32, ov.y as f32, vel, true, false))
        });
    }

    pub fn has_active_animations(&self) -> bool {
        let da = self.drag.as_ref().is_some_and(|d| {
            let ta = !d.tilt_spring.is_settled() || d.tilt_spring.value().abs() > 0.05;
            d.active && (!d.lift_spring.is_settled() || ta)
        });
        !self.spring_offsets.is_empty()
            || !self.sp.press.is_settled()
            || da
            || self.hover_springs.values().any(|s| !s.is_settled())
            || self.launch_pulses.values().any(|p| p.is_active())
            || !self.sp.ghost_pos.is_settled()
            || !self.sp.ghost_op.is_settled()
    }

    pub fn step_springs(&mut self, now: Instant, sf: f32, red: bool) -> bool {
        if !self.has_active_animations() {
            self.spring_clock.reset();
            return false;
        }
        let dt = self.spring_clock.step_at(now);
        let (dt64, mut act) = (f64::from(dt), false);
        self.spring_offsets.retain(|_, sp| {
            let s = sp.step_for_dpi(dt64, sf, red);
            act |= !s;
            !s || sp.target != Vec3::ZERO
        });
        self.arriving_keys
            .retain(|k| self.spring_offsets.contains_key(k));
        let hk = self.hovered_name.as_deref().map(str::to_ascii_lowercase);
        self.hover_springs.retain(|k, sp| {
            let a = step_sp(sp, dt, red);
            act |= a;
            a || sp.value() > 0.005 || hk.as_deref() == Some(k.as_str())
        });
        act |= step_sp(&mut self.sp.press, dt, red);
        if self.sp.press.is_settled() && self.sp.press.value() <= 0.005 {
            self.pressed_name = None;
        }
        self.launch_pulses.retain(|_, p| {
            let done = p.step(dt, red);
            act |= !done;
            !done
        });
        if let Some(d) = self.drag.as_mut().filter(|d| d.active) {
            let idle = now.saturating_duration_since(d.last_move_at) > Duration::from_millis(28);
            if idle && d.tilt_spring.target().abs() > 0.01 {
                d.tilt_spring.set_target(0.0);
            }
            if red {
                d.tilt_spring.snap(0.0);
                d.lift_spring.snap(1.0);
            }
            let la = step_sp(&mut d.lift_spring, dt, red);
            let ta = step_sp(&mut d.tilt_spring, dt, red);
            act |= la | ta | (!red && d.tilt_spring.value().abs() > 0.05);
        }
        act |= step_sp(&mut self.sp.ghost_op, dt, red);
        act |= step_sp2d(&mut self.sp.ghost_pos, dt, sf, 0.25, red);
        if self.sp.ghost_op.is_settled() && self.sp.ghost_op.value() <= 0.005 {
            self.ghost_init = false;
        }
        self.spring_clock.reset_if_settled(!act);
        act
    }

    pub fn navigate_2d(
        &mut self,
        its: &[WI],
        sl: &[i32],
        c: i32,
        dr: i32,
        dc: i32,
        ext: bool,
    ) -> Option<usize> {
        if its.is_empty() || sl.len() != its.len() {
            return None;
        }
        let cols = c.max(1);
        let anc = || self.selection.anchor_index().filter(|&i| i < its.len());
        let cur = self.focused_index.filter(|&i| i < its.len()).or_else(anc);
        let Some(cur) = cur else {
            self.focused_index = Some(0);
            self.selection.select_single(&its[0].relative_name, 0);
            return Some(0);
        };
        let (cr, cc) = (sl[cur] / cols, sl[cur] % cols);
        let score = |(i, &s): (usize, &i32)| {
            let (rr, rc) = (s / cols - cr, s % cols - cc);
            let ok = pick(
                dr != 0,
                rr.signum() == dr.signum(),
                rc.signum() == dc.signum(),
            );
            ok.then(|| {
                let (p, q) = pick(dr != 0, (rr.abs(), rc.abs()), (rc.abs(), rr.abs()));
                (p * 16 + q * 24, i)
            })
        };
        let it = sl.iter().enumerate().filter(|&(i, _)| i != cur);
        let hit = it.filter_map(score).min_by_key(|&(c, _)| c);
        let target = hit.map_or(cur, |(_, i)| i);
        self.focused_index = Some(target);
        if ext {
            let ns: Vec<String> = its.iter().map(|i| i.relative_name.clone()).collect();
            self.selection.handle_click(&ns, target, false, true);
        } else {
            self.selection
                .select_single(&its[target].relative_name, target);
        }
        Some(target)
    }

    pub fn update_marquee(&mut self, items: &[WI], slots: &[i32], m: &IconGridMetrics) {
        let Some(mq) = self.marquee.as_ref().filter(|x| x.active) else {
            return;
        };
        let rect = MarqueeSelectionMath::normalize_rect(mq.start_content_px, mq.current_content_px);
        let (cw, ch) = (m.cell_width.round() as i32, m.cell_height.round() as i32);
        let mk = |(it, &sl): (&WI, &i32)| {
            let o = m.slot_origin(sl);
            let bounds = RectPx::from_xywh(o.x.round() as i32, o.y.round() as i32, cw, ch);
            MarqueeTargetRect {
                id: it.relative_name.clone(),
                bounds,
            }
        };
        let tgts: Vec<_> = items.iter().zip(slots).map(mk).collect();
        let hits = MarqueeSelectionMath::find_intersecting_ids(rect, &tgts);
        let base = Some(mq.baseline_selection.as_slice());
        self.selection.apply_marquee(&hits, mq.additive_ctrl, base);
    }
}

struct CardP(F2, B3, (usize, usize), (f32, f32, f32, f32), Lp, Entrance);

pub(super) struct ContentFrame<'a> {
    pub filtered: bool,
    pub scroll: f64,
    pub scale: f32,
    pub flight: Option<&'a mut FlightLayer>,
}

fn sample_lp(map: &LpMap, k: &str, sz: f32) -> Lp {
    map.get(k).map_or(Lp::REST, |p| p.sample(sz, false))
}
fn flash_bg(bg: Hsla, ac: Hsla, f: f32) -> Hsla {
    pick(f > 0.002, mix_premultiplied_srgb(bg, ac.alpha(1.0), f), bg)
}

struct IconRows {
    first: usize,
    end: usize,
}

impl IconRows {
    fn new(scroll: f64, height: f64, extent: f64, pad: f64) -> Self {
        let start = scroll - pad;
        let extent = extent.max(1.0);
        let first = (start / extent).floor().max(0.) as usize;
        let end = ((start + height) / extent).ceil().max(1.) as usize;
        Self {
            first,
            end: end.max(first.saturating_add(1)),
        }
    }

    fn priority(&self, row: usize) -> Option<bool> {
        if (self.first..self.end).contains(&row) {
            Some(true)
        } else {
            let lookahead = self.end.saturating_add(self.end - self.first);
            (self.first.saturating_sub(1)..lookahead)
                .contains(&row)
                .then_some(false)
        }
    }

    fn draw(&self, len: usize) -> std::ops::Range<usize> {
        self.first.saturating_sub(1).min(len)..self.end.saturating_add(1).min(len)
    }
}

pub(super) fn render_icon_grid(
    v: &V,
    o: &Or,
    d: (&[WI], &[i32]),
    m: &GM,
    st: St<'_>,
    frame: ContentFrame<'_>,
    cx: &mut Cx,
) -> El {
    let ((items, slots), (s, t)) = (d, st);
    let ContentFrame {
        filtered,
        scroll,
        scale,
        mut flight,
    } = frame;
    let height = f64::from(f32::from(v.grid_state.viewport_size().height));
    let vp_h = if height > 1.0 {
        height
    } else {
        m.row_extent() * f64::from(m.visible_rows)
    };
    let rows = IconRows::new(scroll, vp_h, m.row_extent(), m.pad_y);
    let row = |idx: usize| {
        (slots.get(idx).copied().unwrap_or(idx as i32).max(0) / m.columns.max(1)) as usize
    };
    let px_size = crate::controller::icon_pixels(m.icon_size, scale);
    v.upd(cx, |c, cx| {
        let requests = items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| rows.priority(row(idx)).map(|shown| (item, shown)));
        c.prefetch_view(o.id, requests, px_size, cx);
    });
    let i18n = v.controller.read(cx).i18n();
    let vp_ref = Rc::clone(&v.grid_state.viewport_bounds);
    if items.is_empty() {
        let meta = ("icon-grid-empty", filtered, Ic::FolderOpen);
        return empty_drawer(
            meta,
            (i18n, t),
            vp_ref,
            v.search_loading() || v.controller.read(cx).folder_loading(o.id),
            cx,
        );
    }
    let gs = &v.grid_state;
    let ad = gs.drag.as_ref().filter(|d| d.active);
    let g_raw = gs.sp.ghost_op.value().clamp(0.0, 1.0);
    let g_op = pick(
        gs.sp.ghost_op.target() > 0.5,
        g_raw,
        linear_exit_opacity(g_raw),
    );
    let l = div().relative().w_full().min_h(px(m.content_height as f32));
    let mut layer = l.top(px(-(scroll as f32)));

    if g_op > 0.01 && gs.ghost_init {
        let ((gx, gy), sw) = (gs.sp.ghost_pos.value(), gs.ghost_swap);
        let bg = pick(sw, t.accent.alpha(0.22), w_a(pick(t.is_dark, 0.09, 0.24)));
        let bc = pick(sw, t.accent, t.accent.alpha(0.68));
        let sc = t.accent.alpha(pick(sw, 0.35, 0.16));
        let sh = shadow1(sc, 0.0, 0.0, pick(sw, 14.0, 10.0));
        let (gw, gh) = ((m.cell_width - 4.0) as f32, (m.cell_height - 4.0) as f32);
        let g = div().box_at(gx + 2.0, gy + 2.0, gw, gh).r(12.0).bg(bg);
        layer = layer.child(g.border_2().border_color(bc).opacity(g_op).shadow(sh));
    }

    let draw_rows = rows.draw(m.total_rows as usize);
    let (mut dragged, mut order) = (None, Vec::new());
    for (idx, it) in items.iter().enumerate() {
        if !draw_rows.contains(&row(idx)) && !ad.is_some_and(|d| idx == d.source_index) {
            // A translated neighbour may still be visible after its original
            // row left the viewport. Keep only cards actually crossing it.
            if gs.spring_offsets.is_empty() {
                continue;
            }
            let Some(offset) = gs
                .spring_offsets
                .get(&it.relative_name.to_ascii_lowercase())
            else {
                continue;
            };
            let origin = m.slot_origin(slots.get(idx).copied().unwrap_or(idx as i32));
            let y = origin.y + f64::from(offset.value.y) - scroll;
            if y + m.cell_height < 0. || y > vp_h {
                continue;
            }
        }
        let slot = slots.get(idx).copied().unwrap_or(idx as i32);
        if let Some(d) = ad {
            if idx == d.source_index {
                dragged = Some((idx, it, slot));
                continue;
            }
            if d.engine.dragged_stack_indices().contains(&idx) {
                continue;
            }
        }
        let k = it.relative_name.to_ascii_lowercase();
        let sp = gs.spring_offsets.get(&k).copied().unwrap_or_default();
        let arr = gs.arriving_keys.contains(&k);
        let tier = grid_item_z_tier(!arr && sp.value.length_squared() > 0.25, arr);
        order.push((tier, idx, slot));
    }
    order.sort_by_key(|&(tier, _, _)| tier);

    let sel_cnt = gs.selection.count();
    for (_, idx, slot) in order {
        let (it, o) = (&items[idx], m.slot_origin(slot));
        let k = it.relative_name.to_ascii_lowercase();
        let sp = gs.spring_offsets.get(&k).copied().unwrap_or_default();
        let hov_t = gs
            .hover_springs
            .get(&k)
            .map_or(0.0, |x| x.value().clamp(0.0, 1.0));
        let prs_t = gs.press_for(&it.relative_name);
        let mut pulse = v.confirmation(it, sample_lp(&gs.launch_pulses, &k, m.icon_size as f32));
        if !gs.reduced_motion {
            pulse.offset_y -= hov_t * (1. - prs_t) * 1.2;
        }
        let sel = gs.selection.contains(&it.relative_name);
        let foc = gs.focused_index == Some(idx);
        let pos = (o.x as f32 + sp.value.x, o.y as f32 + sp.value.y);
        let enter = flight.as_deref_mut().map_or(Entrance::REST, |layer| {
            let size = m.icon_size as f32;
            let x = pos.0 + m.cell_width as f32 * 0.5;
            let y = pos.1 - scroll as f32 + 1.0 + m.card_pad[1] + size * 0.5;
            layer.register(it, row(idx).saturating_sub(rows.first), [x, y, size])
        });
        // Flight visuals are siblings of the clipping panel; skip invisible card work.
        if enter.opacity <= 0.001 {
            continue;
        }
        let cp = CardP(
            (pos.0, pos.1 + enter.rise),
            (sel, foc, false),
            (sel_cnt, 1),
            (hov_t, prs_t, 1.0, 0.0),
            pulse,
            enter,
        );
        let vis = collect_item_visual(v.controller.read(cx), it);
        layer = layer.child(render_grid_card(idx, it, m, &vis, (s, t), &cp, cx));
    }

    if let (Some(d), Some((idx, it, orig_slot))) = (ad, dragged) {
        let bo = m.slot_origin(orig_slot);
        let lift = d.lift_spring.value().clamp(1.0, 1.18);
        let (sdx, sdy) = compute_lifted_settle_offset(d.grab_offset, lift);
        let tilt = d
            .tilt_spring
            .value()
            .clamp(-MAX_VELOCITY_TILT_DEG, MAX_VELOCITY_TILT_DEG);
        let lx = bo.x as f32 + f32::from(d.current_window_pos.x - d.start_window_pos.x) + sdx;
        let ly = bo.y as f32
            + f32::from(d.current_window_pos.y - d.start_window_pos.y)
            + d.scroll_delta
            + sdy;
        if d.stack_count > 1 {
            let (sw, sh) = (m.cell_width as f32 * lift, m.cell_height as f32 * lift);
            let s_el = div().box_at(lx + 6.0, ly + 5.0, sw, sh);
            layer = layer.child(s_el.bdr(12.0, t.elevated.alpha(0.68), t.border));
        }
        let sc = (sel_cnt, d.stack_count);
        let cp = CardP(
            (lx, ly),
            (true, true, true),
            sc,
            (1.0, 0.0, lift, tilt),
            Lp::REST,
            Entrance::REST,
        );
        let vis = collect_item_visual(v.controller.read(cx), it);
        layer = layer.child(render_grid_card(idx, it, m, &vis, (s, t), &cp, cx));
    }

    if let Some(mq) = gs.marquee.as_ref().filter(|x| x.active) {
        let r = MarqueeSelectionMath::normalize_rect(mq.start_content_px, mq.current_content_px);
        let (rw, rh) = (r.width().max(1) as f32, r.height().max(1) as f32);
        let b = div().box_at(r.left as f32, r.top as f32, rw, rh);
        layer = layer.child(b.bdr(4.0, t.accent.alpha(0.22), t.accent.alpha(0.85)));
    }

    let dn = cx.listener(|v, ev: &MDown, w, cx| v.on_grid_bg_down(ev, w, cx));
    let vp = div().id(("icon-grid-viewport", uid(o.id))).rel_full();
    let vp = vp.overflow_hidden().on_mouse_down(MouseButton::Left, dn);
    let vp = on_lmb_up(vp, |v, ev, w, cx| v.on_grid_mouse_up(ev, w, cx), cx);
    let vp = bind_rmb(vp, false, cx).child(layer);
    vp.on_prepaint(move |b, _, _| *vp_ref.borrow_mut() = b)
        .into_any_element()
}

fn render_icon_stage(sz: f32, isz: f32, off: F2, icon: El, waiting: Option<(Hsla, Hsla)>) -> Div {
    let (ox, oy) = ((sz - isz) * 0.5 + off.0, (sz - isz) * 0.5 + off.1);
    let wrap = center_box().box_at(ox, oy, isz, isz).child(icon);
    let mut stage = div().relative().sq(sz).flex_shrink_0();
    stage = stage.child(wrap);
    if let Some((bg, ink)) = waiting {
        let radius = (sz * 0.22).clamp(7.0, 10.0);
        let badge = center_box().absolute().bottom(px(-2.0)).right(px(-3.0));
        let badge = badge.sq(2.0 * radius).rounded_full().bg(bg);
        stage = stage.child(badge.child(icon_el(Ic::Clock, radius * 1.55, ink)));
    }
    stage
}

fn launch_border(base: Hsla, accent: Hsla, pulse: Lp) -> Hsla {
    mix_premultiplied_srgb(base, accent.alpha(1.0), 2.0 * pulse.ring_alpha)
}

fn render_grid_card(idx: usize, it: &WI, m: &GM, v: &Iv, st: St<'_>, p: &CardP, cx: &mut Cx) -> El {
    let ((s, t), (sel, foc, lifted)) = (st, p.1);
    let ((sel_cnt, stack), (hov_t, prs_t, lift, tilt), pulse) = (p.2, p.3, p.4);
    // Keep the label and hit rectangle fixed for hover, press and launch.
    let eff = lift;
    let (w, ipx) = (m.cell_width as f32 * eff, m.icon_size as f32 * eff);
    let [pxp, pyp, gap] = m.card_pad.map(|x| x * eff);
    let min_h = ipx + pyp * 2.0 + gap + m.label[2] * eff.max(1.0) + 2.0;
    let h = (m.cell_height as f32 * eff).max(min_h);
    let dk = s.is_dark_surface;
    let ha = pick(dk, 0.085, 0.065) * hov_t;
    let hp = s.inner_plate.alpha(ha);
    let base_bg = if lifted {
        tr_bg()
    } else if sel {
        let base = t.accent.alpha(pick(dk, 0.20, 0.13));
        let act = t.accent_active.alpha(pick(dk, 0.28, 0.22));
        let mix = mix_premultiplied_srgb(base, act, prs_t);
        pick(prs_t > 0.005, mix, base)
    } else if prs_t > 0.005 {
        let act = t.control_bg_active.alpha(pick(dk, 0.42, 0.46));
        mix_premultiplied_srgb(hp, act, prs_t)
    } else {
        pick(hov_t > 0.005, hp, tr_bg())
    };
    let bg = pick(
        lifted,
        base_bg,
        flash_bg(base_bg, t.accent, pulse.card_flash),
    );
    let bdr = if lifted {
        tr_bg()
    } else if sel {
        t.accent.alpha(pick(dk, 0.50, 0.42))
    } else if foc {
        t.accent.alpha(pick(dk, 0.38, 0.32))
    } else {
        tr_bg()
    };
    let bdr = launch_border(bdr, t.accent, pulse);
    let press = LaunchPulseMotion::pressed_scale(LaunchStyle::for_grid_kind(it.kind), prs_t);
    let ipx_a = pick(lifted, ipx, (ipx * pulse.scale * press).max(4.0));
    let (nr, fr) = (
        (ipx_a * 0.24).clamp(8.0, 18.0),
        (ipx_a * 0.22).clamp(8.0, 16.0),
    );
    let icon = item_visual(it.kind, v, (ipx_a, nr, fr, 0.56), (false, dk), (t, s));
    let rel_hov = it.relative_name.clone();
    let cx0 = p.0.0 - (w - m.cell_width as f32) * 0.5;
    let cy0 = p.0.1 - (h - m.cell_height as f32) * 0.5;
    let rad = (12.0 * (m.cell_width as f32 / 86.0)).clamp(8.5, 14.0);
    let hov = cx.listener(move |v, e: &bool, w, cx| v.on_grid_item_hover(&rel_hov, *e, w, cx));
    let b = div().box_at(cx0, cy0, w, h).id(("grid-item", idx));
    let b = b
        .pad_xy(pxp, pyp)
        .bdr(rad, bg, bdr)
        .col_box()
        .opacity(p.5.opacity);
    let b = b.items_center().justify_start().g(gap).cursor_pointer();
    let on_l = |v: &mut V, i, ev: &MDown, w: &mut W, cx: &mut Cx| v.on_grid_item_down(i, ev, w, cx);
    let mut card = on_item_clicks(b.on_hover(hov), idx, it.clone(), on_l, cx);
    if lifted {
        let fill = t.elevated.alpha(pick(t.is_dark, 0.88, 0.92));
        let (rim, sh_c) = (t.accent.alpha(0.86), b_a(pick(t.is_dark, 0.44, 0.22)));
        card = card.child(render_tilted_backing(tilt, 12.0, fill, rim, sh_c));
    }
    let off = (
        pick(lifted, tilt * 0.45, 0.0),
        pick(lifted, 0.0, pulse.offset_y),
    );
    let waiting = (!lifted && v.launch_pending).then_some((t.elevated, t.ink_primary));
    let iw = if p.5.shared {
        div().sq(ipx).flex_shrink_0()
    } else {
        render_icon_stage(ipx, ipx_a, off, icon, waiting)
    };
    let lbl = render_grid_label(&it.name, it.kind, m, eff, s);
    card = card.child(iw).child(lbl);
    if sel && sel_cnt >= 2 && !lifted {
        let sz = (15.5 * (m.cell_width as f32 / 86.0).sqrt()).clamp(13.5, 18.0);
        let c = center_box().abs_tr(4.0, 4.0).sq(sz);
        let c = c.pill(t.accent, w_a(pick(dk, 0.28, 0.88)));
        card = card.child(c.child(icon_el(Ic::Check, sz * 0.62, t.accent_foreground)));
    }
    if lifted && stack > 1 {
        let b = center_box().abs_tr(-5.0, -5.0).min_w(px(22.0));
        let b = b.h(px(22.0)).px(px(6.0)).pill2(t.accent, w_a(0.96));
        let b = b.txt(11.0, FontWeight::BOLD, t.accent_foreground);
        card = card.child(b.child(stack.to_string()));
    }
    card.into_any_element()
}

fn render_tilted_backing(tilt: f32, rad: f32, fill: Hsla, rim: Hsla, sh: Hsla) -> El {
    let paint = move |b: Bounds<Pixels>, _: (), w: &mut W, _: &mut gpui_kit::App| {
        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
        if bw < 8.0 || bh < 8.0 {
            return;
        }
        let (hw, hh) = (bw * 0.5, bh * 0.5);
        let (cx, cy) = (f32::from(b.origin.x) + hw, f32::from(b.origin.y) + hh);
        let (sa, ca) = tilt.to_radians().sin_cos();
        let cr = rad.clamp(2.0, (bw.min(bh) * 0.45).max(2.0));
        let st = StrokeOptions {
            line_width: 1.4,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
        };
        let r2 = (cr - 0.75).max(1.0);
        let passes = [
            (cx + tilt * 0.7, cy + 9.0, hw, hh, cr, true, sh),
            (cx, cy, hw, hh, cr, true, fill),
            (cx, cy, hw - 0.75, hh - 0.75, r2, false, rim),
        ];
        for (ox, oy, rw, rh, rc, filled, col) in passes {
            let mut pb = if filled {
                PathBuilder::fill()
            } else {
                PathBuilder::stroke(px(1.4)).with_style(PathStyle::Stroke(st))
            };
            let mut started = false;
            let arcs = [
                (rw - rc, -rh + rc, -FRAC_PI_2, 0.0_f32),
                (rw - rc, rh - rc, 0.0, FRAC_PI_2),
                (-rw + rc, rh - rc, FRAC_PI_2, PI),
                (-rw + rc, -rh + rc, PI, 1.5 * PI),
            ];
            for (acx, acy, a0, a1) in arcs {
                for i in 0..=5usize {
                    let a = a0 + (a1 - a0) * (i as f32 / 5.0);
                    let (lx, ly) = (acx + a.cos() * rc, acy + a.sin() * rc);
                    let pt = point(px(ox + lx * ca - ly * sa), px(oy + lx * sa + ly * ca));
                    if !started {
                        pb.move_to(pt);
                        started = true;
                    } else {
                        pb.line_to(pt);
                    }
                }
            }
            pb.close();
            if let Ok(p) = pb.build() {
                w.paint_path(p, col);
            }
        }
    };
    canvas(|_, _, _| {}, paint).abs_fill().into_any_element()
}

fn render_grid_label(name: &str, kind: WK, m: &IconGridMetrics, eff: f32, s: &SC) -> Div {
    let ([fp, lh, lbh, lmw], raw) = (m.label, s.mode == TBM::FullyTransparent);
    let ppx = pick(raw, (4.0 * (fp / 11.5)).clamp(2.5, 5.0), 0.0);
    let bw = (lmw * eff + m.label_slack).max(16.0);
    let aw = (bw - ppx * 2. - 1.).max(12.);
    let bounded = super::caption::caption(name, kind, aw, fp);
    let ec = pick(raw, w_a(0.73), s.ink_muted);
    let ink = pick(raw, w_a(0.96), s.ink);
    let mut lbl = div()
        .col_box()
        .w(px(bw))
        .max_h(px(lbh * eff.max(1.0)))
        .flex_shrink_0()
        .txt(fp, FontWeight::NORMAL, ink)
        .line_height(px(lh))
        .text_center();
    let ext = split_filename_stem_and_ext(&bounded, kind).1;
    for line in bounded.lines().take(2) {
        let row = div()
            .w_full()
            .h(px(lh))
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis();
        lbl = if let Some(ext) = ext.filter(|e| line.ends_with(e)) {
            let hl = HighlightStyle {
                color: Some(ec),
                ..Default::default()
            };
            let text = StyledText::new(line.to_owned())
                .with_highlights([(line.len() - ext.len()..line.len(), hl)]);
            lbl.child(row.child(text))
        } else {
            lbl.child(row.child(line.to_owned()))
        };
    }
    if raw {
        let py = (1.5 * (lh / 15.0)).clamp(1.0, 1.5);
        let rad = (6.0 * (fp / 11.5)).clamp(4.0, 6.5);
        lbl = lbl.pad_xy(ppx, py).r(rad).bg(sl_a(0.44));
    }
    lbl
}

const fn grid_item_z_tier(sliding: bool, arriving: bool) -> u8 {
    if arriving {
        2
    } else if sliding {
        0
    } else {
        1
    }
}

// ── Dense single-column CompactList view ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub struct CompactListMetrics {
    pub row_height: f64,
    pub icon_size: f64,
    pub font_px: f32,
    /// `[left_inset, right_inset, pad_y, row_gap]`
    pub insets: [f64; 4],
    pub content_height: f64,
}

impl CompactListMetrics {
    pub fn compute(org: &Or, count: usize) -> Self {
        let cs = OrganizerContentScale::normalize(org.compact_list_content_scale);
        let s = org.compact_list_item_scale;
        let eff = (pick(s.is_finite(), s.clamp(0.5, 1.65), 1.0) * cs).clamp(0.45, 3.0);
        let row_height = (42.0 * eff).clamp(26.0, 82.0);
        let icon_size = (27.0 * eff).clamp(17.0, 56.0);
        let font_px = (13.0 * eff.sqrt()).clamp(11.0, 18.0) as f32;
        let li = OrganizerContentScale::compact_left_inset(10.0 * eff, eff).max(6.0);
        let ri = (10.0 * eff).clamp(6.0, 22.0);
        let (py, gap) = ((6.0 * eff).clamp(4.0, 16.0), (2.0 * eff).clamp(1.0, 6.0));
        let gaps = count.saturating_sub(1) as f64 * gap;
        let content_height = py * 2.0 + count as f64 * row_height + gaps;
        Self {
            row_height,
            icon_size,
            font_px,
            insets: [li, ri, py, gap],
            content_height,
        }
    }
    pub fn row_extent(&self) -> f64 {
        self.row_height + self.insets[3]
    }
    pub fn scale_uniformly(&self, ratio: f32) -> Self {
        if (ratio - 1.0).abs() <= 1e-4 {
            return *self;
        }
        let (r, r64) = (ratio.max(0.1), f64::from(ratio.max(0.1)));
        Self {
            row_height: self.row_height * r64,
            icon_size: self.icon_size * r64,
            font_px: self.font_px * r,
            insets: self.insets.map(|x| x * r64),
            content_height: self.content_height * r64,
        }
    }
}

pub struct ListSprings {
    pub y: LiquidSpring1D,
    pub h: LiquidSpring1D,
    pub op: LiquidSpring1D,
}
impl Default for ListSprings {
    fn default() -> Self {
        Self {
            y: LiquidSpring1D::new(0.0, SNAPPY_PILL_SPRING),
            h: LiquidSpring1D::new(34.0, SNAPPY_PILL_SPRING),
            op: LiquidSpring1D::new(0.0, QUICK_UI_SPRING),
        }
    }
}

#[derive(Default)]
pub struct CompactListMotionState {
    pub(super) slides: super::list_reorder::RowSlides,
    pub hover_wave: OrganizerHoverWave,
    pub row_motions: Vec<HoverWaveMotion>,
    pub hovered_index: Option<usize>,
    pub hl: ListSprings,
    pub highlight_init: bool,
    pub launch_pulses: LpMap,
    pub viewport_bounds: BoundsSlot,
}

impl CompactListMotionState {
    pub fn viewport_origin(&self) -> Pt {
        self.viewport_bounds.borrow().origin
    }
    pub fn reset(&mut self) {
        self.slides = Default::default();
        self.hover_wave.leave();
        self.hovered_index = None;
        self.row_motions.iter_mut().for_each(HoverWaveMotion::reset);
        self.hl.op.snap(0.0);
        self.highlight_init = false;
        self.launch_pulses.clear();
    }
    pub fn trigger_launch_pulse(&mut self, rel: &str, red: bool) {
        self.launch_from_press(rel, 0.0, red);
    }
    pub(super) fn launch_from_press(&mut self, rel: &str, press: f32, red: bool) {
        let key = rel.to_ascii_lowercase();
        if red {
            self.launch_pulses.remove(&key);
        } else {
            self.launch_pulses
                .entry(key)
                .or_insert_with(|| LaunchPulseMotion::new(LaunchStyle::CompactRow))
                .restart_from_press(LaunchStyle::CompactRow, press, false);
        }
    }
    fn hide_hl(&mut self, red: bool) {
        set_sp(&mut self.hl.op, 0.0, Some(QUICK_UI_CLOSE_SPRING), red);
        if red {
            self.highlight_init = false;
        }
    }
    fn retarget_hl(&mut self, ty: f32, th: f32, sf: f32, snap: bool) {
        if snap {
            self.hl.y.snap(ty);
            self.hl.h.snap(th);
            self.highlight_init = true;
        } else {
            if !within_dpi_deadband(self.hl.y.target(), ty, sf) {
                self.hl.y.set_target(ty);
            }
            if !within_dpi_deadband(self.hl.h.target(), th, sf) {
                self.hl.h.set_target(th);
            }
        }
    }
    pub fn on_pointer_move(&mut self, pos: Vec2, rows: usize, m: &LM, fl: B3, sf: f32) {
        let (mag, drag, red) = fl;
        self.hover_wave.set_availability(mag, drag);
        let ry = pos.y - m.insets[2] as f32;
        if mag && !drag && ry >= 0.0 {
            let _ = self.hover_wave.move_pointer(Vec2::new(pos.x, ry));
        } else {
            self.hover_wave.leave();
        }
        if rows == 0 || drag {
            self.hovered_index = None;
            self.hide_hl(red);
            return;
        }
        let (bh, gap, mut y) = (m.row_height as f32, m.insets[3] as f32, m.insets[2] as f32);
        self.hovered_index = (0..rows).find(|&i| {
            let h = bh * (1.0 + (self.row_scale(i) - 1.0) * 0.55);
            let hit = pos.y >= y - gap * 0.5 && pos.y <= y + h + gap * 0.5;
            y += h + gap;
            hit
        });
        if let Some(i) = self.hovered_index {
            let (ty, th) = self.row_rect_y_h(i, m);
            self.retarget_hl(ty, th, sf, !self.highlight_init || red);
            set_sp(&mut self.hl.op, 1.0, Some(QUICK_UI_SPRING), red);
        } else {
            self.hide_hl(red);
        }
    }
    pub fn on_pointer_leave(&mut self, red: bool) {
        self.hover_wave.leave();
        self.hovered_index = None;
        for m in &mut self.row_motions {
            m.retarget(1.0);
            if red {
                m.reset();
            }
        }
        self.hide_hl(red);
    }
    pub fn row_rect_y_h(&self, target: usize, m: &CompactListMetrics) -> (f32, f32) {
        let (bh, gap) = (m.row_height as f32, m.insets[3] as f32);
        let sh = |i| bh * (1.0 + (self.row_scale(i) - 1.0) * 0.55);
        let y = m.insets[2] as f32 + (0..target).map(|i| sh(i) + gap).sum::<f32>();
        (y, sh(target))
    }
    pub fn row_scale(&self, idx: usize) -> f32 {
        let raw = self
            .row_motions
            .get(idx)
            .map_or(1.0, HoverWaveMotion::scale);
        raw.clamp(1.0, OrganizerHoverWave::MAXIMUM_SCALE)
    }
    pub fn is_active(&self) -> bool {
        self.slides.active()
            || self.row_motions.iter().any(HoverWaveMotion::is_active)
            || !self.hl.y.is_settled()
            || !self.hl.h.is_settled()
            || !self.hl.op.is_settled()
            || self.launch_pulses.values().any(|p| p.is_active())
    }
    pub fn step(&mut self, rows: usize, m: &LM, mag: Mg, dt: f32, sf: f32, red: bool) -> bool {
        if self.row_motions.len() != rows {
            self.row_motions.resize_with(rows, HoverWaveMotion::default);
        }
        let tgts = if mag.0 && self.hover_wave.has_pointer() {
            let ext = m.row_extent() as f32;
            self.hover_wave.row_magnification_scales(rows, ext, mag.1)
        } else {
            vec![1.0_f32; rows]
        };
        let (mut act, dt64) = (self.slides.step(dt, red), f64::from(dt));
        for (mot, &t) in self.row_motions.iter_mut().zip(&tgts) {
            mot.retarget(t);
            if red {
                mot.step(2.0);
            } else if !mot.step(dt64) {
                act = true;
            }
        }
        if let Some(i) = self.hovered_index.filter(|&i| i < rows) {
            let (ty, th) = self.row_rect_y_h(i, m);
            self.retarget_hl(ty, th, sf, red);
        }
        act |= step_sp(&mut self.hl.y, dt, red)
            | step_sp(&mut self.hl.h, dt, red)
            | step_sp(&mut self.hl.op, dt, red);
        if !red {
            snap_deadband(&mut self.hl.y, sf, 1.0, 0.25);
            snap_deadband(&mut self.hl.h, sf, 1.0, 0.25);
        }
        if self.hl.op.is_settled() && self.hl.op.value() <= 0.005 {
            self.highlight_init = false;
        }
        self.launch_pulses.retain(|_, p| {
            let done = p.step(dt, red);
            act |= !done;
            !done
        });
        act && self.is_active()
    }
}

pub(crate) fn compute_list_drag_insertion_y(t: usize, n: usize, m: &LM, sc: f64, vh: f32) -> f32 {
    let (by, rh, gap) = (m.insets[2] as f32, m.row_height as f32, m.insets[3] as f32);
    let idx = t.min(n);
    let raw = if n == 0 || idx == 0 {
        (by - 1.0).max(3.0)
    } else if idx >= n {
        by + n as f32 * rh + n.saturating_sub(1) as f32 * gap + 1.0
    } else {
        by + idx as f32 * rh + (idx as f32 - 0.5) * gap
    };
    if vh > 12.0 {
        let lo = (sc as f32 + 3.0).max(3.0);
        raw.clamp(lo, (sc as f32 + vh - 3.0).max(lo))
    } else {
        raw.max(3.0)
    }
}

pub(crate) fn format_list_meta(k: WK, d: OpD<'_>, q: OpQ<'_>, w: f32, l: Lang) -> Option<String> {
    if w <= 250.0 {
        return None;
    }
    let tr = |zh, en, ja| match l {
        Lang::ChineseSimplified => zh,
        Lang::English => en,
        Lang::Japanese => ja,
    };
    match k {
        WK::PortableTodo => d
            .filter(|m| m.todo_total > 0)
            .map(|m| format!("{}/{}", m.todo_done, m.todo_total)),
        WK::PortableNote | WK::Note => Some(tr("便签", "Note", "メモ").into()),
        WK::Folder => {
            let m = q.map(|m| m.modified_label.trim()).filter(|s| !s.is_empty());
            Some(
                m.unwrap_or_else(|| tr("文件夹", "Folder", "フォルダ"))
                    .into(),
            )
        }
        WK::Organizer => None,
        WK::File | WK::Shortcut | WK::InternetShortcut => {
            let (sz, md, ext) = q.map_or(("", "", ""), |m| {
                (
                    m.size_label.trim(),
                    m.modified_label.trim(),
                    m.ext_badge.trim(),
                )
            });
            match (w > 330.0, !sz.is_empty(), !md.is_empty(), !ext.is_empty()) {
                (true, true, true, _) => Some(format!("{sz} · {md}")),
                (_, true, _, _) => Some(sz.into()),
                (true, false, true, _) => Some(md.into()),
                (_, false, _, true) => Some(ext.into()),
                _ => None,
            }
        }
    }
}

pub(super) fn render_compact_list(
    v: &V,
    o: &Or,
    items: &[WI],
    m: &LM,
    st: St<'_>,
    frame: ContentFrame<'_>,
    cx: &mut Cx,
) -> El {
    let (s, t) = st;
    let ContentFrame {
        filtered,
        scroll,
        scale,
        mut flight,
    } = frame;
    let (i18n, lang) = {
        let c = v.controller.read(cx);
        (c.i18n(), c.language())
    };
    let lm = &v.list_motion;
    let vp_ref = Rc::clone(&lm.viewport_bounds);
    let mb = *lm.viewport_bounds.borrow();
    let (mw, mh) = (f32::from(mb.size.width), f32::from(mb.size.height));
    let k = compact_list_canvas_multiplier(o.canvas_scale) as f32;
    let vp_w = pick(
        mw > 1.0,
        mw,
        (o.compact_list_canvas_width_dip as f32 * k).max(110.0),
    );
    let vp_h = pick(
        mh > 1.0,
        mh,
        (o.compact_list_canvas_height_dip as f32 * k).max(64.0),
    );
    let rows = IconRows::new(scroll, f64::from(vp_h), m.row_extent(), m.insets[2]);
    let px_size = crate::controller::icon_pixels(m.icon_size, scale);
    v.upd(cx, |c, cx| {
        let requests = items
            .iter()
            .enumerate()
            .skip(rows.first.saturating_sub(1))
            .map_while(|(idx, item)| rows.priority(idx).map(|shown| (item, shown)));
        c.prefetch_view(o.id, requests, px_size, cx);
    });
    if items.is_empty() {
        let meta = ("compact-list-empty", filtered, Ic::List);
        return empty_drawer(
            meta,
            (i18n, t),
            vp_ref,
            v.search_loading() || v.controller.read(cx).folder_loading(o.id),
            cx,
        );
    }
    let ad = v.list_drag.as_ref().filter(|d| d.active);
    let [li, ri, py, rg] = m.insets.map(|x| x as f32);
    let b = div().relative().w_full().top(px(-(scroll as f32)));
    let draw = rows.draw(items.len());
    let top = py + draw.start as f32 * m.row_extent() as f32;
    let bottom = py + (items.len() - draw.end) as f32 * m.row_extent() as f32;
    let mut body = b
        .pl(px(li))
        .pr(px(ri))
        .pt(px(top))
        .pb(px(bottom))
        .col_box()
        .g(rg);

    let rp = lm.hl.op.value().clamp(0.0, 1.0);
    let pa = pick(lm.hl.op.target() > 0.5, rp, linear_exit_opacity(rp));
    if ad.is_none() && pa > 0.01 && lm.highlight_init {
        let dk = s.is_dark_surface;
        let (pbg, pbdr) = pick(dk, (w_a(0.10), w_a(0.16)), (w_a(0.58), sl_a(0.10)));
        let hl = div().absolute().left(px(li)).right(px(ri));
        let hl = hl.top(px(lm.hl.y.value())).h(px(lm.hl.h.value().max(18.0)));
        let hl = hl.bdr(8.0, pbg, pbdr).overflow_hidden().opacity(pa);
        let sh = shadow1(b_a(pick(dk, 0.18, 0.06)), 0.0, 2.0, 8.0);
        body = body.child(hl.shadow(sh));
    }

    let mut cursor = top - scroll as f32;
    let mut lifted = None;
    let outside = ad
        .map(|d| d.source_index)
        .filter(|i| *i < items.len() && !draw.contains(i));
    let range = draw.clone();
    for idx in draw.chain(outside) {
        let item = &items[idx];
        let vis = collect_item_visual(v.controller.read(cx), item);
        let key = v.list_key(item);
        let sel = v.grid_state.selection.contains(key);
        let foc = v.grid_state.focused_index == Some(idx);
        let drag = ad.is_some_and(|d| d.source_index == idx);
        let wave = pick(ad.is_none(), lm.row_scale(idx), 1.0);
        let row_h = m.row_height as f32 * (1.0 + (wave - 1.0) * 0.55);
        let fp = m.font_px * (1.0 + (wave - 1.0) * 0.42);
        let ipx = m.icon_size as f32 * wave;
        let k = key.to_ascii_lowercase();
        let pulse = pick(
            drag,
            Lp::REST,
            v.confirmation(item, sample_lp(&lm.launch_pulses, &k, ipx)),
        );
        let base_bg = match (drag, sel) {
            (true, _) => {
                mix_premultiplied_srgb(t.elevated, t.accent, if t.is_dark { 0.15 } else { 0.08 })
                    .alpha(0.98)
            }
            (_, true) => t.accent.alpha(pick(t.is_dark, 0.20, 0.13)),
            _ => tr_bg(),
        };
        let bg = pick(drag, base_bg, flash_bg(base_bg, t.accent, pulse.card_flash));
        let bdr = match (drag, sel, foc) {
            (true, _, _) => t.accent.alpha(0.56),
            (_, true, _) => t.accent.alpha(0.38),
            (_, _, true) => t.accent.alpha(0.32),
            _ => tr_bg(),
        };
        let bdr = launch_border(bdr, t.accent, pulse);
        let press = v.grid_state.press_for(key);
        let pressed = LaunchPulseMotion::pressed_scale(LaunchStyle::CompactRow, press);
        let ipx_a = (ipx * pulse.scale * pick(drag, 1.0, pressed)).max(4.0);
        let icon = item_visual(
            item.kind,
            &vis,
            (ipx_a, 5.0, 5.0, 0.65),
            (false, s.is_dark_surface),
            (t, s),
        );
        let waiting = (!drag && vis.launch_pending).then_some((t.elevated, t.ink_primary));
        let enter = flight.as_deref_mut().map_or(Entrance::REST, |layer| {
            let x = li + 9.0 + ipx * 0.5;
            let y = cursor + row_h * 0.5;
            layer.register(item, idx.saturating_sub(rows.first), [x, y, ipx])
        });
        cursor += row_h + rg;
        let icon_stage = if enter.shared {
            div().sq(ipx).flex_shrink_0()
        } else {
            render_icon_stage(ipx, ipx_a, (0.0, pulse.offset_y), icon, waiting)
        };
        let (dm, qm) = (vis.doc_meta.as_ref(), vis.quick_meta.as_ref());
        let source = v.result_source(idx);
        let meta = source
            .map(str::to_owned)
            .or_else(|| format_list_meta(item.kind, dm, qm, vp_w, lang));
        let abg = pick(
            sel || drag,
            t.accent_active.alpha(0.28),
            t.control_bg_active,
        );
        let r = row_center().id(("compact-list-row", idx)).w_full();
        let r = r
            .h(px(row_h))
            .px(px(8.0))
            .bdr(8.0, bg, bdr)
            .relative()
            .top(px(
                enter.rise + if drag { 0. } else { lm.slides.offset(idx) }
            ))
            .opacity(enter.opacity);
        let r = r.cursor_pointer().active(move |st| st.bg(abg));
        let on_l =
            |v: &mut V, i, ev: &MDown, w: &mut W, cx: &mut Cx| v.on_list_row_down(i, ev, w, cx);
        let r = on_item_clicks(r, idx, item.clone(), on_l, cx);
        let lbl = render_row_label(&item.name, item.kind, fp, s);
        let mut inner = row_center();
        inner = inner.w_full().min_w_0().g(9.0).child(icon_stage).child(lbl);
        if let Some(txt) = meta {
            let raw = s.mode == TBM::FullyTransparent;
            let mc = pick(raw, rgba_u8(226, 232, 240, 0.80), s.ink_muted);
            let mut mt = div().flex_shrink_0().ml_2();
            if source.is_some() {
                mt = mt.max_w(px(vp_w * 0.35)).overflow_hidden().text_ellipsis();
            }
            let mt = mt.txt((fp - 1.5).max(9.5), FontWeight::NORMAL, mc);
            let mt = mt.font_features(tabular_numerals()).whitespace_nowrap();
            inner = inner.child(mt.child(txt));
        } else if item.kind == WK::Organizer {
            inner = inner.child(icon_el(Ic::ChevronRight, 13.0, s.ink_muted));
        }
        let row = r.child(inner);
        if let Some(d) = ad.filter(|_| drag) {
            let y = py + idx as f32 * m.row_extent() as f32 + d.delta;
            let sh = shadow1(b_a(pick(t.is_dark, 0.32, 0.13)), 0., 4., 12.);
            lifted = Some(
                div()
                    .absolute()
                    .left(px(li))
                    .right(px(ri))
                    .top(px(y))
                    .child(row.shadow(sh)),
            );
            if range.contains(&idx) {
                body = body.child(div().h(px(row_h)).flex_shrink_0());
            }
        } else {
            body = body.child(row);
        }
    }

    if let Some(drag) = ad {
        let ly = compute_list_drag_insertion_y(drag.target(), items.len(), m, scroll, vp_h);
        let marker = div()
            .absolute()
            .left(px(li - 3.))
            .top(px(ly + 4.))
            .w(px(3.))
            .h(px((m.row_height as f32 - 6.).max(4.)))
            .rounded_full()
            .bg(t.accent);
        body = body.child(marker).children(lifted);
    }
    let hov = cx.listener(|v, e: &bool, w, cx| {
        if !*e {
            v.on_list_leave(w, cx);
        }
    });
    let dn = cx.listener(|v, ev: &MDown, w, cx| {
        if v.hit_resize_edge(ev.position, w, cx).is_empty() && v.grid_state.selection.clear() {
            v.grid_state.focused_index = None;
            cx.notify();
        }
    });
    let mv = cx.listener(|v, ev: &MMove, w, cx| v.on_list_ptr(ev, true, w, cx));
    let vp = div().id(("compact-list-viewport", uid(o.id))).rel_full();
    let vp = vp.overflow_hidden().on_hover(hov);
    let vp = vp.on_mouse_down(MouseButton::Left, dn).on_mouse_move(mv);
    let vp = on_lmb_up(vp, |v, ev, w, cx| v.on_list_mouse_up(ev, w, cx), cx);
    let vp = bind_rmb(vp, false, cx).child(body);
    vp.on_prepaint(move |b, _, _| *vp_ref.borrow_mut() = b)
        .into_any_element()
}

fn render_row_label(name: &str, kind: WK, fp: f32, s: &SC) -> Div {
    let raw = s.mode == TBM::FullyTransparent;
    let c0 = (w_a(0.96), rgba_u8(226, 232, 240, 0.78));
    let (sc, ec) = pick(raw, c0, (s.ink, s.ink_muted));
    let mut el = match split_filename_stem_and_ext(name, kind) {
        (stem, Some(ext)) => {
            let st_el = div().min_w_0().nowrap_clip().text_color(sc);
            let ex_el = div().flex_shrink_0().whitespace_nowrap().text_color(ec);
            let r = div().flex1_min0().overflow_hidden().row_box();
            let r = r.items_baseline().text_size(px(fp));
            let r = r.font_weight(FontWeight::MEDIUM);
            r.child(st_el.child(stem.to_string()))
                .child(ex_el.child(ext.to_string()))
        }
        _ => {
            let r = div().flex1_min0().txt(fp, FontWeight::MEDIUM, sc);
            r.nowrap_clip().child(name.to_string())
        }
    };
    if raw {
        el = el.pad_xy(6.0, 1.5).r(5.0).bg(sl_a(0.44));
    }
    el
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_labels_balance_the_two_lines_and_keep_the_file_type() {
        let caption = |s| super::super::caption::caption(s, WK::File, 55., 10.);
        assert_eq!(caption("今日工作清单"), "今日工作\n清单");
        assert_eq!(caption("项目计划.md"), "项目\n计划.md");
        assert_eq!(caption("欢迎使用 TuckDesk"), "欢迎使用\nTuckDesk");
        let long = caption("活动策划案与会议总结终稿.pdf");
        assert_eq!(long.lines().count(), 2);
        assert!(long.ends_with("….pdf"));
    }

    #[test]
    fn icon_rows_follow_scroll_and_sparse_slots() {
        let rows = IconRows::new(212., 200., 100., 12.);
        let slots = [12, 5, 6, 99, 9];
        let page: Vec<_> = slots
            .iter()
            .filter_map(|slot| rows.priority(*slot / 3).map(|shown| (*slot, shown)))
            .collect();
        assert_eq!(page, vec![(12, false), (5, false), (6, true), (9, true)]);
        assert_eq!(rows.draw(999), 1..5);
        assert_eq!(rows.draw(1), 1..1);
    }
    use crate::organizer::shared::is_svg_item;
    use proptest::prelude::*;
    use tuckpane_core::models::{OrganizerLayout, OrganizerLimits as L};

    fn item(n: &str) -> WI {
        WI {
            name: n.into(),
            full_path: format!("C:\\t\\{n}"),
            relative_name: n.into(),
            kind: WK::File,
            note_id: None,
            organizer_id: None,
        }
    }

    proptest! {
        #[test]
        fn prop_icon_grid_metrics_zero_clip_continuous_monotonic_and_nan_immune(
            s1 in 0.45_f64..=3.0, delta in 0.0_f64..=0.01, cols in 1i32..=12, rows in 1i32..=12,
        ) {
            let s2 = (s1 + delta).min(3.0);
            let mk = |sc| Or {
                item_scale: 1.0, icon_content_scale: sc,
                layout: OrganizerLayout { rows, columns: cols, ..Default::default() }, ..Default::default()
            };
            let (m1, m2) = (IconGridMetrics::compute(&mk(s1), &[0, 1, 2], false), IconGridMetrics::compute(&mk(s2), &[0, 1, 2], false));
            for m in [m1, m2] {
                prop_assert!(m.label[2] + 1e-4 >= m.label[1] * 2.0 + 3.5);
                prop_assert!(m.cell_height + 1e-4 >= m.icon_size + f64::from(m.card_pad[1] * 2.0 + m.card_pad[2] + m.label[2]) + 2.0);
                prop_assert!(m.cell_width + 1e-4 >= f64::from(m.label[0]) * 5.4 + f64::from(m.card_pad[0] * 2.0) + 2.0 && m.cell_width >= 60.0);
                prop_assert_eq!(m.visible_rows, rows.clamp(L::MINIMUM_GRID_ROWS, L::MAXIMUM_LAYOUT_DIMENSION));
            }
            prop_assert!(m2.cell_height >= m1.cell_height - 1e-9 && m2.cell_width >= m1.cell_width - 1e-9);
            prop_assert!((m2.cell_height - m1.cell_height) <= 2.5 && (m2.cell_width - m1.cell_width) <= 2.5);
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -10.0, 0.0, 1e6] {
                let mb = IconGridMetrics::compute(&mk(bad), &[0], false);
                prop_assert!(mb.cell_height.is_finite() && mb.cell_width.is_finite() && mb.content_height.is_finite());
            }
        }

        #[test]
        fn prop_scale_uniformly_preserves_font_width_ratio(item_s in 0.5_f64..=1.65, cs in 0.5_f64..=2.0, r in 0.5_f32..=1.0) {
            let b = IconGridMetrics::compute(&Or { item_scale: item_s, icon_content_scale: cs, ..Default::default() }, &[0, 1], false);
            let s = b.scale_uniformly(r);
            prop_assert!(((s.label[0] / s.label[3]) - (b.label[0] / b.label[3])).abs() < 1e-4);
            prop_assert!((b.scale_uniformly(1.0).cell_width - b.cell_width).abs() < 1e-9);
        }

        #[test]
        fn prop_two_line_utf8_ellipsis_never_panics_or_splits_zwj(
            s in "([a-zA-Z0-9._ -]|构建脚本|👨‍👩‍👧‍👦|🇨🇳|👍🏽|\n|\t){0,64}",
            w in 8.0_f32..240.0, fp in 8.0_f32..20.0,
        ) {
            let out = super::super::caption::caption(&s,WK::File,w,fp);
            let bad_zwj = out.trim_end_matches('…').ends_with('\u{200D}');
            prop_assert!(!bad_zwj);
            let (stem, ext) = split_filename_stem_and_ext(&out, WK::File);
            prop_assert_eq!(format!("{}{}", stem, ext.unwrap_or("")), out);
        }

        #[test]
        fn prop_compact_list_metrics_finite_and_monotonic(
            s1 in 0.5_f64..=1.65, s2 in 0.5_f64..=1.65, count in 0usize..64,
        ) {
            let (lo, hi) = (s1.min(s2), s1.max(s2));
            let m1 = CompactListMetrics::compute(&Or { compact_list_item_scale: lo, ..Default::default() }, count);
            let m2 = CompactListMetrics::compute(&Or { compact_list_item_scale: hi, ..Default::default() }, count);
            prop_assert!(m1.row_height.is_finite() && m2.row_height >= m1.row_height);
            prop_assert!(m2.icon_size >= m1.icon_size && m2.content_height >= m1.content_height);
            let m_nan = CompactListMetrics::compute(&Or { compact_list_item_scale: f64::NAN, ..Default::default() }, count);
            prop_assert!(m_nan.row_height.is_finite() && m_nan.content_height.is_finite());
        }

        #[test]
        fn prop_list_drag_insertion_y_clamps_to_viewport(
            count in 0usize..32, target in 0usize..40, scroll in 0.0_f64..400.0, vp_h in 20.0_f32..600.0,
        ) {
            let m = CompactListMetrics::compute(&Or::default(), count);
            let y = compute_list_drag_insertion_y(target, count, &m, scroll, vp_h);
            let lo = (scroll as f32 + 3.0).max(3.0);
            prop_assert!(y.is_finite() && y >= lo - 1e-4 && y <= (scroll as f32 + vp_h - 3.0).max(lo) + 1e-4);
        }
    }

    #[test]
    fn grid_and_list_navigation_springs_reflow_svg_and_meta_work() {
        let items = vec![item("a.txt"), item("b.txt"), item("c.txt")];
        let slots = vec![0, 2, 3];
        let mut st = IconGridState {
            focused_index: Some(0),
            ..Default::default()
        };
        st.selection.select_single("a.txt", 0);
        assert_eq!(st.navigate_2d(&items, &slots, 3, 0, 1, false), Some(1));
        assert_eq!(st.navigate_2d(&items, &slots, 3, 0, -1, false), Some(0));
        assert_eq!(st.navigate_2d(&items, &slots, 3, 1, 0, false), Some(2));
        let ok_z = grid_item_z_tier(true, false) < grid_item_z_tier(false, false)
            && grid_item_z_tier(false, false) < grid_item_z_tier(false, true);
        assert!(ok_z && is_svg_item(&item("草图.SVG"), None) && !is_svg_item(&item("a.txt"), None));
        let (it2, os, fs) = (vec![item("a.txt"), item("b.txt")], vec![0, 1], vec![1, 0]);
        let m = IconGridMetrics::compute(&Or::default(), &os, true);
        let eng = FreeGridReorderEngine::new(os.clone(), 0, true, 12, None);
        let p0 = point(px(10.0), px(10.0));
        let mut d = IconGridDragState::new(0, "a.txt".into(), p0, (18.0, -12.0), eng, false, 1);
        (d.active, d.current_window_pos) = (true, point(px(130.0), px(22.0)));
        d.lift_spring.snap(1.12);
        st.begin_landing(&it2, (&os, &fs), &m, &d, 1.25, false);
        assert!(st.arriving_keys.contains("a.txt"));
        let (mut now, mut run) = (Instant::now(), true);
        for _ in 0..180 {
            now += Duration::from_millis(16);
            if !st.step_springs(now, 1.25, false) {
                run = false;
                break;
            }
        }
        assert!(!run && st.spring_offsets.is_empty() && st.arriving_keys.is_empty());
        let org = Or::default();
        for (n, exp) in [(8usize, 8usize), (30, 0)] {
            let its: Vec<_> = (0..n).map(|i| item(&format!("f{i}.txt"))).collect();
            let mk = |(i, it): (usize, &WI)| (it.relative_name.to_ascii_lowercase(), i as i32);
            let old: HashMap<_, _> = its.iter().enumerate().map(mk).collect();
            let ns: Vec<i32> = (0..n as i32).rev().collect();
            let nm = IconGridMetrics::compute(&org, &ns, false);
            st.begin_reflow_slots(&its, &old, &ns, &nm, 1.0, false);
            assert_eq!(st.spring_offsets.len(), exp);
        }
        let lm = CompactListMetrics::compute(&org, 6);
        let mut ls = CompactListMotionState::default();
        let py = lm.insets[2] as f32 + 2.5 * lm.row_extent() as f32;
        ls.on_pointer_move(Vec2::new(60.0, py), 6, &lm, (true, false, false), 1.5);
        assert_eq!(ls.hovered_index, Some(2));
        for _ in 0..45 {
            ls.step(6, &lm, (true, 1.25), 1.0 / 60.0, 1.5, false);
        }
        assert!(ls.row_scale(2) > 1.18 && ls.row_scale(1) < ls.row_scale(2));
        ls.on_pointer_leave(false);
        let fin = (0..180).any(|_| !ls.step(6, &lm, (true, 1.25), 1.0 / 60.0, 1.5, false));
        assert!(fin && ls.hl.op.value() == 0.0);
        let f = FileQuickMeta {
            ext_badge: "PDF".into(),
            size_label: "1.4 MB".into(),
            modified_label: "05-12".into(),
            is_raster_image: false,
            is_svg: false,
        };
        assert_eq!(
            format_list_meta(WK::File, None, Some(&f), 250.0, Lang::English),
            None
        );
        let got = format_list_meta(WK::File, None, Some(&f), 360.0, Lang::English);
        assert_eq!(got.as_deref(), Some("1.4 MB · 05-12"));

        st.trigger_launch_pulse("app.lnk", WK::Shortcut, false);
        st.trigger_launch_pulse("docs", WK::Folder, false);
        assert!(st.has_active_animations() && st.launch_pulses.len() == 2);
        let mut t_g = Instant::now();
        let g_ok = (0..40).any(|_| {
            t_g += Duration::from_millis(16);
            !st.step_springs(t_g, 1.0, false)
        });
        st.trigger_launch_pulse("app.lnk", WK::Shortcut, true);
        assert!(g_ok && st.launch_pulses.is_empty() && !st.has_active_animations());
        ls.trigger_launch_pulse("a.txt", false);
        assert!(ls.is_active() && ls.launch_pulses.len() == 1);
        let l_ok = (0..30).any(|_| !ls.step(6, &lm, (false, 1.0), 1.0 / 60.0, 1.0, false));
        ls.trigger_launch_pulse("a.txt", true);
        assert!(l_ok && ls.launch_pulses.is_empty() && !ls.is_active());
    }
}
