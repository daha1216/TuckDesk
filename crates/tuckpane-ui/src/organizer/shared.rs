//! Shared organizer chrome & collapsed modes: `OrgUiExt` combinators, native context menus,
//! Software Acrylic `SurfaceContext`, 4-tier visuals, drawer chrome/shell and compact tile.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::{
    AnyElement as El, App, Bounds, BoxShadow, Context, CursorStyle, Div, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent as MDown, MouseMoveEvent as MMove,
    MouseUpEvent as MUp, ObjectFit, ParentElement, Pixels, Point, RenderImage, ScrollEvent,
    Stateful, StatefulInteractiveElement, Styled, StyledImage as _, Window as W, div, img, point,
    px,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::{
    AppLanguage, CompactVisualStyle as CVS, GlobalSettings, OrganizerDefinition as Or,
    OrganizerExpandedContentMode as EM, OrganizerExpansionMode as XM,
    OrganizerMenuVisibility as MV, OrganizerPlacementMode as PM, OrganizerSortCriterion as SC,
    OrganizerTextColor, ThemeBackgroundMode as TBM, ThemeTarget, WidgetItem as WI,
    WidgetItemKind as WK,
};
use tuckpane_win32::display::PhysicalRect as PR;
use uuid::Uuid;

use crate::controller::{AppController, CachedMonitorBackdrop, DocPreviewMeta, FileQuickMeta};
use crate::motion::{
    LiquidSpring1D, LiquidSpring2D, QUICK_UI_SPRING, SETTLE_SPRING, SpringParams, brighten_opacity,
    linear_exit_opacity, within_dpi_deadband, within_dpi_deadband_2d,
};
use crate::organizer::OrganizerWindowView as V;
use crate::organizer::expanded::{render_resize_grip, render_scrollbar_overlay};
use crate::theme::{
    ResolvedSurfaceColors as Surf, TuckPaneThemeTokens as Tk, apply_organizer_text_color, hex_rgb,
    mix_premultiplied_srgb, resolve_organizer_surface, rgba_u8, tabular_numerals,
};
use crate::widgets::{
    empty_state, fallback_kind_icon, glass_surface_card, render_doc_card_icon,
    render_drop_zone_overlay, render_raster_thumbnail_frame, render_svg_vector_icon, toast_pill,
};

pub(crate) type ViewCx<'a> = Context<'a, V>;
pub(crate) type Pt = Point<Pixels>;
pub(crate) type BoundsSlot = Rc<RefCell<Bounds<Pixels>>>;
pub(crate) type BtnCols = (Hsla, Hsla, Hsla, Hsla);
pub(crate) type StRef<'a> = (&'a Tk, &'a Surf);
type Cx<'a> = ViewCx<'a>;
type S = &'static str;
type SD = Stateful<Div>;
type F3 = (f32, f32, f32);
type F4 = (f32, f32, f32, f32);
type ShSpec = ((S, u64), bool, bool, f64, CursorStyle);
type B4 = (bool, bool, bool, bool);
type Cfg<'a> = (&'a GlobalSettings, I18n, Option<SC>);
type ColG = (f32, f32, bool);
type ColHr = (f32, f32, Hsla);
type Sc = SurfaceContext;
type CbUp = fn(&mut V, &MUp, &mut W, &mut Cx);
type CbIt = fn(&mut V, usize, &MDown, &mut W, &mut Cx);
type MediaRef<'a> = (
    Option<&'a Arc<RenderImage>>,
    Option<&'a [LeafPreviewCell]>,
    Option<&'a DocPreviewMeta>,
);

pub(crate) const OV_SEL: usize = 0;
pub(crate) const OV_FILTER: usize = 1;
pub(crate) const OV_TOAST: usize = 2;
pub(crate) const OV_COL_BTN: usize = 3;
pub(crate) const OV_COL_REV: usize = 4;
pub(crate) const OV_HDR_ACT: usize = 5;
pub(crate) const OV_SB_OP: usize = 6;
pub(crate) const OV_SB_W: usize = 7;
pub(crate) const OV_GRIP: usize = 8;
pub(crate) const OV_DROP: usize = 9;
pub(crate) const OV_TAB: usize = 10;

gpui_kit::actions!(
    tuckpane_organizer_menu,
    [
        OrgAddFiles,
        OrgNewDrawer,
        OrgSplitDrawer,
        OrgPersonalize,
        OrgAddFolder,
        OrgNewFolder,
        OrgNewNote,
        OrgNewTodo,
        OrgPaste,
        OrgDeleteWindow,
        OrgOpenStorage,
        OrgRenameWindow,
        OrgOpenSettings,
        OrgDuplicateWindow,
        OrgSwitchPlacement,
        OrgSwitchContent,
        OrgSwitchExpansion,
        OrgToggleHideName,
        OrgSortNameAsc,
        OrgSortNameDesc,
        OrgSortType,
        OrgSortDateModified,
        OrgSortSize,
        OrgTidyEdgeStack,
        OrgAlignToDesktopGrid,
        OrgImportDesktopSelection,
        OrgCompactGridGaps,
        ItemOpen,
        ItemReveal,
        ItemCopyPath,
        ItemProperties,
        ItemRename,
        ItemCopy,
        ItemCut,
        ItemDelete,
        ItemReleaseOrganizer,
        BatchCopy,
        BatchCut,
        BatchCopyPaths,
        BatchDelete,
    ]
);

#[derive(Debug, Clone, Default)]
pub(crate) enum ContextMenuTarget {
    #[default]
    Organizer,
    SingleItem(WI),
    BatchItems(Vec<WI>),
}

macro_rules! build_menu {
    ($i:expr; $($tt:tt)*) => {{ let mut m = NativeMenu::new(); build_menu!(@p m, $i; $($tt)*); m }};
    (@p $m:ident, $i:expr;) => {};
    (@p $m:ident, $i:expr; sep; $($r:tt)*) => { $m = $m.separator(); build_menu!(@p $m, $i; $($r)*); };
    (@p $m:ident, $i:expr; $k:literal, $ic:ident, $a:expr; $($r:tt)*) => {
        $m = $m.menu_with_icon($i.get($k), Ic::$ic, Box::new($a)); build_menu!(@p $m, $i; $($r)*);
    };
    (@p $m:ident, $i:expr; fmt $k:literal, $n:expr, $ic:ident, $a:expr; $($r:tt)*) => {
        $m = $m.menu_with_icon($i.format($k, &[$n]), Ic::$ic, Box::new($a)); build_menu!(@p $m, $i; $($r)*);
    };
}

pub(super) fn show_organizer_menu(
    o: &Or,
    cfg: Cfg<'_>,
    grouping: Option<super::tabs::Grouping>,
    p: Pt,
    w: &mut W,
    cx: &mut App,
) {
    let (s, i, sort) = cfg;
    let vl = MV::visible_actions(s, o.placement_mode);
    let vis = |k: &str| vl.contains(&k);
    let mut m = NativeMenu::new();
    m = m.menu_with_icon(
        i.get("DrawerPersonalize"),
        Ic::Palette,
        Box::new(OrgPersonalize),
    );
    if let Some(grouping) = grouping {
        m = m.menu_with_icon(i.get("DrawerNew"), Ic::Plus, Box::new(OrgNewDrawer));
        if !grouping.targets.is_empty() {
            let mut sub = NativeMenu::new();
            for (host, name) in grouping.targets {
                sub = sub.menu(name, Box::new(super::tabs::MergeInto { host }));
            }
            m = m.submenu(i.get("DrawerMergeInto"), sub);
        }
        if grouping.merged {
            m = m.menu(i.get("DrawerSplit"), Box::new(OrgSplitDrawer));
        }
        if !vl.is_empty() {
            m = m.separator();
        }
    }
    if vis("ContextAddItem") {
        let sub = build_menu!(i; "ContextAddFile", File, OrgAddFiles; "ContextAddFolder", Folder, OrgAddFolder;);
        m = m.submenu(i.get("ContextAddItem"), sub);
    }
    macro_rules! pv { ($($k:literal, $ic:ident, $a:expr);* $(;)?) => { $(if vis($k) { m = m.menu_with_icon(i.get($k), Ic::$ic, Box::new($a)); })* }; }
    pv!("ContextNewFolder", FolderPlus, OrgNewFolder; "ContextNewNote", StickyNote, OrgNewNote;
        "ContextNewTodo", ListTodo, OrgNewTodo; "ContextPaste", ClipboardPaste, OrgPaste;
        "ContextDeleteWindow", Trash, OrgDeleteWindow; "ContextOpenStorage", FolderOpen, OrgOpenStorage;
        "ContextRename", Pencil, OrgRenameWindow;);
    if MV::show_separator(&vl) {
        m = m.separator();
    }
    pv!("ContextManage", Settings, OrgOpenSettings; "ContextDuplicate", Copy, OrgDuplicateWindow;);
    if vis("ContextSwitchPlacement") {
        let fl = o.placement_mode == PM::Floating;
        let k = pick(fl, "ContextSwitchToPositioned", "ContextSwitchToFloating");
        m = m.menu_with_icon(i.get(k), Ic::Pin, Box::new(OrgSwitchPlacement));
    }
    if vis("ContextSwitchContent") {
        let a = ("ContextSwitchToCompactList", Ic::List);
        let b = ("ContextSwitchToIcon", Ic::LayoutGrid);
        let (k, ic) = pick(o.expanded_content_mode == EM::Icon, a, b);
        m = m.menu_with_icon(i.get(k), ic, Box::new(OrgSwitchContent));
    }
    if vis("ContextSwitchExpansion") {
        let a = ("ContextSwitchToAlwaysExpanded", Ic::Maximize2);
        let b = ("ContextSwitchToCollapsible", Ic::Minimize2);
        let (k, ic) = pick(o.expansion_mode == XM::Collapsible, a, b);
        m = m.menu_with_icon(i.get(k), ic, Box::new(OrgSwitchExpansion));
    }
    if vis("ContextHideName") {
        let l = i.get("ContextHideName");
        m = m.menu_with_check(l, o.hide_name, Box::new(OrgToggleHideName));
    }
    if vis("ContextSort") {
        let mut sub = NativeMenu::new();
        macro_rules! so { ($($k:literal, $c:ident, $a:expr);* $(;)?) => { $(sub = sub.menu_with_check(i.get($k), sort == Some(SC::$c), Box::new($a));)* }; }
        so!("ContextSortNameAsc", NameAscending, OrgSortNameAsc; "ContextSortNameDesc", NameDescending, OrgSortNameDesc;
            "ContextSortType", TypeAscending, OrgSortType; "ContextSortDateModified", DateModifiedDescending, OrgSortDateModified;
            "ContextSortSize", SizeDescending, OrgSortSize;);
        m = m.submenu(i.get("ContextSort"), sub);
    }
    pv!("ContextTidyEdgeStack", AlignEndHorizontal, OrgTidyEdgeStack;
        "ContextAlignToDesktopGrid", Grid2x2, OrgAlignToDesktopGrid;
        "ContextImportDesktopSelection", Download, OrgImportDesktopSelection;
        "ContextCompactGridGaps", Shrink, OrgCompactGridGaps;);
    m.show(p, w, cx);
}

pub(super) fn show_search_item_menu(i: I18n, p: Pt, w: &mut W, cx: &mut App) {
    let menu = build_menu!(i;
        "ContextItemOpen", ExternalLink, ItemOpen; "ContextItemReveal", FolderOpen, ItemReveal;
        "ContextItemCopyPath", Link, ItemCopyPath; "ContextCopyFile", Copy, ItemCopy;);
    menu.show(p, w, cx);
}

pub(super) fn show_single_item_menu(
    it: &WI,
    i: I18n,
    groups: Option<super::groups::GroupMenu>,
    p: Pt,
    w: &mut W,
    cx: &mut App,
) {
    let m = match it.kind {
        WK::Note => {
            build_menu!(i; "ContextRenameNote", Pencil, ItemRename; "ContextDeleteNote", Trash, ItemDelete;)
        }
        WK::Organizer => build_menu!(i;
            "ContextItemOpen", ExternalLink, ItemOpen; "ContextOpenStorage", FolderOpen, ItemReveal; sep;
            "ContextRename", Pencil, ItemRename; "ContextSwitchToFloating", ArrowUpRight, ItemReleaseOrganizer;
            "ContextDeleteWindow", Trash, ItemDelete;),
        _ => build_menu!(i;
            "ContextItemOpen", ExternalLink, ItemOpen; "ContextItemReveal", FolderOpen, ItemReveal;
            "ContextItemCopyPath", Link, ItemCopyPath; "ContextItemProperties", Info, ItemProperties; sep;
            "ContextRenameFile", Pencil, ItemRename; "ContextCopyFile", Copy, ItemCopy;
            "Cut", Scissors, ItemCut; "Delete", Trash, ItemDelete;),
    };
    let m = if let Some((label, sub)) = groups {
        m.separator().submenu(label, sub)
    } else {
        m
    };
    m.show(p, w, cx);
}

pub(super) fn show_batch_item_menu(
    count: usize,
    i: I18n,
    groups: Option<super::groups::GroupMenu>,
    p: Pt,
    w: &mut W,
    cx: &mut App,
) {
    let n = count.to_string();
    let m = build_menu!(i; fmt "ContextBatchCopyFormat", &n, Copy, BatchCopy;
        fmt "ContextBatchCutFormat", &n, Scissors, BatchCut; "ContextBatchCopyPaths", Link, BatchCopyPaths;
        sep; fmt "ContextBatchDeleteFormat", &n, Trash, BatchDelete;);
    let m = if let Some((label, sub)) = groups {
        m.separator().submenu(label, sub)
    } else {
        m
    };
    m.show(p, w, cx);
}

pub(crate) fn pick<T>(c: bool, a: T, b: T) -> T {
    if c { a } else { b }
}
pub(crate) fn w_a(a: f32) -> Hsla {
    rgba_u8(255, 255, 255, a)
}
pub(crate) fn b_a(a: f32) -> Hsla {
    rgba_u8(0, 0, 0, a)
}
pub(crate) fn sl_a(a: f32) -> Hsla {
    rgba_u8(15, 23, 42, a)
}
pub(crate) fn tr_bg() -> Hsla {
    gpui_kit::transparent_black()
}
pub(crate) fn uid(id: Uuid) -> u64 {
    id.as_u128() as u64
}
pub(crate) fn enter_exit_op(ent: bool, p: f32) -> f32 {
    pick(ent, brighten_opacity(p), linear_exit_opacity(p))
}
pub(crate) fn plain_input(st: &Entity<InputState>) -> Input {
    Input::new(st)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
}
pub(crate) fn ink_a(dk: bool, d: f32, l: f32) -> Hsla {
    pick(dk, w_a(d), sl_a(l))
}
pub(crate) fn accent_hi(t: &Tk) -> Hsla {
    Hsla {
        l: t.accent.l.max(0.72),
        ..t.accent
    }
}

/// Fluent GPUI layout/styling shorthands shared across organizer view modules.
pub(crate) trait OrgUiExt: Styled + Sized {
    fn sz(self, w: f32, h: f32) -> Self {
        self.w(px(w)).h(px(h))
    }
    fn sq(self, s: f32) -> Self {
        self.w(px(s)).h(px(s))
    }
    fn r(self, rad: f32) -> Self {
        self.rounded(px(rad))
    }
    fn g(self, gap: f32) -> Self {
        self.gap(px(gap))
    }
    fn pad(self, v: f32) -> Self {
        self.p(px(v))
    }
    fn rel_full(self) -> Self {
        self.relative().size_full()
    }
    fn abs_fill(self) -> Self {
        self.absolute().inset_0()
    }
    fn box_at(self, x: f32, y: f32, w: f32, h: f32) -> Self {
        self.absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
    }
    fn abs_tr(self, t: f32, r: f32) -> Self {
        self.absolute().top(px(t)).right(px(r))
    }
    fn abs_l_tb(self, l: f32) -> Self {
        self.absolute().left(px(l)).top_0().bottom_0()
    }
    fn abs_r_tb(self, r: f32) -> Self {
        self.absolute().right(px(r)).top_0().bottom_0()
    }
    fn abs_lr_b(self, l: f32, r: f32, b: f32) -> Self {
        self.absolute().left(px(l)).right(px(r)).bottom(px(b))
    }
    fn bdr(self, r: f32, bg: Hsla, c: Hsla) -> Self {
        self.rounded(px(r)).bg(bg).border_1().border_color(c)
    }
    fn pill(self, bg: Hsla, c: Hsla) -> Self {
        self.rounded_full().bg(bg).border_1().border_color(c)
    }
    fn pill2(self, bg: Hsla, c: Hsla) -> Self {
        self.rounded_full().bg(bg).border_2().border_color(c)
    }
    fn pad_xy(self, x: f32, y: f32) -> Self {
        self.px(px(x)).py(px(y))
    }
    fn txt(self, sz: f32, w: FontWeight, c: Hsla) -> Self {
        self.text_size(px(sz)).font_weight(w).text_color(c)
    }
    fn nowrap_clip(self) -> Self {
        self.whitespace_nowrap().truncate()
    }
    fn col_box(self) -> Self {
        self.flex().flex_col()
    }
    fn row_box(self) -> Self {
        self.flex().flex_row()
    }
    fn click_shrink(self) -> Self {
        self.cursor_pointer().flex_shrink_0()
    }
    fn flex1_min0(self) -> Self {
        self.flex_1().min_w_0()
    }
}
impl<T: Styled + Sized> OrgUiExt for T {}

pub(crate) fn bg_states<E: StatefulInteractiveElement>(el: E, h: Hsla, a: Hsla) -> E {
    el.hover(move |s| s.bg(h)).active(move |s| s.bg(a))
}
pub(crate) fn occlude_if<E: ParentElement>(el: E, on: bool) -> E {
    if on {
        el.child(div().abs_fill().occlude())
    } else {
        el
    }
}
pub(crate) fn center_box() -> Div {
    div().flex().items_center().justify_center()
}
pub(crate) fn row_center() -> Div {
    div().flex().flex_row().items_center()
}
pub(crate) fn col_center() -> Div {
    div().flex().flex_col().items_center().justify_center()
}
pub(crate) fn icon_el(n: Ic, sz: f32, c: Hsla) -> Icon {
    Icon::new(n).size(px(sz)).text_color(c)
}
pub(crate) fn shadow1(color: Hsla, ox: f32, oy: f32, blur: f32) -> Vec<BoxShadow> {
    let (offset, blur_radius, spread_radius) = (point(px(ox), px(oy)), px(blur), px(0.0));
    vec![BoxShadow {
        color,
        offset,
        blur_radius,
        spread_radius,
        inset: false,
    }]
}
pub(crate) fn set_sp(sp: &mut LiquidSpring1D, t: f32, p: Option<SpringParams>, red: bool) {
    match (red, p) {
        (true, _) => sp.snap(t),
        (false, Some(p)) => sp.set_target_with_params(t, p),
        (false, None) => sp.set_target(t),
    }
}
pub(crate) fn step_sp(sp: &mut LiquidSpring1D, dt: f32, red: bool) -> bool {
    if sp.is_settled() {
        return false;
    }
    if red {
        sp.snap(sp.target());
    } else {
        sp.step(dt);
    }
    !sp.is_settled()
}
pub(crate) fn step_sp2d(sp: &mut LiquidSpring2D, dt: f32, sf: f32, vel: f32, red: bool) -> bool {
    if sp.is_settled() {
        return false;
    }
    let t = sp.target();
    if red {
        sp.snap(t.0, t.1);
    } else {
        sp.step(dt);
        let (v, vl) = (sp.value(), sp.velocity());
        let db = within_dpi_deadband_2d(v, t, sf);
        if !sp.is_settled() && db && vl.0.abs() < vel && vl.1.abs() < vel {
            sp.snap(t.0, t.1);
        }
    }
    !sp.is_settled()
}
pub(crate) fn snap_deadband(sp: &mut LiquidSpring1D, sf: f32, mul: f32, vel: f32) {
    let ok = within_dpi_deadband(sp.value() * mul, sp.target() * mul, sf);
    if !sp.is_settled() && ok && sp.velocity().abs() < vel {
        sp.snap(sp.target());
    }
}
pub(crate) fn drop_hint(lang: AppLanguage) -> &'static str {
    match lang {
        AppLanguage::ChineseSimplified => "松开以添加至此处",
        AppLanguage::English => "Drop files to add",
        AppLanguage::Japanese => "ドロップして追加",
    }
}
pub(crate) fn drop_ring(r: f32, t: &Tk, hint: Option<S>) -> El {
    let h = hint.map(Into::into);
    render_drop_zone_overlay(r, 1.0, t.accent, t.is_dark, h)
}
pub(crate) fn is_svg_item(item: &WI, meta: Option<&FileQuickMeta>) -> bool {
    let end = |s: &str| {
        s.as_bytes()
            .last_chunk::<4>()
            .is_some_and(|c| c.eq_ignore_ascii_case(b".svg"))
    };
    let f = item.kind == WK::File && (end(&item.full_path) || end(&item.name));
    meta.is_some_and(|m| m.is_svg) || f
}
pub(crate) fn bind_rmb<E: InteractiveElement>(el: E, stop: bool, cx: &mut Cx) -> E {
    let cb = cx.listener(move |v, ev: &MDown, w, cx| {
        if stop {
            cx.stop_propagation();
        }
        v.open_org_menu(ev.position, w, cx);
    });
    el.on_mouse_down(MouseButton::Right, cb)
}
pub(crate) fn on_lmb_stop<E: InteractiveElement>(
    el: E,
    f: impl Fn(&mut V, &MDown, &mut W, &mut Cx) + 'static,
    cx: &mut Cx,
) -> E {
    let cb = cx.listener(move |v, ev: &MDown, w, cx| {
        cx.stop_propagation();
        f(v, ev, w, cx);
    });
    el.on_mouse_down(MouseButton::Left, cb)
}
pub(crate) fn on_item_clicks<E: InteractiveElement>(
    el: E,
    idx: usize,
    it: WI,
    on_l: CbIt,
    cx: &mut Cx,
) -> E {
    let el = on_lmb_stop(el, move |v, ev, w, cx| on_l(v, idx, ev, w, cx), cx);
    let cb = cx.listener(move |v, ev: &MDown, w, cx| {
        cx.stop_propagation();
        v.on_item_right_click(idx, it.clone(), ev.position, w, cx);
    });
    el.on_mouse_down(MouseButton::Right, cb)
}
pub(crate) fn on_lmb_safe<E: InteractiveElement>(
    el: E,
    f: impl Fn(&mut V, &MDown, &mut W, &mut Cx) + 'static,
    cx: &mut Cx,
) -> E {
    let cb = cx.listener(move |v, ev: &MDown, w, cx| {
        if v.hit_resize_edge(ev.position, w, cx).is_empty() {
            cx.stop_propagation();
            f(v, ev, w, cx);
        }
    });
    el.on_mouse_down(MouseButton::Left, cb)
}
pub(crate) fn on_lmb_up<E: InteractiveElement>(el: E, f: CbUp, cx: &mut Cx) -> E {
    let el = el.on_mouse_up(MouseButton::Left, cx.listener(f));
    el.on_mouse_up_out(MouseButton::Left, cx.listener(f))
}

/// Spatially-locked Software Acrylic surface context (`ΔRGB = 0.000`).
pub(crate) struct SurfaceContext {
    pub radius: f32,
    pub tokens: Tk,
    pub surface: Surf,
    pub text_color: OrganizerTextColor,
    pub window_rect_phys: Option<PR>,
    pub monitor_backdrop: Option<CachedMonitorBackdrop>,
    pub scale: f32,
}

impl SurfaceContext {
    pub fn resolve(v: &V, target: ThemeTarget, w: &W, cx: &Cx) -> Self {
        let c = v.controller.read(cx);
        let (tokens, s) = (c.tokens(w), c.settings());
        let appearance = crate::controller::appearance::DrawerAppearance::resolve(
            c.state(),
            v.organizer_id,
            target,
        );
        let th = appearance.theme;
        let mut surface = resolve_organizer_surface(th, s.edge_glow_enabled, tokens.is_dark);
        apply_organizer_text_color(&mut surface, s.organizer_text_color);
        // The drawer material can be dark under a light console theme and vice versa.
        // Use its own contrast for the tab strip, input chrome and hover fills.
        let tokens = if tokens.is_dark == surface.is_dark_surface {
            tokens
        } else {
            Tk::for_dark(surface.is_dark_surface)
        };
        let wr = v.win_rect_phys(c);
        let bd = wr.and_then(|r| c.monitor_for_appearance(target, appearance, r));
        let scale = w.scale_factor().max(1.0);
        Self {
            radius: appearance.radius(),
            tokens,
            surface,
            text_color: s.organizer_text_color,
            window_rect_phys: wr,
            monitor_backdrop: bd,
            scale,
        }
    }
    pub fn has_acrylic(&self) -> bool {
        self.surface.mode == TBM::Glass
            && self.surface.blur_strength > 0.01
            && self.monitor_backdrop.is_some()
            && self.window_rect_phys.is_some()
    }
    pub fn glass_card(&self, r: f32, ox: f32, oy: f32, ch: impl IntoElement) -> Div {
        let s = &self.surface;
        let bd = self.monitor_backdrop.as_ref();
        let wr = self.window_rect_phys;
        glass_surface_card(s, r, bd, wr, self.scale, ox, oy, ch)
    }
}

#[derive(Default)]
pub(crate) struct ItemVisualData {
    pub cached_img: Option<Arc<RenderImage>>,
    pub nested_children: Option<Vec<LeafPreviewCell>>,
    pub doc_meta: Option<DocPreviewMeta>,
    pub quick_meta: Option<FileQuickMeta>,
    pub is_svg: bool,
    pub is_raster: bool,
    pub launch_pending: bool,
}

pub(crate) fn collect_nested(ctrl: &AppController, id: Uuid) -> Vec<LeafPreviewCell> {
    let Some(sn) = ctrl.folder_snapshot(id) else {
        return Vec::new();
    };
    let mk = |ci: &WI| LeafPreviewCell(ctrl.cached_icon(&ci.full_path), ci.kind);
    sn.items.iter().take(4).map(mk).collect()
}

pub(crate) fn collect_item_visual(c: &AppController, it: &WI) -> ItemVisualData {
    if it.kind == WK::Organizer
        && let Some(cid) = it.organizer_id
    {
        let nc = Some(collect_nested(c, cid));
        return ItemVisualData {
            nested_children: nc,
            ..Default::default()
        };
    }
    let q = c.file_quick_meta(&it.full_path).cloned();
    let is_svg = is_svg_item(it, q.as_ref());
    let is_raster = q.as_ref().is_some_and(|m| m.is_raster_image);
    let cached_img = c.cached_icon(&it.full_path);
    let doc_meta = c.doc_preview_meta(&it.full_path).cloned();
    ItemVisualData {
        launch_pending: c.launch_pending(std::path::Path::new(&it.full_path)),
        cached_img,
        doc_meta,
        quick_meta: q,
        is_svg,
        is_raster,
        ..Default::default()
    }
}

type VisDims = (f32, f32, f32, f32, Option<f32>);
pub(crate) fn render_visual_raw(k: WK, m: MediaRef<'_>, fl: B4, d: VisDims, st: StRef<'_>) -> El {
    let ((ri, nested, doc), (svg, ras, fill, dk)) = (m, fl);
    let ((sz, nr, fr, ratio, clip), (t, s)) = (d, st);
    if let Some(ch) = nested {
        return render_nested_mini_card(t, s, ch, sz, nr).into_any_element();
    }
    if matches!(k, WK::PortableNote | WK::Note | WK::PortableTodo) {
        return render_doc_card_icon(k, doc, sz, dk);
    }
    if svg {
        return render_svg_vector_icon(sz, t, dk);
    }
    if ras && let Some(i) = ri {
        return render_raster_thumbnail_frame(Arc::clone(i), sz, dk);
    }
    let b = if fill {
        center_box().size_full()
    } else {
        center_box().sq(sz).flex_shrink_0()
    };
    if let Some(i) = ri {
        let el = match clip {
            Some(r) => b.r(r).overflow_hidden(),
            None => b,
        };
        let im = img(Arc::clone(i)).size_full();
        el.child(im.object_fit(ObjectFit::Contain))
            .into_any_element()
    } else {
        let fb = fallback_kind_icon(k, t.accent, sz * ratio);
        b.r(fr).bg(t.active_pill).child(fb).into_any_element()
    }
}

pub(crate) fn item_visual(k: WK, v: &ItemVisualData, d: F4, fd: (bool, bool), st: StRef<'_>) -> El {
    let m = (
        v.cached_img.as_ref(),
        v.nested_children.as_deref(),
        v.doc_meta.as_ref(),
    );
    let fl = (v.is_svg, v.is_raster, fd.0, fd.1);
    render_visual_raw(k, m, fl, (d.0, d.1, d.2, d.3, None), st)
}

pub(crate) fn sel_badge_data(v: &V, i18n: I18n) -> Option<(String, f32, bool)> {
    let (bp, ba) = (v.overlays.val(OV_SEL), v.grid_state.selection.count() > 0);
    let cnt = pick(
        ba,
        v.grid_state.selection.count(),
        v.overlays.last_selection_count,
    );
    ((ba || bp > 0.01) && cnt > 0).then(|| {
        let s = cnt.to_string();
        (i18n.format("SelectionCountBadgeFormat", &[&s]), bp, ba)
    })
}

fn circle_base(id: S, sz: f32, lift: f32, bg: Hsla, bdr: Hsla) -> SD {
    let el = center_box().id(id).relative().top(px(lift));
    el.click_shrink().sq(sz).pill(bg, bdr)
}

pub(crate) fn circle_btn(
    id: S,
    g: F3,
    c: BtnCols,
    ic: (Ic, f32, Hsla),
    f: impl Fn(&mut V, &mut W, &mut Cx) + 'static,
    cx: &mut Cx,
) -> SD {
    let ((sz, lift, op), (bg, bdr, hbg, abg)) = (g, c);
    let el = circle_base(id, sz, lift, bg, bdr).opacity(op);
    let el = el.hover(move |s| s.opacity(1.0).bg(hbg));
    let el = el.active(move |s| s.bg(abg));
    let el = el.child(icon_el(ic.0, ic.1, ic.2));
    on_lmb_safe(el, move |v, _, w, cx| f(v, w, cx), cx)
}

pub(crate) fn search_btn(
    id: S,
    g: F3,
    sz: f32,
    fl: (bool, bool),
    st: StRef<'_>,
    cx: &mut Cx,
) -> SD {
    let ((act, is_st), (t, s)) = (fl, st);
    let dk = pick(is_st, t.is_dark, s.is_dark_surface);
    let (cols, ic_c) = if act {
        let (ab, ad, ah) = pick(is_st, (0.14, 0.44, 0.20), (0.16, 0.42, 0.22));
        let bg = t.accent.alpha(pick(dk, 0.22, ab));
        let bd = t.accent.alpha(pick(dk, ad, 0.30));
        let hb = t.accent.alpha(pick(dk, pick(is_st, 0.30, 0.28), ah));
        let ic = pick(!is_st && dk, accent_hi(t), t.accent);
        ((bg, bd, hb, t.control_bg_active), ic)
    } else {
        let a = (t.control_bg, w_a(0.12), t.ink_primary);
        let b = (ink_a(dk, 0.08, 0.06), ink_a(dk, 0.14, 0.10), s.ink_muted);
        let (bg, bd, ic) = pick(is_st, a, b);
        ((bg, bd, t.control_bg_hover, t.control_bg_active), ic)
    };
    let f = |v: &mut V, w: &mut W, cx: &mut Cx| v.toggle_filter_bar(w, cx);
    circle_btn(id, g, cols, (Ic::Search, sz, ic_c), f, cx)
}

pub(crate) fn collapse_btn(id: S, g: ColG, ic: (Ic, f32), hr: ColHr, t: &Tk, cx: &mut Cx) -> SD {
    let (sz, lift, hide) = g;
    let bg = mix_premultiplied_srgb(t.control_bg, t.control_bg_hover, hr.0);
    let hov = cx.listener(|v, h: &bool, w, cx| v.on_chrome_hover(1, *h, w, cx));
    let el = circle_base(id, sz, lift, bg, hr.2);
    let el = el.active(|s| s.bg(t.control_bg_active)).on_hover(hov);
    let el = el.child(icon_el(ic.0, ic.1, t.ink_primary));
    let btn = on_lmb_safe(el, |v, _, _, cx| v.set_exp(false, cx), cx);
    if hide { btn.opacity(hr.1) } else { btn }
}

pub(crate) fn sel_badge(id: S, tx: String, a: (f32, bool, bool), st: StRef<'_>, cx: &mut Cx) -> El {
    let ((bp, act, is_st), (t, s)) = (a, st);
    let ps = pick(act, bp.max(0.05), bp);
    let dk = pick(is_st, t.is_dark, s.is_dark_surface);
    let ink = pick(!is_st && dk, accent_hi(t), t.accent);
    let (ha, aa) = match (is_st, dk) {
        (true, _) => (0.22, 0.32),
        (false, true) => (0.28, 0.34),
        _ => (0.20, 0.26),
    };
    let (bsz, isz, fsz, smul) = pick(is_st, (14.0, 9.5, 10.5, -5.0), (16.0, 10.5, 11.0, -6.0));
    let x = center_box().id(id).click_shrink().sq(bsz).rounded_full();
    let x = bg_states(x, t.accent.alpha(ha), t.accent.alpha(aa));
    let cl = |v: &mut V, _: &MDown, _: &mut W, cx: &mut Cx| v.clear_selection(cx);
    let clear = on_lmb_safe(x.child(icon_el(Ic::X, isz, ink)), cl, cx);
    let ba = pick(dk, pick(is_st, 0.42, 0.38), 0.28);
    let l = div().txt(fsz, FontWeight::SEMIBOLD, ink);
    let l = l.font_features(tabular_numerals()).whitespace_nowrap();
    let r = row_center().relative().top(px((1.0 - ps) * smul));
    let r = r.opacity(enter_exit_op(act, bp)).flex_shrink_0();
    let r = r.pill(t.accent.alpha(pick(dk, 0.22, 0.14)), t.accent.alpha(ba));
    let r = r.g(pick(is_st, 3.0, 4.0)).child(l.child(tx)).child(clear);
    let el = on_lmb_safe(r, |_, _, _, _| {}, cx);
    let el = if is_st {
        el.pl(px(7.5)).pr(px(3.5)).py(px(1.5))
    } else {
        el.h(px(24.0)).pl(px(9.0)).pr(px(5.0))
    };
    occlude_if(el, !act).into_any_element()
}

pub(crate) struct ChromeSpec {
    pub dims: (f64, f32, f32),
    pub counts: (usize, usize),
    pub fh_pair: (f32, f32),
    pub ids: (S, S),
    pub toast_bot: f32,
    pub chrome: bool,
}

pub(crate) fn drawer_chrome(
    v: &V,
    o: &Or,
    el: (El, El),
    sp: ChromeSpec,
    sc: &Sc,
    cx: &mut Cx,
) -> Div {
    let ((header, body_el), (t, s)) = (el, (&sc.tokens, &sc.surface));
    let ((ch, oh, ur), fhp) = (sp.dims, sp.fh_pair);
    // A regular drawer uses the existing title row for search. Only the station
    // has a permanent header with an additional filter row.
    let station_search = v
        .search
        .as_ref()
        .filter(|_| o.placement_mode == PM::Station);
    let (fp, fact) = (
        if o.placement_mode == PM::Station {
            v.overlays.val(OV_FILTER)
        } else {
            0.
        },
        station_search.is_some(),
    );
    let frow = station_search.map(|search| {
        let (p, c) = (pick(fact, fp.max(0.04), fp), fhp.1 <= 28.5);
        let dk = s.is_dark_surface;
        let (bg, bdr) = pick(dk, (w_a(0.08), w_a(0.14)), (w_a(0.72), sl_a(0.10)));
        let x = center_box().id(sp.ids.0).cursor_pointer();
        let x = x.sq(pick(c, 16.0, 18.0)).rounded_full();
        let x = bg_states(x, t.control_bg_hover, t.control_bg_active);
        let x = x.child(icon_el(Ic::X, pick(c, 10.0, 11.0), s.ink_muted));
        let close = on_lmb_safe(x, |v, _, w, cx| v.close_filter_bar(w, cx), cx);
        let n = div().flex_shrink_0().rounded_full().bg(t.active_pill);
        let n = n.pad_xy(pick(c, 5.0, 6.0), pick(c, 0.0, 1.0));
        let n = n.txt(pick(c, 10.0, 10.5), FontWeight::SEMIBOLD, t.accent);
        let ct = format!("{}/{}", sp.counts.0, sp.counts.1);
        let cnt = n.font_features(tabular_numerals()).child(ct);
        let b = row_center().w_full().h(px(fhp.1));
        let b = b.px(px(pick(c, 9.0, 10.0))).g(pick(c, 5.0, 6.0));
        let b = b.bdr(pick(c, 8.0, 9.0), bg, bdr);
        let b = b.child(icon_el(Ic::Search, pick(c, 12.0, 13.0), s.ink_muted));
        let inp = div()
            .flex1_min0()
            .child(plain_input(&search.input).text_color(s.ink));
        let mut b = b.child(inp);
        let width = v.aux.last_vp.width;
        if f32::from(width) > 360.0 {
            b = b.child(cnt);
        }
        let bar = on_lmb_safe(b.child(close), |_, _, _, _| {}, cx);
        let i = div().relative().top(px((1.0 - p) * -8.0)).w_full();
        let i = i.px(px(12.0)).pt(px(6.0)).pb(px(4.0)).child(bar);
        let r = div().relative().w_full().h(px(fhp.0 * p));
        let r = r.overflow_hidden().flex_shrink_0();
        occlude_if(r.opacity(enter_exit_op(fact, fp)).child(i), !fact)
    });
    let groups = if matches!(o.placement_mode, PM::Positioned | PM::Floating) {
        v.group_bar(sc, cx)
    } else {
        None
    };
    let fh = pick(
        groups.is_some(),
        28.0,
        pick(fact || fp > 0.01, fhp.0 * fp, 0.0),
    );
    let vp_h = v.scroll_vp_h(o, f64::from(oh), f64::from(fh));
    let sb = sp
        .chrome
        .then(|| render_scrollbar_overlay(v, o, (ch, vp_h), (s, t), cx))
        .flatten();
    let (tp, tact) = (v.overlays.val(OV_TOAST), v.toast_message.is_some());
    let msg = v
        .toast_message
        .as_deref()
        .or(v.overlays.last_toast_message.as_deref());
    let toast = msg.filter(|_| tact || tp > 0.01).map(|msg| {
        let p = pick(tact, tp.max(0.04), tp);
        let pill = toast_pill(t, msg.to_string());
        let mut h = div().id((sp.ids.1, uid(o.id))).relative().child(pill);
        if tact {
            h = h.on_hover(cx.listener(|v, e: &bool, _, cx| v.on_toast_hover(*e, cx)));
            if v.toast_is_zoom {
                let f = |v: &mut V, _: &MDown, w: &mut W, cx: &mut Cx| {
                    v.start_wheel_zoom(None, true, w, cx);
                };
                h = on_lmb_safe(h.cursor_pointer(), f, cx);
            } else if v.aux.activation.retry.is_some() {
                let retry = |v: &mut V, _: &MDown, w: &mut W, cx: &mut Cx| v.retry_launch(w, cx);
                h = on_lmb_safe(h.cursor_pointer(), retry, cx);
            }
        } else {
            h = h.child(div().abs_fill().occlude());
        }
        let d = div().abs_lr_b(0.0, 0.0, sp.toast_bot - (1.0 - p) * 10.0);
        d.opacity(enter_exit_op(tact, tp))
            .flex()
            .justify_center()
            .child(h)
    });
    let b = div().relative().flex_1().min_h_0().w_full();
    let b = b.px(px(7.0 * ur)).pt(px(4.0 * ur)).pb(px(10.0 * ur));
    let inner = div().rel_full().child(body_el).children(sb);
    let body = b.child(inner).children(toast);
    let st = div().rel_full().col_box().child(header);
    let mut st = st.children(frow).children(groups).child(body);
    if sp.chrome
        && let Some(g) = render_resize_grip(v, sc.radius, s, t)
    {
        st = st.child(g);
    }
    st
}

pub(crate) fn drawer_shell(spec: ShSpec, glass: Div, cx: &mut Cx) -> El {
    let (id, is_st, is_list, ptop, cur) = spec;
    let sc = cx.listener(|v, ev: &ScrollEvent, w, cx| v.on_expanded_scroll(ev, w, cx));
    let hov = cx.listener(move |v, h: &bool, w, cx| v.on_drawer_hover(is_st, *h, w, cx));
    let mv = cx.listener(|v, ev: &MMove, w, cx| {
        let e = v.hit_resize_edge(ev.position, w, cx);
        v.on_expanded_mouse_move(ev, e, w, cx);
    });
    let dn = cx.listener(move |v, ev: &MDown, w, cx| {
        let e = v.hit_resize_edge(ev.position, w, cx);
        if !e.is_empty() {
            if is_st {
                cx.stop_propagation();
            }
            v.start_canvas_resize(e, is_list, ptop, w, cx);
        }
    });
    let sh = div().id(id).rel_full().bg(b_a(0.005)).cursor(cur);
    let sh = sh.on_hover(hov).on_mouse_move(mv);
    let sh = sh.on_mouse_down(MouseButton::Left, dn);
    let sh = on_lmb_up(sh, |v, ev, w, cx| v.on_expanded_mouse_up(ev, w, cx), cx);
    sh.child(glass.on_scroll(sc)).into_any_element()
}

pub(crate) fn empty_drawer(
    m: (S, bool, Ic),
    it: (I18n, &Tk),
    vp: BoundsSlot,
    indexing: bool,
    cx: &mut Cx,
) -> El {
    let ((id, filt, icon), (i, t)) = (m, it);
    let el = bind_rmb(center_box().id(id).size_full(), false, cx);
    let el = if filt || indexing {
        el.child(empty_state(
            t,
            Ic::Search,
            i.get(if indexing {
                "SearchIndexing"
            } else {
                "SearchNoResults"
            }),
            None::<&str>,
        ))
    } else {
        let hover = t.control_bg_hover;
        let action = row_center()
            .id("empty-add-files")
            .cursor_pointer()
            .r(8.)
            .g(4.)
            .bg(t.active_pill)
            .pad_xy(10., 6.)
            .txt(12., FontWeight::MEDIUM, t.accent)
            .child(icon_el(Ic::Plus, 14., t.accent))
            .child(i.get("DrawerAddFiles").to_string())
            .hover(move |d| d.bg(hover))
            .on_click(cx.listener(|v, _, w, cx| v.pick_import("ContextAddFile", true, w, cx)));
        el.child(
            div()
                .col_box()
                .items_center()
                .g(10.)
                .child(empty_state(t, icon, i.get("DrawerEmptyHint"), None::<&str>))
                .child(action),
        )
    };
    el.on_prepaint(move |b, _, _| *vp.borrow_mut() = b)
        .into_any_element()
}

// ── Compact tile entry (`GlassTile` / `NativeDesktop` / `FluentFolder`) ────────────────────

pub(crate) fn compact_tile_size_dip(s: f32) -> f32 {
    (39.0 * s).clamp(40.0, 128.0)
}
pub(crate) fn compact_tile_corner_radius_dip(sz: f32, style: CVS, radius: f32) -> f32 {
    match style {
        CVS::GlassTile => (radius * 0.84).min(sz * 0.5).min(21.0),
        CVS::NativeDesktop => (sz * 0.22).clamp(8.0, 20.0),
        CVS::FluentFolder => (sz * 0.20).clamp(8.0, 20.0),
    }
}

#[derive(Debug, Clone)]
pub struct CompactMotionState {
    pub wobble: LiquidSpring2D,
    pub press: LiquidSpring1D,
    pub parallax: LiquidSpring2D,
    pub badge_pop: LiquidSpring1D,
    pub hover_bloom: LiquidSpring1D,
}

impl Default for CompactMotionState {
    fn default() -> Self {
        Self {
            wobble: LiquidSpring2D::new(1., 1., SpringParams::new(31., 0.79)),
            press: LiquidSpring1D::new(0.0, SpringParams::new(42., 0.84)),
            parallax: LiquidSpring2D::new(0.0, 0.0, SETTLE_SPRING),
            badge_pop: LiquidSpring1D::new(0.0, SpringParams::new(22.0, 0.62)),
            hover_bloom: LiquidSpring1D::new(0.0, QUICK_UI_SPRING),
        }
    }
}

impl CompactMotionState {
    pub fn set_hovered(&mut self, hov: bool, style: CVS, red: bool) {
        let s = pick(
            !hov || red,
            1.0,
            pick(style == CVS::GlassTile, 1.022, 1.015),
        );
        set_sp(&mut self.hover_bloom, pick(hov, 1.0, 0.0), None, red);
        if red {
            self.wobble.snap(s, s);
            self.parallax.snap(0.0, 0.0);
            self.press.snap(0.0);
        } else {
            self.wobble.set_target(s, s);
            if !hov {
                self.parallax.set_target(0.0, 0.0);
            }
        }
    }
    pub fn set_pressed(&mut self, pressed: bool, red: bool) {
        set_sp(&mut self.press, pick(pressed && !red, 1.0, 0.0), None, red);
    }
    pub fn set_pointer_parallax_norm(&mut self, nx: f32, ny: f32, sf: f32, red: bool) {
        if red {
            self.parallax.snap(0.0, 0.0);
            return;
        }
        let tx = ((nx.clamp(0.0, 1.0) - 0.5) * 4.0).clamp(-2.0, 2.0);
        let ty = ((ny.clamp(0.0, 1.0) - 0.5) * 4.0).clamp(-2.0, 2.0);
        if !within_dpi_deadband_2d(self.parallax.target(), (tx, ty), sf) {
            self.parallax.set_target(tx, ty);
        }
    }
    pub fn sync_selected_badge(&mut self, sel: bool, red: bool) {
        let t = pick(sel, 1.0, 0.0);
        if (self.badge_pop.target() - t).abs() > 1e-4 {
            set_sp(&mut self.badge_pop, t, None, red);
        }
    }
    pub fn is_settled(&self) -> bool {
        self.wobble.is_settled()
            && self.press.is_settled()
            && self.parallax.is_settled()
            && self.badge_pop.is_settled()
            && self.hover_bloom.is_settled()
    }
    pub fn step(&mut self, dt: f32, sf: f32, red: bool) -> bool {
        if red {
            self.wobble.snap(1.0, 1.0);
            self.parallax.snap(0.0, 0.0);
            self.press.snap(0.0);
        }
        if self.is_settled() {
            return false;
        }
        self.wobble.step(dt);
        let _ = step_sp2d(&mut self.parallax, dt, sf, 0.05, red);
        let _ = step_sp(&mut self.press, dt, red)
            | step_sp(&mut self.badge_pop, dt, red)
            | step_sp(&mut self.hover_bloom, dt, red);
        !self.is_settled()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompactGridCellPlan {
    Item(usize),
    Overflow(usize),
    Empty,
}

pub(crate) fn plan_compact_2x2_slots(total: usize) -> [CompactGridCellPlan; 4] {
    std::array::from_fn(|i| match (total > 4 && i == 3, i < total) {
        (true, _) => CompactGridCellPlan::Overflow(total - 3),
        (false, true) => CompactGridCellPlan::Item(i),
        _ => CompactGridCellPlan::Empty,
    })
}

#[derive(Clone)]
pub enum PreviewSlot {
    Leaf(
        Option<Arc<RenderImage>>,
        WK,
        Option<DocPreviewMeta>,
        bool,
        bool,
    ),
    NestedOrganizer(Vec<LeafPreviewCell>),
    OverflowBadge(usize),
}

#[derive(Clone)]
pub struct LeafPreviewCell(pub Option<Arc<RenderImage>>, pub WK);

pub fn collect_preview_slots(c: &AppController, id: Uuid) -> Vec<PreviewSlot> {
    let Some(sn) = c.folder_snapshot(id).filter(|s| !s.items.is_empty()) else {
        return Vec::new();
    };
    let map_slot = |cell| match cell {
        CompactGridCellPlan::Item(i) => sn.items.get(i).map(|it| {
            if it.kind == WK::Organizer
                && let Some(cid) = it.organizer_id
            {
                return PreviewSlot::NestedOrganizer(collect_nested(c, cid));
            }
            let q = c.file_quick_meta(&it.full_path);
            let ri = c.cached_icon(&it.full_path);
            let dm = c.doc_preview_meta(&it.full_path).cloned();
            let ras = q.is_some_and(|m| m.is_raster_image);
            PreviewSlot::Leaf(ri, it.kind, dm, ras, is_svg_item(it, q))
        }),
        CompactGridCellPlan::Overflow(rem) => Some(PreviewSlot::OverflowBadge(rem)),
        CompactGridCellPlan::Empty => None,
    };
    plan_compact_2x2_slots(sn.items.len())
        .into_iter()
        .filter_map(map_slot)
        .collect()
}

fn fill_2x2(mut host: Div, gap: f32, mut cell: impl FnMut(usize) -> El) -> Div {
    for r in 0..2 {
        let row = div().row_box().g(gap);
        host = host.child(row.child(cell(r * 2)).child(cell(r * 2 + 1)));
    }
    host
}

pub fn render_nested_mini_card(t: &Tk, s: &Surf, ch: &[LeafPreviewCell], sz: f32, r: f32) -> Div {
    let pad = (sz * 0.12).clamp(1.5, 4.5);
    let gap = (sz * 0.09).clamp(1.0, 3.5);
    let sub = ((sz - pad * 2.0 - gap) * 0.5).max(3.0);
    let bg = if s.background.a > 0.12 {
        s.background.alpha((s.background.a + 0.12).min(0.88))
    } else {
        let d = rgba_u8(28, 32, 43, 0.72);
        pick(s.is_dark_surface, d, rgba_u8(248, 250, 252, 0.78))
    };
    let card = col_center().relative().sq(sz).bdr(r, bg, s.border);
    let card = card.pad(pad).g(gap);
    if ch.is_empty() {
        let ic = icon_el(Ic::LayoutGrid, (sz * 0.50).max(8.0), t.accent);
        return card.child(ic);
    }
    fill_2x2(card, gap, |i| match ch.get(i) {
        Some(LeafPreviewCell(ri, kind)) => {
            let cr = (sub * 0.22).max(1.5);
            if let Some(im_r) = ri {
                let im = img(Arc::clone(im_r)).size_full();
                let bx = div().sq(sub).r(cr).overflow_hidden();
                bx.child(im.object_fit(ObjectFit::Contain))
                    .into_any_element()
            } else {
                let fb = fallback_kind_icon(*kind, t.accent, (sub * 0.72).max(5.0));
                let bx = center_box().sq(sub).r(cr).bg(t.active_pill);
                bx.child(fb).into_any_element()
            }
        }
        None => div().sq(sub).into_any_element(),
    })
}

pub(crate) fn resolve_compact_tile_border(t: &Tk, s: &Surf, sel: bool, bl: f32) -> Hsla {
    let bl = bl.clamp(0.0, 1.0);
    if sel {
        return t.accent;
    }
    if bl <= 0.001 || (s.is_dark_surface && s.border.a == 0.0) {
        return s.border;
    }
    if s.is_dark_surface {
        let lift = pick(s.mode == TBM::Solid, 0.06, 0.08);
        w_a((s.border.a + lift * bl).min(0.18))
    } else {
        sl_a((s.border.a + 0.06 * bl).clamp(0.10, 0.18))
    }
}

pub(crate) fn resolve_compact_tile_bg(s: &Surf, has_acrylic: bool, bl: f32) -> Hsla {
    let (dk, bl) = (s.is_dark_surface, bl.clamp(0.0, 1.0));
    if s.mode == TBM::Solid {
        let lift = pick(dk, w_a(1.0), b_a(1.0));
        let base = pick(
            bl > 0.001,
            mix_premultiplied_srgb(s.background, lift, 0.04 * bl),
            s.background,
        );
        base.alpha(s.background.a)
    } else if has_acrylic || s.mode == TBM::Glass {
        s.background.alpha((s.background.a + 0.06 * bl).min(1.0))
    } else if s.background.a < 0.08 {
        let c = pick(dk, (22, 26, 36, 0.78), (248, 250, 252, 0.80));
        rgba_u8(c.0, c.1, c.2, c.3 + bl * 0.08)
    } else {
        let a = s.background.a.max(pick(dk, 0.78, 0.76)) + 0.10 * bl;
        s.background.alpha(a.min(0.96))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CompactLabelPalette {
    pub bg: Hsla,
    pub border: Hsla,
    pub ink: Hsla,
}

pub(crate) fn resolve_compact_label_palette(
    s: CVS,
    m: TBM,
    dk: bool,
    text_color: OrganizerTextColor,
) -> CompactLabelPalette {
    let (bg, border, ink) = match text_color {
        OrganizerTextColor::White => {
            let bg = if s == CVS::NativeDesktop || m == TBM::FullyTransparent {
                sl_a(0.68)
            } else {
                rgba_u8(24, 24, 27, 0.88)
            };
            (bg, b_a(0.0), hex_rgb(0xF8FAFC))
        }
        OrganizerTextColor::Black => (w_a(0.84), sl_a(0.10), hex_rgb(0x111827)),
        OrganizerTextColor::Auto => {
            if s == CVS::NativeDesktop || m == TBM::FullyTransparent {
                (sl_a(0.68), b_a(0.0), w_a(0.96))
            } else if dk {
                (
                    rgba_u8(24, 24, 27, 0.88),
                    b_a(0.0),
                    rgba_u8(248, 250, 252, 0.96),
                )
            } else {
                (w_a(0.84), sl_a(0.10), hex_rgb(0x0F172A))
            }
        }
    };
    CompactLabelPalette { bg, border, ink }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CompactGridCellPlan::{Empty, Item, Overflow};
    use proptest::prelude::*;

    #[test]
    fn drawer_motion_reduced_keeps_tile_and_pointer_stationary() {
        let mut tile = CompactMotionState::default();
        tile.set_hovered(true, CVS::GlassTile, true);
        tile.set_pressed(true, true);
        tile.set_pointer_parallax_norm(1.0, 0.0, 2.0, true);
        assert_eq!(tile.parallax.value(), (0.0, 0.0));
        assert_eq!(tile.wobble.value(), (1.0, 1.0));
        assert_eq!(tile.press.value(), 0.0);
        assert!(tile.is_settled());
        assert!(tile.hover_bloom.value() > 0.0);
    }

    proptest! {
        #[test]
        fn prop_compact_2x2_slots_exact_partition_and_conservation(total in 0usize..10_000) {
            let plan = plan_compact_2x2_slots(total);
            if total == 0 {
                prop_assert_eq!(plan, [Empty, Empty, Empty, Empty]);
            } else if total <= 4 {
                for (i, cell) in plan.iter().enumerate() {
                    prop_assert_eq!(*cell, if i < total { Item(i) } else { Empty });
                }
            } else {
                prop_assert_eq!(plan, [Item(0), Item(1), Item(2), Overflow(total - 3)]);
                let represented = 3 + match plan[3] { Overflow(r) => r, _ => 0 };
                prop_assert_eq!(represented, total);
            }
        }

        #[test]
        fn prop_compact_motion_converges_to_rest_without_nan(
            nx in -1.0_f32..2.0, ny in -1.0_f32..2.0,
            hov in any::<bool>(), press in any::<bool>(), sel in any::<bool>(),
        ) {
            let mut m = CompactMotionState::default();
            m.set_hovered(hov, CVS::GlassTile, false);
            m.set_pressed(press, false);
            m.set_pointer_parallax_norm(nx, ny, 1.25, false);
            m.sync_selected_badge(sel, false);
            let settled = (0..400).any(|_| !m.step(1.0 / 60.0, 1.25, false));
            prop_assert!(settled && m.is_settled());
            prop_assert!(m.wobble.value().0.is_finite() && m.parallax.value().0.is_finite());
        }
    }

    #[test]
    fn compact_palette_and_icon_kinds_work() {
        let auto = OrganizerTextColor::Auto;
        let p_nat = resolve_compact_label_palette(CVS::NativeDesktop, TBM::Glass, false, auto);
        let p_tr =
            resolve_compact_label_palette(CVS::GlassTile, TBM::FullyTransparent, false, auto);
        assert_eq!(p_nat, p_tr);
        let p_lt = resolve_compact_label_palette(CVS::GlassTile, TBM::Glass, false, auto);
        let p_dk = resolve_compact_label_palette(CVS::GlassTile, TBM::Glass, true, auto);
        let p_dk_s = resolve_compact_label_palette(CVS::GlassTile, TBM::Solid, true, auto);
        assert!(p_lt.bg.l > 0.8 && p_dk.bg.l < 0.2);
        assert!(p_dk.border.a == 0.0 && p_dk_s.border.a == 0.0 && p_nat.border.a == 0.0);
        let p_forced_w = resolve_compact_label_palette(
            CVS::GlassTile,
            TBM::Glass,
            false,
            OrganizerTextColor::White,
        );
        let p_forced_b = resolve_compact_label_palette(
            CVS::GlassTile,
            TBM::Glass,
            true,
            OrganizerTextColor::Black,
        );
        assert_eq!(p_forced_w.ink, hex_rgb(0xF8FAFC));
        assert!(p_forced_w.bg.l < 0.2);
        assert_eq!(p_forced_b.ink, hex_rgb(0x111827));
        assert!(p_forced_b.bg.l > 0.8);
        let lt_tok = Tk::light();
        let tv = tuckpane_core::models::ThemeValues {
            solid_color_mode: true,
            solid_opacity: 1.0,
            ..tuckpane_core::models::ThemeValues::new_glass(0xFF2F_2D2D, 0.35, 1.0)
        };
        let sf = resolve_organizer_surface(tv, false, false);
        assert!(resolve_compact_tile_border(&lt_tok, &sf, false, 0.0).a == 0.0);
        for material in [
            tv,
            tuckpane_core::models::ThemeValues::new_glass(0xFF2F_2D2D, 0.97, 2.0),
        ] {
            let surface = resolve_organizer_surface(material, false, false);
            assert_eq!(
                resolve_compact_tile_border(&lt_tok, &surface, false, 1.0).a,
                0.0
            );
            assert_eq!(
                resolve_compact_tile_border(&lt_tok, &surface, true, 1.0),
                lt_tok.accent
            );
        }
        assert!((resolve_compact_tile_bg(&sf, false, 0.0).a - 1.0).abs() < 1e-4);
        assert!((resolve_compact_tile_bg(&sf, false, 1.0).a - 1.0).abs() < 1e-4);
        let mk = |p: &str| WI {
            name: p.into(),
            full_path: format!(r"C:\工作\{p}"),
            relative_name: p.into(),
            kind: WK::File,
            note_id: None,
            organizer_id: None,
        };
        assert!(!is_svg_item(&mk("计划书.txt"), None) && !is_svg_item(&mk("测试计划"), None));
        assert!(is_svg_item(&mk("设计图.SVG"), None) && !is_svg_item(&mk(""), None));
    }
}
