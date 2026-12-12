//! Reusable **A+B Adaptive Dual Theme** UI primitives & shared layout helpers
//! used across Console, Organizer, Dock, Dialogs, and Productivity windows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, LineCap, LineJoin, ObjectFit, ParentElement as _, PathBuilder, PathStyle, Pixels,
    RenderImage, SharedString, StatefulInteractiveElement, StrokeOptions, Styled, StyledImage as _,
    Window, canvas, div, img, point, prelude::FluentBuilder as _, px, relative,
};
use tuckpane_core::models::{NoteTheme, ThemeBackgroundMode, WidgetItemKind};
use tuckpane_win32::display::PhysicalRect;

use crate::controller::{CachedMonitorBackdrop, DocPreviewMeta};
use crate::theme::{
    ResolvedSurfaceColors, TuckPaneThemeTokens, argb_to_hsla, composite_over_opaque, hex_rgb,
    resolve_note_palette, rgba_u8, tabular_numerals, unpack_argb_rgb,
};

macro_rules! crate_fns {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty { $body:expr })*) => {
        $(pub(crate) fn $name($($arg: $ty),*) -> $ret { $body })*
    };
}

pub(crate) fn pick<T>(cond: bool, a: T, b: T) -> T {
    if cond { a } else { b }
}
pub(crate) fn any<E: IntoElement>(el: E) -> AnyElement {
    el.into_any_element()
}
crate_fns! {
    shadow_box(color: Hsla, dy: f32, blur: f32) -> BoxShadow {
        BoxShadow { color, offset: point(px(0.0), px(dy)), blur_radius: px(blur), spread_radius: px(0.0), inset: false }
    }
    box_shadow(color: Hsla, dy: f32, blur: f32, inset: bool) -> Vec<BoxShadow> {
        vec![BoxShadow { color, offset: point(px(0.0), px(dy)), blur_radius: px(blur), spread_radius: px(0.0), inset }]
    }
    row(gap: f32) -> Div { div().flex().flex_row().items_center().when(gap > 0.0, |d| d.gap(px(gap))) }
    row_b(gap: f32) -> Div { row(gap).justify_between() }
    col(gap: f32) -> Div { div().flex().flex_col().when(gap > 0.0, |d| d.gap(px(gap))) }
    card_row(r: f32, bg: Hsla, bd: Hsla, g: f32) -> Div { row(g).r(r).fill_bdr(bg, bd) }
    card_col(r: f32, bg: Hsla, bd: Hsla, g: f32) -> Div { col(g).r(r).fill_bdr(bg, bd) }
    cbox(w: f32, h: f32, r: f32) -> Div { div().box_r(w, h, r).center_flex() }
    box_el(w: f32, h: f32, r: f32, bg: Hsla) -> Div { div().box_r(w, h, r).bg(bg) }
    icon_px(ic: IconName, sz: f32, fg: Hsla) -> Icon { Icon::new(ic).size(px(sz)).text_color(fg) }
    icon_tile(sz: f32, r: f32, bg: Hsla, ic: IconName, isz: f32, fg: Hsla) -> Div {
        box_el(sz, sz, r, bg).center_flex().child(icon_px(ic, isz, fg))
    }
    round_pill(w: f32, h: f32, bg: Hsla) -> Div { div().wh(w, h).rounded_full().bg(bg) }
}
pub(crate) fn txt(sz: f32, fg: Hsla, s: impl Into<SharedString>) -> Div {
    div().fg_sz(sz, fg).child(s.into())
}
pub(crate) fn txt_m(sz: f32, fg: Hsla, s: impl Into<SharedString>) -> Div {
    txt(sz, fg, s).font_weight(FontWeight::MEDIUM)
}
pub(crate) fn txt_sb(sz: f32, fg: Hsla, s: impl Into<SharedString>) -> Div {
    txt(sz, fg, s).font_weight(FontWeight::SEMIBOLD)
}

macro_rules! ui_ext_trait {
    ($($name:ident($($arg:ident : $ty:ty),*) { |$s:ident| $body:expr })*) => {
        pub(crate) trait UiExt: Styled + Sized {
            $(fn $name(self, $($arg: $ty),*) -> Self { let $s = self; $body })*
            fn opt_child(self, ch: Option<impl IntoElement>) -> Self where Self: gpui_kit::ParentElement {
                if let Some(c) = ch { self.child(c) } else { self }
            }
            fn ch2(self, a: impl IntoElement, b: impl IntoElement) -> Self where Self: gpui_kit::ParentElement {
                self.child(a).child(b)
            }
        }
        impl<T: Styled + Sized> UiExt for T {}
    };
}
ui_ext_trait! {
    r(v: f32) { |s| s.rounded(px(v)) }
    p_(v: f32) { |s| s.p(px(v)) }
    w_(v: f32) { |s| s.w(px(v)) }
    h_(v: f32) { |s| s.h(px(v)) }
    ts(v: f32) { |s| s.text_size(px(v)) }
    pad(x: f32, y: f32) { |s| s.px(px(x)).py(px(y)) }
    pad_r(x: f32, y: f32, r: f32) { |s| s.px(px(x)).py(px(y)).rounded(px(r)) }
    h_pad_r(h: f32, x: f32, r: f32) { |s| s.h(px(h)).px(px(x)).rounded(px(r)) }
    wh(w: f32, h: f32) { |s| s.w(px(w)).h(px(h)) }
    box_r(w: f32, h: f32, r: f32) { |s| s.w(px(w)).h(px(h)).rounded(px(r)) }
    bd(c: Hsla) { |s| s.border_1().border_color(c) }
    fill_bdr(bg: Hsla, bdr: Hsla) { |s| s.bg(bg).border_1().border_color(bdr) }
    fg_sz(sz: f32, fg: Hsla) { |s| s.text_size(px(sz)).text_color(fg) }
    txt(sz: f32, w: FontWeight, fg: Hsla) { |s| s.text_size(px(sz)).font_weight(w).text_color(fg) }
    grow() { |s| s.flex_1().min_w_0() }
    grow_y() { |s| s.flex_1().min_h_0() }
    grow_clip() { |s| s.flex_1().min_w_0().overflow_hidden() }
    col_fill() { |s| s.flex_1().min_h_0().w_full() }
    tab_nums() { |s| s.font_features(tabular_numerals()) }
    center_flex() { |s| s.flex().items_center().justify_center() }
    pill(x: f32, y: f32, bg: Hsla) { |s| s.px(px(x)).py(px(y)).rounded_full().bg(bg) }
    fw(b: bool) { |s| s.font_weight(pick(b, FontWeight::SEMIBOLD, FontWeight::MEDIUM)) }
}

pub(crate) trait DivExt: Styled + StatefulInteractiveElement + Sized {
    fn states_fg(self, h: Hsla, a: Hsla, fg: Hsla) -> Self {
        self.hover(move |s| s.bg(h).text_color(fg))
            .active(move |s| s.bg(a).text_color(fg))
    }
    fn states_bdr(self, h: Hsla, a: Hsla, b: Hsla) -> Self {
        self.hover(move |s| s.bg(h).border_color(b))
            .active(move |s| s.bg(a).border_color(b))
    }
    fn states_full(self, h: Hsla, a: Hsla, b: Hsla, fg: Hsla) -> Self {
        self.hover(move |s| s.bg(h).border_color(b).text_color(fg))
            .active(move |s| s.bg(a).border_color(b).text_color(fg))
    }
}
impl<T: Styled + StatefulInteractiveElement + Sized> DivExt for T {}

#[derive(Clone, Default)]
pub struct MeasuredRectSlot {
    rects: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    container: Rc<RefCell<Option<Bounds<Pixels>>>>,
}
impl MeasuredRectSlot {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn rects(&self) -> Rc<RefCell<HashMap<usize, Bounds<Pixels>>>> {
        Rc::clone(&self.rects)
    }
    pub fn set(&self, key: usize, bounds: Bounds<Pixels>) {
        self.rects.borrow_mut().insert(key, bounds);
    }
    pub fn set_container(&self, bounds: Bounds<Pixels>) {
        *self.container.borrow_mut() = Some(bounds);
    }
    pub fn get_local_f32(&self, key: usize) -> Option<(f32, f32, f32, f32)> {
        let (it, c) = (
            self.rects.borrow().get(&key).copied()?,
            (*self.container.borrow())?,
        );
        let (x, y) = (
            f32::from(it.origin.x - c.origin.x),
            f32::from(it.origin.y - c.origin.y),
        );
        Some((x, y, f32::from(it.size.width), f32::from(it.size.height)))
    }
    pub fn clear(&self) {
        self.rects.borrow_mut().clear();
        *self.container.borrow_mut() = None;
    }
}

/// The blurred wallpaper is opaque. Paint the tint as the rounded base and
/// let only the remaining fraction of the wallpaper through. Painting a rounded
/// tint *inside* the wallpaper clip would square its coverage at the corners.
pub(crate) fn glass_panel_frame(
    sf: &ResolvedSurfaceColors,
    radius: f32,
    content: impl IntoElement,
    backdrop: impl FnOnce() -> Option<Div>,
) -> Div {
    let radius = radius.max(0.0);
    let tint = sf.background;
    let frame = div()
        .relative()
        .size_full()
        .overflow_hidden()
        .r(radius)
        .bd(sf.border)
        .when_some(sf.edge_glow, |d, g| {
            d.shadow(box_shadow(g, 0.0, 14.0, true))
        })
        .child(content);
    if sf.mode == ThemeBackgroundMode::Glass
        && sf.blur_strength > 0.01
        && tint.a < 1.0
        && let Some(photo) = backdrop()
    {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .r(radius)
            .when(tint.a > 0.0, |d| d.bg(tint.alpha(1.0)))
            .child(photo.opacity(1.0 - tint.a))
            .child(frame)
    } else {
        frame.bg(tint)
    }
}

macro_rules! widget_fns {
    ($($item:item)*) => { $($item)* };
}
widget_fns! {
    pub fn measure_bounds_on_prepaint(slot: &MeasuredRectSlot, key: usize) -> AnyElement {
        let rects = slot.rects();
        any(canvas(move |b, _, _| { rects.borrow_mut().insert(key, b); }, |_, _, _, _| {}).absolute().inset_0())
    }
    pub fn measure_container_on_prepaint(slot: &MeasuredRectSlot) -> AnyElement {
        let c = Rc::clone(&slot.container);
        any(canvas(move |b, _, _| { *c.borrow_mut() = Some(b); }, |_, _, _, _| {}).absolute().inset_0())
    }
    pub fn bold_reserved_label(text: impl Into<SharedString>, normal: FontWeight, bold: FontWeight, is_bold: bool) -> Div {
        bold_reserved_inner(text.into(), normal, bold, is_bold, true)
    }
    pub fn bold_reserved_label_start(text: impl Into<SharedString>, normal: FontWeight, bold: FontWeight, is_bold: bool) -> Div {
        bold_reserved_inner(text.into(), normal, bold, is_bold, false)
    }
    fn bold_reserved_inner(label: SharedString, normal: FontWeight, bold: FontWeight, is_bold: bool, center: bool) -> Div {
        let align = |d: Div| if center { d.justify_center() } else { d.justify_start() };
        let ov = align(div().absolute().inset_0().flex().items_center()).whitespace_nowrap().font_weight(pick(is_bold, bold, normal));
        let sp = div().invisible().whitespace_nowrap().font_weight(bold);
        align(div().relative().flex().items_center()).ch2(sp.child(label.clone()), ov.child(label))
    }
    pub fn bento_card(t: &TuckPaneThemeTokens, title: Option<impl Into<SharedString>>,
        sub: Option<impl Into<SharedString>>, content: impl IntoElement) -> Div {
        let sh = box_shadow(rgba_u8(15, 23, 42, 0.04), 1.0, 4.0, false);
        let card = card_col(14.0, t.card, t.border, 12.0).p_(16.0).when(!t.is_dark, |d| d.shadow(sh));
        let hdr = (title.is_some() || sub.is_some()).then(|| {
            col(2.0).opt_child(title.map(|s| txt_sb(14.0, t.ink_primary, s))).opt_child(sub.map(|s| txt(12.0, t.ink_secondary, s)))
        });
        card.opt_child(hdr).child(content)
    }
    pub fn setting_row(t: &TuckPaneThemeTokens, title: impl Into<SharedString>,
        desc: Option<impl Into<SharedString>>, ctrl: impl IntoElement) -> Div {
        let l = col(2.0).grow().child(txt_m(13.0, t.ink_primary, title)).opt_child(desc.map(|d| txt(12.0, t.ink_secondary, d)));
        row_b(16.0).py(px(6.0)).ch2(l, row(8.0).child(ctrl))
    }
    pub fn card_divider(t: &TuckPaneThemeTokens) -> Div { div().w_full().h_(1.0).bg(t.border_subtle) }
    pub fn compute_monitor_backdrop_placement(mon: PhysicalRect, win: PhysicalRect, scale: f32, card_x: f32, card_y: f32)
        -> MonitorBackdropPlacement {
        let s = pick(scale.is_finite() && scale > 0.0, scale, 1.0);
        MonitorBackdropPlacement {
            offset_x_dip: (mon.left - win.left) as f32 / s - card_x, offset_y_dip: (mon.top - win.top) as f32 / s - card_y,
            width_dip: (mon.width().max(1) as f32) / s, height_dip: (mon.height().max(1) as f32) / s,
        }
    }
    pub fn render_monitor_backdrop_layer(bd: &CachedMonitorBackdrop, win: PhysicalRect, scale: f32, cx: f32, cy: f32) -> Div {
        let p = compute_monitor_backdrop_placement(bd.monitor_rect_phys, win, scale, cx, cy);
        let photo = img(Arc::clone(&bd.image)).wh(p.width_dip, p.height_dip).object_fit(ObjectFit::Fill);
        div().absolute().left(px(p.offset_x_dip)).top(px(p.offset_y_dip)).wh(p.width_dip, p.height_dip).child(photo)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn glass_surface_card(sf: &ResolvedSurfaceColors, radius_px: f32, bd: Option<&CachedMonitorBackdrop>,
        win: Option<PhysicalRect>, scale: f32, cx: f32, cy: f32, content: impl IntoElement) -> Div {
        glass_panel_frame(sf, radius_px, content, || {
            Some(render_monitor_backdrop_layer(bd?, win?, scale, cx, cy))
        })
    }
    pub fn fallback_kind_icon(kind: WidgetItemKind, color: Hsla, size_px: f32) -> AnyElement {
        let name = match kind {
            WidgetItemKind::Folder => IconName::Folder, WidgetItemKind::Shortcut => IconName::ExternalLink,
            WidgetItemKind::InternetShortcut => IconName::Globe,
            WidgetItemKind::PortableNote | WidgetItemKind::Note => IconName::StickyNote,
            WidgetItemKind::PortableTodo => IconName::ListTodo,
            WidgetItemKind::Organizer => IconName::LayoutGrid, WidgetItemKind::File => IconName::File,
        };
        any(icon_px(name, size_px, color))
    }
    pub fn status_pill(t: &TuckPaneThemeTokens, variant: StatusPillVariant, text: impl Into<SharedString>) -> Div {
        let (bg, fg) = match variant {
            StatusPillVariant::Neutral => (t.hover_bg, t.ink_secondary), StatusPillVariant::Accent => (t.active_pill, t.accent),
            StatusPillVariant::Success => (t.success_bg, t.success), StatusPillVariant::Warning => (t.warning_bg, t.warning),
            StatusPillVariant::Danger => (t.danger_bg, t.danger),
        };
        txt_m(11.5, fg, text).pill(8.0, 2.0, bg).tab_nums()
    }
    pub fn toast_pill(t: &TuckPaneThemeTokens, text: impl Into<SharedString>) -> Div {
        txt_m(12.5, t.ink_primary, text).pill(14.0, 7.0, t.elevated).bd(t.border).tab_nums().shadow(box_shadow(t.shadow, 4.0, 16.0, false))
    }
    pub fn empty_state(t: &TuckPaneThemeTokens, ic: IconName, title: impl Into<SharedString>, sub: Option<impl Into<SharedString>>) -> Div {
        let badge = cbox(40.0, 40.0, 20.0).bg(t.active_pill).child(icon_px(ic, 20.0, t.accent));
        col(8.0).center_flex().p_(24.0).ch2(badge, txt_sb(13.5, t.ink_primary, title)).opt_child(sub.map(|s| txt(12.0, t.ink_secondary, s)))
    }
    fn card_shadow(sz: f32, dk: bool, da: f32, la: f32) -> Vec<BoxShadow> {
        box_shadow(rgba_u8(0, 0, 0, pick(dk, da, la)), (sz * 0.035).clamp(1.0, 2.5), (sz * 0.10).clamp(2.5, 6.0), false)
    }
    fn icon_card_shell(sz: f32, bg: Hsla, bd: Hsla, dk: bool, da: f32, la: f32) -> Div {
        col(0.0).box_r((sz * 0.84).max(11.0), (sz * 0.92).max(12.0), (sz * 0.16).clamp(3.0, 9.0))
            .overflow_hidden().fill_bdr(bg, bd).shadow(card_shadow(sz, dk, da, la))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPillVariant {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorBackdropPlacement {
    pub offset_x_dip: f32,
    pub offset_y_dip: f32,
    pub width_dip: f32,
    pub height_dip: f32,
}

pub fn color_swatch_row<F: Fn(u32, &mut Window, &mut App) + 'static>(
    id: impl Into<ElementId>,
    t: &TuckPaneThemeTokens,
    swatches_argb: &[u32],
    selected_argb: u32,
    on_select: F,
) -> Div {
    let (cb, base_id, sel_rgb) = (Arc::new(on_select), id.into(), selected_argb & 0x00FF_FFFF);
    let rim = pick(
        t.is_dark,
        rgba_u8(255, 255, 255, 0.16),
        rgba_u8(15, 23, 42, 0.14),
    );
    let (acc, ah, aa) = (t.accent, t.accent_hover, t.accent_active);
    let hr = t.ink_muted.alpha(pick(t.is_dark, 0.55, 0.45));
    let (hbg, abg) = (t.control_bg_hover, t.control_bg_active);
    let mut r = row(8.0).flex_wrap();
    for (idx, &argb) in swatches_argb.iter().enumerate() {
        let (is_sel, cb) = ((argb & 0x00FF_FFFF) == sel_rgb, Arc::clone(&cb));
        let (cr, cg, cbl) = unpack_argb_rgb(argb);
        let lum = (0.2126 * cr as f32 + 0.7152 * cg as f32 + 0.0722 * cbl as f32) / 255.0;
        let chk = pick(lum >= 0.56, hex_rgb(0x111827), hex_rgb(0xFFFFFF));
        let dot = cbox(26.0, 26.0, 13.0).fill_bdr(argb_to_hsla(argb | 0xFF00_0000), rim);
        let dot = dot.when(is_sel, |d| d.child(icon_px(IconName::Check, 13.0, chk)));
        let sid = ElementId::Name(format!("{base_id:?}-swatch-{idx}").into());
        let b = cbox(34.0, 34.0, 17.0)
            .id(sid)
            .cursor_pointer()
            .border_2()
            .p_(2.0);
        let b = b.border_color(pick(is_sel, acc, gpui_kit::transparent_black()));
        let b = b.hover(move |s| {
            if is_sel {
                s.border_color(ah)
            } else {
                s.border_color(hr).bg(hbg)
            }
        });
        let b = b.active(move |s| {
            if is_sel {
                s.border_color(aa)
            } else {
                s.border_color(acc.alpha(0.75)).bg(abg)
            }
        });
        r = r.child(b.on_click(move |_, w, cx| cb(argb, w, cx)).child(dot));
    }
    let sdot = round_pill(10.0, 10.0, argb_to_hsla(selected_argb | 0xFF00_0000)).bd(rim);
    let hex = txt_m(11.5, t.ink_secondary, format!("#{sel_rgb:06X}")).font_family("Consolas");
    let chip = row(6.0).ml(px(4.0)).h_(26.0).px(px(9.0)).rounded_full();
    r.child(chip.fill_bdr(t.sidebar, t.border).ch2(sdot, hex.tab_nums()))
}

pub fn render_doc_card_icon(
    kind: WidgetItemKind,
    meta: Option<&DocPreviewMeta>,
    size_px: f32,
    is_dark: bool,
) -> AnyElement {
    let (sz, is_todo) = (size_px.max(12.0), kind == WidgetItemKind::PortableTodo);
    let def_th = pick(is_todo, NoteTheme::SunYellow, NoteTheme::RainBlue);
    let pal = resolve_note_palette(meta.map_or(def_th, |m| m.palette));
    let (cw, ch) = ((sz * 0.84).max(11.0), (sz * 0.92).max(12.0));
    let glass = pick(is_dark, hex_rgb(0x18212C), hex_rgb(0xDFE7EE));
    let cbg = pick(
        pal.is_glass,
        composite_over_opaque(pal.editor, glass),
        pal.editor,
    );
    let bbg = pick(
        pal.is_glass,
        composite_over_opaque(pal.surface, glass),
        pal.surface,
    );
    let (px_, lh, hh) = (
        (cw * 0.14).clamp(2.0, 7.0),
        (sz * 0.048).clamp(1.2, 2.6),
        (ch * 0.23).clamp(3.0, 12.0),
    );
    let bar0 = round_pill(
        (cw * 0.28).clamp(4.0, 18.0),
        (hh * 0.34).clamp(1.5, 3.0),
        pal.accent.alpha(0.85),
    );
    let hdr = row((sz * 0.05).clamp(1.5, 3.5)).w_full().h_(hh).bg(bbg);
    let hdr = hdr
        .border_b_1()
        .border_color(pal.border.alpha(0.32))
        .px(px(px_))
        .child(bar0);
    let mut body = col((ch * 0.085).clamp(1.5, 5.0)).flex_1().w_full();
    body = body.pad(px_, (ch * 0.11).clamp(1.5, 6.0)).justify_center();
    if is_todo {
        let (done, cb) = (meta.map_or(0, |m| m.todo_done), (sz * 0.13).clamp(3.0, 7.0));
        for (i, &bw) in [0.76_f32, 0.64, 0.50]
            .iter()
            .enumerate()
            .take(pick(sz >= 26.0, 3, 2))
        {
            let ck = i < done;
            let (bg, bd) = (
                pick(ck, pal.accent, gpui_kit::transparent_black()),
                pick(ck, pal.accent, pal.muted.alpha(0.72)),
            );
            let chk = div()
                .box_r(cb, cb, (cb * 0.28).clamp(1.0, 2.2))
                .flex_shrink_0()
                .fill_bdr(bg, bd);
            let ln = div().h_(lh).w(relative(bw)).rounded_full().bg(pick(
                ck,
                pal.muted.alpha(0.45),
                pal.text.alpha(0.48),
            ));
            body = body.child(
                row((sz * 0.075).clamp(2.0, 5.0))
                    .w_full()
                    .ch2(chk, div().grow().child(ln)),
            );
        }
    } else {
        let specs = pick(
            sz >= 24.0,
            &[(0.84, 0.60), (0.68, 0.38), (0.50, 0.30)][..],
            &[(0.82, 0.58), (0.58, 0.35)][..],
        );
        for &(w, a) in specs {
            body = body.child(
                div()
                    .w(relative(w))
                    .h_(lh)
                    .rounded_full()
                    .bg(pal.text.alpha(a)),
            );
        }
    }
    let bd = pal.border.alpha(pick(is_dark, 0.58, 0.68));
    let card = icon_card_shell(sz, cbg, bd, is_dark, 0.30, 0.11).ch2(hdr, body);
    let badge = (is_todo && sz >= 30.0)
        .then(|| meta.filter(|m| m.todo_total > 0))
        .flatten()
        .map(|m| {
            let pbg = if m.todo_done >= m.todo_total {
                pick(is_dark, hex_rgb(0x16A34A), hex_rgb(0x15803D))
            } else {
                pick(pal.is_dark, hex_rgb(0x0F172A), hex_rgb(0x1E293B))
            };
            let fp = (sz * 0.20).clamp(8.5, 11.0);
            let el = txt_sb(
                fp,
                hex_rgb(0xF8FAFC),
                format!("{}/{}", m.todo_done, m.todo_total),
            );
            let el = el.absolute().right(px(0.0)).bottom(px(0.0)).pill(
                (sz * 0.085).clamp(3.5, 5.5),
                1.0,
                pbg,
            );
            let el = el
                .bd(rgba_u8(255, 255, 255, pick(is_dark, 0.24, 0.85)))
                .line_height(px(fp * 1.15));
            el.tab_nums().shadow(box_shadow(
                rgba_u8(0, 0, 0, pick(is_dark, 0.35, 0.16)),
                1.0,
                3.0,
                false,
            ))
        });
    any(cbox(sz, sz, 0.0)
        .relative()
        .flex_shrink_0()
        .child(card)
        .opt_child(badge))
}

fn paint_path(w: &mut Window, pts: &[(f32, f32)], color: Hsla, stroke_w: Option<f32>) {
    let Some((&first, rest)) = pts.split_first() else {
        return;
    };
    let mut pb = match stroke_w {
        Some(sw) => {
            let o = StrokeOptions {
                line_width: sw,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
            };
            PathBuilder::stroke(px(sw)).with_style(PathStyle::Stroke(o))
        }
        None => PathBuilder::fill(),
    };
    pb.move_to(point(px(first.0), px(first.1)));
    for &(x, y) in rest {
        pb.line_to(point(px(x), px(y)));
    }
    if stroke_w.is_none() {
        pb.close();
    }
    if let Ok(path) = pb.build() {
        w.paint_path(path, color);
    }
}

pub fn render_svg_vector_icon(
    size_px: f32,
    tokens: &TuckPaneThemeTokens,
    is_dark: bool,
) -> AnyElement {
    let (sz, curve_col) = (size_px.max(12.0), tokens.accent);
    let cw = (sz * 0.84).max(11.0);
    let hcol = pick(
        is_dark,
        rgba_u8(148, 163, 184, 0.55),
        rgba_u8(100, 116, 139, 0.48),
    );
    let nfill = pick(is_dark, hex_rgb(0x0F172A), hex_rgb(0xFFFFFF));
    let bez = canvas(
        |_, _, _| {},
        move |b, _, w, _| {
            let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
            let (bw, bh) = (
                f32::from(b.size.width).max(1.0),
                f32::from(b.size.height).max(1.0),
            );
            let m = bw.min(bh);
            let p0 = (x0 + bw * 0.20, y0 + bh * 0.78);
            let c1 = (x0 + bw * 0.26, y0 + bh * 0.20);
            let c2 = (x0 + bw * 0.74, y0 + bh * 0.20);
            let p3 = (x0 + bw * 0.80, y0 + bh * 0.78);
            let hw = (m * 0.045).clamp(0.8, 1.5);
            paint_path(w, &[p0, c1], hcol, Some(hw));
            paint_path(w, &[p3, c2], hcol, Some(hw));
            let curve: Vec<_> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let (u, tt) = (1.0 - t, t * t);
                    let uu = u * u;
                    let x =
                        uu * u * p0.0 + 3.0 * uu * t * c1.0 + 3.0 * u * tt * c2.0 + tt * t * p3.0;
                    let y =
                        uu * u * p0.1 + 3.0 * uu * t * c1.1 + 3.0 * u * tt * c2.1 + tt * t * p3.1;
                    (x, y)
                })
                .collect();
            paint_path(w, &curve, curve_col, Some((m * 0.095).clamp(1.3, 3.0)));
            let (r, cr) = ((m * 0.085).clamp(1.6, 3.6), (m * 0.062).clamp(1.2, 2.6));
            let ir = (r * 0.48).max(0.7);
            for (ax, ay) in [p0, p3] {
                let sq = |d: f32| {
                    [
                        (ax - d, ay - d),
                        (ax + d, ay - d),
                        (ax + d, ay + d),
                        (ax - d, ay + d),
                    ]
                };
                paint_path(w, &sq(r), curve_col, None);
                paint_path(w, &sq(ir), nfill, None);
            }
            for (hx, hy) in [c1, c2] {
                paint_path(
                    w,
                    &[(hx, hy - cr), (hx + cr, hy), (hx, hy + cr), (hx - cr, hy)],
                    curve_col,
                    None,
                );
            }
        },
    )
    .size_full();
    let badge = if sz >= 30.0 {
        let fp = (sz * 0.185).clamp(7.5, 10.5);
        let el = txt(fp, tokens.accent_foreground, "SVG").pill(
            (sz * 0.085).clamp(3.0, 6.0),
            (sz * 0.025).clamp(0.5, 1.5),
            tokens.accent,
        );
        any(el
            .line_height(px(fp * 1.05))
            .font_weight(FontWeight::BOLD)
            .whitespace_nowrap())
    } else {
        any(round_pill(
            (cw * 0.56).max(6.0),
            (sz * 0.10).clamp(2.0, 2.5),
            tokens.accent,
        ))
    };
    let bg = pick(is_dark, hex_rgb(0x1B2230), hex_rgb(0xFFFFFF));
    let bd = pick(
        is_dark,
        rgba_u8(255, 255, 255, 0.15),
        rgba_u8(15, 23, 42, 0.12),
    );
    let card = icon_card_shell(sz, bg, bd, is_dark, 0.28, 0.10)
        .items_center()
        .justify_between();
    let card = card
        .pb(px((sz * 0.08).clamp(2.0, 5.0)))
        .ch2(div().w_full().flex_1().min_h(px(6.0)).child(bez), badge);
    any(cbox(sz, sz, 0.0).flex_shrink_0().child(card))
}

widget_fns! {
    pub fn render_raster_thumbnail_frame(image: Arc<RenderImage>, size_px: f32, is_dark: bool) -> AnyElement {
        let (sz, r) = (size_px.max(12.0), (size_px.max(12.0) * 0.18).clamp(4.0, 10.0));
        let bg = pick(is_dark, rgba_u8(255, 255, 255, 0.06), rgba_u8(15, 23, 42, 0.05));
        let rim = pick(is_dark, rgba_u8(255, 255, 255, 0.22), rgba_u8(15, 23, 42, 0.14));
        let el = div().relative().box_r(sz, sz, r).flex_shrink_0().overflow_hidden().bg(bg).shadow(card_shadow(sz, is_dark, 0.28, 0.10));
        any(el.ch2(img(image).size_full().object_fit(ObjectFit::Cover), div().absolute().inset_0().r(r).bd(rim)))
    }
    pub fn split_filename_stem_and_ext(name: &str, kind: WidgetItemKind) -> (&str, Option<&str>) {
        if kind != WidgetItemKind::File { return (name, None); }
        let Some(dot) = name.rfind('.') else { return (name, None); };
        if dot == 0 || dot + 1 >= name.len() { return (name, None); }
        let (stem, ext) = (&name[..dot], &name[dot..]);
        if stem.trim_matches('.').is_empty() || ext.len() > 16 || ext[1..].chars().any(char::is_whitespace) {
            (name, None) } else { (stem, Some(ext)) }
    }
    pub fn render_drop_zone_overlay(radius_px: f32, progress: f32, accent: Hsla, is_dark: bool, hint_label: Option<SharedString>) -> AnyElement {
        if !progress.is_finite() || progress <= 0.01 { return any(div()); }
        let p = progress.clamp(0.0, 1.0);
        let badge = hint_label.filter(|l| !l.is_empty()).map(|label| {
            let pbg = pick(is_dark, rgba_u8(15, 23, 42, 0.90 * p), rgba_u8(255, 255, 255, 0.94 * p));
            let sh = box_shadow(rgba_u8(0, 0, 0, pick(is_dark, 0.34, 0.12) * p), 3.0, 10.0, false);
            row(6.0).pill(11.0, 5.0, pbg).bd(accent.alpha(0.50 * p)).shadow(sh)
                .ch2(icon_px(IconName::Download, 12.5, accent.alpha(p)), txt_sb(12.0, accent.alpha(p), label).whitespace_nowrap())
        });
        let el = div().absolute().inset(px(2.0)).r((radius_px - 2.0).max(4.0))
            .bg(accent.alpha(pick(is_dark, 0.12, 0.08) * p)).border_2().border_color(accent.alpha(0.80 * p));
        any(el.flex().items_end().justify_center().pb(px(12.0)).opt_child(badge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;
    use proptest::prelude::*;

    fn all_kinds() -> impl Strategy<Value = WidgetItemKind> {
        prop::sample::select(vec![
            WidgetItemKind::File,
            WidgetItemKind::Folder,
            WidgetItemKind::Organizer,
            WidgetItemKind::Shortcut,
            WidgetItemKind::InternetShortcut,
            WidgetItemKind::Note,
            WidgetItemKind::PortableNote,
            WidgetItemKind::PortableTodo,
        ])
    }

    fn tricky_filenames() -> impl Strategy<Value = String> {
        prop_oneof![
            "\\PC{0,120}",
            prop::sample::select(vec![
                ".gitignore",
                "..hidden",
                "...",
                "file.",
                "中文.",
                "archive.tar.gz",
                "a.b.c",
                "👨‍👩‍👧‍👦.png",
                "👨‍💻项目e\u{0301}.tucknote",
                "a.b c",
                "🎨设计草图.svg",
                "very_long.abcdefghijklmnopqrs",
                "",
                ".",
                "..",
            ])
            .prop_map(str::to_string),
            (
                "[\\PC]{0,20}",
                prop::sample::select(vec!["", ".", "..", ".txt", ".tar.gz", ".a b", ".👨‍👩‍👧‍👦"])
            )
                .prop_map(|(a, b)| format!("{a}{b}")),
        ]
    }

    proptest! {
        #[test]
        fn prop_split_filename_stem_and_ext_utf8_safe_and_lossless(
            name in tricky_filenames(),
            kind in all_kinds(),
        ) {
            let (stem, ext) = split_filename_stem_and_ext(&name, kind);
            let joined = format!("{stem}{}", ext.unwrap_or(""));
            prop_assert_eq!(joined.as_str(), name.as_str());
            if kind != WidgetItemKind::File {
                prop_assert!(ext.is_none() && stem == name);
            } else if let Some(e) = ext {
                prop_assert!(!stem.is_empty() && !stem.trim_matches('.').is_empty());
                prop_assert!(e.starts_with('.') && e.len() >= 2 && e.len() <= 16);
                prop_assert!(!e[1..].chars().any(char::is_whitespace));
            }
        }

        #[test]
        fn prop_monitor_backdrop_spatial_lock_zero_drift(
            ml in -7680i32..=3840, mt in -2160i32..=2160, mw in 640i32..=3840, mh in 480i32..=2160,
            dx1 in 0i32..=500, dy1 in 0i32..=400, dx2 in 0i32..=500, dy2 in 0i32..=400,
            cx in 0.0_f32..=120.0, cy in 0.0_f32..=120.0,
            scale in 1.0_f32..=3.5,
            px_s in 0.0_f32..=1.0, py_s in 0.0_f32..=1.0,
        ) {
            let mon = PhysicalRect::from_xywh(ml, mt, mw, mh);
            let (win_m, win_r) = (PhysicalRect::from_xywh(ml + dx1, mt + dy1, 600, 500), PhysicalRect::from_xywh(ml + dx2, mt + dy2, 600, 500));
            let (sx, sy) = (ml as f32 + px_s * mw as f32, mt as f32 + py_s * mh as f32);
            let pm = compute_monitor_backdrop_placement(mon, win_m, scale, cx, cy);
            let pr = compute_monitor_backdrop_placement(mon, win_r, scale, 0.0, 0.0);
            let (um, ur) = ((sx - win_m.left as f32) / scale - cx - pm.offset_x_dip, (sx - win_r.left as f32) / scale - pr.offset_x_dip);
            let (vm, vr) = ((sy - win_m.top as f32) / scale - cy - pm.offset_y_dip, (sy - win_r.top as f32) / scale - pr.offset_y_dip);
            prop_assert!((um - ur).abs() < 1e-2 && (vm - vr).abs() < 1e-2);
        }
    }

    #[test]
    fn measured_slot_and_split_examples() {
        let slot = MeasuredRectSlot::new();
        slot.set_container(Bounds::new(
            point(px(20.0), px(40.0)),
            size(px(200.0), px(400.0)),
        ));
        slot.set(
            0,
            Bounds::new(point(px(30.0), px(52.0)), size(px(180.0), px(36.0))),
        );
        assert_eq!(slot.get_local_f32(0), Some((10.0, 12.0, 180.0, 36.0)));
        slot.clear();
        assert_eq!(slot.get_local_f32(0), None);
        assert_eq!(
            split_filename_stem_and_ext("架构纪要.txt", WidgetItemKind::File),
            ("架构纪要", Some(".txt"))
        );
        assert_eq!(
            split_filename_stem_and_ext(".gitignore", WidgetItemKind::File),
            (".gitignore", None)
        );
    }
}
