//! Compact tile, desktop caption and the shared coordinate system for opening a drawer.
use gpui_kit::assets::IconName as Ic;
use gpui_kit::{
    AnyElement as El, Div, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent as MDown, MouseMoveEvent as MMove, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window as W, div, px,
};
use tuckpane_core::models::{
    CompactVisualStyle as CVS, GlobalSettings, OrganizerDefinition as Or, OrganizerTextColor,
    ThemeBackgroundMode as TBM, ThemeTarget,
};

use super::shared::{
    OrgUiExt as _, PreviewSlot, SurfaceContext, ViewCx as Cx, b_a, bind_rmb, center_box,
    collect_preview_slots, compact_tile_corner_radius_dip, compact_tile_size_dip, drop_ring,
    icon_el, occlude_if, on_lmb_up, pick, render_nested_mini_card, render_visual_raw,
    resolve_compact_label_palette, resolve_compact_tile_bg, resolve_compact_tile_border, shadow1,
    tr_bg, uid, w_a,
};
use super::{OrganizerWindowView as V, flight::FlightLayer};
use crate::motion::{LiquidMorphCurve as Curve, linear_exit_opacity};
use crate::theme::{
    ResolvedSurfaceColors as Surf, TuckPaneThemeTokens as Tk, rgba_u8, tabular_numerals,
};
use crate::widgets::{glass_panel_frame, glass_surface_card};

pub fn compact_window_size_dip(o: &Or, s: &GlobalSettings) -> (f64, f64) {
    let side = (68. * s.resolve_compact_scale(o.placement_mode, o.compact_scale)).clamp(64., 210.);
    (side + 16., side + 26.)
}

#[derive(Debug, Clone, Copy)]
pub struct TileLayout {
    pub size: f32,
    pub top: f32,
    gap: f32,
    font: f32,
}

impl TileLayout {
    pub fn new(o: &Or, settings: &GlobalSettings, height: f32) -> Self {
        let scale = settings.resolve_compact_scale(o.placement_mode, o.compact_scale) as f32;
        let names = settings.resolve_compact_name_scale(o.placement_mode) as f32;
        let size = compact_tile_size_dip(scale);
        let font = (11. * scale.powf(0.35) * names).clamp(10., 16.);
        let gap = (4. * scale.sqrt()).clamp(3., 7.);
        let caption = if o.hide_name { 0. } else { gap + font * 1.32 };
        let top = ((height - size - caption) * 0.5).max(3.);
        Self {
            size,
            top,
            gap,
            font,
        }
    }

    fn cell(size: f32, index: usize) -> [f32; 3] {
        let gap = (size * 0.051).clamp(2., 6.);
        let pad = (size * 0.112).clamp(3., 14.);
        let edge = ((size - gap) * 0.5 - pad).max(6.);
        let pos = |i| pad + edge * 0.5 + (edge + gap) * i as f32;
        [pos(index % 2), pos(index / 2), edge]
    }
}

struct CompactProps {
    style: CVS,
    slots: Vec<PreviewSlot>,
    flags: (bool, bool, bool),
}

struct TileFrame {
    left: f32,
    top: f32,
    size: f32,
    hover: f32,
    parallax: (f32, f32),
}

fn preview_cell(t: &Tk, s: &Surf, slot: &PreviewSlot, edge: f32, phase: f32) -> El {
    let cr = (edge * 0.23).clamp(3., 15.);
    match slot {
        PreviewSlot::Leaf(image, kind, doc, raster, svg) => {
            let media = (image.as_ref(), None, doc.as_ref());
            let flags = (*svg, *raster, false, s.is_dark_surface);
            let clip = (phase < 0.999).then_some(cr * (1. - phase));
            render_visual_raw(
                *kind,
                media,
                flags,
                (edge, cr, cr, 0.68 - phase * 0.12, clip),
                (t, s),
            )
        }
        PreviewSlot::NestedOrganizer(children) => {
            render_nested_mini_card(t, s, children, edge, cr).into_any_element()
        }
        PreviewSlot::OverflowBadge(n) => {
            let text = format!("+{n}");
            let font = (edge / (0.59 * text.len() as f32 + 0.08))
                .min(edge * 0.56)
                .clamp(6., 17.);
            let count = div()
                .txt(font, FontWeight::SEMIBOLD, s.ink)
                .whitespace_nowrap()
                .line_height(px(font * 1.2))
                .font_features(tabular_numerals())
                .child(text);
            center_box().sq(edge).child(count).into_any_element()
        }
    }
}

fn render_preview(t: &Tk, s: &Surf, slots: &[PreviewSlot], size: f32, offset: (f32, f32)) -> Div {
    let mut base = center_box()
        .relative()
        .flex_shrink_0()
        .left(px(offset.0))
        .top(px(offset.1))
        .sq(size);
    if slots.is_empty() {
        return base.child(icon_el(
            Ic::FolderOpen,
            (size * 0.46).clamp(14., 42.),
            s.ink_muted,
        ));
    }
    for (i, slot) in slots.iter().enumerate() {
        let [x, y, d] = TileLayout::cell(size, i);
        let cell = div().box_at(x - d * 0.5, y - d * 0.5, d, d);
        base = base.child(cell.child(preview_cell(t, s, slot, d, 0.)));
    }
    base
}

fn attach_badges(mut host: Div, t: &Tk, ms: f32, flags: (bool, bool, f32)) -> Div {
    let ((missing, sel, bp), white) = (flags, w_a(0.98));
    if missing {
        let sz = (ms * 0.30).clamp(16.0, 24.0);
        let b = center_box().absolute().bottom(px(-2.0)).right(px(-2.0));
        let b = b.sq(sz).pill(t.warning, w_a(0.85));
        let b = b.shadow(shadow1(b_a(0.35), 0.0, 2.0, 6.0));
        host = host.child(b.child(icon_el(Ic::TriangleAlert, sz * 0.62, white)));
    }
    if sel || bp > 0.01 {
        let p = pick(sel, bp.max(0.02), bp);
        let bsz = (ms * 0.32).clamp(18.0, 24.0);
        let sz = bsz * (0.45 + 0.55 * p);
        let off = -3.0 + (bsz - sz) * 0.5;
        let op = pick(sel, p.clamp(0.0, 1.0), linear_exit_opacity(p));
        let el = center_box().abs_tr(off, off).sq(sz);
        let el = el.pill2(t.accent, w_a(0.96)).opacity(op);
        let el = el.shadow(shadow1(b_a(0.32), 0.0, 2.0, 6.0));
        let el = occlude_if(el.child(icon_el(Ic::Check, sz * 0.58, white)), !sel);
        host = host.child(el);
    }
    host
}

fn render_tile_body(sc: &SurfaceContext, p: &CompactProps, f: &TileFrame) -> Div {
    let (t, s, dk) = (&sc.tokens, &sc.surface, sc.surface.is_dark_surface);
    let (w, h, bl, sel) = (f.size, f.size, f.hover, p.flags.1);
    let ms = w.min(h);
    let bdr = resolve_compact_tile_border(t, s, sel, bl);
    match p.style {
        CVS::GlassTile => {
            let r = compact_tile_corner_radius_dip(ms, p.style, sc.radius);
            let bg = resolve_compact_tile_bg(s, sc.has_acrylic(), bl);
            let ts = Surf {
                background: bg,
                border: bdr,
                top_specular_rim: s.top_specular_rim,
                ..*s
            };
            let pv = render_preview(t, s, &p.slots, ms, f.parallax);
            let (bd, wr) = (sc.monitor_backdrop.as_ref(), sc.window_rect_phys);
            let inner = center_box().size_full().child(pv);
            let card = glass_surface_card(&ts, r, bd, wr, sc.scale, f.left, f.top, inner);
            let sa = pick(dk, 0.23, 0.17) + bl * 0.06;
            let sh = shadow1(b_a(sa), 0.0, 3.0 + 2.0 * bl, 10.0 + 3.0 * bl);
            div().sz(w, h).r(r).shadow(sh).child(card)
        }
        CVS::NativeDesktop => {
            let hbg = pick(bl > 0.01, w_a(0.10 * bl), tr_bg());
            let bg = pick(sel, rgba_u8(56, 152, 255, 0.16), hbg);
            let pv = render_preview(t, s, &p.slots, ms, f.parallax);
            let el = center_box().relative().overflow_hidden().sz(w, h);
            el.r((ms * 0.22).clamp(8.0, 20.0)).bg(bg).child(pv)
        }
        CVS::FluentFolder => {
            let (r, ew, eh) = ((ms * 0.20).clamp(8.0, 20.0), w * 0.44, (h * 0.20).max(8.0));
            let ps = ms * (0.84 + bl * 0.03);
            let back = pick(dk, rgba_u8(46, 56, 74, 0.78), rgba_u8(224, 232, 244, 0.80));
            let pocket = if s.background.a > 0.10 {
                s.background
                    .alpha((s.background.a * 0.72 + 0.22).clamp(0.38, 0.86))
            } else {
                pick(dk, rgba_u8(62, 76, 102, 0.64), rgba_u8(244, 248, 255, 0.68))
            };
            let psurf = Surf {
                background: pocket,
                border: bdr,
                top_specular_rim: s.top_specular_rim,
                mode: TBM::Glass,
                ..*s
            };
            let tab = div().box_at(1.0, 0.0, ew, eh).rounded_tl(px(r * 0.65));
            let tab = tab.rounded_tr(px(r * 0.65)).bg(back);
            let tab = tab.border_t_1().border_l_1().border_r_1().border_color(bdr);
            let body = div().absolute().top(px(eh * 0.58)).left_0().right_0();
            let body = body.bottom_0().bdr(r, back, bdr);
            let pv = render_preview(t, s, &p.slots, ps, f.parallax);
            let prev = div().box_at((w - ps) * 0.5, eh * 0.55 - bl * 1.5, ps, ps);
            let gf = glass_panel_frame(&psurf, r * 0.72, div().size_full());
            let front = div().absolute().left_0().right_0().bottom_0();
            let front = front.h(px(h * 0.56)).child(gf.size_full());
            let sc_a = b_a(pick(dk, 0.34, 0.20));
            let sh = shadow1(sc_a, 0.0, 3.0 + 2.0 * bl, 14.0 + 4.0 * bl);
            let out = div().relative().sz(w, h).shadow(sh).child(tab);
            out.child(body).child(prev.child(pv)).child(front)
        }
    }
}

fn caption(o: &Or, style: CVS, layout: TileLayout, width: f32, sc: &SurfaceContext) -> Div {
    let top = layout.top + layout.size + layout.gap;
    let line = layout.font * 1.32;
    let pal = resolve_compact_label_palette(
        style,
        sc.surface.mode,
        sc.surface.is_dark_surface,
        sc.text_color,
    );
    let mut title = div().box_at(
        4.,
        top,
        (width - 8.).max(1.),
        line * style.label_max_lines() as f32,
    );
    if style != CVS::GlassTile {
        let txt = div()
            .max_w_full()
            .txt(layout.font, FontWeight::MEDIUM, pal.ink)
            .pad_xy(5., 0.)
            .bdr(6., pal.bg, pal.border)
            .text_center()
            .line_height(px(line))
            .max_h(px(line * 2.))
            .overflow_hidden()
            .child(o.name.clone());
        return title.flex().justify_center().child(txt);
    }
    // Windows-style desktop caption. Its baseline does not move when pressing the tile.
    let dark = sc.text_color == OrganizerTextColor::Black;
    let ink = pick(dark, pal.ink, w_a(1.));
    let scrim = pick(dark, w_a(0.6), b_a(0.65));
    let text = |color, x, y| {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w_full()
            .txt(layout.font, FontWeight::MEDIUM, color)
            .line_height(px(line))
            .text_center()
            .nowrap_clip()
            .child(o.name.clone())
    };
    let offset = 1.0 / sc.scale.max(1.);
    for (x, y) in [(0., 1.1), (-offset, 0.), (offset, 0.), (0., -offset)] {
        title = title.child(text(scrim, x, y));
    }
    title.child(text(ink, 0., 0.))
}

pub(super) fn flight_foreground(
    v: &V,
    o: &Or,
    sc: &SurfaceContext,
    rect: [f32; 4],
    layer: &FlightLayer,
    cx: &Cx,
) -> Div {
    let ctrl = v.ctrl(cx);
    let settings = ctrl.settings();
    let slots = collect_preview_slots(ctrl, o.id);
    let [left, top, width, height] = rect;
    let layout = TileLayout::new(o, settings, height);
    let mut overlay = div().abs_fill();
    let fade = 1. - Curve::smoothstep(0., 0.155, layer.phase);
    if fade > 0. && !o.hide_name {
        overlay = overlay.child(
            div()
                .box_at(left, top, width, height)
                .opacity(fade)
                .child(caption(o, settings.compact_visual_style, layout, width, sc)),
        );
    }
    let x0 = left + (width - layout.size) * 0.5;
    let y0 = top + layout.top;
    let (t, s) = (&sc.tokens, &sc.surface);
    if fade > 0. && slots.is_empty() {
        return overlay.child(
            div()
                .box_at(x0, y0, layout.size, layout.size)
                .opacity(fade)
                .child(render_preview(t, s, &[], layout.size, (0., 0.))),
        );
    }
    for (i, slot) in slots.iter().enumerate() {
        let [x, y, d] = TileLayout::cell(layout.size, i);
        let ([cx, cy, edge], alpha) = layer.sample(i, [x0 + x, y0 + y, d]);
        if alpha <= 0.001 {
            continue;
        }
        let visual = preview_cell(t, s, slot, edge, layer.phase);
        overlay = overlay.child(
            div()
                .box_at(cx - edge * 0.5, cy - edge * 0.5, edge, edge)
                .opacity(alpha)
                .child(visual),
        );
    }
    overlay
}

pub(super) fn render_compact_view(v: &V, org: &Or, w: &mut W, cx: &mut Cx) -> El {
    let sc = SurfaceContext::resolve(v, ThemeTarget::Organizer, w, cx);
    let (width, height) = (
        f32::from(w.viewport_size().width),
        f32::from(w.viewport_size().height),
    );
    let c = v.ctrl(cx);
    let layout = TileLayout::new(org, c.settings(), height);
    let props = CompactProps {
        style: c.settings().compact_visual_style,
        slots: collect_preview_slots(c, org.id),
        flags: (
            c.folder_snapshot(org.id)
                .is_some_and(|s| !s.directory_exists),
            c.is_organizer_marquee_selected(org.id),
            c.is_organizer_drop_hovered(org.id),
        ),
    };
    let cell = TileLayout::cell(layout.size, 0)[2];
    v.upd(cx, |c, cx| {
        c.prefetch_tile(org.id, f64::from(cell), sc.scale, cx)
    });
    let (motion, drag) = (&v.compact_motion, v.is_win_drag());
    let red = v.reduce(w, cx);
    let bloom = motion.hover_bloom.value().clamp(0., 1.);
    let press = motion.press.value().clamp(0., 1.);
    let scale = if drag || red {
        1.0
    } else {
        motion.wobble.value().0.clamp(0.98, 1.05) * (1. - press * 0.043)
    };
    let lift = if drag || red {
        0.0
    } else {
        1.85 * bloom * (1. - press)
    };
    let size = layout.size * scale;
    let frame = TileFrame {
        left: (width - size) * 0.5,
        top: layout.top + (layout.size - size) * 0.5 - lift,
        size,
        hover: bloom,
        parallax: if drag || red {
            (0., 0.)
        } else {
            motion.parallax.value()
        },
    };
    let mut tile = div()
        .box_at(frame.left, frame.top, size, size)
        .child(render_tile_body(&sc, &props, &frame));
    let (missing, sel, drop) = props.flags;
    if drop {
        tile = tile.child(drop_ring(
            compact_tile_corner_radius_dip(size, props.style, sc.radius),
            &sc.tokens,
            None,
        ));
    }
    tile = attach_badges(
        tile,
        &sc.tokens,
        size,
        (missing, sel, motion.badge_pop.value().clamp(0., 1.18)),
    );
    let mut host = div().rel_full().child(tile);
    if sel {
        host = host.child(div().absolute().inset(px(1.)).bdr(
            12.,
            sc.tokens.accent.alpha(0.09),
            sc.tokens.accent.alpha(0.38),
        ));
    }
    if !org.hide_name {
        host = host.child(caption(org, props.style, layout, width, &sc));
    }
    let hov = cx.listener(|v, h: &bool, w, cx| v.on_collapsed_hover(false, *h, w, cx));
    let dn = cx.listener(|v, ev: &MDown, w, cx| v.on_compact_mouse_down(ev, w, cx));
    let mv = cx.listener(|v, ev: &MMove, w, cx| v.on_compact_mouse_move(ev, w, cx));
    let r = host
        .id(("compact-entry", uid(org.id)))
        .cursor_pointer()
        .on_hover(hov);
    let r = r.on_mouse_down(MouseButton::Left, dn).on_mouse_move(mv);
    let r = on_lmb_up(r, |v, ev, w, cx| v.on_compact_mouse_up(ev, w, cx), cx);
    bind_rmb(r, false, cx).into_any_element()
}
