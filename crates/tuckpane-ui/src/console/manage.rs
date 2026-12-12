//! Drawer and station management, creation and per-window layout controls.

mod all;

use std::path::PathBuf;

use crate::controller::DrawerEdit;
use crate::controller::apply_drawer_item_scale;
use all::{ALL_KEY, DrawerSelection};

use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent};
use tuckpane_core::engine::{OrganizerKinds as Kinds, can_enable_permanent};
use tuckpane_core::layout::OrganizerContentScale;
use tuckpane_core::models::{
    OrganizerDefinition as OrgDef, OrganizerDockEdge as Edge, OrganizerExpandedContentMode as Cm,
    OrganizerExpansionMode as Em, OrganizerLimits as Lim, OrganizerPlacementMode as Pm,
    ThemeTarget as Tt, WidgetPosition,
};
use uuid::Uuid;

use crate::console::prelude::*;
use crate::controller::{CreateOrganizerSpec, collect_core_displays};
use crate::dialogs::{DeleteOrganizerChoice, open_delete_organizer_dialog_with_recycle};
use crate::motion::{self, LazyFrameClock};
use crate::widgets::{
    bold_reserved_label_start, measure_bounds_on_prepaint, measure_container_on_prepaint,
};

const SCALE_MIN: f64 = 0.5;
const SCALE_MAX: f64 = 1.65;
const MAX_DIM: f32 = Lim::MAXIMUM_LAYOUT_DIMENSION as f32;
macro_rules! manage_fns {
    ($($item:item)*) => { $($item)* };
}
manage_fns! {
    const SL_CFG: [(f32, f32, f32, f32, f32); 5] = [
        (Lim::MINIMUM_GRID_ROWS as f32, MAX_DIM, 1.0, 3.0, 0.1), (Lim::MINIMUM_GRID_COLUMNS as f32, MAX_DIM, 1.0, 3.0, 0.1),
        (Lim::MINIMUM_COMPACT_SCALE as f32, Lim::MAXIMUM_COMPACT_SCALE as f32, 0.01, Lim::DEFAULT_COMPACT_SCALE as f32, 0.004),
        (0.1, 1.2, 0.01, 1.0, 0.004), (SCALE_MIN as f32, SCALE_MAX as f32, 0.01, 1.0, 0.004),
    ];
    type ScaleMeta = (usize, f64, f64, &'static str, &'static str, &'static str, [f64; 4]);
    const SCALE_META: ScaleMeta =
        (4, 1.0, 0.005, "manage-item-scale-preset", "manage-item-scale-reset", "↺ 100%", [0.80, 1.00, 1.20, 1.40]);
    const PM_PAIRS: [(&str, Pm); 2] = [("ModeFloating", Pm::Floating), ("ModePositioned", Pm::Positioned)];
    const EXP_PAIRS: [(&str, Em); 2] = [("ExpansionModeCollapsible", Em::Collapsible), ("ExpansionModeAlwaysExpanded", Em::AlwaysExpanded)];
    const CM_PAIRS: [(&str, Cm); 2] = [("ExpandedContentModeIcon", Cm::Icon), ("ExpandedContentModeCompactList", Cm::CompactList)];
    fn clamp_sc(r: f64) -> f64 { if !r.is_finite() { 1.0 } else { (r.clamp(SCALE_MIN, SCALE_MAX) * 100.0).round() / 100.0 } }
    fn is_cl_scale(o: &OrgDef) -> bool {
        o.placement_mode != Pm::Station && o.placement_mode != Pm::Dock && o.expanded_content_mode == Cm::CompactList }
    pub(crate) fn effective_manage_item_scale(o: &OrgDef) -> f64 {
        let raw = if is_cl_scale(o) {
            o.compact_list_item_scale * OrganizerContentScale::normalize(o.compact_list_content_scale)
        } else { o.item_scale * OrganizerContentScale::normalize(o.icon_content_scale) };
        clamp_sc(raw)
    }
    fn org_dev(o: &OrgDef) -> &str { o.position.as_ref().map(|p| p.monitor_device.as_str()).unwrap_or_default() }
    fn read_sl(o: &OrgDef, i: usize) -> f32 {
        match i {
            0 => o.layout.rows as f32, 1 => o.layout.columns as f32,
            2 => o.compact_scale as f32, 3 => o.canvas_scale as f32, _ => effective_manage_item_scale(o) as f32,
        }
    }
    fn default_draft(cat: Tt, i18n: I18n, dev: String, existing: &[OrgDef]) -> OrgDef {
        let (name, pm) = match cat {
            Tt::Station => (i18n.get("StationDefaultName").to_string(), Pm::Station),
            _ => (i18n.default_organizer_name().to_string(), Pm::Floating),
        };
        let dock_edge = if cat == Tt::Station {
            [Edge::Right, Edge::Left, Edge::Top, Edge::Bottom].into_iter().find(|&e| !edge_occ(existing, &dev, e, None)).unwrap_or(Edge::Right)
        } else { Edge::Right };
        let mut o = OrgDef::default();
        (o.name, o.placement_mode, o.dock_edge) = (name, pm, dock_edge);
        (o.expansion_mode, o.expanded_content_mode) = (Em::Collapsible, Cm::Icon);
        (o.layout.rows, o.layout.columns, o.compact_scale, o.canvas_scale) = (3, 3, Lim::DEFAULT_COMPACT_SCALE, 1.0);
        (o.item_scale, o.icon_content_scale, o.compact_list_item_scale, o.compact_list_content_scale) = (1.0, 1.0, 1.0, 1.0);
        o.position = Some(WidgetPosition { monitor_device: dev, ..WidgetPosition::default() });
        o
    }
    fn detail_scroll(id: &'static str, body: Div) -> AnyEl {
        any(div().id(id).grow().h_full().overflow_y_scrollbar().child(body.pb(px(28.0)).pr(px(10.0))))
    }
    fn primary_dev() -> String {
        let ds = collect_core_displays();
        ds.iter().find(|d| d.is_primary).or(ds.first()).map(|d| d.device.clone()).unwrap_or_default()
    }
    const fn compact_max(m: Pm) -> f64 { if matches!(m, Pm::Positioned) {
        Lim::MAXIMUM_POSITIONED_COMPACT_SCALE } else { Lim::MAXIMUM_COMPACT_SCALE } }
    const fn grid_bounds(st: bool, row: bool) -> (i32, i32) {
        match (st, row) {
            (true, true) => (Lim::MINIMUM_STATION_ROWS, Lim::MAXIMUM_STATION_ROWS),
            (true, false) => (Lim::MINIMUM_STATION_COLUMNS, Lim::MAXIMUM_STATION_COLUMNS),
            (false, true) => (Lim::MINIMUM_GRID_ROWS, Lim::MAXIMUM_LAYOUT_DIMENSION),
            (false, false) => (Lim::MINIMUM_GRID_COLUMNS, Lim::MAXIMUM_LAYOUT_DIMENSION),
        }
    }
    fn clamp_dim(raw: i32, st: bool, row: bool) -> i32 { let (lo, hi) = grid_bounds(st, row); raw.clamp(lo, hi) }
    fn edge_occ(orgs: &[OrgDef], dev: &str, edge: Edge, excl: Option<Uuid>) -> bool {
        orgs.iter().any(|o| o.placement_mode == Pm::Station && excl != Some(o.id) && o.dock_edge == edge
            && (dev.is_empty() || org_dev(o).is_empty() || org_dev(o).eq_ignore_ascii_case(dev)))
    }
    fn build_summary(i18n: I18n, o: &OrgDef, cnt: usize) -> String {
        let cs = i18n.format(pick(cnt == 1, "ItemCountOne", "ItemCountMany"), &[&cnt.to_string()]);
        let grid = || i18n.format("GridLayoutFormat", &[&o.layout.rows.to_string(), &o.layout.columns.to_string()]);
        match o.placement_mode {
            Pm::Station => i18n.format("ManageItemSummaryFormat", &[&localize_dock_edge(i18n, o.dock_edge), &grid(), &cs]),
            _ => {
                let md = i18n.get(pick(o.placement_mode == Pm::Positioned, "ModePositioned", "ModeFloating"));
                let det = if o.expanded_content_mode == Cm::CompactList { i18n.get("ExpandedContentModeCompactList").to_string() } else { grid() };
                i18n.format("ManageItemSummaryFormat", &[md, &det, &cs])
            }
        }
    }
    fn disp_opts(i18n: I18n) -> Opts<String> {
        collect_core_displays().into_iter().enumerate().map(|(i, d)| {
            SelectOption::new(i18n.format("DisplayItemFormat", &[&(i + 1).to_string(), &d.monitor.width().to_string(), &d.monitor.height().to_string()]), d.device)
        }).collect()
    }
}

struct FormCtx<'a>(
    &'a Gs,
    &'a [OrgDef],
    &'a OrgDef,
    Option<Uuid>,
    bool,
    &'a str,
);

pub(crate) struct ManagePage {
    controller: Ctrl,
    category: Tt,
    selection: DrawerSelection,
    pending_create: Option<Uuid>,
    creating: bool,
    draft: OrgDef,
    draft_dir: Option<PathBuf>,
    loading_form: bool,
    list_pill: GlidePill,
    anim_clock: LazyFrameClock,
    name_input: Inp,
    pm_sel: Sel<Pm>,
    exp_sel: Sel<Em>,
    cm_sel: Sel<Cm>,
    disp_sel: Sel<String>,
    sliders: [Sl; 5],
    _subscriptions: Vec<Subscription>,
}

impl ManagePage {
    pub fn new(ctrl: Ctrl, cat: Tt, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctrl.read(cx);
        let (i18n, orgs) = (c.i18n(), c.active_organizers().cloned().collect::<Vec<_>>());
        let draft = default_draft(cat, i18n, primary_dev(), &orgs);
        let selected_id = orgs
            .iter()
            .find(|o| Kinds::theme_for(o.placement_mode) == cat)
            .map(|o| o.id);
        let name_input = cx.new(|cx| InputState::new(w, cx));
        let pm_sel = new_select(enum_options(i18n, &PM_PAIRS), Some(&Pm::Floating), w, cx);
        let exp_sel = new_select(
            enum_options(i18n, &EXP_PAIRS),
            Some(&Em::Collapsible),
            w,
            cx,
        );
        let cm_sel = new_select(enum_options(i18n, &CM_PAIRS), Some(&Cm::Icon), w, cx);
        let dopts = disp_opts(i18n);
        let d0 = dopts.first().map(|o| o.value.clone());
        let disp_sel = new_select(dopts, d0.as_ref(), w, cx);
        let sliders: [Sl; 5] = std::array::from_fn(|i| {
            new_slider(SL_CFG[i].0, SL_CFG[i].1, SL_CFG[i].2, SL_CFG[i].3, cx)
        });
        let mut subs = vec![
            cx.subscribe_in(&name_input, w, |t, inp, ev: &InputEvent, w, cx| {
                if t.loading_form {
                    return;
                }
                match ev {
                    InputEvent::Change => {
                        if t.creating {
                            t.draft.name = inp.read(cx).value().to_string();
                        }
                        cx.notify();
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        let text = inp.read(cx).value().to_string();
                        let trm = text.trim().to_string();
                        if t.creating {
                            t.draft.name = text;
                            cx.notify();
                        } else if let Some(id) = t.selection.id() {
                            let orig = t
                                .controller
                                .read(cx)
                                .organizer(id)
                                .map(|o| o.name.clone())
                                .unwrap_or_default();
                            if trm.is_empty() {
                                t.loading_form = true;
                                set_inp(inp, orig, w, cx);
                                t.loading_form = false;
                                cx.notify();
                            } else if trm != orig {
                                t.mutate_active(cx, move |o| o.name = trm);
                            }
                        }
                    }
                    _ => {}
                }
            }),
            sub_select(&pm_sel, w, cx, |t, _, &m, w, cx| t.on_pm_change(m, w, cx)),
            sub_select(&exp_sel, w, cx, |t, _, &m, w, cx| {
                if !t.loading_form && t.editing_all() {
                    t.apply_all(DrawerEdit::Expansion(m), w, cx);
                } else if !t.loading_form {
                    t.mutate_active(cx, |o| o.expansion_mode = m);
                }
            }),
            sub_select(&cm_sel, w, cx, |t, _, &m, w, cx| t.on_cm_change(m, w, cx)),
            sub_select(&disp_sel, w, cx, |t, _, dev, w, cx| {
                t.on_disp_change(dev.clone(), w, cx)
            }),
        ];
        for (i, sl) in sliders.iter().enumerate() {
            subs.push(
                cx.subscribe_in(sl, w, move |t, _, ev: &SliderEvent, w, cx| {
                    if !t.loading_form && t.editing_all() {
                        t.apply_all_slider(i, slider_event_f64(ev), w, cx);
                    } else if !t.loading_form {
                        t.apply_slider(i, slider_event_f64(ev), cx);
                    }
                }),
            );
        }
        subs.push(cx.subscribe_in(&ctrl, w, |page, _, ev, w, cx| {
            if page.editing_all() && matches!(ev, crate::controller::AppEvent::StateChanged) {
                page.load_all(w, cx);
                cx.notify();
            }
            if let crate::controller::AppEvent::CreationFinished { request, result } = ev
                && page.pending_create == Some(*request)
            {
                page.pending_create = None;
                if let Ok(id) = result {
                    (page.creating, page.selection) = (false, DrawerSelection::One(*id));
                    page.load_form(w, cx);
                }
                cx.notify();
            }
        }));
        let mut page = Self {
            pending_create: None,
            controller: ctrl,
            category: cat,
            selection: DrawerSelection::single(selected_id),
            creating: false,
            draft,
            draft_dir: None,
            loading_form: false,
            list_pill: GlidePill::new(0),
            anim_clock: LazyFrameClock::new(),
            name_input,
            pm_sel,
            exp_sel,
            cm_sel,
            disp_sel,
            sliders,
            _subscriptions: subs,
        };
        page.load_form(w, cx);
        page
    }

    manage_fns! {
        fn active_org(&self, cx: &Context<Self>) -> Option<OrgDef> {
            if self.creating { Some(self.draft.clone()) } else { self.selection.id().and_then(|id| self.controller.read(cx).organizer(id).cloned()) }
        }
        fn mutate_active(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut OrgDef)) {
            if self.creating { f(&mut self.draft);
                } else if let Some(id) = self.selection.id() { self.controller.update(cx, |c, cx| { let _ = c.update_organizer(id, f, cx); }); }
            cx.notify();
        }
        fn on_pm_change(&mut self, m: Pm, w: &mut Window, cx: &mut Context<Self>) {
            if self.loading_form { return; }
            self.sliders[2].update(cx, |s, cx| s.set_max(compact_max(m) as f32, w, cx));
            let cr = self.creating;
            self.mutate_active(cx, |o| if cr || Kinds::can_change(o.placement_mode, m) { o.placement_mode = m;
                o.compact_scale = Gs::normalize_compact_scale(m, o.compact_scale); });
            if let Some(o) = self.active_org(cx) {
                let value = self.controller.read(cx).settings().resolve_compact_scale(o.placement_mode, o.compact_scale);
                sync_slider_value(&self.sliders[2], value as f32, 0.004, w, cx);
            }
        }
        fn on_cm_change(&mut self, m: Cm, w: &mut Window, cx: &mut Context<Self>) {
            if self.loading_form { return; }
            if self.editing_all() { self.apply_all(DrawerEdit::View(m), w, cx); return; }
            self.mutate_active(cx, |o| o.expanded_content_mode = m);
            if !self.creating && let Some(o) = self.active_org(cx) {
                self.loading_form = true;
                    sync_slider_value(&self.sliders[4], effective_manage_item_scale(&o) as f32, 0.004, w, cx); self.loading_form = false;
            }
        }
        fn on_disp_change(&mut self, dev: String, w: &mut Window, cx: &mut Context<Self>) {
            if self.loading_form { return; }
            if !self.creating {
                let Some(id) = self.selection.id() else { return };
                let c = self.controller.read(cx);
                let org = c.organizer(id);
                let (edge, prev) = (org.map_or(Edge::Right, |o| o.dock_edge), org.map(org_dev).unwrap_or_default().to_string());
                if edge_occ(c.organizers(), &dev, edge, Some(id)) {
                    let i18n = c.i18n();
                    set_sel(&self.disp_sel, &prev, w, cx);
                    show_error_dialog(w, cx, i18n, "OrganizerModeErrorTitle", i18n.get("StationEdgeOccupiedError"));
                    return;
                }
            }
            self.mutate_active(cx, |o| o.position.get_or_insert_with(WidgetPosition::default).monitor_device = dev);
        }
        fn apply_slider(&mut self, idx: usize, r: f64, cx: &mut Context<Self>) {
            let st = self.active_org(cx).is_some_and(|o| o.placement_mode == Pm::Station) || (self.creating && self.category == Tt::Station);
            let cr = self.creating;
            self.mutate_active(cx, |o| match idx {
                0 => o.layout.rows = clamp_dim(r.round() as i32, st, true),
                1 => o.layout.columns = clamp_dim(r.round() as i32, st, false),
                2 => o.compact_scale = Gs::normalize_compact_scale(o.placement_mode, r),
                3 => o.canvas_scale = if r.is_finite() { (r.clamp(0.1, 1.2) * 100.0).round() / 100.0 } else { 1.0 },
                _ => { let sc = apply_drawer_item_scale(o, r); if cr { (o.item_scale, o.compact_list_item_scale) = (sc, sc); } }
            });
        }
        fn apply_preset(&mut self, raw: f64, w: &mut Window, cx: &mut Context<Self>) {
            self.loading_form = true;
            let (idx, val, eps) = (4, clamp_sc(raw), 0.001);
            sync_slider_value(&self.sliders[idx], val as f32, eps, w, cx);
            self.loading_form = false;
            if self.editing_all() { self.apply_all_slider(idx, val, w, cx); }
            else { self.apply_slider(idx, val, cx); }
        }
        fn select_edge(&mut self, edge: Edge, cx: &mut Context<Self>) {
            let Some(o) = self.active_org(cx) else { return };
            if !edge_occ(self.controller.read(cx).organizers(), org_dev(&o), edge, (!self.creating).then_some(o.id)) {
                self.mutate_active(cx, |o| o.dock_edge = edge);
            }
        }
        pub fn set_category(&mut self, cat: Tt, w: &mut Window, cx: &mut Context<Self>) {
            let cat = if cat == Tt::Station {Tt::Station} else {Tt::Organizer};
        if self.category != cat { self.list_pill.rects().clear(); }
            self.pending_create=None;
        (self.category, self.creating) = (cat, false);
            self.reload_selection(w, cx);
        }
        pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let i18n = self.controller.read(cx).i18n();
            self.loading_form = true;
            set_items(&self.pm_sel, enum_options(i18n, &PM_PAIRS), w, cx);
            set_items(&self.exp_sel, enum_options(i18n, &EXP_PAIRS), w, cx);
            set_items(&self.cm_sel, enum_options(i18n, &CM_PAIRS), w, cx);
            set_items(&self.disp_sel, disp_opts(i18n), w, cx);
            self.loading_form = false;
            if !self.creating { self.ensure_valid(cx); }
            self.load_form(w, cx);
            cx.notify();
        }
        fn ensure_valid(&mut self, cx: &Context<Self>) {
            let ids: Vec<_> = self.controller.read(cx).active_organizers()
                .filter(|o| Kinds::theme_for(o.placement_mode) == self.category).map(|o| o.id).collect();
            if self.editing_all() && !ids.is_empty() { return; }
            if self.selection.id().is_none_or(|id| !ids.contains(&id)) { self.selection = DrawerSelection::single(ids.first().copied()); }
        }
        fn reload_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) { self.ensure_valid(cx); self.load_form(w, cx); cx.notify(); }
        fn quick_create(&mut self,w:&mut Window,cx:&mut Context<Self>){
            if self.category!=Tt::Organizer || self.creating {
                self.begin_creation(w,cx);
                return;
            }
            if let Some(org)=run_ctrl_op(&self.controller,w,cx,"CreateErrorTitle",|c,cx|c.create_organizer(Default::default(),cx)){
                self.pending_create=Some(org);
            }
        }
        fn begin_creation(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let c = self.controller.read(cx);
            let (i18n, orgs) = (c.i18n(), c.active_organizers().cloned().collect::<Vec<_>>());
            (self.creating, self.draft_dir) = (true, None);
            self.draft = default_draft(self.category, i18n, primary_dev(), &orgs);
            self.load_form(w, cx); cx.notify();
        }
        fn load_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            if self.editing_all() { self.load_all(w, cx); return; }
            let Some(o) = self.active_org(cx) else { return };
            let gs = self.controller.read(cx).settings().clone();
            self.loading_form = true;
            let is_st = o.placement_mode == Pm::Station;
            for (idx, rf) in [(0, true), (1, false)] {
                let (lo, hi) = grid_bounds(is_st, rf);
                self.sliders[idx].update(cx, |s, cx| { s.set_min(lo as f32, w, cx); s.set_max(hi as f32, w, cx); });
            }
            self.sliders[2].update(cx, |s, cx| s.set_max(compact_max(o.placement_mode) as f32, w, cx));
            set_inp(&self.name_input, o.name.clone(), w, cx);
            if self.creating || Kinds::is_regular(o.placement_mode) {
                set_sel(&self.pm_sel, &pick(o.placement_mode == Pm::Positioned, Pm::Positioned, Pm::Floating), w, cx); }
            set_sel(&self.exp_sel, &o.expansion_mode, w, cx);
            set_sel(&self.cm_sel, &o.expanded_content_mode, w, cx);
            let dev = org_dev(&o).to_string();
            if !dev.is_empty() { set_sel(&self.disp_sel, &dev, w, cx); }
            else { self.disp_sel.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(0)), w, cx)); }
            for (i, config) in SL_CFG.iter().enumerate() {
                let target = if i == 2 {
                    gs.resolve_compact_scale(o.placement_mode, o.compact_scale) as f32
                } else {
                    read_sl(&o, i)
                };
                sync_slider_value(&self.sliders[i], target, config.4, w, cx);
            }
            self.loading_form = false;
        }
        fn pick_custom_dir(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let ek = "StorageFolderPickerError";
            let draft=self.draft.id;
            spawn_path_picker(&self.controller, "SelectStorageFolderTitle", ek, true, w, cx, move |t, res, _, cx| {
                if let Ok(dir)=res && t.creating && t.draft.id==draft {
                    // The creation worker resolves duplicate mappings before its
                    // overlap check. Never probe a network path in the UI callback.
                    t.draft_dir=Some(dir);
                    cx.notify();
                }
            });
        }
        fn rebuild_dir(&mut self, oid: Uuid, w: &mut Window, cx: &mut Context<Self>) {
            run_ctrl_op(&self.controller, w, cx, "RecreateStorageErrorTitle", |c, cx| c.rebuild_organizer_dir(oid, cx));
        }
    }

    fn submit_creation(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let (i18n, d) = (self.controller.read(cx).i18n(), &self.draft);
        let pm = match self.category {
            Tt::Station => Pm::Station,
            _ => d.placement_mode,
        };
        let is_st = pm == Pm::Station;
        let name = if is_st {
            i18n.get("StationDefaultName").to_string()
        } else {
            d.name.trim().to_string()
        };
        if name.is_empty() {
            return;
        }
        let (cm, sc, dev) = (
            pick(is_st, Cm::Icon, d.expanded_content_mode),
            effective_manage_item_scale(d),
            org_dev(d).to_string(),
        );
        let spec = CreateOrganizerSpec {
            name,
            placement_mode: pm,
            expansion_mode: pick(is_st, Em::Collapsible, d.expansion_mode),
            expanded_content_mode: cm,
            dock_edge: d.dock_edge,
            rows: clamp_dim(d.layout.rows, is_st, true),
            columns: clamp_dim(d.layout.columns, is_st, false),
            compact_scale: Gs::normalize_compact_scale(pm, d.compact_scale),
            canvas_scale: d.canvas_scale,
            item_scale: sc,
            custom_directory: self.draft_dir.clone(),
        };
        let Some(cr) = run_ctrl_op(&self.controller, w, cx, "CreateErrorTitle", |c, cx| {
            c.create_organizer_with(
                spec,
                |o| {
                    if is_st && !dev.is_empty() {
                        o.position = Some(WidgetPosition {
                            monitor_device: dev.clone(),
                            ..WidgetPosition::default()
                        });
                    }
                    apply_drawer_item_scale(o, sc);
                },
                cx,
            )
        }) else {
            return;
        };
        self.pending_create = Some(cr);
        cx.notify();
    }

    fn render_edge_sel(&self, p: PageCtx<'_>, f: &FormCtx<'_>, cx: &mut Context<Self>) -> Div {
        let (t, cur, dev, occ_l) = (
            p.t,
            f.2.dock_edge,
            org_dev(f.2),
            p.tr("已占用", "In use", "使用中"),
        );
        let eb = |edge: Edge, id: &'static str, horiz: bool, cx: &mut Context<Self>| {
            let (sel, occ) = (edge == cur, edge_occ(f.1, dev, edge, f.3));
            let name = localize_dock_edge(p.i18n, edge);
            let lbl: Sh = if occ {
                format!("{name} · {occ_l}").into()
            } else {
                name.into()
            };
            let (bg, bd, fg) = match (sel, occ) {
                (true, _) => (t.accent, t.accent, t.accent_foreground),
                (_, true) => (t.hover_bg, t.border_subtle, t.ink_disabled),
                _ => (t.card, t.border, t.ink_primary),
            };
            let (hbg, hbd, acc) = (t.active_pill, t.accent.alpha(0.55), t.accent);
            let b = card_row(6.0, bg, bd, 4.0)
                .id(id)
                .justify_center()
                .ts(11.0)
                .fw(sel)
                .text_color(fg);
            let mut b = if horiz {
                b.wh(124.0, 24.0).px(px(10.0))
            } else {
                b.wh(58.0, 68.0).flex_col().px(px(4.0))
            };
            if !occ {
                let bh = b.cursor_pointer().hover(move |s| {
                    if sel {
                        s
                    } else {
                        s.bg(hbg).border_color(hbd).text_color(acc)
                    }
                });
                b = bh.click(cx, move |t, _, cx| t.select_edge(edge, cx));
            }
            b.when(sel, |d| {
                d.child(icon_px(Ic::Check, 11.0, t.accent_foreground))
            })
            .child(div().text_center().whitespace_nowrap().child(lbl))
        };
        let ctr = col(3.0).flex_1().center_flex().ch2(
            icon_px(Ic::Monitor, 18.0, t.ink_muted),
            txt_m(11.0, t.ink_secondary, localize_dock_edge(p.i18n, cur)),
        );
        let mid = row_b(6.0)
            .w_full()
            .flex_1()
            .ch2(eb(Edge::Left, "manage-edge-left", false, cx), ctr)
            .child(eb(Edge::Right, "manage-edge-right", false, cx));
        let scr = card_col(12.0, t.sidebar, t.border, 0.0)
            .wh(252.0, 156.0)
            .p_(8.0)
            .items_center()
            .justify_between();
        let scr = scr
            .ch2(eb(Edge::Top, "manage-edge-top", true, cx), mid)
            .child(eb(Edge::Bottom, "manage-edge-bottom", true, cx));
        let stand = col(0.0).items_center().ch2(
            div().wh(36.0, 5.0).bg(t.border),
            div().wh(72.0, 4.0).rounded_full().bg(t.border),
        );
        let desc = p.tr("点击屏幕四边直接切换吸附方向，灰色边已被同屏其他中转站占用", "Click any screen edge to snap this station; dimmed edges are already in use on this display", "画面の四辺をクリックして吸着位置を切り替えられます（グレーは使用中）");
        let hdr = col(2.0).ch2(
            txt_m(13.0, t.ink_primary, p.s("DockEdgeLabel")),
            txt(11.5, t.ink_secondary, desc),
        );
        col(10.0).py(px(6.0)).ch2(
            hdr,
            col(0.0).w_full().py(px(6.0)).items_center().ch2(scr, stand),
        )
    }

    fn render_scale_block(
        &self,
        p: PageCtx<'_>,
        ttl: String,
        range: (f64, f64),
        prev: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, (hbg, abg, acc)) = (
            p.t,
            (p.t.control_bg_hover, p.t.control_bg_active, p.t.accent),
        );
        let (sl_i, def, eps, pref, rid, rlbl, vals) = SCALE_META;
        let (val, upper) = range;
        let mixed = (upper - val).abs() > eps;
        let mut chips = row(6.0)
            .flex_wrap()
            .child(txt(11.5, t.ink_muted, p.tr("快捷档位", "Presets", "プリセット")).mr(px(2.0)));
        for v in vals {
            let active = !mixed && (val - v).abs() <= eps;
            let lbl = pct(v);
            let bd = pick(
                active,
                t.accent.alpha(pick(t.is_dark, 0.55, 0.40)),
                t.border,
            );
            let ch = txt(11.5, pick(active, t.accent, t.ink_secondary), lbl.clone())
                .id(Sh::from(format!("{pref}-{lbl}")));
            let ch = ch
                .cursor_pointer()
                .pill(9.0, 3.0, pick(active, t.active_pill, t.sidebar))
                .bd(bd)
                .fw(active)
                .tab_nums();
            let ch = ch
                .hover(move |s| if active { s } else { s.bg(hbg).text_color(acc) })
                .active(move |s| if active { s } else { s.bg(abg) });
            chips = chips.child(ch.click(cx, move |t, w, cx| t.apply_preset(v, w, cx)));
        }
        let is_def = !mixed && (val - def).abs() <= eps;
        if !is_def && !mixed {
            let rst = txt_m(11.5, t.ink_secondary, rlbl)
                .id(rid)
                .cursor_pointer()
                .pill(9.0, 3.0, t.card)
                .bd(t.border)
                .tab_nums();
            chips = chips.child(
                rst.hover(move |s| s.bg(hbg))
                    .click(cx, move |t, w, cx| t.apply_preset(def, w, cx)),
            );
        }
        let ro = if mixed {
            format!("{}–{}", pct(val), pct(upper))
        } else {
            pct(val)
        };
        let left = row(8.0).ch2(
            txt_m(13.0, t.ink_primary, ttl.clone()),
            status_pill(t, pick(is_def, Spv::Neutral, Spv::Accent), ro),
        );
        let top = row_b(12.0).ch2(
            left,
            div()
                .w_(176.0)
                .child(Slider::new(&self.sliders[sl_i]).accessibility_label(ttl)),
        );
        col(10.0).py(px(6.0)).ch2(top, chips).opt_child(prev)
    }

    fn render_item_scale(
        &self,
        p: PageCtx<'_>,
        o: &OrgDef,
        cl: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::organizer::content::{CompactListMetrics, IconGridMetrics};
        let sc = effective_manage_item_scale(o);
        let (t, pct_i, sample) = (
            p.t,
            (sc * 100.0).round() as i32,
            p.tr("工作文档", "Documents", "ドキュメント"),
        );
        let (sub, visual) = if cl {
            let m = CompactListMetrics::compute(o, 1);
            let rh = m.row_height.round() as i32;
            let s = p
                .tr(
                    "列表行高约 {0} px · 当前 {1}%",
                    "Row height ~{0} px · {1}%",
                    "行の高さ 約 {0} px · 現在 {1}%",
                )
                .replace("{0}", &rh.to_string())
                .replace("{1}", &pct_i.to_string());
            let ic = crate::widgets::render_svg_vector_icon(m.icon_size as f32, t, t.is_dark);
            let nm = txt_m(m.font_px, t.ink_primary, sample).truncate();
            (
                s,
                card_row(8.0, t.card, t.border, 8.0)
                    .wh(156., m.row_height as f32)
                    .px(px(10.0))
                    .ch2(ic, nm),
            )
        } else {
            let m = IconGridMetrics::compute(o, &[0], false);
            let ps = m.icon_size.round() as i32;
            let g = m.icon_size as f32;
            let tile = crate::widgets::render_svg_vector_icon(g, t, t.is_dark);
            let nm = txt_m(m.label[0], t.ink_primary, sample).truncate();
            let v = card_col(10.0, t.card, t.border, 4.0)
                .w_((g + 20.0).clamp(56.0, 108.0))
                .p_(6.0)
                .center_flex()
                .ch2(tile, nm);
            (
                p.tr(
                    "图标 {0} × {0} px",
                    "Icon {0} × {0} px",
                    "アイコン {0} × {0} px",
                )
                .replace("{0}", &ps.to_string()),
                v,
            )
        };
        let left = col(4.0).grow().ch2(
            txt_sb(
                12.0,
                t.ink_primary,
                p.tr(
                    "实时尺寸预览",
                    "Live size preview",
                    "リアルタイムサイズプレビュー",
                ),
            ),
            txt(11.5, t.ink_secondary, sub).tab_nums(),
        );
        let prev = card_row(10.0, t.sidebar, t.border_subtle, 16.0)
            .w_full()
            .min_h(px(116.0))
            .pad(14.0, 10.0)
            .justify_between();
        self.render_scale_block(
            p,
            p.s("ItemScaleLabel"),
            (sc, sc),
            Some(prev.ch2(left, div().min_w(px(120.0)).center_flex().child(visual))),
            cx,
        )
    }

    fn render_form(&self, p: PageCtx<'_>, f: &FormCtx<'_>, cx: &mut Context<Self>) -> Div {
        let (t, o) = (p.t, f.2);
        let is_st = o.placement_mode == Pm::Station;
        let (is_reg, can_exp) = (
            Kinds::is_regular(o.placement_mode),
            self.creating || can_enable_permanent(o),
        );
        let is_cl = !is_st && o.expanded_content_mode == Cm::CompactList;
        let mut basic: Vec<AnyEl> = Vec::new();
        if !is_st {
            let r = setting_action_row(
                t,
                p.s("NameLabel"),
                None,
                div().w_(220.0).child(Input::new(&self.name_input).small()),
            );
            basic.push(any(col(4.0)
                .child(r)
                .when(f.4, |d| d.child(txt(11.5, t.danger, p.s("NameRequired"))))));
        }
        if self.creating {
            let pb = p
                .bs(
                    "manage-create-pick-storage",
                    Some(Ic::FolderOpen),
                    "ChooseFolder",
                )
                .click(cx, |t, w, cx| t.pick_custom_dir(w, cx));
            let rb = p
                .bg("manage-create-reset-storage", None, "UseDefaultLocation")
                .disabled(self.draft_dir.is_none())
                .click(cx, |t, _, cx| {
                    t.draft_dir = None;
                    cx.notify();
                });
            let blk = col(8.0).py(px(6.0)).ch2(
                txt_m(13.0, t.ink_primary, p.s("StorageLocationLabel")),
                readonly_path_box(t, f.5.to_string()),
            );
            basic.push(any(blk.child(row(8.0).ch2(pb, rb))));
        }
        if is_reg {
            let ed = (!can_exp).then(|| p.s("ExpansionModeUnavailable").into());
            let er = setting_select_row(
                t,
                p.s("ExpansionModeLabel"),
                ed,
                &self.exp_sel,
                220.0,
                !can_exp,
            );
            basic.extend([
                p.sel("ModeLabel", &self.pm_sel, 220.0),
                any(er),
                p.sel("ExpandedContentModeLabel", &self.cm_sel, 220.0),
            ]);
        } else if is_st {
            basic.extend([
                p.sel("DisplayLabel", &self.disp_sel, 220.0),
                any(self.render_edge_sel(p, f, cx)),
            ]);
        }
        let b_ic = pick(is_st, Ic::Monitor, Ic::Settings);
        let b_ttl = if is_st {
            p.tr(
                "显示器与吸附方位",
                "Display & snap edge",
                "ディスプレイと吸着位置",
            )
        } else {
            p.tr(
                "基础信息与形态",
                "Basics & layout mode",
                "基本情報とスタイル",
            )
        };
        let basic_card = p.card_w(b_ic, b_ttl, None, 4.0, basic);

        let sl = |k: &str, i: usize, v: String| p.sl(k, &self.sliders[i], v, 168.0);
        let sizing_card = {
            let badge = (!is_cl).then(|| {
                any(status_pill(
                    t,
                    Spv::Neutral,
                    format!("{} × {}", o.layout.rows, o.layout.columns),
                ))
            });
            let mut rv = vec![any(self.render_item_scale(p, o, is_cl, cx))];
            if !is_cl {
                rv.extend([
                    sl("RowsLabel", 0, o.layout.rows.to_string()),
                    sl("ColumnsLabel", 1, o.layout.columns.to_string()),
                ]);
            }
            let locked = f.0.uses_uniform_compact_scale(o.placement_mode);
            if !is_st && (!self.creating || !locked) {
                let eff = f.0.resolve_compact_scale(o.placement_mode, o.compact_scale);
                let ld = locked.then(|| p.s("UniformEntrySizes").into());
                rv.push(any(setting_slider_row(
                    t,
                    p.s("CompactScaleLabel"),
                    ld,
                    &self.sliders[2],
                    pct(eff),
                    locked,
                    168.0,
                )));
            }
            rv.push(sl("CanvasScaleLabel", 3, pct(o.canvas_scale)));
            p.card_w(
                Ic::LayoutGrid,
                p.tr(
                    "网格行列与图标大小",
                    "Grid dimensions & icon size",
                    "グリッド行列とアイコンサイズ",
                ),
                badge,
                4.0,
                rv,
            )
        };
        col(16.0).ch2(basic_card, sizing_card)
    }

    fn render_master_pane(
        &self,
        p: PageCtx<'_>,
        items: &[OrgDef],
        active_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, hbg, abg) = (p.t, p.t.control_bg_hover, p.t.control_bg_active);
        let mut list = col(3.0)
            .relative()
            .p_(6.0)
            .child(measure_container_on_prepaint(self.list_pill.rects()));
        if active_idx.is_some() || self.editing_all() {
            list = list.child(
                self.list_pill
                    .render_underlay(9.0, t.active_pill, Some(t.accent)),
            );
        }
        if self.category == Tt::Organizer && !items.is_empty() {
            list = list.child(self.all_entry(p, cx));
        }
        for (idx, org) in items.iter().enumerate() {
            let sel = active_idx == Some(idx);
            let snap = self.controller.read(cx).folder_snapshot(org.id).cloned();
            let (cnt, exists) = (
                snap.as_ref().map_or(0, |s| s.items.len()),
                snap.as_ref().is_none_or(|s| s.directory_exists),
            );
            let name = if org.placement_mode == Pm::Station {
                p.i18n.format(
                    "StationListNameFormat",
                    &[&localize_dock_edge(p.i18n, org.dock_edge)],
                )
            } else {
                org.name.clone()
            };
            let ic = match org.placement_mode {
                Pm::Station => Ic::PanelRight,
                _ => pick(
                    org.expanded_content_mode == Cm::CompactList,
                    Ic::List,
                    Ic::LayoutGrid,
                ),
            };
            let (oid, ibg) = (
                org.id,
                pick(sel, t.accent.alpha(pick(t.is_dark, 0.22, 0.14)), t.sidebar),
            );
            let tile = icon_tile(
                26.0,
                7.0,
                ibg,
                ic,
                14.0,
                pick(sel, t.accent, t.ink_secondary),
            )
            .flex_shrink_0();
            let ttl = div()
                .grow_clip()
                .ts(12.5)
                .text_color(pick(sel, t.accent, t.ink_primary))
                .child(bold_reserved_label_start(
                    name,
                    FontWeight::MEDIUM,
                    FontWeight::SEMIBOLD,
                    sel,
                ));
            let top = row_b(6.0).child(ttl).when(!exists, |d| {
                d.child(icon_px(Ic::TriangleAlert, 13.0, t.warning))
            });
            let sub = txt(11.0, t.ink_secondary, build_summary(p.i18n, org, cnt))
                .min_w_0()
                .truncate()
                .tab_nums();
            let it = row(9.0)
                .id(Sh::from(format!("manage-item-{}", org.id.simple())))
                .relative()
                .pl(px(12.0))
                .pr(px(10.0))
                .py(px(8.0))
                .r(9.0);
            let it = it.hover_press(sel, hbg, abg).click(cx, move |t, w, cx| {
                t.select_drawer(DrawerSelection::One(oid), w, cx);
            });
            list = list.child(
                it.ch2(
                    measure_bounds_on_prepaint(self.list_pill.rects(), idx),
                    tile,
                )
                .child(col(2.0).grow().ch2(top, sub)),
            );
        }
        let body = if items.is_empty() {
            let et = p.tr(
                "暂无项目，点击下方按钮新建",
                "No items yet — click below to create",
                "項目がありません。下から作成できます",
            );
            any(div()
                .flex_1()
                .pad(14.0, 18.0)
                .child(txt(12.0, t.ink_muted, et)))
        } else {
            any(div()
                .id("manage-master-list-scroll")
                .grow_y()
                .overflow_y_scrollbar()
                .child(list))
        };
        let hl = txt_sb(
            11.5,
            t.ink_secondary,
            p.tr("已创建列表", "Configured items", "作成済みリスト"),
        );
        let hdr = row_b(0.0)
            .pad(12.0, 10.0)
            .border_b_1()
            .border_color(t.border_subtle)
            .ch2(hl, status_pill(t, Spv::Neutral, items.len().to_string()));
        let add = if self.creating {
            p.bp("manage-add-btn", Some(Ic::Plus), "Create")
        } else {
            p.bs(
                "manage-add-btn",
                Some(Ic::Plus),
                if self.category == Tt::Organizer {
                    "CreateInCategory"
                } else {
                    "Create"
                },
            )
        };
        let foot = col(6.)
            .border_t_1()
            .border_color(t.border_subtle)
            .p_(8.0)
            .when(self.category == Tt::Organizer && !self.creating, |d| {
                d.child(
                    p.bp("quick-create", Some(Ic::Plus), "DrawerNew")
                        .disabled(self.pending_create.is_some())
                        .w_full()
                        .click(cx, |t, w, cx| t.quick_create(w, cx)),
                )
            })
            .child(
                add.w_full()
                    .disabled(self.creating || self.pending_create.is_some())
                    .tooltip(p.s("CreateInCategory"))
                    .click(cx, |t, w, cx| t.begin_creation(w, cx)),
            );
        card_col(14.0, t.card, t.border, 0.0)
            .w_(232.0)
            .flex_shrink_0()
            .h_full()
            .overflow_hidden()
            .ch2(hdr, body)
            .child(foot)
    }

    fn render_storage_card(
        &self,
        p: PageCtx<'_>,
        o: &OrgDef,
        path: String,
        exists: bool,
        del_k: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let ((oid, name), t, pg) = ((o.id, o.name.clone()), p.t, cx.entity().downgrade());
        let ob = p
            .bs("manage-open-folder", Some(Ic::FolderOpen), "Open")
            .click(cx, move |t, w, cx| {
                run_ctrl_op(&t.controller, w, cx, "OpenFolderErrorTitle", |c, cx| {
                    c.open_storage_folder(oid, cx)
                });
            });
        let pr = any(row(10.0)
            .ch2(
                txt_m(13.0, t.ink_primary, p.s("ActualLocation")).min_w(px(64.0)),
                readonly_path_box(t, path),
            )
            .child(ob));
        let managed = crate::controller::AppController::owns_removable_folder(o);
        let label = if managed {
            p.s(del_k)
        } else {
            p.tr("解除关联", "Unlink", "関連付けを解除").to_string()
        };
        let db = Button::new("manage-delete-organizer")
            .danger()
            .outline()
            .small()
            .ic(Ic::Delete, 13.5)
            .label(label);
        let db = db.click(cx, move |t, w, cx| {
            let (i18n, ctrl, pg) = (
                t.controller.read(cx).i18n(),
                t.controller.clone(),
                pg.clone(),
            );
            let choose = move |choice, w: &mut Window, cx: &mut gpui_kit::App| {
                if run_ctrl_op(&ctrl, w, cx, "DeleteErrorTitle", |c, cx| match choice {
                    DeleteOrganizerChoice::MoveFolderToDesktop => c.delete_organizer(
                        oid,
                        tuckpane_core::models::OrganizerDeleteDisposition::MoveFolderToDesktop,
                        cx,
                    ),
                    DeleteOrganizerChoice::KeepFilesInPlace => c.delete_organizer(
                        oid,
                        tuckpane_core::models::OrganizerDeleteDisposition::KeepFilesInPlace,
                        cx,
                    ),
                    DeleteOrganizerChoice::MoveToRecycleBin => {
                        c.delete_organizer_to_recycle_bin(oid, cx)
                    }
                })
                .is_some()
                {
                    let _ = pg.update(cx, |m, cx| {
                        m.selection = DrawerSelection::Empty;
                        m.reload_selection(w, cx);
                    });
                }
            };
            if managed {
                open_delete_organizer_dialog_with_recycle(w, cx, i18n, &name, choose);
            } else {
                crate::dialogs::open_unlink_dialog(w, cx, i18n, &name, move |w, cx| {
                    choose(DeleteOrganizerChoice::KeepFilesInPlace, w, cx);
                });
            }
        });
        let acts = row(8.0)
            .flex_shrink_0()
            .when(!exists, |d| {
                d.child(
                    p.bs("manage-rebuild-btn", Some(Ic::RotateCw), "RecreateStorage")
                        .click(cx, move |t, w, cx| t.rebuild_dir(oid, w, cx)),
                )
            })
            .child(db);
        let desc = if managed {
            p.tr(
                "移除时可选择保留文件夹、移至桌面或移入回收站。",
                "Keep the folder, move it to the desktop, or send it to the Recycle Bin.",
                "フォルダーを保持するか、デスクトップまたはゴミ箱に移動できます。",
            )
        } else {
            p.tr(
                "解除关联后，原文件夹和文件将保留在原处。",
                "Unlinking leaves the original folder and files in place.",
                "関連付けを解除しても、フォルダーとファイルは元の場所に残ります。",
            )
        };
        p.card_w(
            Ic::FolderOpen,
            p.tr("存储目录与管理", "Storage & management", "保存先と管理"),
            None,
            10.0,
            [
                pr,
                any(row_b(12.0).ch2(txt(12.0, t.ink_secondary, desc).grow(), acts)),
            ],
        )
    }
}

impl Render for ManagePage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.controller.read(cx);
        let (animate, tokens, i18n, gs) = (
            motion::should_animate_cx(c, cx),
            c.tokens(w),
            c.i18n(),
            c.settings().clone(),
        );
        let (orgs, def_dir) = (
            c.active_organizers().cloned().collect::<Vec<_>>(),
            resolve_default_storage_str(c),
        );
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;
        let (tkey, dkey, eic, sub) = match self.category {
            Tt::Station => ("NavStations", "DeleteStation", Ic::PanelRight, p.tr("管理停靠在屏幕边缘的隐藏中转站、网格行列与图标大小", "Manage screen-edge stations, snap edges, grid dimensions, and icon scaling", "画面端に吸着するステーションの配置・グリッド・アイコンサイズを管理します")),
            _ => ("NavOrganizers", "DeleteOrganizer", Ic::LayoutGrid, p.tr("管理各个抽屉的形态、网格行列、图标大小与实际存储目录", "Manage organizer layout modes, grid dimensions, icon sizes, and storage folders", "各オーガナイザーの形式、グリッド行列、アイコンサイズ、保存先を管理します")),
        };
        let items: Vec<_> = orgs
            .iter()
            .filter(|o| Kinds::theme_for(o.placement_mode) == self.category)
            .cloned()
            .collect();
        let active_idx = (!self.creating)
            .then(|| {
                self.selection
                    .id()
                    .and_then(|id| items.iter().position(|o| o.id == id))
            })
            .flatten();
        let sc = w.scale_factor();
        let editing_all = self.editing_all() && !items.is_empty();
        match if editing_all {
            Some(ALL_KEY)
        } else {
            active_idx
        } {
            Some(i) => self.list_pill.sync_target(i, animate, sc),
            None => self.list_pill.snap_to_current(),
        }
        advance_pill_clock(
            animate,
            &mut self.anim_clock,
            "console.manage",
            &mut [&mut self.list_pill],
            w,
        );

        let left = self.render_master_pane(p, &items, active_idx, cx);
        let right = if self.creating {
            let mut o = self.draft.clone();
            o.placement_mode = match self.category {
                Tt::Station => Pm::Station,
                _ => o.placement_mode,
            };
            let is_st = o.placement_mode == Pm::Station;
            let (name_empty, st_lim, occ) = (
                !is_st && o.name.trim().is_empty(),
                is_st && !Kinds::can_create(Pm::Station, &orgs),
                is_st && edge_occ(&orgs, org_dev(&o), o.dock_edge, None),
            );
            let sdisp = self.draft_dir.as_ref().map_or_else(
                || i18n.format("AutomaticStoragePathFormat", &[&def_dir]),
                |d| d.to_string_lossy().into_owned(),
            );
            let hint = if st_lim {
                let n = orgs
                    .iter()
                    .filter(|x| x.placement_mode == Pm::Station)
                    .count();
                let limit_msg = p.tr(
                    "中转站数量已达上限（最多 4 个）",
                    "Maximum number of stations reached (up to 4)",
                    "ステーション数が上限（最大 4 個）に達しています",
                );
                Some(format!("{limit_msg} ({n}/{})", Lim::MAXIMUM_STATIONS))
            } else {
                occ.then(|| p.s("StationEdgeOccupiedError"))
            };
            let cr_b = p
                .bp("manage-submit-create", Some(Ic::Check), "Create")
                .disabled(name_empty || st_lim || occ)
                .click(cx, |t, w, cx| t.submit_creation(w, cx));
            let cn_b = p
                .bg("manage-cancel-create", None, "Cancel")
                .click(cx, |t, w, cx| {
                    t.creating = false;
                    t.reload_selection(w, cx);
                });
            let foot = col(8.0)
                .child(row(8.0).ch2(cr_b, cn_b))
                .opt_child(hint.map(|h| txt(12.0, t.warning, h)));
            let fd = FormCtx(&gs, &orgs, &o, None, name_empty, &sdisp);
            detail_scroll(
                "manage-create-detail-scroll",
                col(16.0).ch2(self.render_form(p, &fd, cx), foot),
            )
        } else if editing_all {
            self.all_form(p, &items, &gs, cx)
        } else if let Some(sel) = active_idx.and_then(|i| items.get(i)).cloned() {
            let (oid, c) = (sel.id, self.controller.read(cx));
            let snap = c.folder_snapshot(oid).cloned();
            let exists = snap.as_ref().is_none_or(|s| s.directory_exists);
            let path = snap
                .as_ref()
                .map(|s| s.directory.to_string_lossy().into_owned())
                .or_else(|| {
                    c.organizer_storage_path(oid)
                        .map(|x| x.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            let name_empty = sel.placement_mode != Pm::Station
                && self.name_input.read(cx).value().trim().is_empty();
            let banner = (!exists).then(|| {
                let rb = p
                    .bs("manage-banner-rebuild", None, "RecreateStorage")
                    .click(cx, move |t, w, cx| t.rebuild_dir(oid, w, cx));
                alert_banner(
                    t,
                    t.warning_bg,
                    t.warning.alpha(0.35),
                    t.warning,
                    Some(p.s("MissingStorage").into()),
                    p.s("MissingStorageMessage"),
                    rb,
                )
            });
            let fd = FormCtx(&gs, &orgs, &sel, Some(oid), name_empty, &path);
            let (form, stor) = (
                self.render_form(p, &fd, cx),
                self.render_storage_card(p, &sel, path, exists, dkey, cx),
            );
            detail_scroll(
                "manage-edit-detail-scroll",
                col(16.0).opt_child(banner).ch2(form, stor),
            )
        } else {
            let tile = icon_tile(52.0, 14.0, t.active_pill, eic, 24.0, t.accent)
                .bd(t.accent.alpha(pick(t.is_dark, 0.28, 0.18)));
            let copy = col(4.0).items_center().ch2(
                txt_sb(15.0, t.ink_primary, p.s("ManageCategoryEmpty")),
                txt(12.5, t.ink_secondary, p.s("CreateInCategory")),
            );
            let cta = p
                .bp("manage-empty-create-cta", Some(Ic::Plus), "Create")
                .click(cx, |t, w, cx| t.quick_create(w, cx));
            any(card_col(14.0, t.card, t.border, 14.0)
                .grow()
                .h_full()
                .center_flex()
                .p_(32.0)
                .ch2(tile, copy)
                .child(cta))
        };
        let sub = if editing_all {
            p.tr(
                "只统一你调整的项目，行列数仅对图标模式生效。",
                "Only changed settings apply to all. Grid size affects icon view only.",
                "変更した項目だけを反映します。行と列の設定はアイコン表示のみ対象です。",
            )
        } else {
            sub
        };
        let split = div()
            .grow_y()
            .flex()
            .flex_row()
            .gap(px(16.0))
            .ch2(left, right);
        col(14.0)
            .w_full()
            .h_full()
            .max_w(px(960.0))
            .mx_auto()
            .pad(24.0, 20.0)
            .ch2(page_header(t, p.s(tkey), Some(sub.into())), split)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn scale_f64() -> impl Strategy<Value = f64> {
        const EDGE: &[f64] = &[
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -5.0,
            0.0,
            0.5,
            1.0,
            1.65,
            3.0,
        ];
        prop_oneof![0.05_f64..=4.0, prop::sample::select(EDGE)]
    }

    proptest! {
        #[test]
        fn prop_manage_item_scale_normalizes_idempotently_and_guards_non_finite(
            pm in prop::sample::select(vec![Pm::Floating, Pm::Positioned, Pm::Station, Pm::Dock]),
            cm in prop::sample::select(vec![Cm::Icon, Cm::CompactList]),
            hist_item in scale_f64(),
            hist_icon_c in scale_f64(),
            hist_cl_item in scale_f64(),
            hist_cl_c in scale_f64(),
            target in scale_f64(),
        ) {
            let mut org = OrgDef {
                placement_mode: pm, expanded_content_mode: cm,
                item_scale: hist_item, icon_content_scale: hist_icon_c,
                compact_list_item_scale: hist_cl_item, compact_list_content_scale: hist_cl_c,
                ..OrgDef::default()
            };
            let eff0 = effective_manage_item_scale(&org);
            prop_assert!(eff0.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&eff0));
            let applied = apply_drawer_item_scale(&mut org, target);
            prop_assert!(applied.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&applied));
            prop_assert!((effective_manage_item_scale(&org) - applied).abs() < 1e-9);
            if is_cl_scale(&org) {
                prop_assert_eq!((org.compact_list_item_scale, org.compact_list_content_scale), (applied, 1.0));
            } else {
                prop_assert_eq!((org.item_scale, org.icon_content_scale), (applied, 1.0));
            }
            let bits = |o: &OrgDef| [
                o.item_scale.to_bits(), o.icon_content_scale.to_bits(),
                o.compact_list_item_scale.to_bits(), o.compact_list_content_scale.to_bits(),
            ];
            let snap = bits(&org);
            prop_assert_eq!(apply_drawer_item_scale(&mut org, target), applied);
            prop_assert_eq!(bits(&org), snap);
        }
    }
}
