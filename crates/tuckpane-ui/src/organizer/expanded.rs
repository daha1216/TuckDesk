//! Expanded & Station organizer panels: frosted card, dead-centered header, 8-way canvas resize,
//! floating scrollbar, resize grip, Expand<->Collapse morph, and 4-edge Station pull-out drawer.

use super::{content::ContentFrame, flight::FlightLayer, tile::flight_foreground};
use std::f32::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::ElementExt as _;
use gpui_kit::{
    AnyElement as El, Bounds, CursorStyle, Div, FontWeight, InteractiveElement as _, IntoElement,
    LineCap, LineJoin, MouseButton, MouseDownEvent as MDown, ParentElement as _, PathBuilder,
    PathStyle, Pixels, StatefulInteractiveElement as _, StrokeOptions, Styled as _, Window as W,
    canvas, div, point, px,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::layout::{
    CanvasResizeEdge as E, CanvasResizeHitZones, OrganizerContentScale, RectPx,
    StationTransitionMath,
};
use tuckpane_core::models::{
    AppLanguage, CompactVisualStyle as CVS, OrganizerDefinition as Or, OrganizerDockEdge as D,
    OrganizerExpandedContentMode as EM, OrganizerExpansionMode as XM, OrganizerLimits as L,
    OrganizerPlacementMode as P, ThemeBackgroundMode as TBM, ThemeTarget, WidgetItem,
};
use tuckpane_win32::display::{PhysicalPoint as PP, PhysicalRect as PR};

use crate::controller::TransitionPlanState as Tps;
use crate::motion::{LiquidMorphCurve, should_animate};
use crate::organizer::OrganizerWindowView as V;
use crate::organizer::content::{
    CompactListMetrics, IconGridMetrics, IconGridState, compact_list_canvas_multiplier,
    render_compact_list, render_icon_grid,
};
use crate::organizer::shared::{
    ChromeSpec, OV_COL_BTN, OV_COL_REV, OV_DROP, OV_GRIP, OV_SB_OP, OV_SB_W, OV_TAB, OrgUiExt as _,
    SurfaceContext as Sc, ViewCx as Cx, b_a, bg_states, bind_rmb, center_box, collapse_btn,
    compact_tile_corner_radius_dip, compact_tile_size_dip, drawer_chrome, drawer_shell, drop_hint,
    drop_ring, icon_el, ink_a, on_lmb_stop, on_lmb_up, pick, row_center, search_btn, sel_badge,
    sel_badge_data, shadow1, uid, w_a,
};
use crate::theme::{
    ResolvedSurfaceColors as SurfCols, TuckPaneThemeTokens as Tokens, mix_premultiplied_srgb,
    rgba_u8,
};
use crate::widgets::{render_drop_zone_overlay, render_monitor_backdrop_layer};

type Data<'a> = (&'a [WidgetItem], usize);
type StCtx = (I18n, AppLanguage, bool, bool, f32, bool, bool);
type F2 = (f32, f32);
type F4 = (f32, f32, f32, f32);
type St<'a> = (&'a SurfCols, &'a Tokens);

pub const HEADER_BAR_HEIGHT_DIP: f64 = 54.0;
pub const HIDDEN_HEADER_BAR_HEIGHT_DIP: f64 = 28.0;
pub const EXPANDED_FRAME_EXTRA_WIDTH_DIP: f64 = 16.0;
pub const EXPANDED_FRAME_EXTRA_HEIGHT_DIP: f64 = 16.0;
pub const STATION_HEADER_HEIGHT_DIP: f64 = 38.0;
pub const HEADER_QUICK_ACTIONS_MIN_WIDTH_DIP: f32 = 88.0;
pub const HEADER_RIGHT_CLUSTER_GAP_DIP: f32 = 4.0;
pub const COLLAPSE_BUTTON_OUTER_RIM_GUARD_DIP: f64 = 5.5;

pub fn organizer_effective_scale(org: &Or) -> f64 {
    let raw = if org.placement_mode != P::Station && org.expanded_content_mode == EM::CompactList {
        let cs = OrganizerContentScale::normalize(org.compact_list_content_scale);
        org.compact_list_item_scale.clamp(0.5, 1.65) * cs
    } else {
        let cs = OrganizerContentScale::normalize(org.icon_content_scale);
        org.item_scale.clamp(0.5, 1.65) * cs
    };
    pick(raw.is_finite(), raw.clamp(0.45, 3.0), 1.0)
}
pub fn organizer_visual_factor(org: &Or) -> f64 {
    organizer_effective_scale(org).sqrt().clamp(0.78, 1.18)
}
pub fn header_height_dip_scaled(org: &Or) -> f64 {
    let v = organizer_visual_factor(org);
    if org.placement_mode == P::Station {
        (STATION_HEADER_HEIGHT_DIP * v).clamp(32.0, 44.0)
    } else if org.hide_name {
        let col = org.expansion_mode == XM::Collapsible;
        let ch = (34.0 * v).clamp(28.0, 38.0);
        pick(col, ch, HIDDEN_HEADER_BAR_HEIGHT_DIP)
    } else {
        (HEADER_BAR_HEIGHT_DIP * v).clamp(44.0, 62.0)
    }
}
pub fn collapse_button_size_dip(org: &Or) -> f32 {
    let v = organizer_visual_factor(org) as f32;
    let a = (24.0 * v).clamp(22.0, 28.0);
    let b = (28.0 * v).clamp(24.0, 30.0);
    pick(org.placement_mode == P::Station, a, b)
}
pub fn header_quick_button_size_dip(org: &Or) -> f32 {
    (25.0 * organizer_visual_factor(org) as f32).clamp(22.0, 27.0)
}
pub fn compute_header_center_max_width_dip(outer_w: f32, left_w: f32, right_w: f32) -> f32 {
    (outer_w - 2.0 * left_w.max(right_w).max(0.0) - 16.0).max(48.0)
}
fn clamp_lw(v: f64) -> f64 {
    let lo = L::MINIMUM_COMPACT_LIST_CANVAS_WIDTH_DIP;
    v.clamp(lo, L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP)
}
fn clamp_lh(v: f64) -> f64 {
    let lo = L::MINIMUM_COMPACT_LIST_CANVAS_HEIGHT_DIP;
    v.clamp(lo, L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasResizeKind {
    IconGridDimension,
    CompactListFreeSize,
}

#[derive(Debug, Clone)]
pub struct CanvasResizeSession {
    pub kind: CanvasResizeKind,
    pub edge: E,
    pub base_org: Or,
    pub start_cursor: PP,
    pub start_rect: PR,
    pub start_scale: f64,
    pub start_list: (f64, f64),
    pub panel_top_px: i32,
    pub display_scale: f64,
    pub current_scale: f64,
    pub live_grid: (i32, i32),
    pub live_list: (f64, f64),
    pub last_alt_centered: bool,
    pub hw_obs: bool,
}

impl CanvasResizeSession {
    pub fn is_list(&self) -> bool {
        self.kind == CanvasResizeKind::CompactListFreeSize
    }
    pub fn new(o: &Or, edge: E, cur: PP, r: PR, pt: f64, ds: f64) -> Self {
        let safe = ds.max(1.0);
        let st = o.placement_mode == P::Station;
        let list = !st && o.expanded_content_mode == EM::CompactList;
        let (k0, k1) = (
            CanvasResizeKind::CompactListFreeSize,
            CanvasResizeKind::IconGridDimension,
        );
        let raw_s = pick(list, o.compact_list_content_scale, o.icon_content_scale);
        let cs = OrganizerContentScale::normalize(raw_s);
        let (mc, xc, mr, xr) = grid_dimension_bounds(st);
        let lw = clamp_lw(o.compact_list_canvas_width_dip);
        let lh = clamp_lh(o.compact_list_canvas_height_dip);
        let lg = (o.layout.columns.clamp(mc, xc), o.layout.rows.clamp(mr, xr));
        Self {
            kind: pick(list, k0, k1),
            edge,
            base_org: o.clone(),
            start_cursor: cur,
            start_rect: r,
            start_scale: cs,
            start_list: (lw, lh),
            panel_top_px: (pt * safe).round() as i32,
            display_scale: safe,
            current_scale: cs,
            live_grid: lg,
            live_list: (lw, lh),
            last_alt_centered: false,
            hw_obs: false,
        }
    }
}

pub const fn grid_dimension_bounds(is_st: bool) -> (i32, i32, i32, i32) {
    if is_st {
        let (a, b) = (L::MINIMUM_STATION_COLUMNS, L::MAXIMUM_STATION_COLUMNS);
        (a, b, L::MINIMUM_STATION_ROWS, L::MAXIMUM_STATION_ROWS)
    } else {
        let mx = L::MAXIMUM_LAYOUT_DIMENSION;
        (L::MINIMUM_GRID_COLUMNS, mx, L::MINIMUM_GRID_ROWS, mx)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CanvasResizeUpdate {
    pub rect: PR,
    pub scale: f64,
    pub grid: (i32, i32),
    pub list: (f64, f64),
    pub panel: (f64, f64),
}

pub fn apply_live_resize_scale(org: &Or, session: Option<&CanvasResizeSession>) -> Or {
    let mut live = org.clone();
    if let Some(s) = session {
        let norm = OrganizerContentScale::normalize(s.current_scale);
        if s.is_list() {
            live.compact_list_content_scale = norm;
            live.compact_list_canvas_width_dip = s.live_list.0;
            live.compact_list_canvas_height_dip = s.live_list.1;
        } else {
            live.icon_content_scale = norm;
            (live.layout.columns, live.layout.rows) = s.live_grid;
        }
    }
    live
}

pub fn is_inside_collapse_button_exemption(x: f64, y: f64, w: f64, h: f64, org: &Or) -> bool {
    if w <= 24.0 || h <= 24.0 {
        return false;
    }
    let st = org.placement_mode == P::Station;
    let hh = header_height_dip_scaled(org);
    let r = COLLAPSE_BUTTON_OUTER_RIM_GUARD_DIP;
    let on_rim = if st {
        (org.dock_edge != D::Left && x <= r)
            || (org.dock_edge != D::Right && x >= w - r)
            || (org.dock_edge != D::Top && y <= r)
            || (org.dock_edge != D::Bottom && y >= h - r)
    } else {
        x <= r || x >= w - r || y <= r || y >= h - r
    };
    if on_rim {
        return false;
    }
    if !st {
        let layout = super::header::HeaderLayout::new(w as f32, hh as f32);
        let left = f64::from(layout.inset + layout.size) + 1.;
        let right = w - f64::from(layout.inset + layout.right) - 1.;
        return y <= hh + 1. && (x <= left || x >= right);
    }
    let csz = f64::from(collapse_button_size_dip(org));
    let qsz = f64::from(header_quick_button_size_dip(org));
    let has_q = w >= f64::from(HEADER_QUICK_ACTIONS_MIN_WIDTH_DIP);
    let cw = csz + pick(has_q, qsz + f64::from(HEADER_RIGHT_CLUSTER_GAP_DIP), 0.);
    let mh = pick(has_q, qsz.max(csz), csz);
    let (cr, cy) = (w - 15., 1.0 + hh * 0.5);
    x >= cr - cw - 0.5 && x <= cr + 0.5 && y >= cy - mh * 0.5 - 0.5 && y <= cy + mh * 0.5 + 0.5
}

pub fn hit_test_organizer_resize_edge(x: f64, y: f64, w: f64, h: f64, org: &Or) -> E {
    let raw = if org.placement_mode == P::Station {
        CanvasResizeHitZones::hit_test_station(x, y, w, h, org.dock_edge)
    } else {
        let list = org.expanded_content_mode == EM::CompactList;
        CanvasResizeHitZones::hit_test_panel(x, y, w, h, list, 0.0)
    };
    let ex = !raw.is_empty() && is_inside_collapse_button_exemption(x, y, w, h, org);
    pick(ex, E::NONE, raw)
}

pub fn commit_compact_list_resize_dimensions(org: &mut Or, scale: f64, pw: f64, ph: f64) {
    let k = compact_list_canvas_multiplier(org.canvas_scale);
    org.compact_list_content_scale = OrganizerContentScale::normalize(scale);
    org.compact_list_canvas_width_dip = clamp_lw(pw / k);
    let hh = header_height_dip_scaled(org);
    org.compact_list_canvas_height_dip = clamp_lh(((ph - hh) / k).max(1.0));
}

pub fn compute_station_resting_rect_px(org: &Or, wk: PR, scale: f64) -> PR {
    let s = scale.max(1.0);
    let (wd, hd) = expanded_window_size_dip(org);
    let (w, h) = ((wd * s).round() as i32, (hd * s).round() as i32);
    let cx = wk.left + (wk.width() - w) / 2;
    let cy = wk.top + (wk.height() - h) / 2;
    let (x, y) = match org.dock_edge {
        D::Right => (wk.right - w, cy),
        D::Left => (wk.left, cy),
        D::Top => (cx, wk.top),
        D::Bottom => (cx, wk.bottom - h),
    };
    PR::from_xywh(x, y, w, h)
}

fn clamp_end(s: i32, o: i32, d: i32, lim: (i32, i32), wm: i32) -> i32 {
    let lo = (o + lim.0).min(wm);
    (s + d).clamp(lo, wm.min(o + lim.1).max(lo))
}
fn clamp_start(s: i32, e: i32, d: i32, lim: (i32, i32), wm: i32) -> i32 {
    let hi = (e - lim.0).max(wm);
    (s + d).clamp(wm.max(e - lim.1).min(hi), hi)
}
type RzAxisIn = ((i32, i32), i32, (bool, bool), (i32, i32), (i32, i32));
fn rz_axis(a: RzAxisIn, ctr: Option<Option<i32>>) -> (i32, i32) {
    let ((s, e), d, (lo_h, hi_h), lim, wr) = a;
    if !lo_h && !hi_h {
        return (s, e);
    }
    if let Some(c) = ctr {
        let des = ((e - s) + pick(lo_h, -d, d) * 2).clamp(lim.0, lim.1);
        let o = match c {
            Some(cv) => (cv - des / 2).clamp(wr.0, (wr.1 - des).max(wr.0)),
            None => wr.0 + (wr.1 - wr.0 - des) / 2,
        };
        return (o, o + des);
    }
    if hi_h {
        (s, clamp_end(e, s, d, lim, wr.1))
    } else {
        (clamp_start(s, e, d, lim, wr.0), e)
    }
}
type RzP = (RectPx, RectPx);
type RzLim = [(i32, i32); 2];
fn rz_axes(dk: Option<D>, e: E, r: RzP, dl: (i32, i32), lm: RzLim, alt: bool) -> RectPx {
    let ((st, wk), (dx, dy), (lw, lh)) = (r, dl, (lm[0], lm[1]));
    let hx = (e.contains(E::LEFT), e.contains(E::RIGHT));
    let hy = (e.contains(E::TOP), e.contains(E::BOTTOM));
    let (wx, wy) = ((wk.left, wk.right), (wk.top, wk.bottom));
    let cx = alt.then_some(Some(st.left + st.width() / 2));
    let cy = alt.then_some(Some(st.top + st.height() / 2));
    let (l, r) = match dk {
        Some(D::Left) => {
            let re = clamp_end(st.right, wk.left, dx, lw, wk.right);
            (wk.left, pick(hx.1, re, st.right))
        }
        Some(D::Right) => {
            let le = clamp_start(st.left, wk.right, dx, lw, wk.left);
            (pick(hx.0, le, st.left), wk.right)
        }
        Some(D::Top | D::Bottom) => rz_axis(((st.left, st.right), dx, hx, lw, wx), Some(None)),
        None => rz_axis(((st.left, st.right), dx, hx, lw, wx), cx),
    };
    let (t, b) = match dk {
        Some(D::Top) => {
            let be = clamp_end(st.bottom, wk.top, dy, lh, wk.bottom);
            (wk.top, pick(hy.1, be, st.bottom))
        }
        Some(D::Bottom) => {
            let te = clamp_start(st.top, wk.bottom, dy, lh, wk.top);
            (pick(hy.0, te, st.top), wk.bottom)
        }
        Some(D::Left | D::Right) => rz_axis(((st.top, st.bottom), dy, hy, lh, wy), Some(None)),
        None => rz_axis(((st.top, st.bottom), dy, hy, lh, wy), cy),
    };
    RectPx::new(l, t, r, b)
}

fn snap_axis_edge(cur: i32, lo: i32, hi: i32, tol: i32, targets: impl Iterator<Item = i32>) -> i32 {
    let mut best = cur;
    let mut best_d = tol + 1;
    for t in targets {
        let clamped = t.clamp(lo, hi.max(lo));
        let d = (clamped - cur).abs();
        if d <= tol && d < best_d {
            best = clamped;
            best_d = d;
        }
    }
    best
}

pub fn compute_canvas_resize(
    s: &CanvasResizeSession,
    cur: PP,
    alt: bool,
    wk: PR,
) -> CanvasResizeUpdate {
    compute_canvas_resize_aligned(s, cur, alt, wk, None)
}

pub(crate) fn compute_canvas_resize_aligned(
    s: &CanvasResizeSession,
    cur: PP,
    alt: bool,
    wk: PR,
    align_peers: Option<&[PR]>,
) -> CanvasResizeUpdate {
    let dl = (cur.x - s.start_cursor.x, cur.y - s.start_cursor.y);
    let (sc, sr) = (s.display_scale.max(1.0), s.start_rect);
    let sp = RectPx::new(sr.left, sr.top + s.panel_top_px, sr.right, sr.bottom);
    let wp = RectPx::new(wk.left, wk.top + s.panel_top_px, wk.right, wk.bottom);
    let (ww, wh) = (wp.width().max(1), wp.height().max(1));
    let has_h = s.edge.contains(E::LEFT) || s.edge.contains(E::RIGHT);
    let has_v = s.edge.contains(E::TOP) || s.edge.contains(E::BOTTOM);
    let st = !s.is_list() && s.base_org.placement_mode == P::Station;
    let lims = if !s.is_list() {
        let (mc, xc, mr, xr) = grid_dimension_bounds(st);
        let sz = |c: i32, r: i32| {
            let mut o = s.base_org.clone();
            o.icon_content_scale = s.start_scale;
            (o.layout.columns, o.layout.rows) = (c.clamp(mc, xc), r.clamp(mr, xr));
            let (w, h) = expanded_window_size_dip(&o);
            ((w * sc).round() as i32, (h * sc).round() as i32)
        };
        let (bc, br) = (s.base_org.layout.columns, s.base_org.layout.rows);
        let mw = sz(mc, br).0.clamp(60.min(ww), ww);
        let mh = sz(bc, mr).1.clamp(60.min(wh), wh);
        [
            (mw, sz(xc, br).0.min(ww).max(mw)),
            (mh, sz(bc, xr).1.min(wh).max(mh)),
        ]
    } else {
        let hh = header_height_dip_scaled(&s.base_org);
        let k = compact_list_canvas_multiplier(s.base_org.canvas_scale);
        let min_w_dip = (L::MINIMUM_COMPACT_LIST_CANVAS_WIDTH_DIP * k).max(110.0);
        let min_h_dip = (L::MINIMUM_COMPACT_LIST_CANVAS_HEIGHT_DIP * k).max(64.0);
        let rw = (min_w_dip * sc).ceil() as i32;
        let rh = ((hh + min_h_dip) * sc).ceil() as i32;
        let xw = (L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP * sc).floor() as i32;
        let xh = ((hh + L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP) * sc).floor() as i32;
        let (mw, mh) = (rw.clamp(110.min(ww), ww), rh.clamp(90.min(wh), wh));
        [(mw, xw.min(ww).max(mw)), (mh, xh.min(wh).max(mh))]
    };
    let dk = st.then_some(s.base_org.dock_edge);
    let mut np = rz_axes(dk, s.edge, (sp, wp), dl, lims, alt);
    if !alt && let Some(peers) = align_peers {
        let tol = ((10.0 * sc).round() as i32).max(6);
        let ptop = s.panel_top_px;
        if s.edge.contains(E::LEFT) && !s.edge.contains(E::RIGHT) && dk != Some(D::Left) {
            let hi = (np.right - lims[0].0).max(wp.left);
            let lo = wp.left.max(np.right - lims[0].1).min(hi);
            let ts = std::iter::once(wp.left).chain(peers.iter().flat_map(|p| [p.left, p.right]));
            np.left = snap_axis_edge(np.left, lo, hi, tol, ts);
        } else if s.edge.contains(E::RIGHT) && !s.edge.contains(E::LEFT) && dk != Some(D::Right) {
            let lo = (np.left + lims[0].0).min(wp.right);
            let hi = wp.right.min(np.left + lims[0].1).max(lo);
            let ts = std::iter::once(wp.right).chain(peers.iter().flat_map(|p| [p.right, p.left]));
            np.right = snap_axis_edge(np.right, lo, hi, tol, ts);
        }
        if s.edge.contains(E::TOP) && !s.edge.contains(E::BOTTOM) && dk != Some(D::Top) {
            let hi = (np.bottom - lims[1].0).max(wp.top);
            let lo = wp.top.max(np.bottom - lims[1].1).min(hi);
            let ts =
                std::iter::once(wp.top).chain(peers.iter().flat_map(|p| [p.top + ptop, p.bottom]));
            np.top = snap_axis_edge(np.top, lo, hi, tol, ts);
        } else if s.edge.contains(E::BOTTOM) && !s.edge.contains(E::TOP) && dk != Some(D::Bottom) {
            let lo = (np.top + lims[1].0).min(wp.bottom);
            let hi = wp.bottom.min(np.top + lims[1].1).max(lo);
            let ts = std::iter::once(wp.bottom)
                .chain(peers.iter().flat_map(|p| [p.bottom, p.top + ptop]));
            np.bottom = snap_axis_edge(np.bottom, lo, hi, tol, ts);
        }
    }
    let lw = f64::from(np.width().max(1)) / sc;
    let lh = f64::from(np.height().max(1)) / sc;
    let (grid, list) = if !s.is_list() {
        let (mc, xc, mr, xr) = grid_dimension_bounds(st);
        let mut bo = s.base_org.clone();
        bo.icon_content_scale = s.start_scale;
        let bm = IconGridMetrics::compute(&bo, &[], false);
        let hh = header_height_dip_scaled(&bo);
        let nc = if has_h {
            let num = (lw - EXPANDED_FRAME_EXTRA_WIDTH_DIP) - bm.pad_x * 2.0 + bm.gap;
            ((num / (bm.cell_width + bm.gap).max(1.0)).round() as i32).clamp(mc, xc)
        } else {
            s.base_org.layout.columns.clamp(mc, xc)
        };
        let nr = if has_v {
            let num = (lh - hh - EXPANDED_FRAME_EXTRA_HEIGHT_DIP) - bm.pad_y * 2.0 + bm.gap;
            ((num / (bm.cell_height + bm.gap).max(1.0)).round() as i32).clamp(mr, xr)
        } else {
            s.base_org.layout.rows.clamp(mr, xr)
        };
        ((nc, nr), s.live_list)
    } else {
        let hh = header_height_dip_scaled(&s.base_org);
        let k = compact_list_canvas_multiplier(s.base_org.canvas_scale);
        let w = pick(has_h, clamp_lw(lw / k), s.start_list.0);
        let h = pick(has_v, clamp_lh((lh - hh) / k), s.start_list.1);
        (s.live_grid, (w, h))
    };
    let rect = PR::from_ltrb(np.left, np.top - s.panel_top_px, np.right, np.bottom);
    CanvasResizeUpdate {
        rect,
        scale: s.start_scale,
        grid,
        list,
        panel: (lw, lh),
    }
}

pub fn cursor_for_resize_edge(edge: E) -> CursorStyle {
    if edge == E::TOP_LEFT || edge == E::BOTTOM_RIGHT {
        CursorStyle::ResizeUpLeftDownRight
    } else if edge == E::TOP_RIGHT || edge == E::BOTTOM_LEFT {
        CursorStyle::ResizeUpRightDownLeft
    } else if edge.contains(E::LEFT) || edge.contains(E::RIGHT) {
        CursorStyle::ResizeLeftRight
    } else if edge.contains(E::TOP) || edge.contains(E::BOTTOM) {
        CursorStyle::ResizeUpDown
    } else {
        CursorStyle::Arrow
    }
}

pub fn expanded_window_size_dip(org: &Or) -> (f64, f64) {
    let hh = header_height_dip_scaled(org);
    if org.placement_mode == P::Station {
        let m = IconGridMetrics::compute(org, &[], false);
        let w = m.content_width + EXPANDED_FRAME_EXTRA_WIDTH_DIP;
        return (w, hh + m.content_height + EXPANDED_FRAME_EXTRA_HEIGHT_DIP);
    }
    match org.expanded_content_mode {
        EM::CompactList => {
            let k = compact_list_canvas_multiplier(org.canvas_scale);
            let w = (clamp_lw(org.compact_list_canvas_width_dip) * k)
                .clamp(110.0, L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP);
            let h = (clamp_lh(org.compact_list_canvas_height_dip) * k)
                .clamp(64.0, L::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP);
            (w, hh + h)
        }
        EM::Icon => {
            let m = IconGridMetrics::compute(org, &[], false);
            let w = m.content_width + EXPANDED_FRAME_EXTRA_WIDTH_DIP;
            (w, hh + m.content_height + EXPANDED_FRAME_EXTRA_HEIGHT_DIP)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MorphGeometry {
    pub compact: [f32; 4],
    pub cur: [f32; 4],
    pub expanded: [f32; 4],
    pub morph_radius: f32,
}

pub(crate) fn compute_morph_geometry(
    ps: Option<Tps>,
    dims: F4,
    style: CVS,
    p_in: f32,
) -> MorphGeometry {
    let ((vw, vh, cs, er_dip), curve) = (dims, LiquidMorphCurve::DEFAULT);
    let p = LiquidMorphCurve::clamp_progress(p_in);
    let er = er_dip.clamp(0.0, 36.0);
    let (compact, s, e, cr) = if let Some(st) = ps {
        let pl = st.plan;
        let ts = if st.compact_tile_size_dip.is_finite() && st.compact_tile_size_dip > 1.0 {
            st.compact_tile_size_dip as f32
        } else if pl.compact_tile_size_dip.is_finite() && pl.compact_tile_size_dip > 1.0 {
            pl.compact_tile_size_dip
        } else {
            compact_tile_size_dip(cs)
        };
        let cr = compact_tile_corner_radius_dip(ts, style, er);
        let (co, cs2) = (pl.compact_offset_dip, pl.compact_size_dip);
        let (to, eo, es) = (
            pl.compact_tile_offset_dip,
            pl.expanded_offset_dip,
            pl.expanded_size_dip,
        );
        let c = [co.x, co.y, cs2.x.max(1.0), cs2.y.max(1.0)];
        let e = (eo.x, eo.y, es.x.max(1.0), es.y.max(1.0));
        (c, (to.x, to.y, ts, ts), e, cr)
    } else {
        let (w, h) = (vw.max(1.0), vh.max(1.0));
        let ts = compact_tile_size_dip(cs).min(w.min(h));
        let st = ((w - ts) * 0.5, (h - ts) * 0.5, ts, ts);
        let cr = compact_tile_corner_radius_dip(ts, style, er);
        ([st.0, st.1, ts, ts], st, (0.0, 0.0, w, h), cr)
    };
    // Follow the tile horizontally, let the lower edge catch up a little later.
    let y = p * (1.0 - 0.085 * (1.0 - p));
    let (cl, _, cw, _) = curve.interpolate_bounds_xywh(p, s, e);
    let (_, ct, _, ch) = curve.interpolate_bounds_xywh(y, s, e);
    // The spring is allowed to travel past 1. Only the painted surface rebounds.
    // Bound the displacement even if the saved tile and window are far apart.
    let stretch = if p_in.is_finite() {
        (p_in - 1.0).clamp(0.0, 0.014)
    } else {
        0.0
    };
    let limit = tuckpane_core::layout::TransitionCanvasMath::REBOUND_DIP;
    let extra_w = (stretch * cw).min(limit);
    let extra_h = (stretch * ch).min(limit);
    let ax = ((s.0 + s.2 * 0.5 - cl) / cw.max(1.0)).clamp(0.0, 1.0);
    let ay = ((s.1 + s.3 * 0.5 - ct) / ch.max(1.0)).clamp(0.0, 1.0);
    let morph_radius = curve.corner_radius(cr, er, p);
    MorphGeometry {
        compact,
        cur: [
            cl - extra_w * ax,
            ct - extra_h * ay,
            cw + extra_w,
            ch + extra_h,
        ],
        expanded: [e.0, e.1, e.2, e.3],
        morph_radius,
    }
}

pub fn render_expand_collapse_morph(v: &V, org: &Or, data: Data<'_>, w: &mut W, cx: &mut Cx) -> El {
    let phase = v.tx.spring.value();
    let p = LiquidMorphCurve::clamp_progress(phase);
    let sc = Sc::resolve(v, ThemeTarget::Organizer, w, cx);
    let ctrl = v.ctrl(cx);
    let settings = ctrl.settings();
    let scale = settings.resolve_compact_scale(org.placement_mode, org.compact_scale) as f32;
    let vp = w.viewport_size();
    let dims = (vp.width.into(), vp.height.into(), scale, sc.radius);
    let g = compute_morph_geometry(v.tx.plan_state, dims, settings.compact_visual_style, phase);
    let [x, y, cw, ch] = g.cur;
    let [ex, ey, ew, eh] = g.expanded;
    let live = v.live_org(org);
    let header = header_height_dip_scaled(&live) as f32;
    let groups = if v.search.is_none()
        && ctrl
            .state()
            .extensions
            .item_groups
            .get(&org.id)
            .is_some_and(|map| !map.is_empty())
    {
        28.
    } else {
        0.
    };
    // Match the surface border and body insets in drawer_chrome, including the group rail.
    let viewport = [
        ex + 8.,
        ey + 5. + header + groups,
        (ew - 16.).max(1.),
        (eh - header - groups - 16.).max(1.),
    ];
    let source = ctrl
        .folder_snapshot(org.id)
        .map_or(&[][..], |s| s.items.as_ref());
    let mut layer = FlightLayer::new(
        p,
        source,
        viewport,
        live.expanded_content_mode == EM::CompactList,
    );

    // The layout always has its final dimensions. Reveal it through the moving surface,
    // instead of stretching a screen capture or measuring text at fractional scales.
    let body = build_expanded_interior(v, &live, data, (ew, eh, Some(&mut layer)), &sc, cx);
    let clip = div()
        .box_at(ex - x, ey - y, (ew - 2.).max(1.), (eh - 2.).max(1.))
        .child(body);
    let surface = sc.glass_card(g.morph_radius, x, y, clip);
    let shadow = shadow1(
        b_a(pick(sc.tokens.is_dark, 0.24, 0.14) * (1.0 - p)),
        0.,
        3.,
        10.,
    );
    let card = div()
        .box_at(x, y, cw, ch)
        .r(g.morph_radius)
        .shadow(shadow)
        .child(surface);
    let mut stage = div()
        .id(("morph-stage", uid(org.id)))
        .rel_full()
        .overflow_hidden()
        .child(card);
    stage = stage.child(flight_foreground(v, org, &sc, g.compact, &layer, cx));
    // Avoid dispatching a double click to an invisible file under the moving tile.
    if !v.tx.opening || p < 0.90 {
        let opening = v.tx.opening;
        let reverse = cx.listener(move |v: &mut V, ev: &MDown, _, cx| {
            cx.stop_propagation();
            // Don't bounce shut on the second click of a double-click on the tile.
            if ev.click_count == 1 {
                v.set_exp(!opening, cx);
            }
        });
        let guard = div()
            .box_at(x, y, cw, ch)
            .occlude()
            .on_mouse_down(MouseButton::Left, reverse);
        stage = stage.child(guard);
    }
    stage.into_any_element()
}

fn live_resize_cursor(v: &V) -> CursorStyle {
    let e = v
        .resize_session
        .as_ref()
        .map_or(v.hover_resize_edge, |s| s.edge);
    cursor_for_resize_edge(e)
}

pub fn render_expanded_view(v: &V, org: &Or, data: Data<'_>, w: &mut W, cx: &mut Cx) -> El {
    let sc = Sc::resolve(v, ThemeTarget::Organizer, w, cx);
    let (live, vp) = (v.live_org(org), w.viewport_size());
    let dims = (f32::from(vp.width), f32::from(vp.height), None);
    let inner = build_expanded_interior(v, &live, data, dims, &sc, cx);
    let r = sc.radius;
    let glass = sc.glass_card(r, 0.0, 0.0, inner);
    let list = live.expanded_content_mode == EM::CompactList;
    let id = ("expanded-root", uid(org.id));
    let spec = (id, false, list, 0.0, live_resize_cursor(v));
    drawer_shell(spec, glass, cx)
}

type ExpGeom<'a> = (f32, f32, Option<&'a mut FlightLayer>);
fn build_expanded_interior(
    v: &V,
    org: &Or,
    d: Data<'_>,
    g: ExpGeom<'_>,
    sc: &Sc,
    cx: &mut Cx,
) -> El {
    let ((filtered, total), (outer_w, outer_h, flight)) = (d, g);
    let phase = flight.as_ref().map_or(1., |f| f.phase);
    let settled = flight.is_none();
    let (i18n, lang, missing, hide_col, nscale, fg) = {
        let c = v.controller.read(cx);
        let s = c.settings();
        let miss = c
            .folder_snapshot(org.id)
            .is_some_and(|sn| !sn.directory_exists);
        let ns = s.resolve_expanded_name_scale(org.placement_mode) as f32;
        (
            c.i18n(),
            c.language(),
            miss,
            s.hide_collapse_indicator,
            ns,
            s.free_grid_placement_enabled,
        )
    };
    let live = org;
    let is_f = v.is_filter_active(cx);
    let header = super::header::render(v, live, outer_w, nscale, hide_col, sc, cx);
    let header = if settled {
        header
    } else {
        let ht = LiquidMorphCurve::smoothstep(0.65, 0.90, phase);
        div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .top(px(4. * (1. - ht)))
            .opacity(ht)
            .child(header)
            .into_any_element()
    };
    let st = (&sc.surface, &sc.tokens);
    let frame = ContentFrame {
        filtered: is_f,
        scroll: v.scroll_state.current_offset,
        scale: sc.scale,
        flight,
    };
    let (body_el, content_h) = if live.expanded_content_mode == EM::CompactList {
        let m = CompactListMetrics::compute(live, filtered.len());
        let el = render_compact_list(v, live, filtered, &m, st, frame, cx);
        (el, m.content_height)
    } else {
        let slots = IconGridState::resolve_slots(filtered, live, fg, is_f);
        let drag = v.grid_state.drag.as_ref().is_some_and(|d| d.active);
        let m = IconGridMetrics::compute(live, &slots, drag);
        let el = render_icon_grid(v, live, (filtered, &slots), &m, st, frame, cx);
        (el, m.content_height)
    };
    let body_el = if !settled && filtered.is_empty() {
        div()
            .size_full()
            .opacity(LiquidMorphCurve::smoothstep(0.45, 0.85, phase))
            .child(body_el)
            .into_any_element()
    } else {
        body_el
    };
    let spec = ChromeSpec {
        dims: (content_h, outer_h, 1.),
        counts: (filtered.len(), total),
        fh_pair: (40.0, 30.0),
        ids: ("close-filter-bar-btn", "expanded-toast-pill"),
        toast_bot: 12.0,
        chrome: settled,
    };
    let mut panel = drawer_chrome(v, live, (header, body_el), spec, sc, cx);
    if missing {
        let t = &sc.tokens;
        let b = div().id("recreate-storage-btn").cursor_pointer();
        let b = bg_states(
            b.pad_xy(10.0, 4.0).r(8.0).bg(t.accent),
            t.accent_hover,
            t.accent_active,
        );
        let b = b.txt(11.5, FontWeight::SEMIBOLD, t.accent_foreground);
        let btn = on_lmb_stop(b, |v, _, _, cx| v.rebuild_missing_storage(cx), cx);
        let btn = btn.child(i18n.get("RecreateStorage").to_string());
        let txt = div().txt(12.0, FontWeight::MEDIUM, t.ink_primary);
        let ic = icon_el(Ic::TriangleAlert, 14.0, t.warning);
        let msg = row_center()
            .g(6.0)
            .child(ic)
            .child(txt.child(i18n.get("MissingStorage").to_string()));
        let bar = row_center().abs_lr_b(14.0, 14.0, 12.0).pad_xy(12.0, 8.0);
        let bar = bar.bdr(10.0, t.elevated, t.warning.alpha(0.65));
        panel = panel.child(bar.justify_between().g(10.0).child(msg).child(btn));
    }
    if settled {
        let dp = v.overlays.val(OV_DROP);
        if dp > 0.01 {
            let r = sc.radius;
            let h = Some(drop_hint(lang).into());
            let dk = sc.surface.is_dark_surface;
            panel = panel.child(render_drop_zone_overlay(r, dp, sc.tokens.accent, dk, h));
        }
    }
    panel.into_any_element()
}

pub fn compute_header_divider_alpha(scroll: f64) -> f32 {
    if !scroll.is_finite() || scroll <= 2.0 {
        0.0
    } else {
        (((scroll - 2.0) / 16.0) as f32).clamp(0.0, 1.0)
    }
}

pub(super) fn scroll_divider(scroll: f64, suppressed: bool, s: &SurfCols) -> Option<El> {
    let a = pick(suppressed, 0.0, compute_header_divider_alpha(scroll));
    (a > 0.002).then(|| {
        let c = ink_a(s.is_dark_surface, 0.11 * a, 0.09 * a);
        div()
            .abs_lr_b(14.0, 14.0, 0.0)
            .h(px(1.0))
            .bg(c)
            .into_any_element()
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarThumbGeometry {
    pub track_top_px: f32,
    pub track_len_px: f32,
    pub thumb_top_px: f32,
    pub thumb_len_px: f32,
    pub max_thumb_travel_px: f32,
    pub scrollable_height_px: f64,
}

pub fn compute_scrollbar_thumb(ch: f64, vh: f64, scroll: f64) -> Option<ScrollbarThumbGeometry> {
    if !ch.is_finite() || !vh.is_finite() || vh <= 8.0 || ch <= vh + 1.0 {
        return None;
    }
    let (sc, tl) = ((ch - vh).max(1.0), (vh - 8.0).max(12.0));
    let th = (tl * (vh / ch)).clamp(24.0_f64.min(tl), tl);
    let mt = (tl - th).max(0.0);
    let top = (4.0 + (scroll / sc).clamp(0.0, 1.0) * mt) as f32;
    Some(ScrollbarThumbGeometry {
        track_top_px: 4.0,
        track_len_px: tl as f32,
        thumb_top_px: top,
        thumb_len_px: th as f32,
        max_thumb_travel_px: mt as f32,
        scrollable_height_px: sc,
    })
}

pub(crate) fn render_scrollbar_overlay(
    v: &V,
    o: &Or,
    hv: (f64, f64),
    s: St<'_>,
    cx: &mut Cx,
) -> Option<El> {
    let ((ch, vh), (s, t)) = (hv, s);
    let g = compute_scrollbar_thumb(ch, vh, v.scroll_state.current_offset)?;
    let (a, et) = (v.overlays.val(OV_SB_OP), v.overlays.val(OV_SB_W));
    let dk = s.is_dark_surface;
    let c = if v.scrollbar_drag.is_some() {
        t.accent.alpha(0.92)
    } else {
        mix_premultiplied_srgb(ink_a(dk, 0.42, 0.34), ink_a(dk, 0.72, 0.58), et)
    };
    let slot = Rc::clone(&v.scrollbar_bounds);
    let hov = cx.listener(|v, e: &bool, w, cx| v.on_chrome_hover(2, *e, w, cx));
    let id = ("drawer-scrollbar-track", uid(o.id));
    let b = div().id(id).abs_r_tb(0.0).w(px(13.0));
    let b = b.cursor_pointer().on_hover(hov);
    let dn = move |v: &mut V, ev: &MDown, w: &mut W, cx: &mut Cx| {
        v.on_scrollbar_mouse_down(ev, g, w, cx)
    };
    let tr = on_lmb_stop(b, dn, cx);
    let tr = tr.on_prepaint(move |b, _, _| *slot.borrow_mut() = b);
    let mut tr = on_lmb_up(tr, |v, _, _, cx| v.on_scrollbar_mouse_up(cx), cx);
    if a > 0.005 {
        let th = div().absolute().right(px(3.0)).top(px(g.thumb_top_px));
        let th = th.sz(4.0 + 2.0 * et, g.thumb_len_px).rounded_full();
        tr = tr.child(th.bg(c).opacity(a));
    }
    Some(tr.into_any_element())
}

pub(crate) fn render_resize_grip(v: &V, card_r: f32, s: &SurfCols, t: &Tokens) -> Option<El> {
    let gt = v.overlays.val(OV_GRIP);
    if gt <= 0.01 {
        return None;
    }
    let hov_e = (!v.hover_resize_edge.is_empty()).then_some(v.hover_resize_edge);
    let sess_e = v
        .resize_session
        .as_ref()
        .map(|x| x.edge)
        .filter(|e| !e.is_empty());
    let edge = sess_e.or(hov_e).unwrap_or(v.last_active_resize_edge);
    if edge.is_empty() {
        return None;
    }
    let rest_c = ink_a(s.is_dark_surface, 0.44 * gt, 0.30 * gt);
    let color = pick(
        v.resize_session.is_some(),
        t.accent.alpha(0.84 * gt),
        rest_c,
    );
    if edge.is_corner() {
        let r = (card_r - 3.5).clamp(6.0, 13.0);
        let paint = move |b: Bounds<Pixels>, _: (), w: &mut W, _: &mut gpui_kit::App| {
            let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
            if bw < 24.0 || bh < 24.0 {
                return;
            }
            let (ox, oy, ins) = (f32::from(b.origin.x), f32::from(b.origin.y), 3.5_f32);
            let (cxp, cyp, a0, a1) = if edge == E::TOP_LEFT {
                (ox + ins + r, oy + ins + r, PI, 1.5 * PI)
            } else if edge == E::TOP_RIGHT {
                (ox + bw - ins - r, oy + ins + r, -FRAC_PI_2, 0.0)
            } else if edge == E::BOTTOM_RIGHT {
                (ox + bw - ins - r, oy + bh - ins - r, 0.0, FRAC_PI_2)
            } else {
                (ox + ins + r, oy + bh - ins - r, FRAC_PI_2, PI)
            };
            let st = StrokeOptions {
                line_width: 2.5,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
            };
            let mut pb = PathBuilder::stroke(px(2.5)).with_style(PathStyle::Stroke(st));
            for i in 0..=8usize {
                let a = a0 + (a1 - a0) * (i as f32 / 8.0);
                let pt = point(px(cxp + a.cos() * r), px(cyp + a.sin() * r));
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            if let Ok(path) = pb.build() {
                w.paint_path(path, color);
            }
        };
        return Some(canvas(|_, _, _| {}, paint).abs_fill().into_any_element());
    }
    let is_h = edge == E::TOP || edge == E::BOTTOM;
    let p = div().sz(pick(is_h, 26.0, 2.5), pick(is_h, 2.5, 26.0));
    let pill = p.rounded_full().bg(color);
    let base = div().absolute().flex();
    let host = if is_h {
        let h = base.left_0().right_0().justify_center();
        if edge == E::TOP {
            h.top(px(2.5))
        } else {
            h.bottom(px(2.5))
        }
    } else {
        let v = base.top_0().bottom_0().items_center();
        if edge == E::LEFT {
            v.left(px(2.5))
        } else {
            v.right(px(2.5))
        }
    };
    Some(host.child(pill).into_any_element())
}

// ── Screen-edge pull-out Station drawer (Left / Top / Right / Bottom) ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StationTransitionLayers {
    pub clip: [f32; 4],
    pub content: [f32; 2],
    pub alphas: [f32; 3],
    pub build_content: bool,
}

type StTx = StationTransitionLayers;
pub(crate) fn compute_station_transition_layers(e: D, vw: f32, vh: f32, p: f32, r: bool) -> StTx {
    let p = LiquidMorphCurve::clamp_progress(p);
    let curve = LiquidMorphCurve::DEFAULT;
    let tt = StationTransitionMath::EDGE_TAB_THICKNESS_DIP;
    let (w64, h64, p64) = (f64::from(vw.max(1.0)), f64::from(vh.max(1.0)), f64::from(p));
    let f = StationTransitionMath::get_frame(e, w64, h64, p64, tt, r);
    let (cl, ct) = (f.clip_left as f32, f.clip_top as f32);
    let cw = (f.clip_width() as f32).max(1.0);
    let ch = (f.clip_height() as f32).max(1.0);
    let (sx, sy) = (f.translation_x as f32, f.translation_y as f32);
    let ca = curve.station_content_opacity(p);
    let alphas = [
        curve.station_tab_opacity(p),
        curve.station_shell_opacity(p),
        ca,
    ];
    StationTransitionLayers {
        clip: [cl, ct, cw, ch],
        content: [-cl + sx, -ct + sy],
        alphas,
        build_content: p > 0.01 && ca > 0.01,
    }
}

pub(crate) fn compute_station_edge_capsule(edge: D, cw: f32, ch: f32, ht: f32) -> F4 {
    let (t, cw, ch) = (ht.clamp(0.0, 1.0), cw.max(1.0), ch.max(1.0));
    let (th, ins) = (8.0 + 3.0 * t, (6.0 - 2.0 * t).max(2.0));
    match edge {
        D::Left | D::Right => {
            let vw = th.min(cw);
            let iy = ins.min((ch - 16.0).max(0.0) * 0.5);
            let x = pick(edge == D::Right, (cw - vw).max(0.0), 0.0);
            (x, iy, vw, (ch - 2.0 * iy).max(1.0))
        }
        D::Top | D::Bottom => {
            let vh = th.min(ch);
            let ix = ins.min((cw - 16.0).max(0.0) * 0.5);
            let y = pick(edge == D::Bottom, (ch - vh).max(0.0), 0.0);
            (ix, y, (cw - 2.0 * ix).max(1.0), vh)
        }
    }
}

pub fn render_station_view(v: &V, o: &Or, d: Data<'_>, exp: bool, w: &mut W, cx: &mut Cx) -> El {
    if v.tx.is_in_morph() {
        let p = v.tx.spring.value().clamp(0.0, 1.0);
        return render_station_tx(v, o, d, p, w, cx);
    }
    if exp {
        render_station_expanded(v, o, d, w, cx)
    } else {
        let vp = w.viewport_size();
        let sz = (f32::from(vp.width).max(1.0), f32::from(vp.height).max(1.0));
        render_station_tab(v, o, (0.0, 0.0), sz, w, cx)
    }
}

fn read_station_ctx(v: &V, id: uuid::Uuid, w: &W, cx: &Cx) -> StCtx {
    let c = v.controller.read(cx);
    let s = c.settings();
    let ns = s.resolve_expanded_name_scale(P::Station) as f32;
    let (fg, hc) = (s.free_grid_placement_enabled, s.hide_collapse_indicator);
    (
        c.i18n(),
        c.language(),
        fg,
        hc,
        ns,
        c.is_organizer_drop_hovered(id),
        !should_animate(c, w),
    )
}

fn round_inward<E: gpui_kit::Styled>(el: E, edge: D, r: f32) -> E {
    match edge {
        D::Left => el.rounded_r(px(r)),
        D::Right => el.rounded_l(px(r)),
        D::Top => el.rounded_b(px(r)),
        D::Bottom => el.rounded_t(px(r)),
    }
}

fn seam_accent(edge: D, t: &Tokens) -> El {
    let b = div().absolute().bg(t.accent.alpha(0.75));
    let el = match edge {
        D::Left => b.left_0().top(px(18.0)).bottom(px(18.0)).w(px(2.5)),
        D::Right => b.right_0().top(px(18.0)).bottom(px(18.0)).w(px(2.5)),
        D::Top => b.top_0().left(px(18.0)).right(px(18.0)).h(px(2.5)),
        D::Bottom => b.bottom_0().left(px(18.0)).right(px(18.0)).h(px(2.5)),
    };
    round_inward(el, edge, 999.0).into_any_element()
}

fn render_station_tx(v: &V, org: &Or, data: Data<'_>, p: f32, w: &mut W, cx: &mut Cx) -> El {
    let sc = Sc::resolve(v, ThemeTarget::Station, w, cx);
    let stx = read_station_ctx(v, org.id, w, cx);
    let live = v.live_org(org);
    let (r, vp, edge) = (sc.radius, w.viewport_size(), org.dock_edge);
    let (vw, vh) = (f32::from(vp.width).max(1.0), f32::from(vp.height).max(1.0));
    let l = compute_station_transition_layers(edge, vw, vh, p, stx.6);
    let ([cl, ct, cw, ch], [tab_a, sh_a, cnt_a]) = (l.clip, l.alphas);
    let sa = pick(sc.tokens.is_dark, 0.34, 0.16) * sh_a;
    let sh = shadow1(b_a(sa), 0.0, 6.0, 20.0);
    let wrap = |inner: Div| {
        let h = div().box_at(cl, ct, cw, ch).r(r).shadow(sh.clone());
        h.child(inner.rel_full().r(r).overflow_hidden())
    };
    let s0 = div()
        .id(("station-transition-stage", uid(org.id)))
        .rel_full();
    let mut stage = s0.overflow_hidden();
    // Use the live content in both directions. A synchronous PrintWindow here
    // stalls the first closing frame and loses the slide on a quick reversal.
    if sh_a > 0.01 || l.build_content {
        let shell = (sh_a > 0.01).then(|| {
            let body = div().rel_full().child(seam_accent(edge, &sc.tokens));
            let card = sc.glass_card(r, cl, ct, body);
            let el = div().abs_fill().r(r).overflow_hidden();
            el.opacity(sh_a).child(card)
        });
        let content = l.build_content.then(|| {
            let inner = build_station_inner(v, &live, data, (vh, false), (&sc, stx), cx);
            let bx = div().box_at(l.content[0], l.content[1], vw, vh);
            bx.pad(1.0).opacity(cnt_a).child(inner)
        });
        stage = stage.child(wrap(div().children(shell).children(content)));
    }
    if tab_a > 0.01 {
        let tt = StationTransitionMath::EDGE_TAB_THICKNESS_DIP as f32;
        let is_v = matches!(edge, D::Left | D::Right);
        let tl = (StationTransitionMath::EDGE_TAB_LENGTH_DIP as f32).min(pick(is_v, vh, vw));
        let (tx, ty, tw, th) = match edge {
            D::Left => (0.0, (vh - tl) * 0.5, tt, tl),
            D::Right => ((vw - tt).max(0.0), (vh - tl) * 0.5, tt, tl),
            D::Top => ((vw - tl) * 0.5, 0.0, tl, tt),
            D::Bottom => ((vw - tl) * 0.5, (vh - tt).max(0.0), tl, tt),
        };
        let tab = render_station_tab(v, org, (tx, ty), (tw, th), w, cx);
        let bx = div().box_at(tx, ty, tw, th).opacity(tab_a).child(tab);
        stage = stage.child(bx);
    }
    stage.into_any_element()
}

fn render_station_tab(v: &V, org: &Or, off: F2, sz: F2, w: &mut W, cx: &mut Cx) -> El {
    let sc = Sc::resolve(v, ThemeTarget::Station, w, cx);
    let (t, s) = (&sc.tokens, &sc.surface);
    let drop = v.controller.read(cx).is_organizer_drop_hovered(org.id);
    let (ht, edge) = (pick(drop, 1.0, v.overlays.val(OV_TAB)), org.dock_edge);
    let is_v = matches!(edge, D::Left | D::Right);
    let (cx0, cy0, cw, ch) = compute_station_edge_capsule(edge, sz.0, sz.1, ht);
    let ir = (pick(is_v, cw, ch) * 0.68).clamp(5.0, 8.0);
    let glass = sc.has_acrylic();
    let bg = if glass {
        s.background.alpha((s.background.a + 0.08 * ht).min(0.94))
    } else if s.background.a > 0.14 {
        let a = (s.background.a.max(0.74) + 0.04 + 0.10 * ht).min(0.94);
        s.background.alpha(a)
    } else {
        let dk = rgba_u8(21, 24, 33, 0.78 + 0.14 * ht);
        pick(t.is_dark, dk, w_a(0.82 + 0.12 * ht))
    };
    let hv = v.compact_hovered || ht > 0.2;
    let hv_b = pick(hv, t.accent.alpha(0.55 + 0.28 * ht), s.border);
    let bdr = pick(drop, t.accent.alpha(0.92), hv_b);
    let fl = (34.0 + 10.0 * ht).min((pick(is_v, ch, cw) - 14.0).max(16.0));
    let f = div()
        .sz(pick(is_v, 2.0, fl), pick(is_v, fl, 2.0))
        .rounded_full();
    let f_sh = shadow1(t.accent.alpha(0.32 + 0.26 * ht), 0.0, 0.0, 4.0 + 4.0 * ht);
    let fil = f.bg(t.accent.alpha(0.72 + 0.26 * ht)).shadow(f_sh);
    let id_o = ("station-edge-tab-overlay", uid(org.id));
    let o = center_box().id(id_o).abs_fill().bg(bg);
    let o = o.border_1().border_color(bdr);
    let mut ov = round_inward(
        o.active(|st| st.bg(t.control_bg_active)).child(fil),
        edge,
        ir,
    );
    if drop {
        ov = ov.child(drop_ring(ir, t, None));
    }
    let fb_sh = b_a(pick(t.is_dark, 0.28, 0.12));
    let sh_c = pick(drop || ht > 0.05, t.accent.alpha(0.28 * ht), fb_sh);
    let id_c = ("station-edge-capsule", uid(org.id));
    let c = div().box_at(cx0, cy0, cw, ch).id(id_c).overflow_hidden();
    let sh = shadow1(sh_c, 0.0, 1.0, 5.0 + 4.0 * ht);
    let mut cap = round_inward(c.shadow(sh), edge, ir);
    if glass && let (Some(bd), Some(wr)) = (sc.monitor_backdrop.as_ref(), sc.window_rect_phys) {
        let lay = render_monitor_backdrop_layer(bd, wr, sc.scale, off.0 + cx0, off.1 + cy0);
        cap = cap.child(lay);
    }
    let hov = cx.listener(|v, e: &bool, w, cx| v.on_collapsed_hover(true, *e, w, cx));
    let dn = cx.listener(|v, _: &MDown, _, cx| v.set_exp(true, cx));
    let r = div().id(("station-edge-tab", uid(org.id))).rel_full();
    let r = r.bg(b_a(0.005)).cursor_pointer().on_hover(hov);
    let r = r.on_mouse_down(MouseButton::Left, dn);
    bind_rmb(r, false, cx)
        .child(cap.child(ov))
        .into_any_element()
}

type StIn<'a> = (&'a Sc, StCtx);
fn build_station_inner(
    v: &V,
    o: &Or,
    d: Data<'_>,
    mt: (f32, bool),
    c: StIn<'_>,
    cx: &mut Cx,
) -> El {
    let ((filtered, total), (outer_h, chrome)) = (d, mt);
    let (sc, (i18n, _, fg, hide_col, nscale, _, _)) = c;
    let (t, s, edge) = (&sc.tokens, &sc.surface, o.dock_edge);
    let is_f = v.is_filter_active(cx);
    let slots = IconGridState::resolve_slots(filtered, o, fg, is_f);
    let drag = v.grid_state.drag.as_ref().is_some_and(|d| d.active);
    let m = IconGridMetrics::compute(o, &slots, drag);
    let tf = (13.5 * organizer_visual_factor(o) as f32 * nscale).clamp(11.5, 19.0);
    let bpx = collapse_button_size_dip(o);
    let ipx = (bpx * 0.56).clamp(12.0, 15.0);
    let elbl = i18n.get(match edge {
        D::Left => "DockLeft",
        D::Top => "DockTop",
        D::Right => "DockRight",
        D::Bottom => "DockBottom",
    });
    let title = if o.name.trim().is_empty() {
        i18n.format("StationListNameFormat", &[elbl])
    } else {
        o.name.clone()
    };
    let scroll = ContentFrame {
        filtered: is_f,
        scroll: v.scroll_state.current_offset,
        scale: sc.scale,
        flight: None,
    };
    let staging = v.show_station_tray(cx);
    let grid = if staging {
        v.render_station_tray(sc, cx)
    } else {
        render_icon_grid(v, o, (filtered, &slots), &m, (s, t), scroll, cx)
    };
    let ttl = div().min_w_0().txt(tf, FontWeight::SEMIBOLD, s.ink);
    let ttl = ttl.nowrap_clip().child(title.clone());
    let tag = div().flex_shrink_0().pad_xy(6.0, 1.5).rounded_full();
    let tag = tag
        .bg(s.inner_plate)
        .txt(10.0, FontWeight::MEDIUM, s.ink_muted);
    let tag = tag.whitespace_nowrap().child(elbl.to_string());
    let dot = div().flex_shrink_0().sq(6.0).rounded_full().bg(t.accent);
    let ctr = row_center().size_full().px(px(88.0)).justify_center();
    let ctr = ctr.g(7.0).overflow_hidden();
    let center = if staging {
        v.shelf_header(title, sc, cx)
    } else {
        ctr.child(dot).child(ttl).child(tag).into_any_element()
    };
    let badge = sel_badge_data(v, i18n).map(|(lbl, bp, ba)| {
        let id = "station-selection-clear-btn";
        sel_badge(id, lbl, (bp, ba, true), (t, s), cx)
    });
    let (ht, rt, open) = (
        v.overlays.val(OV_COL_BTN),
        v.overlays.val(OV_COL_REV),
        v.search.is_some(),
    );
    let sop = pick(
        open,
        1.0,
        pick(v.header_hovered || v.panel_hovered, rt.max(0.85), 0.78),
    );
    let sic = (ipx * 0.90).clamp(11.0, 14.0);
    let (sid, sg, sfl) = ("station-search-toggle-btn", (bpx, 0.0, sop), (open, true));
    let sbtn = search_btn(sid, sg, sic, sfl, (t, s), cx);
    let cicon = match edge {
        D::Left => Ic::ChevronLeft,
        D::Right => Ic::ChevronRight,
        D::Top => Ic::ChevronUp,
        D::Bottom => Ic::ChevronDown,
    };
    let g = (bpx, -0.5 * ht, hide_col);
    let hr = (ht, rt, w_a(0.12 + 0.14 * ht));
    let cbtn = collapse_btn("station-collapse-btn", g, (cicon, ipx), hr, t, cx);
    let hov = cx.listener(|v, e: &bool, w, cx| v.on_chrome_hover(0, *e, w, cx));
    let hh = header_height_dip_scaled(o) as f32;
    let id = ("station-header-band", uid(o.id));
    let h = div().id(id).relative().w_full().h(px(hh));
    let h = h.flex_shrink_0().on_hover(hov);
    let tab = (!staging && badge.is_none() && !open).then(|| v.station_toggle(sc, cx));
    let lc = row_center().abs_l_tb(12.0).children(badge).children(tab);
    let rc = row_center()
        .abs_r_tb(12.0)
        .g(5.0)
        .children((!staging).then_some(sbtn))
        .child(cbtn);
    let tr = s.mode == TBM::FullyTransparent;
    let dv = scroll_divider(v.scroll_state.current_offset, tr, s);
    let hdr = bind_rmb(h, false, cx).child(center).child(lc);
    let hdr = hdr.child(rc).children(dv).into_any_element();
    let spec = ChromeSpec {
        dims: (if staging { 0.0 } else { m.content_height }, outer_h, 1.0),
        counts: (filtered.len(), total),
        fh_pair: (38.0, 28.0),
        ids: ("station-filter-close", "station-toast-pill"),
        toast_bot: 10.0,
        chrome,
    };
    drawer_chrome(v, o, (hdr, grid), spec, sc, cx).into_any_element()
}

fn render_station_expanded(v: &V, org: &Or, data: Data<'_>, w: &mut W, cx: &mut Cx) -> El {
    let sc = Sc::resolve(v, ThemeTarget::Station, w, cx);
    let (stx, live) = (read_station_ctx(v, org.id, w, cx), v.live_org(org));
    let r = sc.radius;
    let vh = f32::from(w.viewport_size().height);
    let body = build_station_inner(v, &live, data, (vh, true), (&sc, stx), cx);
    let mut inner = div().rel_full().col_box();
    inner = inner
        .child(seam_accent(live.dock_edge, &sc.tokens))
        .child(body);
    if stx.5 {
        let hint = Some(crate::console::tr(
            stx.1,
            "松开以暂存引用",
            "Drop to keep a reference",
            "ドロップして参照を保存",
        ));
        inner = inner.child(drop_ring(r, &sc.tokens, hint));
    }
    let glass = sc.glass_card(r, 0.0, 0.0, inner);
    let id = ("station-drawer", uid(org.id));
    let spec = (id, true, false, 0.0, live_resize_cursor(v));
    drawer_shell(spec, glass, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use tuckpane_core::models::OrganizerLayout;

    const ALL_8: [E; 8] = [
        E::LEFT,
        E::RIGHT,
        E::TOP,
        E::BOTTOM,
        E::TOP_LEFT,
        E::TOP_RIGHT,
        E::BOTTOM_LEFT,
        E::BOTTOM_RIGHT,
    ];

    fn mk(mode: P, cols: i32, rows: i32, item_s: f64, cs: f64) -> Or {
        let layout = OrganizerLayout {
            rows,
            columns: cols,
            ..Default::default()
        };
        Or {
            placement_mode: mode,
            expanded_content_mode: EM::Icon,
            layout,
            item_scale: item_s,
            icon_content_scale: cs,
            ..Default::default()
        }
    }

    proptest! {
        #[test]
        fn prop_8way_resize_locks_opposite_edges_stays_in_work_area_and_allows_1_row(
            edge_i in 0usize..8, cols in 2i32..=6, rows in 1i32..=5,
            dx in -1200i32..=1200, dy in -1200i32..=1200,
            wk_ox in -1920i32..=1920, wk_oy in -1080i32..=1080, scale in 0.7_f64..=1.5,
        ) {
            prop_assert_eq!(L::MINIMUM_GRID_ROWS, 1);
            let edge = ALL_8[edge_i];
            let wk = PR::from_xywh(wk_ox, wk_oy, 1920, 1080);
            let org = mk(P::Floating, cols, rows, 1.0, scale);
            let (sw, sh) = expanded_window_size_dip(&org);
            let (sw_i, sh_i) = (sw.round() as i32, sh.round() as i32);
            let ox = wk.left + 400.min((wk.width() - sw_i).max(0));
            let oy = wk.top + 300.min((wk.height() - sh_i).max(0));
            let st = PR::from_xywh(ox, oy, sw_i, sh_i);
            let sess = CanvasResizeSession::new(&org, edge, PP::new(st.right, st.bottom), st, 0.0, 1.0);
            let u = compute_canvas_resize(&sess, PP::new(st.right + dx, st.bottom + dy), false, wk);
            let r = u.rect;
            prop_assert!(r.left >= wk.left && r.right <= wk.right && r.top >= wk.top && r.bottom <= wk.bottom);
            prop_assert!((u.scale - sess.start_scale).abs() < 1e-9);
            prop_assert!(u.grid.1 >= L::MINIMUM_GRID_ROWS && u.grid.0 >= L::MINIMUM_GRID_COLUMNS);
            if edge.contains(E::RIGHT) && !edge.contains(E::LEFT) { prop_assert_eq!(r.left, st.left); }
            if edge.contains(E::LEFT) && !edge.contains(E::RIGHT) { prop_assert_eq!(r.right, st.right); }
            if edge.contains(E::BOTTOM) && !edge.contains(E::TOP) { prop_assert_eq!(r.top, st.top); }
            if edge.contains(E::TOP) && !edge.contains(E::BOTTOM) { prop_assert_eq!(r.bottom, st.bottom); }
        }

        #[test]
        fn prop_outer_rim_5_5_priority_and_right_quick_cluster_exemption(
            cols in 2i32..=5, rows in 1i32..=4, scale in 0.65_f64..=1.40,
            hide_name in any::<bool>(), collapsible in any::<bool>(), rim_off in 0.5_f64..=5.4,
        ) {
            let mut org = mk(P::Floating, cols, rows, 1.0, scale);
            org.hide_name = hide_name;
            org.expansion_mode = pick(collapsible, XM::Collapsible, XM::AlwaysExpanded);
            let (w, h) = expanded_window_size_dip(&org);
            for (x, y) in [(rim_off, h * 0.5), (w - rim_off, h * 0.5), (w * 0.5, rim_off), (w * 0.5, h - rim_off), (w - 3.0, 3.0)] {
                prop_assert!(!is_inside_collapse_button_exemption(x, y, w, h, &org));
                prop_assert!(!hit_test_organizer_resize_edge(x, y, w, h, &org).is_empty());
            }
            let hh = header_height_dip_scaled(&org);
            let layout = super::super::header::HeaderLayout::new(w as f32, hh as f32);
            let half = f64::from(layout.size) / 2.;
            let inset = 1. + f64::from(layout.inset);
            let cy = 1. + hh * 0.5;
            let settings = w - inset - half;
            let search = w - inset - f64::from(layout.right) + half;
            for x in [inset + half, search, settings] {
                prop_assert!(is_inside_collapse_button_exemption(x, cy, w, h, &org));
                prop_assert_eq!(hit_test_organizer_resize_edge(x, cy, w, h, &org), E::NONE);
            }
            prop_assert!(is_inside_collapse_button_exemption((search + settings) / 2., cy, w, h, &org));
        }

        #[test]
        fn prop_compact_list_commit_zero_height_jump(scale in 0.5_f64..=2.2, pw in 200.0_f64..=700.0, list_h in 160.0_f64..=600.0) {
            let mut org = Or { placement_mode: P::Floating, expanded_content_mode: EM::CompactList, ..Default::default() };
            let mut probe = org.clone();
            probe.compact_list_content_scale = OrganizerContentScale::normalize(scale);
            let ph = header_height_dip_scaled(&probe) + list_h;
            commit_compact_list_resize_dimensions(&mut org, scale, pw, ph);
            let (cw, ch) = expanded_window_size_dip(&org);
            prop_assert!((cw - pw).abs() < 1e-6 && (ch - ph).abs() < 1e-6);
        }

        #[test]
        fn prop_header_center_symmetry_and_collision_free(outer_w in 100.0_f32..2000.0, left_w in 0.0_f32..200.0, right_w in 0.0_f32..200.0) {
            let w1 = compute_header_center_max_width_dip(outer_w, left_w, right_w);
            let w2 = compute_header_center_max_width_dip(outer_w, right_w, left_w);
            prop_assert!((w1 - w2).abs() < 1e-6 && w1 >= 48.0);
            let side = left_w.max(right_w);
            if outer_w >= 2.0 * side + 64.0 { prop_assert!(w1 + 2.0 * side <= outer_w - 16.0 + 1e-4); }
        }

        #[test]
        fn prop_expanded_size_monotonic_and_station_resting_flush(
            s1 in 0.60_f64..=1.80, step in 0.001_f64..=0.005, edge_i in 0usize..4, wk_ox in -1920i32..=1920,
        ) {
            let (o1, o2) = (mk(P::Floating, 3, 2, 1.0, s1), mk(P::Floating, 3, 2, 1.0, s1 + step));
            let ((w1, h1), (w2, h2)) = (expanded_window_size_dip(&o1), expanded_window_size_dip(&o2));
            prop_assert!(w2 >= w1 && w2 - w1 <= 2.5 && h2 >= h1 && h2 - h1 <= 2.5);
            let edge = [D::Left, D::Right, D::Top, D::Bottom][edge_i];
            let mut st = mk(P::Station, 3, 2, 1.0, s1);
            st.dock_edge = edge;
            let wk = PR::from_xywh(wk_ox, 0, 1920, 1080);
            let r = compute_station_resting_rect_px(&st, wk, 1.0);
            match edge {
                D::Left => prop_assert_eq!(r.left, wk.left),
                D::Right => prop_assert_eq!(r.right, wk.right),
                D::Top => prop_assert_eq!(r.top, wk.top),
                D::Bottom => prop_assert_eq!(r.bottom, wk.bottom),
            }
        }

        #[test]
        fn prop_station_transition_clips_within_viewport_and_anchors_flush(
            edge_i in 0u8..4, vw in 120.0_f32..1000.0, vh in 120.0_f32..1000.0, p in -0.2_f32..1.2,
        ) {
            let edge = [D::Left, D::Right, D::Top, D::Bottom][edge_i as usize];
            let l = compute_station_transition_layers(edge, vw, vh, p, false);
            let [cl, ct, cw, ch] = l.clip;
            prop_assert!(cl >= -1e-3 && ct >= -1e-3 && cl + cw <= vw + 1e-2 && ct + ch <= vh + 1e-2);
            match edge {
                D::Left => prop_assert!(cl.abs() < 1e-3),
                D::Right => prop_assert!((cl + cw - vw).abs() < 1e-2),
                D::Top => prop_assert!(ct.abs() < 1e-3),
                D::Bottom => prop_assert!((ct + ch - vh).abs() < 1e-2),
            }
            if p <= 0.01 { prop_assert!(!l.build_content && l.alphas[0] > 0.95); }
            if p >= 0.15 { prop_assert!(l.alphas[0] + l.alphas[1] >= 0.99); }
        }

        #[test]
        fn prop_station_edge_capsule_stays_flush_and_expands_on_hover(edge_i in 0u8..4, ht in 0.0_f32..=1.0) {
            let edge = [D::Left, D::Right, D::Top, D::Bottom][edge_i as usize];
            let (cw, ch) = pick(matches!(edge, D::Left | D::Right), (14.0, 148.0), (148.0, 14.0));
            let (x, y, w, h) = compute_station_edge_capsule(edge, cw, ch, ht);
            prop_assert!(x >= -1e-4 && y >= -1e-4 && x + w <= cw + 1e-3 && y + h <= ch + 1e-3);
            match edge {
                D::Left => prop_assert_eq!(x, 0.0),
                D::Right => prop_assert!((x + w - cw).abs() < 1e-3),
                D::Top => prop_assert_eq!(y, 0.0),
                D::Bottom => prop_assert!((y + h - ch).abs() < 1e-3),
            }
        }
    }

    #[test]
    fn drawer_motion_does_not_cut_off_the_spring_at_full_size() {
        let frame =
            |phase| compute_morph_geometry(None, (360., 410., 1.56, 19.), CVS::GlassTile, phase);
        let settled = frame(1.0);
        let rebound = frame(1.011);
        assert!(rebound.cur[2] > settled.cur[2]);
        assert!(rebound.cur[3] > settled.cur[3]);
        assert_eq!(rebound.expanded, settled.expanded);
        assert_eq!(rebound.morph_radius, settled.morph_radius);
        assert!(frame(2.0).cur[2] <= 372.0);
    }

    #[test]
    fn rebound_fits_native_canvas_without_moving_the_resting_endpoints() {
        use tuckpane_core::layout::{TransitionCanvasMath, Vec2};
        for scale in [1.0, 1.25, 1.5, 2.] {
            let expanded = RectPx::from_xywh(-1770, 90, 720, 910);
            let tile = RectPx::from_xywh(-1630, 150, 120, 140);
            let plan = TransitionCanvasMath::drawer(
                expanded,
                tile,
                scale,
                49.,
                120. / scale,
                140. / scale,
                Vec2::new(45., 44.),
            );
            let ps = Tps {
                epoch: 2,
                plan,
                target_expanded: true,
                compact_tile_size_dip: 49.,
                compact_corner_radius_dip: 19.,
                prepared: true,
            };
            let canvas = plan.canvas_bounds;
            let cw = canvas.width() as f32 / scale as f32;
            let ch = canvas.height() as f32 / scale as f32;
            let frame = |progress| {
                compute_morph_geometry(Some(ps), (cw, ch, 1., 19.), CVS::GlassTile, progress)
            };
            let [x, y, w, h] = frame(1.014).cur;
            assert!(x >= -0.001 && y >= -0.001 && x + w <= cw + 0.001 && y + h <= ch + 0.001);
            for (screen, local) in [(expanded, frame(1.).cur), (tile, frame(0.).compact)] {
                assert!(
                    (canvas.left as f32 + local[0] * scale as f32 - screen.left as f32).abs()
                        < 0.001
                );
                assert!(
                    (canvas.top as f32 + local[1] * scale as f32 - screen.top as f32).abs() < 0.001
                );
            }
        }
    }

    #[test]
    fn morph_station_corners_cursor_and_scrollbar_contracts() {
        use tuckpane_core::layout::{TransitionCanvasMath, Vec2};
        assert_eq!(
            cursor_for_resize_edge(E::TOP_LEFT),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            cursor_for_resize_edge(E::TOP_RIGHT),
            CursorStyle::ResizeUpRightDownLeft
        );
        assert_eq!(cursor_for_resize_edge(E::NONE), CursorStyle::Arrow);
        assert!(compute_scrollbar_thumb(200.0, 200.0, 0.0).is_none());
        let g = compute_scrollbar_thumb(4000.0, 200.0, 3800.0).expect("scrollable");
        let ok = (g.thumb_len_px - 24.0).abs() < 1e-3
            && (g.thumb_top_px + g.thumb_len_px - 196.0).abs() < 1e-3;
        assert!(ok);
        let tile = f64::from(compact_tile_size_dip(1.56));
        let (re, rc) = (
            RectPx::from_xywh(100, 100, 318, 378),
            RectPx::from_xywh(100, 100, 122, 132),
        );
        let ctr = Vec2::new(61.0, 54.5);
        let plan =
            TransitionCanvasMath::create_with_tile_center(re, rc, 1.0, tile, 122.0, 132.0, ctr);
        let ps = Tps {
            epoch: 7,
            plan,
            target_expanded: true,
            compact_tile_size_dip: tile,
            compact_corner_radius_dip: compact_tile_corner_radius_dip(
                tile as f32,
                CVS::GlassTile,
                19.,
            ),
            prepared: true,
        };
        let d = (318.0, 378.0, 1.56, 14.0);
        for radius in [0.0, 19.0, 36.0] {
            let dims = (d.0, d.1, d.2, radius);
            assert_eq!(
                compute_morph_geometry(Some(ps), dims, CVS::GlassTile, 1.0).morph_radius,
                radius
            );
            assert!(
                compute_morph_geometry(Some(ps), dims, CVS::GlassTile, 0.0).morph_radius
                    <= tile as f32 * 0.5
            );
        }
        let mut prev = compute_morph_geometry(Some(ps), d, CVS::GlassTile, 0.0);
        for i in 1..=10 {
            let cur = compute_morph_geometry(Some(ps), d, CVS::GlassTile, i as f32 / 10.0);
            assert!(cur.cur[2] >= prev.cur[2] - 1e-4 && cur.cur[3] >= prev.cur[3] - 1e-4);
            prev = cur;
        }
    }

    #[test]
    fn canvas_scale_is_continuous_across_all_three_modes_and_preserves_zero_clip() {
        let samples = [0.10, 0.25, 0.50, 0.75, 1.00, 1.10, 1.20];
        let cases = [
            mk(P::Floating, 3, 3, 1.0, 1.0),
            Or {
                placement_mode: P::Floating,
                expanded_content_mode: EM::CompactList,
                ..Default::default()
            },
            mk(P::Station, 3, 3, 1.0, 1.0),
        ];
        for base in cases {
            let mut prev_w = 0.0_f64;
            let mut prev_h = 0.0_f64;
            for cs in samples {
                let mut o = base.clone();
                o.canvas_scale = cs;
                let (w, h) = expanded_window_size_dip(&o);
                assert!(
                    w > prev_w && h > prev_h,
                    "mode={:?}/{:?} canvas_scale={cs} must strictly grow: ({w},{h}) vs ({prev_w},{prev_h})",
                    o.placement_mode,
                    o.expanded_content_mode
                );
                if o.placement_mode == P::Station || o.expanded_content_mode == EM::Icon {
                    let m = IconGridMetrics::compute(&o, &[0, 1, 2], false);
                    let min_h = m.icon_size
                        + f64::from(m.card_pad[1] * 2.0 + m.card_pad[2] + m.label[2])
                        + 2.0;
                    assert!(
                        m.cell_height + 1e-4 >= min_h
                            && m.label[2] + 1e-4 >= m.label[1] * 2.0 + 3.5
                    );
                }
                (prev_w, prev_h) = (w, h);
            }
        }
    }

    #[test]
    fn resize_magnetic_alignment_snaps_active_edge_to_peer_and_skips_when_alt_held() {
        let org = Or {
            placement_mode: P::Floating,
            expanded_content_mode: EM::CompactList,
            ..Default::default()
        };
        let wk = PR::from_xywh(0, 0, 1920, 1080);
        let st = PR::from_xywh(100, 100, 280, 404);
        let peer = PR::from_xywh(420, 100, 280, 404);
        let sess = CanvasResizeSession::new(&org, E::RIGHT, PP::new(st.right, 200), st, 0.0, 1.0);
        // Drag right edge to 415 (within 10px of peer.left = 420)
        let snapped =
            compute_canvas_resize_aligned(&sess, PP::new(415, 200), false, wk, Some(&[peer]));
        assert_eq!(snapped.rect.left, st.left);
        assert_eq!(snapped.rect.right, peer.left);
        // Holding Alt skips magnetic snap
        let alt_u =
            compute_canvas_resize_aligned(&sess, PP::new(415, 200), true, wk, Some(&[peer]));
        assert_ne!(alt_u.rect.right, peer.left);
    }
}
