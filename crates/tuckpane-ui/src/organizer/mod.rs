//! Organizer window view with O(1) `Arc<[WidgetItem]>`
//! frame caching, on-demand physical window rect sync, zero-rAF-at-rest springs, and 8-way resize.

mod activation;
mod caption;
mod capture;
pub mod content;
pub mod expanded;
mod groups;
mod personalize;
pub use personalize::DrawerAppearanceView;
mod drag_scroll;
mod export;
mod flight;
mod header;
mod list_reorder;
mod search;
pub(crate) mod shared;
mod station;
mod tabs;
mod tile;
use tile::render_compact_view;
pub use tile::{TileLayout, compact_window_size_dip};

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Bounds, ClipboardItem, Context, DispatchPhase, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent as MDown,
    MouseMoveEvent as MMove, MouseUpEvent as MUp, ParentElement as _, Pixels, Render, ScrollDelta,
    ScrollEvent, Size, Stateful, Styled as _, Subscription, Task, Window as W, canvas, div, px,
};
use tuckpane_core::grid::{FreeGridReorderEngine, FreeGridSlotMap, MarqueeSelectionMath};
use tuckpane_core::layout::{
    CanvasResizeEdge as Edge, DesktopGridSnapMath, DesktopGridSnapTarget, OrganizerContentScale,
    OrganizerScrollMath, PointDip, PointPx, RectPx, SmoothScrollState, Vec2, WindowAlignmentInsets,
};
use tuckpane_core::models::{
    OrganizerDefinition as Or, OrganizerExpandedContentMode as EM, OrganizerExpansionMode as XM,
    OrganizerLimits as Lim, OrganizerPlacementMode as PM, OrganizerSortCriterion as SC,
    WidgetItem as WI, WidgetItemKind as WK, WidgetPosition,
};
use tuckpane_win32::display::{
    PhysicalPoint as PP, PhysicalRect as PR, cursor_position, display_from_point,
    display_from_window,
};
use tuckpane_win32::shell_launch::launch_with_shell;
use tuckpane_win32::shell_ops::{FilePickerOptions, pick_multiple_files, pick_single_folder};
use tuckpane_win32::window::{
    RawHwnd, get_window_bounds, hwnd_from_window_handle, is_alt_modifier_down,
    is_primary_mouse_button_down, set_window_bounds, set_window_position,
};
use uuid::Uuid;

use self::list_reorder::CompactListDragState;
use crate::controller::{AppController as AppC, AppEvent as Ev, TransitionPlanState as Tps};
use crate::dialogs::{open_delete_organizer_dialog, open_message_dialog, open_text_input_dialog};
use crate::motion::{
    COLLAPSE_SPRING, EXPANSION_SPRING, LazyFrameClock, LiquidSpring1D, MORPH_SETTLE_EPSILON,
    MORPH_SETTLE_VEL_EPSILON, QUICK_UI_CLOSE_SPRING, QUICK_UI_SPRING, SpringParams,
    record_frame_probe, should_animate, within_dpi_deadband,
};
use crate::organizer::content::{
    CompactListMetrics, CompactListMotionState, IconGridDragState, IconGridMetrics, IconGridState,
    MarqueeDragState,
};
use crate::organizer::expanded::{
    CanvasResizeKind, CanvasResizeSession, ScrollbarThumbGeometry as SbG, apply_live_resize_scale,
    commit_compact_list_resize_dimensions, compute_canvas_resize_aligned,
    compute_station_resting_rect_px, cursor_for_resize_edge, header_height_dip_scaled,
    hit_test_organizer_resize_edge, organizer_effective_scale, render_expand_collapse_morph,
    render_expanded_view, render_station_view,
};
use crate::organizer::shared::{
    BatchCopy, BatchCopyPaths, BatchCut, BatchDelete, CompactMotionState, ContextMenuTarget as CMT,
    ItemCopy, ItemCopyPath, ItemCut, ItemDelete, ItemOpen, ItemProperties, ItemReleaseOrganizer,
    ItemRename, ItemReveal, OV_COL_BTN, OV_COL_REV, OV_DROP, OV_FILTER, OV_GRIP, OV_HDR_ACT,
    OV_SB_OP, OV_SB_W, OV_SEL, OV_TAB, OV_TOAST, OrgAddFiles, OrgAddFolder, OrgAlignToDesktopGrid,
    OrgCompactGridGaps, OrgDeleteWindow, OrgDuplicateWindow, OrgImportDesktopSelection,
    OrgNewFolder, OrgNewNote, OrgNewTodo, OrgOpenSettings, OrgOpenStorage, OrgPaste,
    OrgRenameWindow, OrgSortDateModified, OrgSortNameAsc, OrgSortNameDesc, OrgSortSize,
    OrgSortType, OrgSwitchContent, OrgSwitchExpansion, OrgSwitchPlacement, OrgTidyEdgeStack,
    OrgToggleHideName, Pt, ViewCx as Cx, pick, set_sp, show_batch_item_menu, show_organizer_menu,
    show_single_item_menu, step_sp, uid,
};
use crate::theme::apply_locale_typography;
use search::DrawerSearch;

pub use expanded::expanded_window_size_dip;

const RESIZE_SNAP_SPRING: SpringParams = SpringParams::new(42.0, 1.0);
const WHEEL_ZOOM_SPRING: SpringParams = SpringParams::new(26.0, 1.0);
const SCROLLBAR_LINGER: Duration = Duration::from_millis(650);
const TOAST_LINGER: Duration = Duration::from_millis(2500);
const TOAST_MIN_GRACE: Duration = Duration::from_millis(400);

type WkV = gpui_kit::WeakEntity<OrganizerWindowView>;
type I18 = tuckpane_core::i18n::I18n;
type TextPromptCb =
    Box<dyn Fn(String, &Entity<AppC>, &WkV, I18, &mut W, &mut gpui_kit::App) + 'static>;

pub(crate) struct OverlayMotionState {
    pub springs: [LiquidSpring1D; 11],
    pub last_selection_count: usize,
    pub last_toast_message: Option<String>,
}

impl Default for OverlayMotionState {
    fn default() -> Self {
        Self {
            springs: std::array::from_fn(|_| LiquidSpring1D::new(0.0, QUICK_UI_SPRING)),
            last_selection_count: 0,
            last_toast_message: None,
        }
    }
}

impl OverlayMotionState {
    pub fn val(&self, idx: usize) -> f32 {
        self.springs[idx].value().clamp(0.0, 1.0)
    }
    fn retarget(&mut self, idx: usize, target: f32, red: bool) {
        let (sp, t) = (&mut self.springs[idx], target.clamp(0.0, 1.0));
        if (sp.target() - t).abs() > 1e-4 {
            let p = match idx {
                OV_FILTER => SpringParams::new(49., 0.90),
                OV_SEL | OV_HDR_ACT | OV_COL_BTN | OV_COL_REV => SpringParams::new(39., 0.92),
                _ => pick(t > sp.target(), QUICK_UI_SPRING, QUICK_UI_CLOSE_SPRING),
            };
            set_sp(sp, t, Some(p), red);
        } else if red && !sp.is_settled() {
            sp.snap(t);
        }
    }
    fn sync(&mut self, sel: usize, toast: Option<&str>, vals: [f32; 9], red: bool) {
        if sel > 0 {
            self.last_selection_count = sel;
        }
        if let Some(m) = toast {
            self.last_toast_message = Some(m.to_string());
        }
        let idxs = [
            OV_SEL, OV_FILTER, OV_TOAST, OV_COL_REV, OV_HDR_ACT, OV_SB_OP, OV_SB_W, OV_GRIP,
            OV_DROP,
        ];
        for (i, t) in idxs.into_iter().zip(vals) {
            self.retarget(i, t, red);
        }
        if red && sel == 0 {
            self.last_selection_count = 0;
        }
        if red && toast.is_none() {
            self.last_toast_message = None;
        }
    }
    pub fn set_flag(&mut self, idx: usize, on: bool, red: bool) {
        self.retarget(idx, pick(on, 1.0, 0.0), red);
    }
    pub fn is_active(&self) -> bool {
        self.springs.iter().any(|s| !s.is_settled())
    }
    pub fn step(&mut self, dt: f32, red: bool) -> bool {
        if !self.is_active() {
            return false;
        }
        let mut active = false;
        for sp in &mut self.springs {
            active |= step_sp(sp, dt, red);
        }
        let done = |i: usize| self.springs[i].is_settled() && self.springs[i].value() <= 0.005;
        if done(OV_SEL) {
            self.last_selection_count = 0;
        }
        if done(OV_TOAST) {
            self.last_toast_message = None;
        }
        active
    }
}

#[derive(Debug, Clone, Copy)]
struct ToastCountdownState {
    rev: u64,
    hovered: bool,
    remaining: Duration,
    started: Option<Instant>,
}

impl Default for ToastCountdownState {
    fn default() -> Self {
        Self {
            rev: 0,
            hovered: false,
            remaining: TOAST_LINGER,
            started: None,
        }
    }
}

impl ToastCountdownState {
    fn show(&mut self, now: Instant) -> Option<(u64, Duration)> {
        self.rev = self.rev.wrapping_add(1);
        (self.remaining, self.started) = (TOAST_LINGER, (!self.hovered).then_some(now));
        (!self.hovered).then_some((self.rev, self.remaining))
    }
    fn set_hovered(&mut self, hov: bool, has: bool, now: Instant) -> Option<(u64, Duration)> {
        if self.hovered == hov {
            return None;
        }
        self.hovered = hov;
        if !has {
            self.started = None;
            return None;
        }
        if hov {
            if let Some(s) = self.started.take() {
                let dt = now.saturating_duration_since(s);
                self.remaining = self.remaining.saturating_sub(dt);
            }
            return None;
        }
        self.rev = self.rev.wrapping_add(1);
        let d = self.remaining.max(TOAST_MIN_GRACE);
        (self.remaining, self.started) = (d, Some(now));
        Some((self.rev, d))
    }
    fn reset(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        (self.hovered, self.remaining, self.started) = (false, TOAST_LINGER, None);
    }
}

/// Epoch-locked drawer transition state machine (CE-07 hardened against stale and zero epochs).
#[derive(Debug)]
pub(crate) struct DrawerTransition {
    pub spring: LiquidSpring1D,
    station: bool,
    pub opening: bool,
    pub resting_expanded: bool,
    pub active_epoch: u64,
    pending_prepare_epoch: Option<u64>,
    last_committed_epoch: u64,
    pub plan_state: Option<Tps>,
    commit_pending: bool,
    pub awaiting_resting_commit: bool,
}

impl DrawerTransition {
    fn new(exp: bool) -> Self {
        Self {
            station: false,
            spring: LiquidSpring1D::new(pick(exp, 1.0, 0.0), EXPANSION_SPRING),
            opening: exp,
            resting_expanded: exp,
            active_epoch: 0,
            pending_prepare_epoch: None,
            last_committed_epoch: 0,
            plan_state: None,
            commit_pending: false,
            awaiting_resting_commit: false,
        }
    }
    pub fn is_in_morph(&self) -> bool {
        self.awaiting_resting_commit || self.commit_pending || !self.spring.is_settled()
    }
    fn is_stale(&self, ep: u64) -> bool {
        ep == 0
            || ep <= self.last_committed_epoch
            || (self.active_epoch != 0 && ep < self.active_epoch)
            || self.pending_prepare_epoch.is_some_and(|p| ep < p)
    }
    fn arm(&mut self, ep: u64, exp: bool, anim: bool) -> Option<u64> {
        let t = pick(exp, 1.0, 0.0);
        if !anim {
            self.spring.snap(t);
            (self.commit_pending, self.awaiting_resting_commit) = (false, true);
            return Some(ep);
        }
        (self.awaiting_resting_commit, self.commit_pending) = (false, true);
        let p = if self.station {
            pick(
                exp,
                crate::motion::STATION_OPEN,
                crate::motion::STATION_CLOSE,
            )
        } else {
            pick(exp, EXPANSION_SPRING, COLLAPSE_SPRING)
        };
        self.spring.set_target_with_params(t, p);
        None
    }
    fn on_exp(&mut self, exp: bool, cep: Option<u64>, ps: Option<Tps>, a: bool) -> Option<u64> {
        let ep = cep.filter(|&e| !self.is_stale(e))?;
        let ready = ps.filter(|p| p.epoch == ep && p.prepared);
        if self.is_in_morph() && self.active_epoch > 0 && ep > self.active_epoch {
            (self.active_epoch, self.pending_prepare_epoch, self.opening) = (ep, None, exp);
            if ready.is_some() {
                self.plan_state = ready;
            }
            return self.arm(ep, exp, a);
        }
        if ready.is_some() {
            return self.on_prep(ep, exp, ready, a);
        }
        self.pending_prepare_epoch = Some(ep);
        None
    }
    fn on_prep(&mut self, ep: u64, exp: bool, ps: Option<Tps>, a: bool) -> Option<u64> {
        if self.is_stale(ep) {
            return None;
        }
        if ps.is_some() {
            self.plan_state = ps;
        }
        if ep == self.active_epoch && self.awaiting_resting_commit {
            return None;
        }
        (self.active_epoch, self.pending_prepare_epoch, self.opening) = (ep, None, exp);
        self.arm(ep, exp, a)
    }
    fn step_spring(&mut self, dt: f32, red: bool) -> (bool, Option<u64>) {
        if !self.spring.is_settled() {
            if red {
                self.spring.snap(self.spring.target());
            } else {
                self.spring.step(dt);
                let (ep, ev) = (MORPH_SETTLE_EPSILON, MORPH_SETTLE_VEL_EPSILON);
                if !self.spring.is_settled() && self.spring.is_visually_settled(ep, ev) {
                    self.spring.snap(self.spring.target());
                }
            }
        }
        let ce = (self.commit_pending && self.spring.is_settled()).then(|| {
            (self.commit_pending, self.awaiting_resting_commit) = (false, true);
            self.active_epoch
        });
        (!self.spring.is_settled(), ce)
    }
    fn force_reset(&mut self, exp: bool) {
        self.spring.snap(pick(exp, 1.0, 0.0));
        (self.resting_expanded, self.opening) = (exp, exp);
        (self.awaiting_resting_commit, self.commit_pending) = (false, false);
        (
            self.plan_state,
            self.active_epoch,
            self.pending_prepare_epoch,
        ) = (None, 0, None);
    }
    fn on_committed(&mut self, ep: u64, exp: bool) -> bool {
        if self.is_stale(ep) {
            return false;
        }
        self.last_committed_epoch = self.last_committed_epoch.max(ep);
        self.force_reset(exp);
        true
    }
    fn sync_external(&mut self, exp: bool, has_tx: bool) {
        let idle = !has_tx
            && self.pending_prepare_epoch.is_none()
            && self.active_epoch == 0
            && !self.is_in_morph();
        if idle && self.resting_expanded != exp {
            self.force_reset(exp);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollbarDragSession {
    pub start_window_y: f32,
    pub start_scroll_offset: f64,
    pub max_thumb_travel_px: f64,
    pub scrollable_height_px: f64,
}

#[derive(Debug, Clone)]
struct ResizeSnapState {
    rects: (PR, PR),
    grid: (i32, i32),
    scale: f64,
    progress: LiquidSpring1D,
    clock: LazyFrameClock,
    last_rect: Option<PR>,
}

#[derive(Debug, Clone)]
struct WheelZoomSession {
    spring: LiquidSpring1D,
    clock: LazyFrameClock,
    reset: bool,
    anchor: PP,
    base_eff: f64,
    base_list: (f64, f64),
    last_rect: Option<PR>,
}

#[derive(Debug, Clone)]
struct WindowDragSession {
    start_cur: PP,
    start_rect: PR,
    start_local: Pt,
    start_scale: f64,
    logical_size: (f64, f64),
    last_rect: PR,
    flags: (bool, bool, bool, bool), // (active, from_title, from_compact, hw_obs)
}

impl WindowDragSession {
    fn project(&self, cur: PP, scale: f64) -> PR {
        // Keep the original grip in logical pixels. Always project from the
        // starting geometry so repeated crossings cannot compound rounding.
        let ratio = scale / self.start_scale;
        let offset = |delta: i32| (f64::from(delta) * ratio).round() as i32;
        let size = |v: f64| {
            if self.flags.2 {
                (v * scale).ceil() as i32
            } else {
                (v * scale).round() as i32
            }
        };
        let (w, h) = if scale == self.start_scale {
            (self.start_rect.width(), self.start_rect.height())
        } else {
            (size(self.logical_size.0), size(self.logical_size.1))
        };
        PR::from_xywh(
            cur.x - offset(self.start_cur.x - self.start_rect.left),
            cur.y - offset(self.start_cur.y - self.start_rect.top),
            w,
            h,
        )
    }
}

#[derive(Default)]
struct ViewAux {
    rect_phys: Option<PR>,
    rect_dirty: bool,
    last_vp: Size<Pixels>,
    drag_basis: Option<std::sync::Weak<[WI]>>,
    motion_clock: LazyFrameClock,
    col_btn_hov: bool,
    hover_expand_task: Option<Task<()>>,
    leave_col_task: Option<Task<()>>,
    toast_cd: ToastCountdownState,
    toast_task: Option<Task<()>>,
    activation: activation::Activation,
    tab_scroll: f32,
    tab_marker: Option<LiquidSpring1D>,
    drag_scroll: drag_scroll::DragScroll,
    scroll_clock: LazyFrameClock,
    scroll_active: bool,
    sb_hov: bool,
    sb_linger_until: Option<Instant>,
    sb_linger_task: Option<Task<()>>,
    pending_rz_cur: Option<(PP, bool)>,
    pre_draw_sched: bool,
    drag_btn_down: bool,
    last_rz_rect: Option<PR>,
    last_rz_tag: Option<i32>,
    rz_snap: Option<ResizeSnapState>,
    wheel_zoom: Option<WheelZoomSession>,
    win_drag: Option<WindowDragSession>,
    ctx_target: CMT,
    active_sort: Option<SC>,
    menu_until: Option<Instant>,
    menu_task: Option<Task<()>>,
    last_busy: bool,
    dbl_click: DoubleClickTracker,
}

#[derive(Default)]
struct DoubleClickTracker {
    last: Option<(String, Instant, Pt)>,
}

const DOUBLE_CLICK_MAX_INTERVAL: Duration = Duration::from_millis(550);
const DOUBLE_CLICK_MAX_RADIUS_DIP: f32 = 8.0;

impl DoubleClickTracker {
    fn reset(&mut self) {
        self.last = None;
    }
    fn register(
        &mut self,
        key: &str,
        pos: Pt,
        now: Instant,
        ev_click_count: usize,
        plain_modifiers: bool,
    ) -> bool {
        if !plain_modifiers {
            self.last = None;
            return false;
        }
        let within_prev = self.last.as_ref().is_some_and(|(k, t, p)| {
            let close = now.saturating_duration_since(*t) <= DOUBLE_CLICK_MAX_INTERVAL
                && f32::from(pos.x - p.x).hypot(f32::from(pos.y - p.y))
                    <= DOUBLE_CLICK_MAX_RADIUS_DIP;
            k.eq_ignore_ascii_case(key) && (ev_click_count == 2 || close)
        });
        if within_prev {
            self.last = None;
            return true;
        }
        self.last = Some((key.to_string(), now, pos));
        false
    }
}

const fn is_grid_single_click_kind(kind: WK) -> bool {
    matches!(
        kind,
        WK::Organizer | WK::Note | WK::PortableNote | WK::PortableTodo
    )
}

impl ViewAux {
    fn reset_collapse(&mut self) {
        (self.col_btn_hov, self.sb_hov, self.drag_btn_down) = (false, false, false);
        (self.sb_linger_until, self.sb_linger_task) = (None, None);
        (self.pending_rz_cur, self.last_rz_rect, self.last_rz_tag) = (None, None, None);
        (self.rz_snap, self.wheel_zoom, self.leave_col_task) = (None, None, None);
        (self.toast_task, self.menu_until, self.menu_task) = (None, None, None);
        self.dbl_click.reset();
        self.toast_cd.reset();
        self.activation.reset_feedback();
    }
}

fn scroll_dy(ev: &ScrollEvent) -> f64 {
    match ev.delta {
        ScrollDelta::Lines(p) => f64::from(p.y) * 120.0,
        ScrollDelta::Pixels(p) => f64::from(p.y) * 3.0,
    }
}
fn is_compact_list(o: &Or) -> bool {
    o.placement_mode != PM::Station && o.expanded_content_mode == EM::CompactList
}
fn disp_metrics(h: RawHwnd) -> (f64, PR) {
    let fb = || (1.0, PR::from_xywh(0, 0, 1920, 1080));
    display_from_window(h)
        .map(|d| (d.scale_factor().max(1.0), d.work_area))
        .unwrap_or_else(|_| fb())
}
fn live_rect(w: &W) -> Option<PR> {
    let h = hwnd_from_window_handle(w).ok()?;
    get_window_bounds(h).ok().filter(|r| !r.is_empty())
}
fn item_names(items: &[WI]) -> Vec<String> {
    items.iter().map(|i| i.relative_name.clone()).collect()
}
fn moved_past(a: Pt, b: Pt, th: f32) -> bool {
    f32::from(a.x - b.x).hypot(f32::from(a.y - b.y)) >= th
}
fn apply_zoom_proj(o: &mut Or, eff: f64, reset: bool, base_eff: f64, base_list: (f64, f64)) {
    if is_compact_list(o) {
        if reset {
            (o.compact_list_item_scale, o.compact_list_content_scale) = (1.0, eff);
        } else {
            let s = eff / o.compact_list_item_scale.clamp(0.5, 1.65);
            o.compact_list_content_scale = OrganizerContentScale::normalize(s);
        }
        let r = (eff / base_eff.max(0.1)).clamp(0.35, 3.0);
        let mx = Lim::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP;
        let mw = Lim::MINIMUM_COMPACT_LIST_CANVAS_WIDTH_DIP;
        let mh = Lim::MINIMUM_COMPACT_LIST_CANVAS_HEIGHT_DIP;
        o.compact_list_canvas_width_dip = (base_list.0 * r).clamp(mw, mx);
        o.compact_list_canvas_height_dip = (base_list.1 * r).clamp(mh, mx);
    } else if reset {
        (o.item_scale, o.icon_content_scale) = (1.0, eff);
    } else {
        let s = eff / o.item_scale.clamp(0.5, 1.65);
        o.icon_content_scale = OrganizerContentScale::normalize(s);
    }
}
fn toast_alert(vw: &WkV, title: &str, err: String, i: I18, w: &mut W, cx: &mut gpui_kit::App) {
    let _ = vw.update(cx, |v, cx| v.show_toast(err.clone(), cx));
    let ack = i.get("OrganizerCreationAcknowledge");
    open_message_dialog(w, cx, title, err, ack);
}
fn delayed(
    d: Duration,
    f: impl FnOnce(&mut OrganizerWindowView, &mut Cx) + 'static,
    cx: &mut Cx,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(d).await;
        let _ = this.update(cx, f);
    })
}

/// Unified desktop organizer window view hosting Floating, Positioned, or Station modes.
pub struct OrganizerWindowView {
    pub(crate) controller: Entity<AppC>,
    organizer_id: Uuid,
    focus_handle: FocusHandle,
    pub(crate) tx: DrawerTransition,
    pub(crate) overlays: OverlayMotionState,
    pub(crate) compact_motion: CompactMotionState,
    pub(crate) compact_hovered: bool,
    pub(crate) panel_hovered: bool,
    pub(crate) header_hovered: bool,
    pub(crate) renaming_title: bool,
    pub(crate) rename_input: Entity<InputState>,
    search: Option<DrawerSearch>,
    groups: groups::Groups,
    station: station::StationPanel,
    exporting: bool,
    pub(crate) toast_message: Option<String>,
    pub(crate) toast_is_zoom: bool,
    pub(crate) grid_state: IconGridState,
    list_drag: Option<CompactListDragState>,
    pub(crate) list_motion: CompactListMotionState,
    pub(crate) scroll_state: SmoothScrollState,
    pub(crate) scrollbar_bounds: Rc<RefCell<Bounds<Pixels>>>,
    pub(crate) scrollbar_drag: Option<ScrollbarDragSession>,
    pub(crate) hover_resize_edge: Edge,
    pub(crate) last_active_resize_edge: Edge,
    pub(crate) resize_session: Option<CanvasResizeSession>,
    aux: ViewAux,
    _subs: Vec<Subscription>,
}

impl Focusable for OrganizerWindowView {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl OrganizerWindowView {
    pub fn new(controller: Entity<AppC>, organizer_id: Uuid, w: &mut W, cx: &mut Cx) -> Self {
        let focus_handle = cx.focus_handle();
        let (i18n, init_exp, init_rect) = {
            let c = controller.read(cx);
            let r = live_rect(w).or_else(|| c.organizer_window_rect(organizer_id));
            (c.i18n(), c.is_organizer_expanded(organizer_id), r)
        };
        let rp = i18n.get("RenamePlaceholder").to_string();
        let rename_input = cx.new(|cx| InputState::new(w, cx).placeholder(rp));
        let ctrl_sub = cx.subscribe_in(&controller, w, |v, ctrl, ev, w, cx| match ev {
            Ev::LaunchStatusChanged(path) => {
                if !ctrl.read(cx).launch_pending(path) {
                    v.aux.activation.requests.remove(path);
                }
                cx.notify();
            }
            Ev::LaunchFailed(path, error) => v.launch_failed(path, error, cx),
            Ev::OrganizerItemsRefreshed(id) => {
                v.refresh_search(w, cx);
                if *id == v.organizer_id {
                    // Reorder slots and list click targets are indexed into the
                    // original snapshot. Do not apply them to a different file.
                    if (v.grid_state.drag.is_some() || v.list_drag.is_some())
                        && ctrl.read(cx).folder_snapshot(*id).is_none_or(|sn| {
                            !v.aux
                                .drag_basis
                                .as_ref()
                                .is_some_and(|old| old.ptr_eq(&Arc::downgrade(&sn.items)))
                        })
                    {
                        v.cancel_item_drag(cx);
                    }
                    v.groups
                        .invalidate(ctrl.read(cx).state().extensions.item_groups.get(id));
                    v.prune_selection(cx);
                    v.prefetch_icons(cx);
                }
                cx.notify();
            }
            Ev::OrganizerExpansionChanged(id, exp) if *id == v.organizer_id => {
                v.on_tx(ctrl, None, *exp, w, cx);
            }
            Ev::OrganizerTransitionPrepared {
                id,
                epoch,
                target_expanded,
            } if *id == v.organizer_id => {
                v.on_tx(ctrl, Some(*epoch), *target_expanded, w, cx);
            }
            Ev::OrganizerTransitionCommitted {
                id,
                epoch,
                expanded,
            } if *id == v.organizer_id => {
                v.aux.rect_dirty = true;
                if v.tx.on_committed(*epoch, *expanded) {
                    if *expanded {
                        v.refresh_station_references(cx);
                    } else {
                        v.reset_on_collapse(cx);
                    }
                    cx.notify();
                }
            }
            Ev::StationReferencesChanged if ctrl.read(cx).is_station(v.organizer_id) => {
                v.refresh_station_references(cx);
                cx.notify();
            }
            Ev::StateChanged => {
                v.groups.invalidate(
                    ctrl.read(cx)
                        .state()
                        .extensions
                        .item_groups
                        .get(&v.organizer_id),
                );
                if v.station
                    .observe(ctrl.read(cx).state().station_items(v.organizer_id))
                {
                    v.clear_selection(cx);
                    if v.search.is_some() {
                        v.close_filter_bar(w, cx);
                    }
                    v.refresh_station_references(cx);
                }
                v.refresh_search(w, cx);
                v.aux.rect_dirty = true;
                cx.notify();
            }
            Ev::LanguageChanged(_) => {
                let i18n = ctrl.read(cx).i18n();
                let fp = i18n.get("OrganizerFilterPlaceholder").to_string();
                let rp = i18n.get("RenamePlaceholder").to_string();
                if let Some(search) = &v.search {
                    search
                        .input
                        .update(cx, |i, cx| i.set_placeholder(fp, w, cx));
                }
                v.rename_input
                    .update(cx, |i, cx| i.set_placeholder(rp, w, cx));
                cx.notify();
            }
            Ev::DrawerAppearanceChanged(id) if *id == v.organizer_id => cx.notify(),
            Ev::OrganizerMessage(id, msg) if *id == v.organizer_id => v.show_toast(msg.clone(), cx),
            Ev::MonitorBackdropsUpdated => {
                v.aux.rect_dirty = true;
                cx.notify();
            }
            Ev::OrganizerExpansionChanged(..)
            | Ev::AppearanceChanged(_)
            | Ev::IconLoaded(_)
            | Ev::MarqueeSelectionChanged
            | Ev::QuickHideChanged(_) => cx.notify(),
            _ => {}
        });
        let rename_sub = cx.subscribe_in(&rename_input, w, |v, _, ev, w, cx| {
            let hit = matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur);
            if hit && v.renaming_title {
                v.commit_inline_rename(w, cx);
            }
        });
        let obs = cx.observe(&controller, |_, _, cx| cx.notify());
        let aux = ViewAux {
            rect_phys: init_rect,
            rect_dirty: true,
            ..Default::default()
        };
        let view = Self {
            exporting: false,
            station: station::StationPanel::new(controller.read(cx), organizer_id),
            controller,
            organizer_id,
            focus_handle,
            tx: DrawerTransition::new(init_exp),
            overlays: OverlayMotionState::default(),
            compact_motion: CompactMotionState::default(),
            compact_hovered: false,
            panel_hovered: false,
            header_hovered: false,
            renaming_title: false,
            rename_input,
            search: None,
            groups: groups::Groups::default(),
            toast_message: None,
            toast_is_zoom: false,
            grid_state: IconGridState::default(),
            list_drag: None,
            list_motion: CompactListMotionState::default(),
            scroll_state: SmoothScrollState::EMPTY,
            scrollbar_bounds: Rc::new(RefCell::new(Bounds::default())),
            scrollbar_drag: None,
            hover_resize_edge: Edge::NONE,
            last_active_resize_edge: Edge::NONE,
            resize_session: None,
            aux,
            _subs: vec![ctrl_sub, obs, rename_sub],
        };
        view.prefetch_icons(cx);
        view
    }

    fn on_tx(&mut self, ctrl: &Entity<AppC>, prep: Option<u64>, exp: bool, w: &W, cx: &mut Cx) {
        self.aux.rect_dirty = true;
        if exp {
            self.prefetch_icons(cx);
        } else {
            // Preserve the outgoing filter, selection and scroll until the close commits.
            // A reversal must not jump to the top of the unfiltered drawer.
            self.aux.hover_expand_task = None;
        }
        let c = ctrl.read(cx);
        let (a, id) = (should_animate(c, w), self.organizer_id);
        self.tx.station = c.is_station(id);
        let ps = c.transition_plan_state(id);
        let ce = match prep {
            Some(ep) => self.tx.on_prep(ep, exp, ps, a),
            None => self.tx.on_exp(exp, c.active_transition_epoch(id), ps, a),
        };
        if let Some(ep) = ce {
            self.defer_commit_tx(ep, cx);
        }
        cx.notify();
    }

    fn ctrl<'a>(&self, cx: &'a Cx) -> &'a AppC {
        self.controller.read(cx)
    }
    fn upd<R>(&self, cx: &mut Cx, f: impl FnOnce(&mut AppC, &mut Context<AppC>) -> R) -> R {
        self.controller.update(cx, f)
    }
    fn reduce(&self, w: &W, cx: &Cx) -> bool {
        !should_animate(self.ctrl(cx), w)
    }
    fn org(&self, cx: &Cx) -> Option<Or> {
        self.ctrl(cx).organizer(self.organizer_id).cloned()
    }
    pub(crate) fn set_exp(&mut self, exp: bool, cx: &mut Cx) {
        if exp {
            self.aux.hover_expand_task = None;
        }
        let id = self.organizer_id;
        self.upd(cx, |c, cx| c.set_organizer_expanded(id, exp, cx));
    }
    fn toast_err<T>(&mut self, r: Result<T, String>, cx: &mut Cx) {
        if let Err(e) = r {
            self.show_toast(e, cx);
        }
    }
    pub fn organizer_id(&self) -> Uuid {
        self.organizer_id
    }
    pub(crate) fn is_win_drag(&self) -> bool {
        self.aux.win_drag.as_ref().is_some_and(|d| d.flags.0)
    }
    pub(crate) fn is_filter_active(&self, cx: &Cx) -> bool {
        self.search.as_ref().map_or_else(
            || self.groups.active(),
            |s| s.all || !s.input.read(cx).value().trim().is_empty(),
        )
    }
    pub(crate) fn win_rect_phys(&self, c: &AppC) -> Option<PR> {
        let r = self.aux.rect_phys.filter(|r| !r.is_empty());
        r.or_else(|| c.organizer_window_rect(self.organizer_id))
    }
    fn needs_rect_sync(&self, vp: Size<Pixels>) -> bool {
        self.aux.rect_dirty
            || self.aux.rect_phys.is_none()
            || self.aux.last_vp != vp
            || self.aux.win_drag.is_some()
            || self.resize_session.is_some()
            || self.aux.rz_snap.is_some()
            || self.aux.wheel_zoom.is_some()
            || self.tx.is_in_morph()
    }
    pub(crate) fn has_active_drag_session(&self) -> bool {
        self.resize_session.is_some()
            || self.aux.win_drag.is_some()
            || self.scrollbar_drag.is_some()
            || self.grid_state.drag.is_some()
            || self.grid_state.marquee.is_some()
            || self.list_drag.is_some()
            || self.station.drag.is_some()
    }
    fn is_busy(&self) -> bool {
        self.renaming_title
            || self.exporting
            || self.search.is_some()
            || self.has_active_drag_session()
            || self.aux.rz_snap.is_some()
            || self.aux.wheel_zoom.is_some()
            || self.aux.menu_until.is_some_and(|u| Instant::now() < u)
    }
    fn sync_busy(&mut self, cx: &mut Cx) {
        let b = self.is_busy();
        if b != self.aux.last_busy {
            self.aux.last_busy = b;
            self.upd(cx, |c, _| c.set_interaction_busy(self.organizer_id, b));
        }
    }
    fn defer_commit_tx(&self, ep: u64, cx: &mut Cx) {
        let (ctrl, id) = (self.controller.clone(), self.organizer_id);
        cx.defer(move |cx| ctrl.update(cx, |c, _| c.commit_organizer_transition_settled(id, ep)));
    }
    fn mark_menu_open(&mut self, cx: &mut Cx) {
        let hold = Duration::from_secs(2);
        self.aux.menu_until = Some(Instant::now() + hold);
        self.sync_busy(cx);
        let d = hold + Duration::from_millis(50);
        let cb = |v: &mut Self, cx: &mut Cx| {
            v.aux.menu_task = None;
            v.sync_busy(cx);
        };
        self.aux.menu_task = Some(delayed(d, cb, cx));
    }
    fn reset_scroll(&mut self) {
        self.scroll_state = SmoothScrollState::EMPTY;
        self.aux.scroll_active = false;
        self.aux.scroll_clock.reset();
    }
    fn snap_scroll(&mut self, off: f64) {
        let s = &mut self.scroll_state;
        (s.current_offset, s.target_offset, s.velocity) = (off, off, 0.0);
        self.aux.scroll_active = false;
    }
    fn clear_drag_btn_if_idle(&mut self) {
        if !self.has_active_drag_session() {
            self.aux.drag_btn_down = false;
        }
    }
    fn cancel_item_drag(&mut self, cx: &mut Cx) {
        self.aux.drag_scroll.clear();
        self.station.drag = None;
        if self.grid_state.drag.take().is_some() {
            self.grid_state.spring_offsets.clear();
            self.grid_state.arriving_keys.clear();
            self.grid_state.sp = Default::default();
            self.grid_state.ghost_init = false;
        }
        if self.list_drag.take().is_some() {
            self.list_motion.slides = Default::default();
        }
        self.grid_state.marquee = None;
        self.grid_state.set_pressed(None, true);
        self.aux.dbl_click.reset();
        self.clear_drag_btn_if_idle();
        self.sync_busy(cx);
    }
    fn commit_grid_dims(&mut self, cols: i32, rows: i32, cs: f64, w: &mut W, cx: &mut Cx) {
        let norm = OrganizerContentScale::normalize(cs);
        let f = |o: &mut Or| {
            (o.layout.columns, o.layout.rows, o.icon_content_scale) = (cols, rows, norm);
        };
        self.update_live(true, f, w, cx);
    }
    fn reset_on_collapse(&mut self, cx: &mut Cx) {
        self.station.close_history();
        self.toast_message = None;
        self.grid_state.launch_pulses.clear();
        (self.renaming_title, self.search, self.panel_hovered) = (false, None, false);
        (self.header_hovered, self.toast_is_zoom) = (false, false);
        let g = &mut self.grid_state;
        (g.drag, g.marquee, g.focused_index, g.hovered_name) = (None, None, None, None);
        g.selection.clear();
        g.hover_springs.clear();
        g.arriving_keys.clear();
        g.spring_clock.reset();
        g.set_pressed(None, true);
        (self.list_drag, self.resize_session, self.scrollbar_drag) = (None, None, None);
        self.list_motion.reset();
        (self.hover_resize_edge, self.last_active_resize_edge) = (Edge::NONE, Edge::NONE);
        self.reset_scroll();
        self.aux.reset_collapse();
        self.overlays.set_flag(OV_COL_BTN, false, true);
        self.sync_busy(cx);
    }
    pub(crate) fn live_org(&self, org: &Or) -> Or {
        let mut live = apply_live_resize_scale(org, self.resize_session.as_ref());
        if let Some(s) = &self.aux.rz_snap {
            (live.layout.columns, live.layout.rows) = s.grid;
            live.icon_content_scale = OrganizerContentScale::normalize(s.scale);
        }
        if let Some(z) = &self.aux.wheel_zoom {
            let eff = f64::from(z.spring.value()).clamp(0.45, 3.0);
            apply_zoom_proj(&mut live, eff, z.reset, z.base_eff, z.base_list);
        }
        if self.search_all() {
            live.expanded_content_mode = EM::CompactList;
        }
        live
    }
    pub(crate) fn scroll_vp_h(&self, live: &Or, outer_h: f64, fh: f64) -> f64 {
        let m = if is_compact_list(live) {
            f64::from(f32::from(
                self.list_motion.viewport_bounds.borrow().size.height,
            ))
        } else {
            f64::from(f32::from(self.grid_state.viewport_size().height))
        };
        let fb = (outer_h - header_height_dip_scaled(live) - fh - 16.0).max(32.0);
        pick(m > 12.0, m, fb)
    }
    fn scroll_metrics(&self, live: &Or, items: &[WI], fg: bool, cx: &Cx) -> (f64, f64) {
        if is_compact_list(live) {
            let m = CompactListMetrics::compute(live, items.len());
            (m.row_extent(), m.content_height)
        } else {
            let sl = IconGridState::resolve_slots(items, live, fg, self.is_filter_active(cx));
            let m = IconGridMetrics::compute(live, &sl, false);
            (m.row_extent(), m.content_height)
        }
    }
    fn filtered_items(&mut self, cx: &Cx) -> (Arc<[WI]>, usize) {
        let c = self.controller.read(cx);
        let raw = c
            .folder_snapshot(self.organizer_id)
            .map(|s| s.items.clone())
            .unwrap_or_default();
        if let Some(search) = &mut self.search {
            return search.results(raw, cx);
        }
        let total = raw.len();
        if self.groups.active()
            && let Some(map) = c.state().extensions.item_groups.get(&self.organizer_id)
        {
            return (self.groups.filtered(&raw, map), total);
        }
        (raw, total)
    }
    fn prune_selection(&mut self, cx: &Cx) {
        if !self.grid_state.selection.has_selection() || self.search_all() {
            return;
        }
        let sn = self.ctrl(cx).folder_snapshot(self.organizer_id);
        let names = sn.map(|s| item_names(&s.items)).unwrap_or_default();
        self.grid_state.selection.prune(&names);
    }
    fn prefetch_icons(&self, cx: &mut Cx) {
        let id = self.organizer_id;
        self.upd(cx, |c, cx| c.prefetch_organizer_icons(id, false, cx));
    }

    fn show_toast(&mut self, msg: impl Into<String>, cx: &mut Cx) {
        self.show_toast_tagged(msg, false, cx);
    }
    fn toast_key(&mut self, k: &str, cnt: Option<usize>, cx: &mut Cx) {
        let i = self.ctrl(cx).i18n();
        let m = match cnt {
            Some(n) => i.format(k, &[&n.to_string()]),
            None => i.get(k).to_string(),
        };
        self.show_toast(m, cx);
    }
    fn show_toast_tagged(&mut self, msg: impl Into<String>, zoom: bool, cx: &mut Cx) {
        self.aux.activation.retry = None;
        (self.toast_message, self.toast_is_zoom) = (Some(msg.into()), zoom);
        let t = self.aux.toast_cd.show(Instant::now());
        self.aux.toast_task = t.map(|(g, d)| self.arm_toast(g, d, cx));
        cx.notify();
    }
    fn arm_toast(&self, g: u64, d: Duration, cx: &mut Cx) -> Task<()> {
        let f = move |v: &mut Self, cx: &mut Cx| {
            if v.aux.toast_cd.rev == g && !v.aux.toast_cd.hovered {
                v.aux.activation.retry = None;
                (v.toast_message, v.aux.toast_cd.started, v.aux.toast_task) = (None, None, None);
                cx.notify();
            }
        };
        delayed(d, f, cx)
    }
    pub(crate) fn on_toast_hover(&mut self, hov: bool, cx: &mut Cx) {
        let has = self.toast_message.is_some();
        if let Some((g, d)) = self.aux.toast_cd.set_hovered(hov, has, Instant::now()) {
            self.aux.toast_task = Some(self.arm_toast(g, d, cx));
        } else if hov {
            self.aux.toast_task = None;
        }
    }
    pub(crate) fn on_collapsed_hover(&mut self, is_st: bool, hov: bool, w: &mut W, cx: &mut Cx) {
        self.compact_hovered = hov;
        let (exp, delay, style, red) = {
            let c = self.ctrl(cx);
            let s = c.settings();
            let d = pick(
                is_st,
                s.station_hover_expand_delay_ms,
                s.hover_expand_delay_ms,
            );
            let r = !should_animate(c, w);
            (
                is_st || s.expand_on_hover,
                d.max(0) as u64,
                s.compact_visual_style,
                r,
            )
        };
        if is_st {
            self.overlays.set_flag(OV_TAB, hov, red);
        } else {
            self.compact_motion.set_hovered(hov, style, red);
        }
        if !hov {
            if !is_st {
                self.compact_motion.set_pressed(false, red);
            }
            self.aux.hover_expand_task = None;
        } else if exp && (is_st || !self.is_win_drag()) {
            if is_st && delay == 0 {
                self.set_exp(true, cx);
            } else {
                let d = Duration::from_millis(delay);
                let cb = move |v: &mut Self, cx: &mut Cx| {
                    if v.compact_hovered && (is_st || !v.is_win_drag()) {
                        v.set_exp(true, cx);
                    }
                };
                self.aux.hover_expand_task = Some(delayed(d, cb, cx));
            }
        }
        cx.notify();
    }
    pub(crate) fn on_drawer_hover(&mut self, is_st: bool, hov: bool, w: &mut W, cx: &mut Cx) {
        self.panel_hovered = hov;
        if hov {
            self.aux.leave_col_task = None;
            cx.notify();
            return;
        }
        (self.header_hovered, self.aux.col_btn_hov) = (false, false);
        self.hover_resize_edge = Edge::NONE;
        let red = self.reduce(w, cx);
        self.overlays.set_flag(OV_COL_BTN, false, red);
        cx.notify();
        let (should_col, delay) = {
            let (c, id) = (self.ctrl(cx), self.organizer_id);
            let s = c.settings();
            if is_st {
                (
                    true,
                    s.station_pointer_leave_collapse_delay_ms.max(100) as u64,
                )
            } else {
                let col = c
                    .organizer(id)
                    .is_some_and(|o| o.expansion_mode == XM::Collapsible);
                let ms = s.pointer_leave_collapse_delay_ms.max(100) as u64;
                (col && s.collapse_on_pointer_leave, ms)
            }
        };
        if should_col && !self.is_busy() {
            let d = Duration::from_millis(delay);
            let cb = |v: &mut Self, cx: &mut Cx| {
                if !v.is_busy() && !v.panel_hovered {
                    v.set_exp(false, cx);
                }
            };
            self.aux.leave_col_task = Some(delayed(d, cb, cx));
        }
    }
    pub(crate) fn on_chrome_hover(&mut self, kind: u8, hov: bool, w: &mut W, cx: &mut Cx) {
        match kind {
            0 if self.header_hovered != hov => self.header_hovered = hov,
            1 => {
                self.aux.col_btn_hov = hov;
                let red = self.reduce(w, cx);
                self.overlays.set_flag(OV_COL_BTN, hov, red);
            }
            2 if self.aux.sb_hov != hov => self.aux.sb_hov = hov,
            _ => return,
        }
        self.panel_hovered |= hov;
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Cx) {
        if self.grid_state.selection.clear() {
            self.grid_state.focused_index = None;
            cx.notify();
        }
    }
    pub(crate) fn rebuild_missing_storage(&mut self, cx: &mut Cx) {
        let id = self.organizer_id;
        let r = self.upd(cx, |c, cx| c.rebuild_organizer_dir(id, cx));
        self.toast_err(r, cx);
    }
    pub fn select_item_by_name(&mut self, name: &str, cx: &mut Cx) -> bool {
        self.select_items_by_names(&[name], cx) > 0
    }
    pub fn select_items_by_names(&mut self, names: &[&str], cx: &mut Cx) -> usize {
        let sn = self.ctrl(cx).folder_snapshot(self.organizer_id);
        let (matched, last) = sn.map_or_else(Default::default, |s| {
            let (mut out, mut last) = (Vec::new(), None);
            for &t in names {
                let f = |(_, it): &(usize, &WI)| {
                    it.name == t || it.relative_name.eq_ignore_ascii_case(t)
                };
                if let Some((i, it)) = s.items.iter().enumerate().find(f) {
                    out.push(it.relative_name.clone());
                    last = Some(i);
                }
            }
            (out, last)
        });
        if matched.is_empty() {
            return 0;
        }
        if matched.len() == 1
            && let Some(i) = last
        {
            self.grid_state.selection.select_single(&matched[0], i);
        } else {
            self.grid_state
                .selection
                .apply_marquee(&matched, false, None);
        }
        self.grid_state.focused_index = last;
        cx.notify();
        matched.len()
    }

    pub(crate) fn on_compact_mouse_down(&mut self, ev: &MDown, w: &mut W, cx: &mut Cx) {
        self.aux.hover_expand_task = None;
        let red = self.reduce(w, cx);
        self.compact_motion.set_pressed(true, red);
        self.start_win_drag(ev.position, false, true, w, cx);
        cx.notify();
    }
    pub(crate) fn start_win_drag(&mut self, p: Pt, ttl: bool, cmp: bool, w: &mut W, cx: &mut Cx) {
        let (Some(rect), Ok(cur)) = (live_rect(w), cursor_position()) else {
            return;
        };
        let hw = is_primary_mouse_button_down();
        (self.aux.drag_btn_down, self.aux.rect_phys) = (hw, Some(rect));
        let start_scale = f64::from(w.scale_factor()).max(1.);
        let logical_size = self.org(cx).map_or_else(
            || {
                (
                    f64::from(rect.width()) / start_scale,
                    f64::from(rect.height()) / start_scale,
                )
            },
            |org| {
                if cmp {
                    compact_window_size_dip(&org, self.ctrl(cx).settings())
                } else {
                    expanded_window_size_dip(&org)
                }
            },
        );
        self.aux.win_drag = Some(WindowDragSession {
            start_cur: cur,
            start_rect: rect,
            start_local: p,
            start_scale,
            logical_size,
            last_rect: rect,
            flags: (false, ttl, cmp, hw),
        });
        self.sync_busy(cx);
        if hw {
            self.ensure_pre_draw(w, cx);
        }
        cx.notify();
    }
    pub(crate) fn on_compact_mouse_move(&mut self, ev: &MMove, w: &mut W, cx: &mut Cx) {
        if self.has_active_drag_session() {
            return;
        }
        let (red, vp) = (self.reduce(w, cx), w.viewport_size());
        let nx = (f32::from(ev.position.x) / f32::from(vp.width).max(1.0)).clamp(0.0, 1.0);
        let ny = (f32::from(ev.position.y) / f32::from(vp.height).max(1.0)).clamp(0.0, 1.0);
        let sf = w.scale_factor();
        self.compact_motion
            .set_pointer_parallax_norm(nx, ny, sf, red);
        if !red && !self.compact_motion.is_settled() {
            cx.notify();
        }
    }
    pub(crate) fn on_compact_mouse_up(&mut self, ev: &MUp, w: &mut W, cx: &mut Cx) {
        let red = self.reduce(w, cx);
        self.compact_motion.set_pressed(false, red);
        self.finish_win_drag(ev.modifiers.alt || is_alt_modifier_down(), w, cx);
        cx.notify();
    }
    fn collect_peer_rects(
        &self,
        work: PR,
        dev: &str,
        scale: f64,
        floating_only: bool,
        cx: &Cx,
    ) -> Vec<PR> {
        let c = self.ctrl(cx);
        let s = c.settings();
        let sc = scale.max(1.0);
        let mut out = Vec::new();
        for o in c.root_organizers() {
            if o.id == self.organizer_id {
                continue;
            }
            if floating_only && o.placement_mode != PM::Floating {
                continue;
            }
            let rect = c
                .organizer_window_rect(o.id)
                .filter(|r| !r.is_empty())
                .or_else(|| {
                    if dev.is_empty() || o.placement_mode == PM::Station {
                        return None;
                    }
                    let projected = c.organizer_for_window(o.id)?;
                    let exp = c.is_organizer_expanded(o.id);
                    let pos = if exp && s.remember_expanded_organizer_position {
                        projected
                            .expanded_position
                            .as_ref()
                            .or(projected.position.as_ref())
                    } else {
                        projected.position.as_ref()
                    }?;
                    if !pos.monitor_device.eq_ignore_ascii_case(dev) {
                        return None;
                    }
                    let (wd, hd) = if exp {
                        expanded_window_size_dip(o)
                    } else {
                        compact_window_size_dip(o, s)
                    };
                    let x = work.left + (pos.x_dip * sc).round() as i32;
                    let y = work.top + (pos.y_dip * sc).round() as i32;
                    Some(PR::from_xywh(
                        x,
                        y,
                        (wd * sc).round().max(1.0) as i32,
                        (hd * sc).round().max(1.0) as i32,
                    ))
                });
            if let Some(r) = rect
                && r.left < work.right
                && r.right > work.left
                && r.top < work.bottom
                && r.bottom > work.top
            {
                out.push(r);
            }
        }
        out
    }
    fn advance_win_drag(&mut self, cur: PP, local: Option<Pt>, w: &mut W, cx: &mut Cx) {
        let display = display_from_point(cur).ok();
        let sc = display
            .as_ref()
            .map_or(f64::from(w.scale_factor()), |d| d.scale_factor())
            .max(1.);
        let (mut next, fc, just) = {
            let Some(d) = self.aux.win_drag.as_mut() else {
                return;
            };
            let (dx, dy) = (cur.x - d.start_cur.x, cur.y - d.start_cur.y);
            let mut just = false;
            if !d.flags.0 {
                let under = ((dx * dx + dy * dy) as f64).sqrt() < 5.0;
                if under && local.is_none_or(|lp| !moved_past(lp, d.start_local, 4.0)) {
                    return;
                }
                (d.flags.0, just) = (true, true);
            }
            (d.project(cur, sc), d.flags.2, just)
        };
        if !is_alt_modifier_down()
            && self.ctrl(cx).settings().window_alignment_enabled
            && self
                .org(cx)
                .is_some_and(|o| o.placement_mode != PM::Station)
            && let Some(disp) = display
        {
            let peers = self.collect_peer_rects(disp.work_area, &disp.device_name, sc, false, cx);
            next = align_moving_window_rect(next, &peers, disp.work_area, sc);
        }
        let Some(d) = self.aux.win_drag.as_mut() else {
            return;
        };
        let previous = std::mem::replace(&mut d.last_rect, next);
        if just {
            self.aux.hover_expand_task = None;
            if fc {
                let red = self.reduce(w, cx);
                self.compact_motion.set_pressed(false, red);
            }
        }
        if previous == next && !just {
            return;
        }
        if let Ok(hwnd) = hwnd_from_window_handle(w) {
            let resized = previous.width() != next.width() || previous.height() != next.height();
            if resized {
                let _ = set_window_bounds(hwnd, next);
            } else {
                let _ = set_window_position(hwnd, next.left, next.top);
            }
            let mut actual = get_window_bounds(hwnd)
                .ok()
                .filter(|r| !r.is_empty())
                .unwrap_or(next);
            // When the window center crosses after the pointer, WM_DPICHANGED
            // can arrive later than the first projection at the target scale.
            let adjusted = actual.width() != next.width() || actual.height() != next.height();
            if adjusted && set_window_bounds(hwnd, next).is_ok() {
                actual = get_window_bounds(hwnd).unwrap_or(next);
            }
            self.aux.rect_phys = Some(actual);
            if resized || adjusted {
                w.bounds_changed(cx);
            }
        }
        cx.notify();
    }
    fn apply_post_drag_snap(&mut self, skip_snap: bool, w: &mut W, cx: &mut Cx) {
        if skip_snap {
            return;
        }
        let (Some(org), Ok(hwnd)) = (self.org(cx), hwnd_from_window_handle(w)) else {
            return;
        };
        if org.placement_mode == PM::Station {
            return;
        }
        let (Ok(cur), Ok(disp)) = (get_window_bounds(hwnd), display_from_window(hwnd)) else {
            return;
        };
        if cur.is_empty() {
            return;
        }
        let (snap_grid, align_on) = {
            let s = self.ctrl(cx).settings();
            (s.snap_floating_to_desktop_grid, s.window_alignment_enabled)
        };
        let sc = disp.scale_factor().max(1.0);
        let next = if org.placement_mode == PM::Floating && snap_grid {
            let peers = self.collect_peer_rects(disp.work_area, &disp.device_name, sc, true, cx);
            snap_floating_rect_to_desktop_grid(self.organizer_id, cur, &peers, disp.work_area, sc)
        } else if align_on {
            let peers = self.collect_peer_rects(disp.work_area, &disp.device_name, sc, false, cx);
            align_moving_window_rect(cur, &peers, disp.work_area, sc)
        } else {
            cur
        };
        if next != cur {
            let _ = set_window_position(hwnd, next.left, next.top);
            self.aux.rect_phys = Some(next);
        }
    }
    fn finish_win_drag(&mut self, skip_snap: bool, w: &mut W, cx: &mut Cx) {
        let Some(d) = self.aux.win_drag.take() else {
            return;
        };
        self.clear_drag_btn_if_idle();
        if d.flags.2 {
            let red = self.reduce(w, cx);
            self.compact_motion.set_pressed(false, red);
        }
        self.sync_busy(cx);
        if d.flags.0 {
            self.apply_post_drag_snap(skip_snap, w, cx);
            self.update_live(true, |_| {}, w, cx);
            cx.notify();
        } else if d.flags.2 {
            self.set_exp(true, cx);
        } else if d.flags.1 {
            self.start_inline_rename(w, cx);
        }
    }
    fn apply_bounds(&mut self, hwnd: RawHwnd, rect: PR, w: &mut W, cx: &mut Cx) {
        let _ = set_window_bounds(hwnd, rect);
        (self.aux.rect_phys, self.aux.rect_dirty) = (Some(rect), false);
        w.bounds_changed(cx);
    }
    fn set_phys_rect(&mut self, rect: PR, w: &mut W, cx: &mut Cx) {
        if let Ok(h) = hwnd_from_window_handle(w) {
            self.apply_bounds(h, rect, w, cx);
        } else {
            self.aux.rect_phys = Some(rect);
        }
    }
    fn update_live(&mut self, p: bool, f: impl FnOnce(&mut Or), w: &mut W, cx: &mut Cx) {
        let id = self.organizer_id;
        let live_pos = p
            .then(|| {
                let h = hwnd_from_window_handle(w).ok()?;
                let r = get_window_bounds(h).ok()?;
                self.aux.rect_phys = Some(r);
                let d = display_from_window(h).ok()?;
                let s = d.scale_factor().max(1.0);
                let ww = f64::from(d.work_area.width()) / s;
                let wh = f64::from(d.work_area.height()) / s;
                let mk = |x: i32, y: i32| WidgetPosition {
                    monitor_device: d.device_name.clone(),
                    x_dip: f64::from(x - d.work_area.left) / s,
                    y_dip: f64::from(y - d.work_area.top) / s,
                    saved_work_area_width_dip: ww,
                    saved_work_area_height_dip: wh,
                };
                Some((r, mk(r.left, r.top)))
            })
            .flatten();
        let (exp, rem) = {
            let c = self.ctrl(cx);
            let rem = c.settings().remember_expanded_organizer_position;
            (c.is_organizer_expanded(id), rem)
        };
        let mut f = Some(f);
        let _ = self.upd(cx, |c, cx| {
            if let Some((r, _)) = &live_pos {
                c.set_organizer_window_rect(id, *r);
            }
            let pos = live_pos.map(|(_, tl)| tl);
            let apply = |o: &mut Or| {
                if let Some(tl) = pos
                    && o.placement_mode != PM::Station
                {
                    if exp && rem {
                        o.expanded_position = Some(tl);
                    } else {
                        o.position = Some(tl);
                    }
                }
                if let Some(m) = f.take() {
                    m(o);
                }
            };
            c.update_organizer(id, apply, cx)
        });
        if let Some(r) = live_rect(w) {
            (self.aux.rect_phys, self.aux.rect_dirty) = (Some(r), false);
        }
        w.bounds_changed(cx);
    }

    /// Used by the runtime after opening a newly saved drawer.
    pub fn request_inline_rename(&mut self, w: &mut W, cx: &mut Cx) {
        if !self.ctrl(cx).is_organizer_expanded(self.organizer_id) {
            self.set_exp(true, cx);
        }
        self.start_inline_rename(w, cx);
    }
    pub(crate) fn start_inline_rename(&mut self, w: &mut W, cx: &mut Cx) {
        let Some(org) = self.org(cx).filter(|o| o.placement_mode != PM::Station) else {
            return;
        };
        self.renaming_title = true;
        self.sync_busy(cx);
        self.rename_input.update(cx, |i, cx| {
            i.set_value(org.name, w, cx);
            i.select_all(w, cx);
        });
        let fh = self.rename_input.focus_handle(cx);
        w.focus(&fh, cx);
        cx.notify();
    }
    fn commit_inline_rename(&mut self, w: &mut W, cx: &mut Cx) {
        if !self.renaming_title {
            return;
        }
        self.renaming_title = false;
        self.sync_busy(cx);
        let next = self.rename_input.read(cx).value().trim().to_string();
        if !next.is_empty() {
            let id = self.organizer_id;
            let result = self.upd(cx, |c, cx| c.update_organizer(id, |o| o.name = next, cx));
            self.toast_err(result, cx);
        }
        w.focus(&self.focus_handle, cx);
        cx.notify();
    }
    pub(crate) fn hit_resize_edge(&self, pos: Pt, w: &W, cx: &Cx) -> Edge {
        let Some(org) = self.org(cx) else {
            return Edge::NONE;
        };
        let vp = w.viewport_size();
        let (x, y) = (f64::from(f32::from(pos.x)), f64::from(f32::from(pos.y)));
        let (vw, vh) = (
            f64::from(f32::from(vp.width)),
            f64::from(f32::from(vp.height)),
        );
        hit_test_organizer_resize_edge(x, y, vw, vh, &self.live_org(&org))
    }
    fn ensure_pre_draw(&mut self, w: &W, cx: &mut Cx) {
        if self.aux.pre_draw_sched {
            return;
        }
        self.aux.pre_draw_sched = true;
        let weak = cx.entity().downgrade();
        w.on_next_frame(move |w, cx| {
            let _ = weak.update(cx, |v, cx| v.step_pre_draw(w, cx));
        });
    }
    fn step_pre_draw(&mut self, w: &mut W, cx: &mut Cx) {
        self.aux.pre_draw_sched = false;
        let (mut keep, hw) = (false, is_primary_mouse_button_down());
        if let Some(d) = self.aux.win_drag.as_mut() {
            d.flags.3 |= hw;
            if d.flags.3 && !hw {
                self.finish_win_drag(is_alt_modifier_down(), w, cx);
            } else if hw {
                if let Ok(c) = cursor_position() {
                    self.advance_win_drag(c, None, w, cx);
                }
                keep |= self.aux.win_drag.is_some();
            }
        }
        if let Some(s) = self.resize_session.as_mut() {
            s.hw_obs |= hw;
            let obs = s.hw_obs;
            if let Ok(c) = cursor_position()
                && (hw || obs)
            {
                self.aux.pending_rz_cur = Some((c, is_alt_modifier_down()));
            }
            if obs && !hw {
                self.finish_resize(w, cx);
            } else {
                self.flush_resize(w, cx);
                keep |= hw && self.resize_session.is_some();
            }
        }
        if self.aux.rz_snap.is_some() {
            keep |= self.step_resize_snap(w, cx);
        }
        if self.aux.wheel_zoom.is_some() {
            keep |= self.step_wheel_zoom(w, cx);
        }
        if keep {
            self.ensure_pre_draw(w, cx);
        }
    }
    fn step_resize_snap(&mut self, w: &mut W, cx: &mut Cx) -> bool {
        let (red, now) = (self.reduce(w, cx), Instant::now());
        let (rect, chg, done) = {
            let Some(sn) = self.aux.rz_snap.as_mut() else {
                return false;
            };
            let dt = sn.clock.step_at(now);
            let _ = step_sp(&mut sn.progress, dt, red);
            let p = sn.progress.value().clamp(0.0, 1.0);
            let close = (1.0 - p).abs() < 0.008 && sn.progress.velocity().abs() < 0.08;
            let set = sn.progress.is_settled() || close;
            let r = pick(set, sn.rects.1, lerp_rect(sn.rects.0, sn.rects.1, p));
            let c = sn.last_rect != Some(r);
            if c {
                sn.last_rect = Some(r);
            }
            (r, c, set.then_some((sn.grid, sn.scale, sn.rects.1)))
        };
        if chg {
            self.set_phys_rect(rect, w, cx);
        }
        if let Some(((cols, rows), cs, fr)) = done {
            (self.aux.rz_snap, self.aux.rect_phys) = (None, Some(fr));
            self.commit_grid_dims(cols, rows, cs, w, cx);
            self.sync_busy(cx);
            cx.notify();
            return false;
        }
        cx.notify();
        true
    }
    fn step_wheel_zoom(&mut self, w: &mut W, cx: &mut Cx) -> bool {
        let Some(org) = self.org(cx) else {
            self.aux.wheel_zoom = None;
            self.sync_busy(cx);
            return false;
        };
        let (red, now, mut set) = (self.reduce(w, cx), Instant::now(), false);
        if let Some(z) = self.aux.wheel_zoom.as_mut() {
            let dt = z.clock.step_at(now);
            let _ = step_sp(&mut z.spring, dt, red);
            let close = (z.spring.value() - z.spring.target()).abs() < 0.0012
                && z.spring.velocity().abs() < 0.015;
            if z.spring.is_settled() || close {
                z.spring.snap(z.spring.target());
                set = true;
            }
        }
        if set && let Some(z) = self.aux.wheel_zoom.take() {
            self.commit_wheel_zoom(z, w, cx);
            self.sync_busy(cx);
            cx.notify();
            return false;
        }
        let live = self.live_org(&org);
        if let Ok(h) = hwnd_from_window_handle(w) {
            let (s, wk) = disp_metrics(h);
            let next_r = self.aux.wheel_zoom.as_mut().and_then(|z| {
                let r = compute_wheel_zoom_window_rect(&live, z.anchor, wk, s);
                (z.last_rect != Some(r)).then(|| {
                    z.last_rect = Some(r);
                    r
                })
            });
            if let Some(r) = next_r {
                self.apply_bounds(h, r, w, cx);
            }
        }
        cx.notify();
        true
    }
    fn on_global_move(&mut self, ev: &MMove, w: &mut W, cx: &mut Cx) {
        if ev.pressed_button == Some(MouseButton::Left) {
            self.aux.drag_btn_down = true;
        } else if self.aux.drag_btn_down
            && ev.pressed_button.is_none()
            && !is_primary_mouse_button_down()
        {
            let up = MUp {
                button: MouseButton::Left,
                position: ev.position,
                modifiers: ev.modifiers,
                click_count: 1,
            };
            self.on_global_up(&up, w, cx);
            return;
        }
        if self.scrollbar_drag.is_some() {
            self.advance_sb_drag(ev, cx);
        } else if self.aux.win_drag.is_some() {
            if let Ok(c) = cursor_position() {
                self.advance_win_drag(c, Some(ev.position), w, cx);
            }
        } else if self.resize_session.is_some() {
            let cur = cursor_position().ok().or_else(|| {
                let (wr, sf) = (self.aux.rect_phys?, f64::from(w.scale_factor().max(1.0)));
                let x = wr.left + (f64::from(f32::from(ev.position.x)) * sf).round() as i32;
                let y = wr.top + (f64::from(f32::from(ev.position.y)) * sf).round() as i32;
                Some(PP::new(x, y))
            });
            if let Some(pt) = cur {
                self.aux.pending_rz_cur = Some((pt, ev.modifiers.alt || is_alt_modifier_down()));
                self.ensure_pre_draw(w, cx);
            }
        } else if self.grid_state.drag.is_some() || self.grid_state.marquee.is_some() {
            self.advance_grid_drag(ev, w, cx);
            self.maybe_export(ev, w, cx);
        } else if self.list_drag.is_some() {
            self.on_list_ptr(ev, false, w, cx);
            self.maybe_export(ev, w, cx);
        } else if self.station.drag.is_some() {
            self.maybe_export(ev, w, cx);
        }
        if self.drag_scroll_active() {
            self.aux.drag_scroll.track(ev);
        }
    }
    fn on_global_up(&mut self, ev: &MUp, w: &mut W, cx: &mut Cx) {
        self.aux.drag_scroll.clear();
        self.aux.drag_btn_down = false;
        if self.station.drag.take().is_some() {
            self.sync_busy(cx);
        }
        self.on_scrollbar_mouse_up(cx);
        self.finish_win_drag(ev.modifiers.alt || is_alt_modifier_down(), w, cx);
        if self.resize_session.is_some() {
            if let Ok(c) = cursor_position() {
                self.aux.pending_rz_cur = Some((c, ev.modifiers.alt || is_alt_modifier_down()));
            }
            self.finish_resize(w, cx);
        }
        if self.grid_state.drag.is_some() || self.grid_state.marquee.is_some() {
            self.on_grid_mouse_up(ev, w, cx);
        }
        self.on_list_mouse_up(ev, w, cx);
    }
    pub(crate) fn start_canvas_resize(
        &mut self,
        e: Edge,
        _: bool,
        pt: f64,
        w: &mut W,
        cx: &mut Cx,
    ) {
        if self.aux.rz_snap.is_some() || self.aux.wheel_zoom.is_some() {
            self.commit_in_flight(w, cx);
        }
        let Some(org) = self.org(cx) else { return };
        let (Ok(h), Ok(cur)) = (hwnd_from_window_handle(w), cursor_position()) else {
            return;
        };
        let Ok(rect) = get_window_bounds(h) else {
            return;
        };
        let (sc, hw) = (disp_metrics(h).0, is_primary_mouse_button_down());
        self.aux.drag_btn_down = hw;
        let mut s = CanvasResizeSession::new(&org, e, cur, rect, pt, sc);
        s.hw_obs = hw;
        self.resize_session = Some(s);
        self.aux.pending_rz_cur = None;
        (self.aux.last_rz_rect, self.aux.last_rz_tag) = (Some(rect), None);
        (self.aux.rect_phys, self.hover_resize_edge) = (Some(rect), e);
        if !e.is_empty() {
            self.last_active_resize_edge = e;
        }
        self.sync_busy(cx);
        if hw {
            self.ensure_pre_draw(w, cx);
        }
        cx.notify();
    }
    fn flush_resize(&mut self, w: &mut W, cx: &mut Cx) {
        let Some((cur, alt)) = self.aux.pending_rz_cur.take() else {
            return;
        };
        let (Some(base), Ok(h)) = (self.org(cx), hwnd_from_window_handle(w)) else {
            return;
        };
        let (sc, wk, dev) = display_from_window(h)
            .map(|d| (d.scale_factor().max(1.0), d.work_area, d.device_name))
            .unwrap_or_else(|_| (1.0, PR::from_xywh(0, 0, 1920, 1080), String::new()));
        let align_peers = (!alt && self.ctrl(cx).settings().window_alignment_enabled)
            .then(|| self.collect_peer_rects(wk, &dev, sc, false, cx));
        let (upd, kind, prev_g) = {
            let Some(s) = self.resize_session.as_mut() else {
                return;
            };
            s.last_alt_centered = alt;
            let u = compute_canvas_resize_aligned(s, cur, alt, wk, align_peers.as_deref());
            (u, s.kind, s.live_grid)
        };
        let same_r = self.aux.last_rz_rect == Some(upd.rect);
        let (c_chg, r_chg) = (upd.grid.0 != prev_g.0, upd.grid.1 != prev_g.1);
        if same_r && !c_chg && !r_chg {
            return;
        }
        let (fg, red, is_f) = {
            let c = self.ctrl(cx);
            let fg = c.settings().free_grid_placement_enabled;
            (fg, !should_animate(c, w), self.is_filter_active(cx))
        };
        let is_grid = kind == CanvasResizeKind::IconGridDimension;
        let old_orig = (is_grid && c_chg && !is_f).then(|| {
            let old_live = apply_live_resize_scale(&base, self.resize_session.as_ref());
            let (items, _) = self.filtered_items(cx);
            let sl = IconGridState::resolve_slots(&items, &old_live, fg, false);
            let om = IconGridMetrics::compute(&old_live, &sl, false);
            let orig = self.grid_state.snapshot_origins(&items, &sl, &om);
            (items, orig)
        });
        if let Some(s) = self.resize_session.as_mut() {
            (s.current_scale, s.live_grid, s.live_list) = (upd.scale, upd.grid, upd.list);
        }
        if is_grid && (old_orig.is_some() || r_chg) {
            let new_live = apply_live_resize_scale(&base, self.resize_session.as_ref());
            let (items, orig_opt) = match old_orig {
                Some((it, o)) => (it, Some(o)),
                None => (self.filtered_items(cx).0, None),
            };
            let ns = IconGridState::resolve_slots(&items, &new_live, fg, is_f);
            let nm = IconGridMetrics::compute(&new_live, &ns, false);
            if let Some(o) = orig_opt {
                let sf = w.scale_factor();
                self.grid_state
                    .begin_reflow_origins(&items, &o, &ns, &nm, sf, red);
            }
            let vp = (upd.panel.1 - header_height_dip_scaled(&new_live) - 16.0).max(32.0);
            let ms = (nm.content_height - vp).max(0.0);
            if self.scroll_state.current_offset > ms {
                self.snap_scroll(ms);
            }
        }
        if !same_r {
            self.aux.last_rz_rect = Some(upd.rect);
            self.apply_bounds(h, upd.rect, w, cx);
        }
        if is_grid {
            let tag = upd.grid.0 * 100 + upd.grid.1;
            if self.aux.last_rz_tag != Some(tag) {
                self.aux.last_rz_tag = Some(tag);
                self.show_toast(format!("{} × {}", upd.grid.0, upd.grid.1), cx);
            }
        }
        cx.notify();
    }
    pub(crate) fn on_expanded_mouse_move(&mut self, _: &MMove, e: Edge, _: &mut W, cx: &mut Cx) {
        if !self.has_active_drag_session() && self.hover_resize_edge != e {
            self.hover_resize_edge = e;
            if !e.is_empty() {
                self.last_active_resize_edge = e;
            }
            cx.notify();
        }
    }
    pub(crate) fn on_expanded_mouse_up(&mut self, ev: &MUp, w: &mut W, cx: &mut Cx) {
        if self.scrollbar_drag.is_some() {
            self.on_scrollbar_mouse_up(cx);
        } else if self.aux.win_drag.is_some() {
            self.finish_win_drag(ev.modifiers.alt || is_alt_modifier_down(), w, cx);
        } else {
            self.finish_resize(w, cx);
        }
    }
    fn finish_resize(&mut self, w: &mut W, cx: &mut Cx) {
        if self.resize_session.is_none() {
            return;
        }
        self.flush_resize(w, cx);
        (self.aux.last_rz_rect, self.aux.last_rz_tag) = (None, None);
        let Some(s) = self.resize_session.take() else {
            return;
        };
        self.clear_drag_btn_if_idle();
        if !self.panel_hovered {
            self.hover_resize_edge = Edge::NONE;
        }
        let (red, is_st) = (self.reduce(w, cx), s.base_org.placement_mode == PM::Station);
        if !s.is_list() || is_st {
            let mut prev = s.base_org.clone();
            prev.icon_content_scale = s.start_scale;
            (prev.layout.columns, prev.layout.rows) = s.live_grid;
            let ho = hwnd_from_window_handle(w).ok();
            let cr = ho
                .and_then(|h| get_window_bounds(h).ok())
                .unwrap_or(s.start_rect);
            let wk = ho.map_or(PR::from_xywh(0, 0, 1920, 1080), |h| disp_metrics(h).1);
            let sc = s.display_scale.max(1.0);
            let target = if is_st {
                compute_station_resting_rect_px(&prev, wk, sc)
            } else {
                let (wd, hd) = expanded_window_size_dip(&prev);
                let sz = ((wd * sc).round() as i32, (hd * sc).round() as i32);
                compute_edge_anchored_snap_rect(s.edge, cr, sz, wk, s.last_alt_centered)
            };
            if !red && cr != target && ho.is_some() {
                let mut sp = LiquidSpring1D::new(0.0, RESIZE_SNAP_SPRING);
                sp.set_target(1.0);
                self.aux.rz_snap = Some(ResizeSnapState {
                    rects: (cr, target),
                    grid: s.live_grid,
                    scale: s.start_scale,
                    progress: sp,
                    clock: LazyFrameClock::new(),
                    last_rect: Some(cr),
                });
                self.sync_busy(cx);
                self.ensure_pre_draw(w, cx);
                cx.notify();
                return;
            }
            if let Some(h) = ho {
                self.apply_bounds(h, target, w, cx);
            }
            self.sync_busy(cx);
            self.commit_grid_dims(s.live_grid.0, s.live_grid.1, s.start_scale, w, cx);
        } else {
            self.sync_busy(cx);
            let fb_h = s.live_list.1 + header_height_dip_scaled(&s.base_org);
            let (pw, ph) = live_rect(w).map_or((s.live_list.0, fb_h), |r| {
                let sc = s.display_scale.max(1.0);
                let ph = f64::from((r.height() - s.panel_top_px).max(1)) / sc;
                (f64::from(r.width()) / sc, ph)
            });
            let cs = s.start_scale;
            let f = |o: &mut Or| commit_compact_list_resize_dimensions(o, cs, pw, ph);
            self.update_live(true, f, w, cx);
        }
        cx.notify();
    }
    fn commit_in_flight(&mut self, w: &mut W, cx: &mut Cx) {
        if let Some(sn) = self.aux.rz_snap.take() {
            self.set_phys_rect(sn.rects.1, w, cx);
            self.commit_grid_dims(sn.grid.0, sn.grid.1, sn.scale, w, cx);
        }
        if let Some(z) = self.aux.wheel_zoom.take() {
            self.commit_wheel_zoom(z, w, cx);
        }
        self.sync_busy(cx);
    }

    pub(crate) fn on_scrollbar_mouse_down(&mut self, ev: &MDown, g: SbG, _: &mut W, cx: &mut Cx) {
        let (my, max_s) = (f32::from(ev.position.y), g.scrollable_height_px.max(0.0));
        let ly = my - f32::from(self.scrollbar_bounds.borrow().origin.y);
        let on_th = ly >= g.thumb_top_px - 4.0 && ly <= g.thumb_top_px + g.thumb_len_px + 4.0;
        let start = if on_th {
            self.scroll_state.current_offset
        } else {
            let mt = g.max_thumb_travel_px.max(0.0);
            let num = (ly - g.thumb_len_px * 0.5 - g.track_top_px).clamp(0.0, mt);
            let j = (pick(mt > 0.5, f64::from(num / mt), 0.0) * max_s).clamp(0.0, max_s);
            self.snap_scroll(j);
            j
        };
        self.aux.drag_btn_down = is_primary_mouse_button_down();
        self.scrollbar_drag = Some(ScrollbarDragSession {
            start_window_y: my,
            start_scroll_offset: start,
            max_thumb_travel_px: f64::from(g.max_thumb_travel_px.max(1.0)),
            scrollable_height_px: max_s,
        });
        self.sync_busy(cx);
        cx.notify();
    }
    fn advance_sb_drag(&mut self, ev: &MMove, cx: &mut Cx) {
        let Some(d) = self.scrollbar_drag else { return };
        let frac = f64::from(f32::from(ev.position.y) - d.start_window_y) / d.max_thumb_travel_px;
        let next = (d.start_scroll_offset + frac * d.scrollable_height_px)
            .clamp(0.0, d.scrollable_height_px.max(0.0));
        if (next - self.scroll_state.current_offset).abs() > 0.05 {
            self.snap_scroll(next);
            cx.notify();
        }
    }
    pub(crate) fn on_scrollbar_mouse_up(&mut self, cx: &mut Cx) {
        if self.scrollbar_drag.take().is_some() {
            self.clear_drag_btn_if_idle();
            self.sync_busy(cx);
            cx.notify();
        }
    }

    pub(crate) fn start_wheel_zoom(&mut self, d: Option<f32>, rst: bool, w: &mut W, cx: &mut Cx) {
        if self.resize_session.is_some() {
            return;
        }
        if self.aux.rz_snap.is_some() {
            self.commit_in_flight(w, cx);
        }
        let Some(org) = self.org(cx).filter(|o| o.placement_mode != PM::Dock) else {
            return;
        };
        let red = self.reduce(w, cx);
        let cur_r = live_rect(w)
            .or(self.aux.rect_phys)
            .unwrap_or_else(|| PR::from_xywh(100, 100, 320, 320));
        if self.aux.wheel_zoom.is_none() {
            let eff = organizer_effective_scale(&org);
            let bl = (
                org.compact_list_canvas_width_dip,
                org.compact_list_canvas_height_dip,
            );
            self.aux.wheel_zoom = Some(WheelZoomSession {
                spring: LiquidSpring1D::new(eff as f32, WHEEL_ZOOM_SPRING),
                clock: LazyFrameClock::new(),
                reset: rst,
                anchor: cur_r.center(),
                base_eff: eff,
                base_list: bl,
                last_rect: Some(cur_r),
            });
        }
        let target = self.aux.wheel_zoom.as_mut().map_or(1.0, |z| {
            z.reset = rst;
            let raw = (z.spring.target() + d.unwrap_or(0.0)).clamp(0.55, 2.20);
            let t = pick(rst, 1.0, raw);
            z.spring.set_target_with_params(t, WHEEL_ZOOM_SPRING);
            t
        });
        let pct = format!("{}%", (target * 100.0).round() as i32);
        self.show_toast_tagged(pct, true, cx);
        if red {
            if let Some(z) = self.aux.wheel_zoom.take() {
                self.commit_wheel_zoom(z, w, cx);
            }
        } else {
            self.ensure_pre_draw(w, cx);
        }
        self.sync_busy(cx);
        cx.notify();
    }
    fn commit_wheel_zoom(&mut self, z: WheelZoomSession, w: &mut W, cx: &mut Cx) {
        let Some(mut prev) = self.org(cx) else { return };
        let eff = pick(z.reset, 1.0, f64::from(z.spring.target()).clamp(0.45, 3.0));
        apply_zoom_proj(&mut prev, eff, z.reset, z.base_eff, z.base_list);
        if let Ok(h) = hwnd_from_window_handle(w) {
            let (s, wk) = disp_metrics(h);
            let r = compute_wheel_zoom_window_rect(&prev, z.anchor, wk, s);
            self.apply_bounds(h, r, w, cx);
        }
        let p = prev.placement_mode != PM::Station;
        let f = |o: &mut Or| apply_zoom_proj(o, eff, z.reset, z.base_eff, z.base_list);
        self.update_live(p, f, w, cx);
    }
    pub(crate) fn on_expanded_scroll(&mut self, ev: &ScrollEvent, w: &mut W, cx: &mut Cx) {
        if self.show_station_tray(cx) {
            return;
        }
        let Some(org) = self.org(cx) else { return };
        let dy = scroll_dy(ev);
        if dy.abs() < f64::EPSILON {
            return;
        }
        if ev.modifiers.control {
            if self.has_active_drag_session() || self.exporting {
                return;
            }
            self.start_wheel_zoom(Some(pick(dy > 0.0, 0.08, -0.08)), false, w, cx);
            return;
        }
        let (live, (items, _)) = (self.live_org(&org), self.filtered_items(cx));
        let fg = self.ctrl(cx).settings().free_grid_placement_enabled;
        let (re, ch) = self.scroll_metrics(&live, &items, fg, cx);
        let oh = f64::from(f32::from(w.viewport_size().height));
        let vh = self.scroll_vp_h(
            &live,
            oh,
            pick(
                self.search.is_some() && live.placement_mode == PM::Station,
                38.0,
                0.0,
            ),
        );
        let (ms, st) = ((ch - vh).max(0.0), self.scroll_state);
        self.scroll_state = OrganizerScrollMath::consume_wheel_delta(st, dy.round() as i32, re, ms);
        self.aux.scroll_active = true;
        self.aux.sb_linger_until = Some(Instant::now() + SCROLLBAR_LINGER);
        let d = SCROLLBAR_LINGER + Duration::from_millis(25);
        let cb = |v: &mut Self, cx: &mut Cx| {
            if v.aux.sb_linger_until.is_some_and(|dl| Instant::now() >= dl) {
                (v.aux.sb_linger_until, v.aux.sb_linger_task) = (None, None);
                cx.notify();
            }
        };
        self.aux.sb_linger_task = Some(delayed(d, cb, cx));
        cx.notify();
    }

    pub(crate) fn on_grid_item_hover(&mut self, rel: &str, ent: bool, w: &mut W, cx: &mut Cx) {
        let red = self.reduce(w, cx);
        self.grid_state.set_hovered(rel, ent, red);
        cx.notify();
    }
    pub(crate) fn on_grid_item_down(&mut self, idx: usize, ev: &MDown, w: &mut W, cx: &mut Cx) {
        w.focus(&self.focus_handle, cx);
        let (red, (items, _)) = (self.reduce(w, cx), self.filtered_items(cx));
        let Some(item) = items.get(idx).cloned() else {
            return;
        };
        let plain = !ev.modifiers.control && !ev.modifiers.shift;
        let single_open = is_grid_single_click_kind(item.kind) && plain;
        if single_open {
            self.aux.dbl_click.reset();
            if ev.click_count >= 2 {
                return;
            }
            if self.is_filter_active(cx) {
                self.launch_with_pulse(&item, w, cx);
                return;
            }
        } else if self.aux.dbl_click.register(
            &item.relative_name,
            ev.position,
            Instant::now(),
            ev.click_count,
            plain,
        ) {
            self.launch_with_pulse(&item, w, cx);
            return;
        }
        self.grid_state
            .set_pressed((!red && plain).then_some(&item.relative_name), red);
        let names = item_names(&items);
        let (sel, md) = (&mut self.grid_state.selection, ev.modifiers);
        if !sel.contains(&item.relative_name) || md.control || md.shift {
            sel.handle_click(&names, idx, md.control, md.shift);
        }
        self.grid_state.focused_index = Some(idx);
        if !self.is_filter_active(cx)
            && let Some(org) = self.org(cx)
        {
            let fg = self.ctrl(cx).settings().free_grid_placement_enabled;
            let sl = IconGridState::resolve_slots(&items, &org, fg, false);
            let m = IconGridMetrics::compute(&org, &sl, true);
            let co = m.slot_origin(sl.get(idx).copied().unwrap_or(idx as i32));
            let vo = self.grid_state.viewport_origin();
            let hw = (m.cell_width as f32 * 0.5).max(0.0);
            let hh = (m.cell_height as f32 * 0.5).max(0.0);
            let gx = (f32::from(ev.position.x - vo.x) - (co.x as f32 + hw)).clamp(-hw, hw);
            let sy = f32::from(ev.position.y - vo.y) + self.scroll_state.current_offset as f32;
            let gy = (sy - (co.y as f32 + hh)).clamp(-hh, hh);
            let sr = &self.grid_state.selection;
            let stack: Vec<usize> = if sr.count() > 1 && sr.contains(&item.relative_name) {
                let f = |(_, it): &(usize, &WI)| sr.contains(&it.relative_name);
                items.iter().enumerate().filter(f).map(|(i, _)| i).collect()
            } else {
                vec![idx]
            };
            let sc = stack.len();
            let st_opt = (sc > 1).then_some(stack.as_slice());
            let eng = FreeGridReorderEngine::new(sl, idx, fg, m.columns * m.total_rows, st_opt);
            self.aux.drag_btn_down = is_primary_mouse_button_down();
            let (pos, sh) = (ev.position, md.shift);
            let d = IconGridDragState::new(idx, item.relative_name, pos, (gx, gy), eng, sh, sc);
            self.aux.drag_basis = Some(Arc::downgrade(&items));
            self.grid_state.drag = Some(d);
            self.sync_busy(cx);
        }
        cx.notify();
    }
    pub(crate) fn on_grid_bg_down(&mut self, ev: &MDown, w: &mut W, cx: &mut Cx) {
        if !self.hit_resize_edge(ev.position, w, cx).is_empty() {
            return;
        }
        self.aux.dbl_click.reset();
        w.focus(&self.focus_handle, cx);
        let lp = self.to_grid_px(ev.position);
        let base = self.grid_state.selection.snapshot();
        if !ev.modifiers.control {
            self.grid_state.selection.clear();
            self.grid_state.focused_index = None;
        }
        self.aux.drag_btn_down = is_primary_mouse_button_down();
        self.grid_state.marquee = Some(MarqueeDragState {
            start_content_px: lp,
            current_content_px: lp,
            active: false,
            additive_ctrl: ev.modifiers.control,
            baseline_selection: base,
        });
        self.sync_busy(cx);
        cx.notify();
    }
    fn advance_grid_drag(&mut self, ev: &MMove, w: &mut W, cx: &mut Cx) {
        let Some(org) = self.org(cx) else { return };
        let (red, live) = (self.reduce(w, cx), self.live_org(&org));
        let (items, _) = self.filtered_items(cx);
        let (fg, swap) = {
            let s = self.ctrl(cx).settings();
            (
                s.free_grid_placement_enabled,
                s.free_grid_prefer_direct_swap,
            )
        };
        if self.grid_state.drag.is_some() {
            let sl = IconGridState::resolve_slots(&items, &live, fg, false);
            let m = IconGridMetrics::compute(&live, &sl, true);
            let cp = self.to_grid_px(ev.position);
            let ss = m.to_slot_space(PointDip::new(f64::from(cp.x), f64::from(cp.y)));
            let dpi = hwnd_from_window_handle(w)
                .ok()
                .map_or(1.0, |h| disp_metrics(h).0);
            let (mut chg, mut just) = (false, false);
            if let Some(d) = self.grid_state.drag.as_mut() {
                (d.current_window_pos, d.shift_pressed) = (ev.position, ev.modifiers.shift);
                if !d.active && moved_past(ev.position, d.start_window_pos, 6.0) {
                    (d.active, d.prev_window_pos) = (true, ev.position);
                    d.last_move_at = Instant::now();
                    set_sp(&mut d.lift_spring, if red { 1.0 } else { 1.12 }, None, red);
                    (chg, just) = (true, true);
                }
                if d.active {
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(d.last_move_at).as_secs_f32();
                    d.last_move_at = now;
                    d.update_tilt(ev.position, dt, dpi, red);
                    let (dt_ms, sw) = (f64::from(dt) * 1000.0, swap ^ ev.modifiers.shift);
                    let (cw, ch, gap) = (m.cell_width, m.cell_height, m.gap);
                    let (cols, rows) = (m.columns, m.total_rows);
                    chg |= d
                        .engine
                        .update_from_pointer(ss, cw, ch, gap, cols, rows, dt_ms, sw);
                }
            }
            if just {
                self.aux.dbl_click.reset();
                self.grid_state.set_pressed(None, red);
            }
            if chg {
                let sf = w.scale_factor();
                self.grid_state.sync_drag_targets(&items, &m, sf, red);
            }
            cx.notify();
            return;
        }
        if self.grid_state.marquee.is_some() {
            let cp = self.to_grid_px(ev.position);
            let sl = IconGridState::resolve_slots(&items, &live, fg, self.is_filter_active(cx));
            let m = IconGridMetrics::compute(&live, &sl, false);
            if let Some(mq) = self.grid_state.marquee.as_mut() {
                mq.current_content_px = cp;
                mq.active |= MarqueeSelectionMath::is_marquee_active(mq.start_content_px, cp, 1.0);
            }
            self.grid_state.update_marquee(&items, &sl, &m);
            cx.notify();
        }
    }
    fn launch_with_pulse(&mut self, item: &WI, w: &W, cx: &mut Cx) {
        let red = self.reduce(w, cx);
        self.set_static_confirmation(item, red, cx);
        if let Some(org) = self.org(cx) {
            if is_compact_list(&self.live_org(&org)) {
                let key = self.list_key(item);
                let press = self.grid_state.take_press(key);
                self.list_motion.launch_from_press(key, press, red);
            } else {
                self.grid_state
                    .trigger_launch_pulse(&item.relative_name, item.kind, red);
            }
        }
        cx.notify();
        self.launch_item(item, cx);
    }
    pub(crate) fn on_grid_mouse_up(&mut self, ev: &MUp, w: &mut W, cx: &mut Cx) {
        let red = self.reduce(w, cx);
        self.grid_state.set_pressed(None, red);
        if let Some(d) = self.grid_state.drag.take() {
            if d.active {
                let (items, _) = self.filtered_items(cx);
                let (names, fs) = (item_names(&items), d.engine.snapshot_visual_slots());
                if let Some(org) = self.org(cx) {
                    let live = self.live_org(&org);
                    let fg = self.ctrl(cx).settings().free_grid_placement_enabled;
                    let os = IconGridState::resolve_slots(&items, &live, fg, false);
                    let m = IconGridMetrics::compute(&live, &fs, false);
                    let sf = w.scale_factor();
                    self.grid_state
                        .begin_landing(&items, (&os, &fs), &m, &d, sf, red);
                }
                let id = self.organizer_id;
                let dict = FreeGridSlotMap::build_dictionary(&names, &fs);
                let ord = FreeGridSlotMap::build_reading_order(&names, &fs);
                let next = ord
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&d.source_relative_name));
                if self.upd(cx, |c, cx| c.apply_free_grid_slots(id, dict, ord, cx)) {
                    self.grid_state.focused_index = next;
                    self.aux.active_sort = None;
                } else {
                    self.grid_state.spring_offsets.clear();
                    self.grid_state.arriving_keys.clear();
                }
            } else if !ev.modifiers.control && !ev.modifiers.shift {
                let (items, _) = self.filtered_items(cx);
                if let Some(it) = items
                    .get(d.source_index)
                    .filter(|it| {
                        it.relative_name
                            .eq_ignore_ascii_case(&d.source_relative_name)
                            && is_grid_single_click_kind(it.kind)
                    })
                    .cloned()
                {
                    self.launch_with_pulse(&it, w, cx);
                }
            }
            cx.notify();
        } else if !red && self.grid_state.has_active_animations() {
            cx.notify();
        }
        if self.grid_state.marquee.take().is_some() {
            cx.notify();
        }
        self.clear_drag_btn_if_idle();
        self.sync_busy(cx);
    }
    fn to_grid_px(&self, pos: Pt) -> PointPx {
        let o = self.grid_state.viewport_origin();
        let x = f32::from(pos.x - o.x).round() as i32;
        let y =
            (f64::from(f32::from(pos.y - o.y)) + self.scroll_state.current_offset).round() as i32;
        PointPx::new(x, y)
    }
    fn save_list_order(&mut self, names: Vec<String>, cx: &mut Cx) -> bool {
        let (sl, id) = (FreeGridSlotMap::compact_to_dense(&names), self.organizer_id);
        let applied = self.upd(cx, |c, cx| c.apply_free_grid_slots(id, sl, names, cx));
        if applied {
            self.aux.active_sort = None;
        }
        applied
    }

    pub(crate) fn on_list_row_down(&mut self, idx: usize, ev: &MDown, w: &mut W, cx: &mut Cx) {
        w.focus(&self.focus_handle, cx);
        let (items, _) = self.filtered_items(cx);
        let Some(item) = items.get(idx).cloned() else {
            return;
        };
        let plain = !ev.modifiers.control && !ev.modifiers.shift;
        let key = self.list_key(&item);
        if is_grid_single_click_kind(item.kind) && plain {
            self.aux.dbl_click.reset();
            if ev.click_count >= 2 {
                return;
            }
            if item.kind == WK::Organizer || self.is_filter_active(cx) {
                self.launch_with_pulse(&item, w, cx);
                return;
            }
        } else if self.aux.dbl_click.register(
            key,
            ev.position,
            Instant::now(),
            ev.click_count,
            plain,
        ) {
            self.launch_with_pulse(&item, w, cx);
            return;
        }
        let red = self.reduce(w, cx);
        self.grid_state
            .set_pressed((!red && plain).then_some(key), red);
        if self.search_all() {
            self.grid_state.selection.select_single(key, idx);
        } else if !plain || !self.grid_state.selection.contains(key) {
            let (names, md) = (item_names(&items), ev.modifiers);
            self.grid_state
                .selection
                .handle_click(&names, idx, md.control, md.shift);
        }
        self.grid_state.focused_index = Some(idx);
        if !self.is_filter_active(cx) {
            self.aux.drag_btn_down = is_primary_mouse_button_down();
            let selection = &self.grid_state.selection;
            let picked = if selection.contains(key) && selection.count() > 1 {
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, it)| selection.contains(&it.relative_name).then_some(i))
                    .collect()
            } else {
                vec![idx]
            };
            self.aux.drag_basis = Some(Arc::downgrade(&items));
            self.list_drag = Some(CompactListDragState::new(
                idx,
                ev.position,
                self.scroll_state.current_offset,
                items.len(),
                picked,
            ));
            self.sync_busy(cx);
        }
        cx.notify();
    }
    pub(crate) fn on_list_ptr(&mut self, ev: &MMove, idle: bool, w: &mut W, cx: &mut Cx) {
        if idle && self.has_active_drag_session() {
            return;
        }
        let Some(org) = self.org(cx) else { return };
        let (live, (items, _)) = (self.live_org(&org), self.filtered_items(cx));
        let m = CompactListMetrics::compute(&live, items.len());
        let (mag, red) = {
            let c = self.ctrl(cx);
            let mg = c.settings().compact_hover_magnification_enabled;
            (mg, !should_animate(c, w))
        };
        let mut da = false;
        if let Some(d) = self.list_drag.as_mut() {
            let extent = m.row_extent() as f32;
            if d.advance(ev.position, self.scroll_state.current_offset, extent) {
                self.grid_state.set_pressed(None, red);
                self.list_motion.slides.project(d, extent, red);
            }
            if d.active {
                self.aux.dbl_click.reset();
                da = true;
            }
        }
        let o = self.list_motion.viewport_origin();
        let py = f32::from(ev.position.y - o.y) + self.scroll_state.current_offset as f32;
        let ptr = Vec2::new(f32::from(ev.position.x - o.x), py);
        let sf = w.scale_factor();
        self.list_motion
            .on_pointer_move(ptr, items.len(), &m, (mag && !red, da, red), sf);
        cx.notify();
    }
    pub(crate) fn on_list_leave(&mut self, w: &mut W, cx: &mut Cx) {
        let red = self.reduce(w, cx);
        self.list_motion.on_pointer_leave(red);
        cx.notify();
    }
    fn finish_list_drag(&mut self, d: &CompactListDragState, commit: bool, w: &W, cx: &mut Cx) {
        let Some(org) = self.org(cx) else { return };
        let (items, _) = self.filtered_items(cx);
        let extent = CompactListMetrics::compute(&org, items.len()).row_extent() as f32;
        let saved = commit
            && d.reordered(item_names(&items))
                .is_some_and(|names| self.save_list_order(names, cx));
        if saved {
            self.grid_state.focused_index = Some(d.target());
        }
        let red = self.reduce(w, cx);
        self.list_motion.slides.finish(d, extent, saved, red);
    }

    fn escape_item_drag(&mut self, w: &W, cx: &mut Cx) -> bool {
        if self.station.drag.is_none()
            && self.grid_state.drag.is_none()
            && self.list_drag.is_none()
            && self.grid_state.marquee.is_none()
        {
            return false;
        }
        if let Some(d) = self.list_drag.take().filter(|d| d.active) {
            self.finish_list_drag(&d, false, w, cx);
        }
        if let Some(d) = self.grid_state.drag.take().filter(|d| d.active)
            && let Some(org) = self.org(cx)
        {
            let (items, _) = self.filtered_items(cx);
            let free = self.ctrl(cx).settings().free_grid_placement_enabled;
            let slots = IconGridState::resolve_slots(&items, &org, free, false);
            let metrics = IconGridMetrics::compute(&org, &slots, false);
            let red = self.reduce(w, cx);
            self.grid_state.begin_landing(
                &items,
                (&slots, &slots),
                &metrics,
                &d,
                w.scale_factor(),
                red,
            );
        }
        if let Some(marquee) = self.grid_state.marquee.take() {
            self.grid_state
                .selection
                .apply_marquee(&marquee.baseline_selection, false, None);
        }
        self.cancel_item_drag(cx);
        cx.notify();
        true
    }

    pub(crate) fn on_list_mouse_up(&mut self, ev: &MUp, w: &mut W, cx: &mut Cx) {
        if self.grid_state.pressed_name.is_some() {
            self.grid_state.set_pressed(None, self.reduce(w, cx));
            cx.notify();
        }
        let Some(d) = self.list_drag.take() else {
            return;
        };
        self.clear_drag_btn_if_idle();
        self.sync_busy(cx);
        if d.active {
            self.finish_list_drag(&d, true, w, cx);
        } else if !ev.modifiers.control && !ev.modifiers.shift {
            let (it, _) = self.filtered_items(cx);
            if let Some(item) = it
                .get(d.source_index)
                .filter(|item| is_grid_single_click_kind(item.kind))
                .cloned()
            {
                self.launch_with_pulse(&item, w, cx);
            }
        }
        cx.notify();
    }

    fn mutate_bounds(&mut self, f: impl FnOnce(&mut Or), w: &mut W, cx: &mut Cx) {
        let id = self.organizer_id;
        let _ = self.upd(cx, |c, cx| c.update_organizer(id, f, cx));
        self.aux.rect_dirty = true;
        w.bounds_changed(cx);
    }
    fn launch_item(&mut self, item: &WI, cx: &mut Cx) {
        if item.kind == WK::Organizer
            && let Some(cid) = item.organizer_id
        {
            self.ctrl(cx).focus_and_expand_organizer(cid);
            return;
        }
        let p = PathBuf::from(&item.full_path);
        let external = !is_grid_single_click_kind(item.kind);
        if external {
            self.aux.activation.requests.insert(p.clone(), item.clone());
        }
        let r = self.upd(cx, |c, cx| c.launch_item(&p, cx));
        if let Err(error) = r {
            if external {
                self.launch_failed(&p, &error, cx);
            } else {
                self.show_toast(error, cx);
            }
        }
    }
    pub(crate) fn open_org_menu(&mut self, pos: Pt, w: &mut W, cx: &mut Cx) {
        let Some(org) = self.org(cx) else { return };
        self.aux.dbl_click.reset();
        w.focus(&self.focus_handle, cx);
        self.aux.ctx_target = CMT::Organizer;
        self.mark_menu_open(cx);
        let (s, i18n) = {
            let c = self.ctrl(cx);
            (c.settings().clone(), c.i18n())
        };
        let cfg = (&s, i18n, self.aux.active_sort);
        let grouping = tabs::Grouping::for_menu(self.ctrl(cx), &org);
        show_organizer_menu(&org, cfg, grouping, pos, w, &mut *cx);
    }
    pub(crate) fn on_item_right_click(&mut self, i: usize, it: WI, p: Pt, w: &mut W, cx: &mut Cx) {
        self.aux.dbl_click.reset();
        w.focus(&self.focus_handle, cx);
        let ((items, _), i18n) = (self.filtered_items(cx), self.ctrl(cx).i18n());
        self.mark_menu_open(cx);
        if self.search_all() {
            // Cross-drawer results do not belong to this window's folder. Only
            // offer commands that operate on the selected absolute path.
            self.grid_state.selection.select_single(&it.full_path, i);
            self.grid_state.focused_index = Some(i);
            self.aux.ctx_target = CMT::SingleItem(it);
            shared::show_search_item_menu(i18n, p, w, &mut *cx);
            cx.notify();
            return;
        }
        let groups = self.group_menu(cx);
        let sr = &self.grid_state.selection;
        if sr.contains(&it.relative_name) && sr.count() > 1 {
            let f = |x: &&WI| sr.contains(&x.relative_name);
            let sel: Vec<_> = items.iter().filter(f).cloned().collect();
            let n = sel.len();
            self.aux.ctx_target = CMT::BatchItems(sel);
            show_batch_item_menu(n, i18n, groups, p, w, &mut *cx);
            return;
        }
        self.grid_state
            .selection
            .select_single(&it.relative_name, i);
        self.grid_state.focused_index = Some(i);
        self.aux.ctx_target = CMT::SingleItem(it.clone());
        show_single_item_menu(&it, i18n, groups, p, w, &mut *cx);
        cx.notify();
    }
    pub(crate) fn pick_import(&mut self, key: &str, multi: bool, w: &mut W, cx: &mut Cx) {
        self.aux.leave_col_task = None;
        let owner = hwnd_from_window_handle(w).ok();
        // Keep the original destination even if this shared window changes tabs.
        let id = self.organizer_id;
        let title = Some(self.ctrl(cx).i18n().get(key).to_string());
        let opts = FilePickerOptions {
            title,
            ok_button_label: None,
        };
        cx.spawn_in(w, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    if multi {
                        pick_multiple_files(owner, &opts).map_err(|e| e.to_string())
                    } else {
                        pick_single_folder(owner, &opts)
                            .map(|o| o.into_iter().collect())
                            .map_err(|e| e.to_string())
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| match picked {
                Ok(ps) if !ps.is_empty() => {
                    let r = v.upd(cx, |c, cx| c.import_paths_into_organizer(id, ps, false, cx));
                    v.toast_err(r, cx);
                }
                Err(e) => v.show_toast(e, cx),
                _ => {}
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, w: &mut W, cx: &mut Cx) {
        let (key, m) = (ev.keystroke.key.as_str(), ev.keystroke.modifiers);
        if self.ctrl(cx).appearance_editor() == Some(self.organizer_id) {
            if key == "escape" {
                self.close_personalization(w, cx);
            }
            return;
        }
        if self.renaming_title {
            if key == "escape" {
                self.renaming_title = false;
                self.sync_busy(cx);
                w.focus(&self.focus_handle, cx);
                cx.notify();
            }
            return;
        }
        let Some(org) = self.org(cx) else { return };
        let exp = self.ctrl(cx).is_organizer_expanded(self.organizer_id);
        if key == "escape" {
            if self.escape_item_drag(w, cx) {
                return;
            }
            if self.station.dismiss_history() {
                cx.notify();
                return;
            }
            if self.search.is_some() {
                self.close_filter_bar(w, cx);
            } else if self.grid_state.selection.has_selection() {
                self.clear_selection(cx);
            } else if self.groups.active() {
                self.clear_group(cx);
            } else if exp && org.expansion_mode == XM::Collapsible {
                self.set_exp(false, cx);
            }
            return;
        }
        if !exp {
            if matches!(key, "enter" | "space") {
                self.set_exp(true, cx);
            }
            return;
        }
        let kc = ev.keystroke.key_char.as_deref();
        let is_zero = key == "0" || key.eq_ignore_ascii_case("numpad0") || kc == Some("0");
        if m.control && !m.alt && !m.shift && is_zero {
            self.start_wheel_zoom(None, true, w, cx);
            return;
        }
        if self.search.is_some() {
            return;
        }
        if org.placement_mode == PM::Station && self.show_station_tray(cx) {
            if m.control && key.eq_ignore_ascii_case("v") {
                self.paste_clip(cx);
            }
            return;
        }
        let (items, _) = self.filtered_items(cx);
        let first_sel = || {
            let s = &self.grid_state.selection;
            let f = self.grid_state.focused_index.and_then(|i| items.get(i));
            f.filter(|it| s.contains(&it.relative_name))
                .or_else(|| items.iter().find(|it| s.contains(&it.relative_name)))
                .cloned()
        };
        let sel_paths = || -> Vec<PathBuf> {
            let s = &self.grid_state.selection;
            let f = |it: &&WI| it.kind != WK::Organizer && s.contains(&it.relative_name);
            items
                .iter()
                .filter(f)
                .map(|it| PathBuf::from(&it.full_path))
                .collect()
        };
        match (m.control, key) {
            (true, k) if k.eq_ignore_ascii_case("a") => {
                self.grid_state.selection.select_all(&item_names(&items));
                cx.notify();
            }
            (true, k) if k.eq_ignore_ascii_case("c") || k.eq_ignore_ascii_case("x") => {
                self.copy_cut(
                    &sel_paths(),
                    k.eq_ignore_ascii_case("x"),
                    Some("Copied"),
                    cx,
                );
            }
            (true, k) if k.eq_ignore_ascii_case("v") => self.paste_clip(cx),
            (_, "delete" | "backspace") => self.delete_paths(&sel_paths(), true, cx),
            (_, "f2") => {
                if let Some(t) = first_sel() {
                    self.prompt_rename_item(t, w, cx);
                }
            }
            (_, "enter") => {
                if let Some(t) = first_sel() {
                    self.launch_with_pulse(&t, w, cx);
                }
            }
            (_, "up" | "down" | "left" | "right") => {
                let (dr, dc) = match key {
                    "up" => (-1, 0),
                    "down" => (1, 0),
                    "left" => (0, -1),
                    _ => (0, 1),
                };
                if org.expanded_content_mode == EM::CompactList {
                    if !items.is_empty() {
                        let step = pick(dr != 0, dr, dc) as isize;
                        let max_i = (items.len() - 1) as isize;
                        let cur = self.grid_state.focused_index;
                        let nx = cur.map_or(0, |c| (c as isize + step).clamp(0, max_i) as usize);
                        self.grid_state.focused_index = Some(nx);
                        if m.shift {
                            let names = item_names(&items);
                            self.grid_state
                                .selection
                                .handle_click(&names, nx, false, true);
                        } else {
                            let n = &items[nx].relative_name;
                            self.grid_state.selection.select_single(n, nx);
                        }
                    }
                } else {
                    let fg = self.ctrl(cx).settings().free_grid_placement_enabled;
                    let sl =
                        IconGridState::resolve_slots(&items, &org, fg, self.is_filter_active(cx));
                    let cols = IconGridMetrics::compute(&org, &sl, false).columns;
                    self.grid_state
                        .navigate_2d(&items, &sl, cols, dr, dc, m.shift);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn copy_cut(&mut self, ps: &[PathBuf], cut: bool, toast: Option<&str>, cx: &mut Cx) {
        if ps.is_empty() {
            return;
        }
        match self.upd(cx, |c, cx| c.copy_or_cut_items(ps, cut, cx)) {
            Ok(()) => {
                if let Some(k) = toast {
                    self.toast_key(k, None, cx);
                }
            }
            Err(e) => self.show_toast(e, cx),
        }
    }
    fn delete_paths(&mut self, ps: &[PathBuf], cnt_toast: bool, cx: &mut Cx) {
        if ps.is_empty() {
            return;
        }
        let id = self.organizer_id;
        match self.upd(cx, |c, cx| c.delete_items_to_recycle_bin(ps, Some(id), cx)) {
            Ok(n) if cnt_toast && n > 0 => {
                self.grid_state.selection.clear();
                self.toast_key("ItemCountMany", Some(n), cx);
            }
            Ok(_) if !cnt_toast => self.clear_selection(cx),
            Err(e) => self.show_toast(e, cx),
            _ => {}
        }
    }
    fn paste_clip(&mut self, cx: &mut Cx) {
        let id = self.organizer_id;
        let r = self.upd(cx, |c, cx| c.paste_clipboard_into(id, cx));
        self.toast_err(r, cx);
    }
    fn prompt_text(
        &self,
        ks: [&'static str; 3],
        init: &str,
        w: &mut W,
        cx: &mut Cx,
        ok: TextPromptCb,
    ) {
        let (i18n, ctrl) = (self.ctrl(cx).i18n(), self.controller.clone());
        let vw = cx.entity().downgrade();
        let cb = move |n, w: &mut W, cx: &mut gpui_kit::App| ok(n, &ctrl, &vw, i18n, w, cx);
        let (t, p) = (i18n.get(ks[0]), i18n.get(ks[1]));
        let (o, ca) = (i18n.get(ks[2]), i18n.get("Cancel"));
        open_text_input_dialog(w, &mut *cx, t, p, init, o, ca, cb);
    }
    fn open_rename_dlg(&self, id: Uuid, cur: &str, w: &mut W, cx: &mut Cx) {
        let ks = ["RenameTitle", "RenamePlaceholder", "Save"];
        let cb: TextPromptCb = Box::new(move |next, ctrl, vw, i18n, w, cx| {
            let r = ctrl.update(cx, |c, cx| c.update_organizer(id, |o| o.name = next, cx));
            if let Err(e) = r {
                toast_alert(vw, i18n.get("RenameTitle"), e, i18n, w, cx);
            }
        });
        self.prompt_text(ks, cur, w, cx, cb);
    }
    fn open_delete_dlg(&self, id: Uuid, name: &str, w: &mut W, cx: &mut Cx) {
        let (i18n, ctrl) = (self.ctrl(cx).i18n(), self.controller.clone());
        let vw = cx.entity().downgrade();
        let cb = move |disp, w: &mut W, cx: &mut gpui_kit::App| {
            if let Err(e) = ctrl.update(cx, |c, cx| c.delete_organizer(id, disp, cx)) {
                toast_alert(&vw, i18n.get("DeleteErrorTitle"), e, i18n, w, cx);
            }
        };
        if self
            .ctrl(cx)
            .organizer(id)
            .is_some_and(AppC::owns_removable_folder)
        {
            open_delete_organizer_dialog(w, &mut *cx, i18n, name, cb);
        } else {
            crate::dialogs::open_unlink_dialog(w, cx, i18n, name, move |w, cx| {
                cb(
                    tuckpane_core::models::OrganizerDeleteDisposition::KeepFilesInPlace,
                    w,
                    cx,
                );
            });
        }
    }
    fn prompt_rename_item(&mut self, item: WI, w: &mut W, cx: &mut Cx) {
        if item.kind == WK::Organizer
            && let Some(cid) = item.organizer_id
        {
            self.open_rename_dlg(cid, &item.name, w, cx);
            return;
        }
        let oid = self.organizer_id;
        let (path, orig) = (PathBuf::from(&item.full_path), item.name.clone());
        let ks = ["RenameItemTitle", "RenameItemPlaceholder", "Save"];
        let cb: TextPromptCb = Box::new(move |next, ctrl, vw, i18n, w, cx| {
            let r = ctrl.update(cx, |c, cx| c.rename_item(&path, &next, Some(oid), cx));
            if let Err(e) = r {
                let msg = i18n.format("RenameItemErrorFormat", &[&orig, &e]);
                toast_alert(vw, i18n.get("RenameItemTitle"), msg, i18n, w, cx);
            }
        });
        self.prompt_text(ks, &item.relative_name, w, cx, cb);
    }
    pub(crate) fn switch_content_mode(&mut self, w: &mut W, cx: &mut Cx) {
        let f = |o: &mut Or| {
            let icon = o.expanded_content_mode == EM::Icon;
            o.expanded_content_mode = pick(icon, EM::CompactList, EM::Icon);
        };
        self.mutate_bounds(f, w, cx);
        self.reset_scroll();
    }
    fn run_reflow(
        &mut self,
        m: fn(&mut AppC, Uuid, &mut Context<AppC>),
        k: &str,
        w: &W,
        cx: &mut Cx,
    ) {
        let old: HashMap<String, i32> = if !self.is_filter_active(cx)
            && let Some(org) = self.org(cx).filter(|o| o.expanded_content_mode == EM::Icon)
        {
            let (c, id) = (self.ctrl(cx), self.organizer_id);
            let fg = c.settings().free_grid_placement_enabled;
            c.folder_snapshot(id)
                .map(|sn| {
                    let s = IconGridState::resolve_slots(&sn.items, &org, fg, false);
                    let mk = |(i, it): (usize, &WI)| {
                        let sl = s.get(i).copied().unwrap_or(i as i32);
                        (it.relative_name.to_ascii_lowercase(), sl)
                    };
                    sn.items.iter().enumerate().map(mk).collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let id = self.organizer_id;
        self.upd(cx, |c, cx| m(c, id, cx));
        if !old.is_empty()
            && let Some(org) = self.org(cx).filter(|o| o.expanded_content_mode == EM::Icon)
        {
            let (live, (items, _)) = (self.live_org(&org), self.filtered_items(cx));
            let fg = self.ctrl(cx).settings().free_grid_placement_enabled;
            let red = self.reduce(w, cx);
            let ns = IconGridState::resolve_slots(&items, &live, fg, false);
            let nm = IconGridMetrics::compute(&live, &ns, false);
            let sf = w.scale_factor();
            self.grid_state
                .begin_reflow_slots(&items, &old, &ns, &nm, sf, red);
        }
        self.toast_key(k, None, cx);
    }

    fn create_doc(&mut self, note: bool, cx: &mut Cx) {
        let k = pick(note, "ContextNewNote", "ContextNewTodo");
        let (id, n) = (self.organizer_id, self.ctrl(cx).i18n().get(k).to_string());
        let r = self.upd(cx, |c, cx| {
            if note {
                c.create_note_in(id, &n, cx)
            } else {
                c.create_todo_in(id, &n, cx)
            }
        });
        self.toast_err(r, cx);
    }

    fn wire_actions(&self, root: Stateful<gpui_kit::Div>, cx: &mut Cx) -> Stateful<gpui_kit::Div> {
        macro_rules! on_act {
            ($el:expr, $($act:ty => |$v:ident, $w:pat_param, $cx:ident| $body:expr),* $(,)?) => {
                $el $(.on_action(cx.listener(|$v, _: &$act, $w, $cx| { $body })))*
            };
        }
        macro_rules! sort_acts {
            ($el:expr, $($act:ty => ($sc:ident, $key:literal)),* $(,)?) => {
                on_act!($el, $($act => |v, w, cx| {
                    v.aux.active_sort = Some(SC::$sc);
                    v.run_reflow(|c, id, cx| c.sort_organizer(id, SC::$sc, cx), $key, w, cx);
                }),*)
            };
        }
        macro_rules! item_acts {
            ($el:expr, $($act:ty => |$v:ident, $it:ident, $w:pat_param, $cx:ident| $body:expr),* $(,)?) => {
                on_act!($el, $($act => |$v, $w, $cx| if let CMT::SingleItem($it) = $v.aux.ctx_target.clone() { $body }),*)
            };
        }
        fn batch_ps(v: &OrganizerWindowView) -> Vec<PathBuf> {
            match &v.aux.ctx_target {
                CMT::BatchItems(it) => it
                    .iter()
                    .filter(|x| x.kind != WK::Organizer)
                    .map(|x| PathBuf::from(&x.full_path))
                    .collect(),
                _ => Vec::new(),
            }
        }
        let root = root.on_action(cx.listener(Self::handle_group));
        let root = root.on_action(cx.listener(|v, action: &tabs::MergeInto, _, cx| {
            let guest = v.organizer_id;
            v.upd(cx, |c, cx| c.merge_drawers(action.host, guest, cx));
        }));
        let root = root.on_action(cx.listener(|v, action: &tabs::SwitchTo, _, cx| {
            v.switch_tab(action.tab, cx);
        }));
        let el = on_act!(
            root,
            shared::OrgNewDrawer => |v, _, cx| {
                let result = v.upd(cx, |c, cx| c.create_organizer(Default::default(), cx));
                v.toast_err(result, cx);
            },
            shared::OrgSplitDrawer => |v, _, cx| {
                let current = v.organizer_id;
                v.upd(cx, |c, cx| c.split_drawer(current, cx));
            },
            shared::OrgPersonalize => |v,w,cx| v.open_personalization(w,cx),
            OrgAddFiles => |v, w, cx| v.pick_import("ContextAddFile", true, w, cx),
            OrgAddFolder => |v, w, cx| v.pick_import("ContextAddFolder", false, w, cx),
            OrgNewFolder => |v, w, cx| {
                let (id, def) = (v.organizer_id, v.ctrl(cx).i18n().get("NewFolderDefaultName").to_string());
                let cb: TextPromptCb = Box::new(move |name, ctrl, vw, i18n, w, cx| match ctrl.update(cx, |c, cx| c.create_folder_in(id, &name, cx)) {
                    Ok(p) => {
                        let d = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
                        let _ = vw.update(cx, |v, cx| v.show_toast(i18n.format("FolderCreatedFormat", &[&d]), cx));
                    }
                    Err(e) => toast_alert(vw, i18n.get("NewFolderTitle"), e, i18n, w, cx),
                });
                v.prompt_text(["NewFolderTitle", "NewFolderDefaultName", "Create"], &def, w, cx, cb);
            },
            OrgNewNote => |v, _, cx| v.create_doc(true, cx),
            OrgNewTodo => |v, _, cx| v.create_doc(false, cx),
            OrgPaste => |v, _, cx| v.paste_clip(cx),
            OrgDeleteWindow => |v, w, cx| if let Some(o) = v.org(cx) { v.open_delete_dlg(v.organizer_id, &o.name, w, cx); },
            OrgOpenStorage => |v, w, cx| {
                let id = v.organizer_id;
                if let Err(e) = v.upd(cx, |c, cx| c.open_storage_folder(id, cx)) {
                    let i = v.ctrl(cx).i18n();
                    open_message_dialog(w, &mut *cx, i.get("OpenFolderErrorTitle"), e, i.get("OrganizerCreationAcknowledge"));
                }
            },
            OrgRenameWindow => |v, w, cx| if let Some(o) = v.org(cx) {
                let inline = v.ctrl(cx).is_organizer_expanded(v.organizer_id) && !o.hide_name && matches!(o.placement_mode, PM::Positioned | PM::Floating);
                if inline { v.start_inline_rename(w, cx); } else { v.open_rename_dlg(v.organizer_id, &o.name, w, cx); }
            },
            OrgOpenSettings => |v, _, cx| v.ctrl(cx).open_console(),
            OrgDuplicateWindow => |v, _, cx| { let id = v.organizer_id; let r = v.upd(cx, |c, cx| c.duplicate_organizer(id, cx)); v.toast_err(r, cx); },
            OrgSwitchPlacement => |v, w, cx| v.mutate_bounds(|o| o.placement_mode = match o.placement_mode { PM::Floating => PM::Positioned, PM::Positioned => PM::Floating, x => x }, w, cx),
            OrgSwitchContent => |v, w, cx| v.switch_content_mode(w, cx),
            OrgSwitchExpansion => |v, w, cx| if let Some(m) = v.org(cx).map(|o| pick(o.expansion_mode == XM::Collapsible, XM::AlwaysExpanded, XM::Collapsible)) {
                v.mutate_bounds(|o| o.expansion_mode = m, w, cx);
                if m == XM::AlwaysExpanded { v.set_exp(true, cx); }
            },
            OrgToggleHideName => |v, w, cx| v.mutate_bounds(|o| o.hide_name = !o.hide_name, w, cx),
            OrgTidyEdgeStack => |v, _, cx| { let n = v.upd(cx, |c, cx| c.tidy_edge_stack(None, cx)); v.toast_key("TidyEdgeStackDoneFormat", Some(n), cx); },
            OrgAlignToDesktopGrid => |v, _, cx| { let n = v.upd(cx, |c, cx| c.align_to_desktop_grid(cx)); v.toast_key("DesktopGridAlignDoneFormat", Some(n), cx); },
            OrgImportDesktopSelection => |v, _, cx| {
                let id = v.organizer_id;
                let r=v.upd(cx,|c,cx|c.import_desktop_selection(id,cx));
                v.toast_err(r,cx);
            },
            OrgCompactGridGaps => |v, w, cx| v.run_reflow(|c, id, cx| c.compact_grid_gaps(id, cx), "ContextCompactGridGaps", w, cx),
            BatchCopy => |v, _, cx| { let ps = batch_ps(v); v.copy_cut(&ps, false, None, cx); },
            BatchCut => |v, _, cx| { let ps = batch_ps(v); v.copy_cut(&ps, true, None, cx); },
            BatchCopyPaths => |v, _, cx| if let CMT::BatchItems(it) = v.aux.ctx_target.clone() {
                let s = it.iter().filter(|i| !i.full_path.is_empty()).map(|i| i.full_path.as_str()).collect::<Vec<_>>().join("\r\n");
                if !s.is_empty() { cx.write_to_clipboard(ClipboardItem::new_string(s)); v.toast_key("Copied", None, cx); }
            },
            BatchDelete => |v, _, cx| { let ps = batch_ps(v); v.delete_paths(&ps, false, cx); },
        );
        let el = sort_acts!(el,
            OrgSortNameAsc => (NameAscending, "ContextSortNameAsc"),
            OrgSortNameDesc => (NameDescending, "ContextSortNameDesc"),
            OrgSortType => (TypeAscending, "ContextSortType"),
            OrgSortDateModified => (DateModifiedDescending, "ContextSortDateModified"),
            OrgSortSize => (SizeDescending, "ContextSortSize"),
        );
        item_acts!(el,
            ItemOpen => |v, it, w, cx| v.launch_with_pulse(&it, w, cx),
            ItemReveal => |v, it, _, cx| {
                let r = if it.kind == WK::Organizer && let Some(cid) = it.organizer_id { v.upd(cx, |c, cx| c.open_storage_folder(cid, cx)) }
                    else { let p = PathBuf::from(&it.full_path); v.upd(cx, |c, cx| c.reveal_in_explorer(&p, cx)) };
                v.toast_err(r, cx);
            },
            ItemCopyPath => |v, it, _, cx| { let p = PathBuf::from(&it.full_path); v.upd(cx, |c, cx| c.copy_path(&p, cx)); v.toast_key("Copied", None, cx); },
            ItemProperties => |v, it, _, cx| if let Err(e) = launch_with_shell(Path::new(&it.full_path), Some("properties")) { v.show_toast(e.to_string(), cx); },
            ItemRename => |v, it, w, cx| v.prompt_rename_item(it, w, cx),
            ItemCopy => |v, it, _, cx| v.copy_cut(&[PathBuf::from(&it.full_path)], false, Some("Copied"), cx),
            ItemCut => |v, it, _, cx| v.copy_cut(&[PathBuf::from(&it.full_path)], true, Some("Cut"), cx),
            ItemDelete => |v, it, w, cx| if it.kind == WK::Organizer && let Some(cid) = it.organizer_id { v.open_delete_dlg(cid, &it.name, w, cx); } else {
                let (id, ps) = (v.organizer_id, [PathBuf::from(&it.full_path)]);
                let r = v.upd(cx, |c, cx| c.delete_items_to_recycle_bin(&ps, Some(id), cx)); v.toast_err(r, cx);
            },
            ItemReleaseOrganizer => |v, it, _, cx| if let Some(cid) = it.organizer_id { let r = v.upd(cx, |c, cx| c.set_container_organizer(cid, None, cx)); v.toast_err(r, cx); },
        )
    }

    fn advance_animations(&mut self, org: &Or, items: &[WI], is_exp: bool, w: &mut W, cx: &mut Cx) {
        let now = Instant::now();
        let ((anim, mq_sel, drop), (cmag, cscale, fg, hide_col), (rt_ps, ctrl_ep)) = {
            let (c, id) = (self.ctrl(cx), self.organizer_id);
            let s = c.settings();
            let a = (
                should_animate(c, w),
                c.is_organizer_marquee_selected(id),
                c.is_organizer_drop_hovered(id),
            );
            let b = (
                s.compact_hover_magnification_enabled,
                s.compact_hover_magnification_scale,
                s.free_grid_placement_enabled,
                s.hide_collapse_indicator,
            );
            (
                a,
                b,
                (c.transition_plan_state(id), c.active_transition_epoch(id)),
            )
        };
        let (red, sf) = (!anim, w.scale_factor());
        self.grid_state.reduced_motion = red;
        self.sync_busy(cx);
        let live = self.live_org(org);
        if let Some(ps) = rt_ps
            && ps.prepared
            && self.tx.active_epoch != 0
            && ps.epoch == self.tx.active_epoch
        {
            self.tx.plan_state = Some(ps);
        }
        self.tx
            .sync_external(is_exp, ctrl_ep.is_some() || rt_ps.is_some());
        let oh = f64::from(f32::from(w.viewport_size().height));
        let vh = self.scroll_vp_h(
            &live,
            oh,
            pick(
                self.search.is_some() && live.placement_mode == PM::Station,
                38.0,
                0.0,
            ),
        );
        let (extent, ch) = self.scroll_metrics(&live, items, fg, cx);
        let h_any = self.panel_hovered || self.header_hovered;
        let col_fb = pick(h_any, 0.78, 0.0);
        let col_rev = pick(!hide_col || self.aux.col_btn_hov, 1.0, col_fb);
        let sb_op = if !(is_exp && ch > vh + 1.0) {
            0.0
        } else if self.scrollbar_drag.is_some() || self.aux.sb_hov {
            0.95
        } else if self.aux.scroll_active || self.aux.sb_linger_until.is_some_and(|d| now < d) {
            0.82
        } else {
            pick(self.panel_hovered, 0.46, 0.0)
        };
        let sel_n = self.grid_state.selection.count();
        let b = |v: bool| pick(v, 1.0, 0.0);
        let hdr_a = b(is_exp && (h_any || self.aux.col_btn_hov));
        let grip =
            b(is_exp && (self.resize_session.is_some() || !self.hover_resize_edge.is_empty()));
        let sb_w = b(self.scrollbar_drag.is_some() || self.aux.sb_hov);
        let (s0, s1, s2, dr) = (
            b(sel_n > 0),
            b(self.search.is_some()),
            b(self.toast_message.is_some()),
            b(drop),
        );
        let vals = [s0, s1, s2, col_rev, hdr_a, sb_op, sb_w, grip, dr];
        let tm = self.toast_message.as_deref();
        self.overlays.sync(sel_n, tm, vals, red);
        self.compact_motion.sync_selected_badge(mq_sel, red);

        let (mut keep, mut sh_act, mut cep) = (false, false, None);
        let list_need = is_compact_list(&live)
            && self.tx.resting_expanded
            && (self.list_motion.is_active() || self.list_motion.hover_wave.has_pointer());
        let need_dt = self.aux.tab_marker.is_some()
            || !self.tx.spring.is_settled()
            || self.overlays.is_active()
            || !self.compact_motion.is_settled()
            || list_need;
        if need_dt {
            let dt = self.aux.motion_clock.step_at(now);
            (sh_act, cep) = self.tx.step_spring(dt, red);
            if let Some(marker) = self.aux.tab_marker.as_mut() {
                if step_sp(marker, dt, red) {
                    sh_act = true;
                } else {
                    self.aux.tab_marker = None;
                }
            }
            sh_act |= self.overlays.step(dt, red) | self.compact_motion.step(dt, sf, red);
            if is_compact_list(&live) && self.tx.resting_expanded {
                let lm = CompactListMetrics::compute(&live, items.len());
                sh_act |=
                    self.list_motion
                        .step(items.len(), &lm, (cmag && !red, cscale), dt, sf, red);
            }
        } else if self.tx.commit_pending && self.tx.spring.is_settled() {
            cep = self.tx.step_spring(0.0, red).1;
        }
        self.aux.motion_clock.reset_if_settled(!sh_act);
        keep |= sh_act;
        if let Some(ep) = cep {
            self.defer_commit_tx(ep, cx);
        }
        if self.grid_state.has_active_animations() {
            keep |= self.grid_state.step_springs(now, sf, red);
        } else {
            self.grid_state.spring_clock.reset();
        }
        let old_scroll = self.scroll_state.current_offset;
        let sc_close = |s: &SmoothScrollState| {
            within_dpi_deadband(s.current_offset as f32, s.target_offset as f32, sf)
                && s.velocity.abs() <= 0.5
        };
        if self.aux.scroll_active || !sc_close(&self.scroll_state) {
            let dt = f64::from(self.aux.scroll_clock.step_at(now));
            let ms = (ch - vh).max(0.0);
            self.scroll_state = OrganizerScrollMath::step(self.scroll_state, dt, ms, red);
            if sc_close(&self.scroll_state) {
                self.snap_scroll(self.scroll_state.target_offset);
                self.aux.scroll_clock.reset();
            } else {
                (self.aux.scroll_active, keep) = (true, true);
            }
        } else {
            let max_scroll = (ch - vh).max(0.0);
            if self.scroll_state.current_offset > max_scroll {
                self.snap_scroll(max_scroll);
            }
            self.aux.scroll_clock.reset();
        }
        if self.drag_scroll_active() {
            keep |=
                self.tick_drag_scroll((is_compact_list(&live), vh, extent, ch), old_scroll, w, cx);
        } else {
            self.aux.drag_scroll.clear();
        }
        record_frame_probe("organizer", keep);
        if keep {
            w.request_animation_frame();
        }
    }
}

impl Render for OrganizerWindowView {
    fn render(&mut self, w: &mut W, cx: &mut Cx) -> impl IntoElement {
        let Some(org) = self.org(cx) else {
            return div().size_full().into_any_element();
        };
        let vp = w.viewport_size();
        if self.needs_rect_sync(vp) {
            (self.aux.last_vp, self.aux.rect_dirty) = (vp, false);
            if let Some(lr) = live_rect(w) {
                self.aux.rect_phys = Some(lr);
            } else if self.aux.rect_phys.is_none() {
                self.aux.rect_phys = self.ctrl(cx).organizer_window_rect(self.organizer_id);
            }
        }
        let (is_exp, lang) = {
            let c = self.ctrl(cx);
            (c.is_organizer_expanded(self.organizer_id), c.language())
        };
        let (items, total) = self.filtered_items(cx);
        self.advance_animations(&org, &items, is_exp, w, cx);
        let data = (&*items, total);
        let body = match org.placement_mode {
            PM::Dock => return div().size_full().into_any_element(),
            PM::Station => render_station_view(self, &org, data, self.tx.resting_expanded, w, cx),
            PM::Floating | PM::Positioned if self.tx.is_in_morph() => {
                render_expand_collapse_morph(self, &org, data, w, cx)
            }
            PM::Floating | PM::Positioned if self.tx.resting_expanded => {
                render_expanded_view(self, &org, data, w, cx)
            }
            PM::Floating | PM::Positioned => render_compact_view(self, &org, w, cx),
        };
        let cur_st = self
            .resize_session
            .as_ref()
            .map(|s| cursor_for_resize_edge(s.edge));
        let weak = cx.entity().downgrade();
        let paint = move |_: Bounds<Pixels>, _: (), w: &mut W, _: &mut gpui_kit::App| {
            if let Some(s) = cur_st {
                w.set_window_cursor_style(s);
            }
            let (wm, wu) = (weak.clone(), weak.clone());
            w.on_mouse_event(move |ev: &MMove, ph, w, cx| {
                if ph == DispatchPhase::Capture {
                    let _ = wm.update(cx, |v, cx| {
                        if v.has_active_drag_session() {
                            v.on_global_move(ev, w, cx);
                        }
                    });
                }
            });
            w.on_mouse_event(move |ev: &MUp, ph, w, cx| {
                if ph == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = wu.update(cx, |v, cx| {
                        if v.has_active_drag_session() {
                            v.on_global_up(ev, w, cx);
                        }
                    });
                }
            });
        };
        let drag_cap = canvas(|_, _, _| {}, paint).w(px(0.0)).h(px(0.0));
        let id = ("organizer-window-root", uid(self.organizer_id));
        let root_el = div().id(id).size_full().track_focus(&self.focus_handle);
        let root_el = root_el.on_key_down(cx.listener(Self::on_key_down));
        let root = self.wire_actions(root_el, cx);
        let root = root.child(drag_cap).child(body);
        apply_locale_typography(root, lang).into_any_element()
    }
}

pub(crate) fn align_moving_window_rect(rect: PR, peers: &[PR], work: PR, display_scale: f64) -> PR {
    let (w, h) = (rect.width(), rect.height());
    if w <= 0 || h <= 0 {
        return rect;
    }
    let tol = ((10.0 * display_scale.max(1.0)).round() as i32).max(6);
    let pick_delta = |cands: &[i32]| -> Option<i32> {
        cands
            .iter()
            .copied()
            .filter(|d| d.abs() <= tol)
            .min_by_key(|d| d.abs())
    };
    let (cx, cy) = (rect.left + w / 2, rect.top + h / 2);
    let (wcx, wcy) = (work.left + work.width() / 2, work.top + work.height() / 2);
    let mut x_cands = Vec::with_capacity(3 + peers.len() * 5);
    x_cands.extend([work.left - rect.left, work.right - rect.right, wcx - cx]);
    let mut y_cands = Vec::with_capacity(3 + peers.len() * 5);
    y_cands.extend([work.top - rect.top, work.bottom - rect.bottom, wcy - cy]);
    for p in peers {
        let (pcx, pcy) = (p.left + p.width() / 2, p.top + p.height() / 2);
        x_cands.extend([
            p.left - rect.left,
            p.right - rect.right,
            p.right - rect.left,
            p.left - rect.right,
            pcx - cx,
        ]);
        y_cands.extend([
            p.top - rect.top,
            p.bottom - rect.bottom,
            p.bottom - rect.top,
            p.top - rect.bottom,
            pcy - cy,
        ]);
    }
    let mut left = rect.left;
    if let Some(dx) = pick_delta(&x_cands) {
        left += dx;
        if w <= work.width() {
            left = left.clamp(work.left, (work.right - w).max(work.left));
        }
    }
    let mut top = rect.top;
    if let Some(dy) = pick_delta(&y_cands) {
        top += dy;
        if h <= work.height() {
            top = top.clamp(work.top, (work.bottom - h).max(work.top));
        }
    }
    PR::from_xywh(left, top, w, h)
}

pub(crate) fn snap_floating_rect_to_desktop_grid(
    id: Uuid,
    rect: PR,
    peers: &[PR],
    work: PR,
    display_scale: f64,
) -> PR {
    let sc = display_scale.max(1.0);
    let (cw, ch) = (
        ((76.0 * sc).round() as i32).max(48),
        ((96.0 * sc).round() as i32).max(48),
    );
    let to_core = |r: PR| RectPx::new(r.left, r.top, r.right, r.bottom);
    let target = DesktopGridSnapTarget {
        organizer_id: id,
        current_bounds: to_core(rect),
        insets: WindowAlignmentInsets::default(),
    };
    let occupied: Vec<RectPx> = peers.iter().copied().map(to_core).collect();
    let occ_opt = (!occupied.is_empty()).then_some(occupied.as_slice());
    DesktopGridSnapMath::snap_group_to_grid(&[target], to_core(work), cw, ch, None, occ_opt)
        .into_iter()
        .next()
        .map_or(rect, |res| {
            let b = res.snapped_bounds;
            PR::from_ltrb(b.left, b.top, b.right, b.bottom)
        })
}

pub(crate) fn compute_edge_anchored_snap_rect(
    e: Edge,
    cur: PR,
    sz: (i32, i32),
    wk: PR,
    alt: bool,
) -> PR {
    let w = sz.0.clamp(1, wk.width().max(1));
    let h = sz.1.clamp(1, wk.height().max(1));
    let hh = e.contains(Edge::LEFT) || e.contains(Edge::RIGHT);
    let hv = e.contains(Edge::TOP) || e.contains(Edge::BOTTOM);
    let rl = if alt && hh {
        cur.center().x - w / 2
    } else if e.contains(Edge::LEFT) && !e.contains(Edge::RIGHT) {
        cur.right - w
    } else {
        cur.left
    };
    let rt = if alt && hv {
        cur.center().y - h / 2
    } else if e.contains(Edge::TOP) && !e.contains(Edge::BOTTOM) {
        cur.bottom - h
    } else {
        cur.top
    };
    let l = rl.clamp(wk.left, (wk.right - w).max(wk.left));
    let t = rt.clamp(wk.top, (wk.bottom - h).max(wk.top));
    PR::from_xywh(l, t, w, h)
}

pub(crate) fn compute_wheel_zoom_window_rect(org: &Or, ctr: PP, wk: PR, sc: f64) -> PR {
    if org.placement_mode == PM::Station {
        return compute_station_resting_rect_px(org, wk, sc);
    }
    let (s, (wd, hd)) = (sc.max(1.0), expanded_window_size_dip(org));
    let w = ((wd * s).round() as i32).clamp(1, wk.width().max(1));
    let h = ((hd * s).round() as i32).clamp(1, wk.height().max(1));
    let l = (ctr.x - w / 2).clamp(wk.left, (wk.right - w).max(wk.left));
    let t = (ctr.y - h / 2).clamp(wk.top, (wk.bottom - h).max(wk.top));
    PR::from_xywh(l, t, w, h)
}

fn lerp_rect(a: PR, b: PR, t: f32) -> PR {
    let p = t.clamp(0.0, 1.0);
    let l = |x0: i32, x1: i32| (x0 as f32 + (x1 - x0) as f32 * p).round() as i32;
    PR::from_ltrb(
        l(a.left, b.left),
        l(a.top, b.top),
        l(a.right, b.right),
        l(a.bottom, b.bottom),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};

    #[test]
    fn crossing_scale_boundaries_keeps_grip_without_round_trip_drift() {
        let original = PR::from_xywh(-1240, 220, 245, 265);
        let session = WindowDragSession {
            start_cur: PP::new(-1200, 268),
            start_rect: original,
            start_local: gpui_kit::point(px(20.), px(24.)),
            start_scale: 2.,
            logical_size: (122.4, 132.4),
            last_rect: original,
            flags: (true, false, true, true),
        };
        let cur = PP::new(300, 800);
        assert_eq!(session.project(cur, 2.5), PR::from_xywh(250, 740, 306, 331));
        assert_eq!(
            session.project(cur, 1.25),
            PR::from_xywh(275, 770, 153, 166)
        );
        assert_eq!(session.project(session.start_cur, 2.), original);
    }

    fn mk_item(name: &str) -> WI {
        WI {
            name: name.into(),
            full_path: format!("C:\\o\\{name}"),
            relative_name: name.into(),
            kind: WK::File,
            note_id: None,
            organizer_id: None,
        }
    }
    #[test]
    fn launch_confirms_only_one_pair_on_the_same_item() {
        let mut tracker = DoubleClickTracker::default();
        let p = Pt::default();
        let start = Instant::now();
        let mut down =
            |key: &str, n, ms| tracker.register(key, p, start + Duration::from_millis(ms), n, true);
        assert!(!down("A", 1, 0));
        assert!(
            !down("B", 2, 90),
            "an adjacent target cannot complete a double click"
        );
        assert!(down("B", 1, 180));
        assert!(!down("B", 3, 240), "a triple click cannot open twice");
        assert!(!down("A", 1, 800));
        assert!(down("A", 2, 1350));
    }

    #[test]
    fn drawer_spring_rebounds_and_returns_smoothly_at_common_refresh_rates() {
        for hz in [60, 90, 120, 144, 165, 240] {
            let mut tx = DrawerTransition::new(false);
            tx.on_prep(1, true, Some(mk_plan(1, true)), true);
            let mut max_phase = 0.0_f32;
            let mut previous = 0.;
            for frame in 0..hz / 2 {
                let (_, commit) = tx.step_spring(1. / hz as f32, false);
                let p = tx.spring.value();
                max_phase = max_phase.max(p);
                if commit.is_some() {
                    assert!(max_phase > 1.008, "{hz} Hz cut off at {max_phase}");
                    assert!(
                        p < previous + 0.002 && previous < 1.002,
                        "snapped from {previous} on frame {frame}"
                    );
                    break;
                }
                previous = p;
            }
            assert!(tx.awaiting_resting_commit);
        }
    }

    #[test]
    fn edge_station_has_no_overrun_and_closes_faster_than_a_drawer() {
        for hz in [60, 90, 120, 144, 165, 240] {
            for (opening, ms) in [(true, 185.0_f32), (false, 140.)] {
                let mut tx = DrawerTransition::new(!opening);
                tx.station = true;
                tx.on_prep(1, opening, None, true);
                let mut previous = tx.spring.value();
                for frame in 1..=hz {
                    let (_, commit) = tx.step_spring(1. / hz as f32, false);
                    let phase = tx.spring.value();
                    assert!((0.0..=1.0).contains(&phase));
                    assert!(if opening {
                        phase >= previous
                    } else {
                        phase <= previous
                    });
                    previous = phase;
                    if commit.is_some() {
                        let elapsed = frame as f32 * 1000. / hz as f32;
                        assert!(
                            (elapsed - ms).abs() <= 18.,
                            "{hz} Hz, opening={opening}, {elapsed} ms"
                        );
                        break;
                    }
                }
                assert!(tx.awaiting_resting_commit);
            }
        }
    }

    fn mk_plan(epoch: u64, target_expanded: bool) -> Tps {
        use tuckpane_core::layout::{RectPx, TransitionCanvasMath};
        let re = RectPx::from_xywh(100, 100, 318, 378);
        let rc = RectPx::from_xywh(100, 100, 122, 132);
        let ctr = Vec2::new(61.0, 54.5);
        let plan =
            TransitionCanvasMath::create_with_tile_center(re, rc, 1.0, 60.84, 122.0, 132.0, ctr);
        Tps {
            epoch,
            plan,
            target_expanded,
            compact_tile_size_dip: 60.84,
            compact_corner_radius_dip: 15.82,
            prepared: true,
        }
    }

    #[derive(Clone, Debug)]
    enum DrawerOp {
        Expand(bool),
        Collapse(bool),
        Prepared(bool),
        Committed,
        StaleExp(u64, bool),
        StalePrep(u64, bool),
        StaleCom(u64, bool),
        ZeroCommit(bool),
        Watchdog,
        Step(u16, bool),
        Drain,
    }

    #[derive(Clone, Debug, Default)]
    struct DrawerModel {
        ep: u64,
        target: bool,
        rest: bool,
        active: u64,
        pending: Option<u64>,
        committed: u64,
        morph: bool,
    }

    impl ReferenceStateMachine for DrawerModel {
        type State = Self;
        type Transition = DrawerOp;

        fn init_state() -> BoxedStrategy<Self::State> {
            any::<bool>()
                .prop_map(|b| Self {
                    target: b,
                    rest: b,
                    ..Default::default()
                })
                .boxed()
        }
        fn transitions(_: &Self::State) -> BoxedStrategy<Self::Transition> {
            prop_oneof![
                3 => any::<bool>().prop_map(DrawerOp::Expand),
                3 => any::<bool>().prop_map(DrawerOp::Collapse),
                4 => any::<bool>().prop_map(DrawerOp::Prepared),
                3 => Just(DrawerOp::Committed),
                2 => (1u64..=5, any::<bool>()).prop_map(|(o, e)| DrawerOp::StaleExp(o, e)),
                2 => (1u64..=5, any::<bool>()).prop_map(|(o, e)| DrawerOp::StalePrep(o, e)),
                2 => (1u64..=5, any::<bool>()).prop_map(|(o, e)| DrawerOp::StaleCom(o, e)),
                2 => any::<bool>().prop_map(DrawerOp::ZeroCommit),
                2 => Just(DrawerOp::Watchdog),
                4 => (4u16..=33, any::<bool>()).prop_map(|(ms, r)| DrawerOp::Step(ms, r)),
                2 => Just(DrawerOp::Drain),
            ]
            .boxed()
        }
        fn apply(mut st: Self::State, op: &Self::Transition) -> Self::State {
            match *op {
                DrawerOp::Expand(_) | DrawerOp::Collapse(_) => {
                    st.ep += 1;
                    st.target = matches!(op, DrawerOp::Expand(_));
                    if st.morph && st.active > 0 {
                        (st.active, st.pending) = (st.ep, None);
                    } else {
                        st.pending = Some(st.ep);
                    }
                }
                DrawerOp::Prepared(_) if st.ep > st.committed => {
                    (st.active, st.pending, st.morph) = (st.ep, None, true)
                }
                DrawerOp::Committed | DrawerOp::Watchdog | DrawerOp::Drain
                    if st.ep > st.committed =>
                {
                    (st.committed, st.rest, st.active, st.pending, st.morph) =
                        (st.ep, st.target, 0, None, false);
                }
                _ => {}
            }
            st
        }
    }

    struct DrawerFsmTest;
    impl StateMachineTest for DrawerFsmTest {
        type SystemUnderTest = DrawerTransition;
        type Reference = DrawerModel;

        fn init_test(r: &DrawerModel) -> DrawerTransition {
            DrawerTransition::new(r.rest)
        }
        fn apply(mut sut: DrawerTransition, r: &DrawerModel, op: DrawerOp) -> DrawerTransition {
            let snap_of = |s: &DrawerTransition| {
                (s.active_epoch, s.pending_prepare_epoch, s.resting_expanded)
            };
            let snap = snap_of(&sut);
            match op {
                DrawerOp::Expand(a) | DrawerOp::Collapse(a) => {
                    let (was_m, v0, r0) = (
                        sut.is_in_morph(),
                        sut.spring.velocity(),
                        sut.resting_expanded,
                    );
                    let exp = matches!(op, DrawerOp::Expand(_));
                    let _ = sut.on_exp(exp, Some(r.ep), None, a);
                    if !was_m {
                        assert!(sut.resting_expanded == r0 && !sut.is_in_morph());
                    } else if a {
                        assert!((sut.spring.velocity() - v0).abs() < 1e-4);
                    }
                }
                DrawerOp::Prepared(a) if r.ep > 0 => {
                    let _ = sut.on_prep(r.ep, r.target, Some(mk_plan(r.ep, r.target)), a);
                }
                DrawerOp::Committed | DrawerOp::Watchdog if r.ep > 0 => {
                    let _ = sut.on_committed(r.ep, r.target);
                }
                DrawerOp::StaleExp(o, e) => {
                    assert!(
                        sut.on_exp(e, Some(r.ep.saturating_sub(o)), None, true)
                            .is_none()
                    );
                    assert_eq!(snap_of(&sut), snap);
                }
                DrawerOp::StalePrep(o, e) => {
                    let s = r.ep.saturating_sub(o);
                    assert!(sut.on_prep(s, e, Some(mk_plan(s, e)), true).is_none());
                    assert_eq!(snap_of(&sut), snap);
                }
                DrawerOp::StaleCom(o, e) => {
                    assert!(!sut.on_committed(r.ep.saturating_sub(o), e));
                    assert_eq!(snap_of(&sut), snap);
                }
                DrawerOp::ZeroCommit(e) => {
                    assert!(!sut.on_committed(0, e));
                    assert_eq!(snap_of(&sut), snap);
                }
                DrawerOp::Step(ms, red) => {
                    let _ = sut.step_spring(f32::from(ms) / 1000.0, red);
                }
                DrawerOp::Drain => {
                    if sut.is_in_morph() {
                        let ok = (0..400).any(|_| !sut.step_spring(1.0 / 60.0, false).0);
                        assert!(ok && sut.spring.is_settled());
                    }
                    if r.ep > 0 {
                        let _ = sut.on_committed(r.ep, r.target);
                    }
                    assert!(!sut.is_in_morph() && sut.active_epoch == 0);
                }
                _ => {}
            }
            sut
        }
        fn check_invariants(sut: &DrawerTransition, r: &DrawerModel) {
            let cur = (
                sut.resting_expanded,
                sut.active_epoch,
                sut.pending_prepare_epoch,
                sut.is_in_morph(),
            );
            assert_eq!(cur, (r.rest, r.active, r.pending, r.morph));
            assert!(sut.spring.value().is_finite() && sut.spring.velocity().is_finite());
        }
    }

    prop_state_machine! {
        #[test]
        fn prop_drawer_transition_epoch_fsm(sequential 1..30 => DrawerFsmTest);
    }

    proptest! {
        #[test]
        fn prop_snap_and_wheel_zoom_rects(edge_i in 0usize..8, tw in 120i32..700, th in 120i32..600, alt in any::<bool>(), sc in 0.6_f64..=1.8) {
            let edge = [Edge::LEFT, Edge::RIGHT, Edge::TOP, Edge::BOTTOM, Edge::TOP_LEFT, Edge::TOP_RIGHT, Edge::BOTTOM_LEFT, Edge::BOTTOM_RIGHT][edge_i];
            let (wk, cur) = (PR::from_xywh(0, 0, 1920, 1080), PR::from_xywh(500, 300, 360, 280));
            let r = compute_edge_anchored_snap_rect(edge, cur, (tw, th), wk, alt);
            prop_assert!(r.left >= wk.left && r.right <= wk.right && r.top >= wk.top && r.bottom <= wk.bottom);
            if !alt {
                if edge.contains(Edge::LEFT) && !edge.contains(Edge::RIGHT) && cur.right - tw >= wk.left { prop_assert_eq!(r.right, cur.right); }
                if edge.contains(Edge::RIGHT) && !edge.contains(Edge::LEFT) && cur.left + tw <= wk.right { prop_assert_eq!(r.left, cur.left); }
                if edge.contains(Edge::TOP) && !edge.contains(Edge::BOTTOM) && cur.bottom - th >= wk.top { prop_assert_eq!(r.bottom, cur.bottom); }
                if edge.contains(Edge::BOTTOM) && !edge.contains(Edge::TOP) && cur.top + th <= wk.bottom { prop_assert_eq!(r.top, cur.top); }
            }
            let z = compute_wheel_zoom_window_rect(&Or { placement_mode: PM::Floating, icon_content_scale: sc, ..Default::default() }, PP::new(900, 520), wk, 1.0);
            prop_assert!(z.left >= wk.left && z.right <= wk.right && z.top >= wk.top && z.bottom <= wk.bottom);
        }
    }

    #[test]
    fn search_header_is_readable_within_seven_frames_and_can_reverse() {
        let mut motion = OverlayMotionState::default();
        motion.set_flag(OV_FILTER, true, false);
        for _ in 0..7 {
            motion.step(1. / 60., false);
        }
        let open = motion.val(OV_FILTER);
        assert!(open >= 0.97, "115ms title transition stuck at {open}");
        motion.set_flag(OV_FILTER, false, false);
        motion.step(1. / 60., false);
        assert!(motion.val(OV_FILTER) < open && motion.val(OV_FILTER) > 0.4);
        motion.set_flag(OV_FILTER, true, true);
        assert_eq!(motion.val(OV_FILTER), 1.);
    }

    #[test]
    fn snapshot_sharing_benchmark_and_overlay_toast_settle() {
        // The controller snapshot itself is shared by every unfiltered frame.
        let bulk: Arc<[WI]> = (0..512)
            .map(|i| mk_item(&format!("document_item_{i:04}_report_final.pdf")))
            .collect();
        let (t_leg, mut sink) = (Instant::now(), 0usize);
        for _ in 0..240 {
            sink ^= std::hint::black_box(&bulk).to_vec().len();
        }
        let (d_leg, t_c) = (t_leg.elapsed(), Instant::now());
        for _ in 0..240 {
            let b = std::hint::black_box(&bulk);
            sink ^= std::hint::black_box(Arc::clone(b)).len();
        }
        let d_c = t_c.elapsed();
        let (lu, cu) = (d_leg.as_secs_f64() * 1e6, d_c.as_secs_f64() * 1e6);
        eprintln!(
            "[bench] shared folder snapshot (512 items x 240 frames): legacy={lu:.2}us, cached={cu:.2}us, speedup={:.1}x",
            lu / cu.max(1e-3),
        );
        assert!(sink == 0 && d_c < d_leg);

        let (mut cd, t0) = (ToastCountdownState::default(), Instant::now());
        let (g1, d1) = cd.show(t0).unwrap_or((0, Duration::ZERO));
        assert_eq!(d1, TOAST_LINGER);
        let t1 = t0 + Duration::from_millis(1000);
        assert!(
            cd.set_hovered(true, true, t1).is_none() && cd.remaining == Duration::from_millis(1500)
        );
        let resumed = cd.set_hovered(false, true, t1 + Duration::from_secs(5));
        assert!(resumed.is_some_and(|(g2, d2)| g2 != g1 && d2 == Duration::from_millis(1500)));
        let mut o = OverlayMotionState::default();
        o.sync(
            3,
            Some("Saved"),
            [1.0, 1.0, 1.0, 0.78, 1.0, 0.82, 1.0, 1.0, 1.0],
            false,
        );
        assert!((0..90).any(|_| !o.step(1.0 / 60.0, false)) && o.last_selection_count == 3);
        o.sync(0, None, [0.0; 9], false);
        let done = (0..90).any(|_| !o.step(1.0 / 60.0, false));
        assert!(done && o.last_selection_count == 0 && o.last_toast_message.is_none());

        // High-DPI DoubleClickTracker regression tests (4K 200% DPI: >2 DIP hand jitter still opens)
        let mut tr = DoubleClickTracker::default();
        let t0 = Instant::now();
        let p0 = gpui_kit::point(px(120.0), px(80.0));
        // 1st click selects only
        assert!(!tr.register("微信.lnk", p0, t0, 1, true));
        // 2nd click within 550ms and 5 DIPs (10px at 200% DPI where OS SM_CXDOUBLECLK=4px fails)
        let p_jitter = gpui_kit::point(px(124.0), px(83.0));
        assert!(tr.register(
            "微信.lnk",
            p_jitter,
            t0 + Duration::from_millis(240),
            1,
            true
        ));
        // 3rd click must not double-launch
        assert!(!tr.register(
            "微信.lnk",
            p_jitter,
            t0 + Duration::from_millis(320),
            1,
            true
        ));
        // Different item resets sequence
        assert!(!tr.register(
            "Google Chrome.lnk",
            p_jitter,
            t0 + Duration::from_millis(380),
            1,
            true
        ));
        // Modifier held (Ctrl/Shift multi-select) never launches
        assert!(!tr.register(
            "Google Chrome.lnk",
            p_jitter,
            t0 + Duration::from_millis(420),
            2,
            false
        ));
        // Exceeding 8 DIP radius or 550ms interval does not launch
        assert!(!tr.register("Steam.lnk", p0, t0 + Duration::from_secs(1), 1, true));
        assert!(!tr.register(
            "Steam.lnk",
            gpui_kit::point(px(135.0), px(80.0)),
            t0 + Duration::from_millis(1200),
            1,
            true
        ));
        assert!(!tr.register(
            "Steam.lnk",
            gpui_kit::point(px(135.0), px(80.0)),
            t0 + Duration::from_millis(1900),
            1,
            true
        ));
        // Native ev.click_count >= 2 still works immediately
        assert!(tr.register("Steam.lnk", p0, t0 + Duration::from_secs(3), 2, true));
    }

    #[test]
    fn moving_window_alignment_and_desktop_grid_snap_behave_cleanly() {
        let work = PR::from_xywh(0, 0, 1920, 1080);
        let peer = PR::from_xywh(400, 200, 300, 320);

        // Near peer's right edge (700) and top edge (200) -> snaps cleanly flush
        let near_peer = PR::from_xywh(706, 194, 240, 280);
        let aligned = align_moving_window_rect(near_peer, &[peer], work, 1.0);
        assert_eq!(aligned, PR::from_xywh(700, 200, 240, 280));

        // Near peer's horizontal center (550) -> snaps center-to-center
        let near_ctr = PR::from_xywh(435, 600, 240, 200); // center x = 555 (5px from 550)
        let aligned_ctr = align_moving_window_rect(near_ctr, &[peer], work, 1.0);
        assert_eq!(aligned_ctr.left + aligned_ctr.width() / 2, 550);
        assert_eq!(aligned_ctr.top, 600);

        // Outside snap tolerance -> unchanged
        let far = PR::from_xywh(1200, 600, 240, 200);
        assert_eq!(align_moving_window_rect(far, &[peer], work, 1.0), far);

        // Desktop grid snap: preserves size, stays within work area, avoids occupied peer cell
        let id = Uuid::from_u128(42);
        let dropped = PR::from_xywh(115, 110, 120, 130);
        let snapped = snap_floating_rect_to_desktop_grid(id, dropped, &[], work, 1.0);
        assert_eq!(snapped.width(), dropped.width());
        assert_eq!(snapped.height(), dropped.height());
        assert!(
            snapped.left >= work.left
                && snapped.right <= work.right
                && snapped.top >= work.top
                && snapped.bottom <= work.bottom
        );
        // Snapping again on the same grid is idempotent
        assert_eq!(
            snap_floating_rect_to_desktop_grid(id, snapped, &[], work, 1.0),
            snapped
        );
        // If that exact spot is occupied by a peer, chooses a non-overlapping neighbor cell
        let avoided = snap_floating_rect_to_desktop_grid(id, snapped, &[snapped], work, 1.0);
        let overlaps = avoided.left < snapped.right
            && avoided.right > snapped.left
            && avoided.top < snapped.bottom
            && avoided.bottom > snapped.top;
        assert!(!overlaps);
    }
}
