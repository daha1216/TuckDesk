//! Shared title band for a drawer. Search and rename occupy the same band.
//! The title stays centered whenever possible, and selection never moves it.
use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Div, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent as Down, ParentElement as _, StatefulInteractiveElement as _, Styled as _, div,
    px,
};
use tuckpane_core::models::ThemeBackgroundMode;

use super::expanded::{header_height_dip_scaled, organizer_visual_factor, scroll_divider};
use super::shared::{
    OV_COL_REV, OV_FILTER, OV_HDR_ACT, OV_SEL, OrgUiExt as _, SurfaceContext as Surface, bg_states,
    bind_rmb, center_box, icon_el, ink_a, on_lmb_safe, plain_input, row_center, uid,
};
use super::{Cx, EM, Or, OrganizerWindowView as View, XM};
use crate::console::tr;
use crate::theme::tabular_numerals;

const GAP: f32 = 2.;

pub(super) struct HeaderLayout {
    pub size: f32,
    pub inset: f32,
    pub right: f32,
}

impl HeaderLayout {
    pub fn new(width: f32, height: f32) -> Self {
        // Keep the view switch reachable even if changing to list shrinks the window.
        // At minimum width, share the space with the collapse button and tab picker.
        let inset = if width < 220. { 6. } else { 11. };
        let room = (width - 2. - 2. * inset - 4. * GAP) / 5.;
        let size = (width * 0.096)
            .round()
            .clamp(22., 34.)
            .min(height - 4.)
            .min(room.floor().max(16.));
        Self {
            size,
            inset,
            right: 3. * size + 2. * GAP,
        }
    }

    // Borrow space to the left only when a centered label or two tabs wouldn't fit.
    // Both x and width are relative to the inside of the 1 DIP frame.
    fn title_span(&self, width: f32, desired: f32) -> (f32, f32) {
        let inner = width - 2.;
        let pad = self.inset + if width < 160. { 2. } else { 5. };
        let end = inner - pad - self.right;
        let start = (pad + self.right).min(end - desired).max(pad + self.size);
        (start, (end - start).max(0.))
    }
}

fn button_size(width: f32, height: f32) -> f32 {
    (width * 0.112).clamp(22., 34.).min((height - 4.).max(22.))
}

fn action(id: &'static str, icon: Ic, size: f32, sc: &Surface) -> gpui_kit::Stateful<Div> {
    let s = &sc.surface;
    let button = center_box().id(id).click_shrink().sq(size).r(size * 0.29);
    let over = ink_a(s.is_dark_surface, 0.095, 0.065);
    let active = ink_a(s.is_dark_surface, 0.15, 0.105);
    let glyph = icon_el(icon, (size * 0.53).clamp(14., 18.), s.ink_muted);
    bg_states(button, over, active).child(glyph)
}

fn search_row(v: &View, width: f32, height: f32, sc: &Surface, cx: &mut Cx) -> Option<Div> {
    let search = v.search.as_ref()?;
    let s = &sc.surface;
    let lang = v.ctrl(cx).language();
    let size = button_size(width, height);
    let narrow = width < 205.;
    let back = action("drawer-search-back", Ic::ArrowLeft, size, sc);
    let back = on_lmb_safe(back, |v, _, w, cx| v.close_filter_bar(w, cx), cx);
    let field = plain_input(&search.input)
        .cleanable(width > 246.)
        .text_color(s.ink);
    let input = div().flex1_min0().overflow_hidden().child(field);
    let current = tr(lang, "当前", "Here", "現在");
    let all = tr(lang, "全部", "All", "すべて");
    let gap = if narrow { 1. } else { 5. };
    let inset = if narrow { 5. } else { 10. };
    let mut row = row_center()
        .w_full()
        .min_w_0()
        .px(px(inset))
        .g(gap)
        .child(back)
        .child(input);
    let plate = ink_a(s.is_dark_surface, 0.07, 0.05);
    if width >= 258. {
        let mut scope = row_center().flex_shrink_0().pad(2.).g(1.).r(10.).bg(plate);
        let full = width >= 370.;
        for (all_drawers, id, short, key) in [
            (false, "drawer-search-here", current, "DrawerSearchCurrent"),
            (true, "drawer-search-all", all, "DrawerSearchAll"),
        ] {
            let label = if full {
                v.ctrl(cx).i18n().get(key).to_string()
            } else {
                short.to_string()
            };
            let active = search.all == all_drawers;
            let ink = if active { s.ink } else { s.ink_muted };
            let item = center_box()
                .id(id)
                .click_shrink()
                .px(px(if full { 10. } else { 8. }))
                .h(px((height - 12.).clamp(21., 27.)))
                .r(8.)
                .txt(12., FontWeight::MEDIUM, ink)
                .whitespace_nowrap();
            let item = if active {
                item.bg(ink_a(s.is_dark_surface, 0.14, 0.105))
            } else {
                item.hover(move |b| b.bg(plate))
            };
            scope = scope.child(on_lmb_safe(
                item.child(label),
                move |v, _, w, cx| {
                    if v.search_all() != all_drawers {
                        v.switch_search_scope(w, cx);
                    }
                },
                cx,
            ));
        }
        row = row.child(scope);
    } else {
        let text = if search.all { all } else { current };
        let mut button = row_center()
            .id("drawer-search-scope")
            .click_shrink()
            .g(2.)
            .pad_xy(if narrow { 4. } else { 7. }, 4.)
            .r(7.)
            .bg(plate)
            .txt(11., FontWeight::MEDIUM, s.ink)
            .whitespace_nowrap();
        if width < 135. {
            button = button.child(icon_el(
                if search.all { Ic::Layers } else { Ic::Folder },
                14.,
                s.ink,
            ));
        } else {
            button = button
                .child(text)
                .child(icon_el(Ic::ArrowLeftRight, 12., s.ink_muted));
        }
        row = row.child(on_lmb_safe(
            button,
            |v, _, w, cx| v.switch_search_scope(w, cx),
            cx,
        ));
    }
    Some(row)
}

fn selection(v: &View, limit: f32, sc: &Surface, cx: &mut Cx) -> Option<AnyElement> {
    let count = v.grid_state.selection.count();
    if count == 0 {
        return None;
    }
    let t = &sc.tokens;
    let opacity = v.overlays.val(OV_SEL).max(0.4);
    let chip = row_center()
        .id("drawer-clear-selected")
        .click_shrink()
        .justify_center()
        .h(px(24.))
        .max_w(px(limit))
        .px(px(5.))
        .g(3.)
        .r(8.)
        .opacity(opacity)
        .txt(11.5, FontWeight::SEMIBOLD, t.accent)
        .font_features(tabular_numerals())
        .bg(t.accent.alpha(0.13))
        .hover(|b| b.bg(t.accent.alpha(0.2)));
    let mut chip = chip.child(div().min_w_0().nowrap_clip().child(count.to_string()));
    if limit > 40. {
        chip = chip.child(icon_el(Ic::X, 12., t.accent));
    }
    Some(on_lmb_safe(chip, |v, _, _, cx| v.clear_selection(cx), cx).into_any_element())
}

pub(super) fn render(
    v: &View,
    o: &Or,
    width: f32,
    name_scale: f32,
    hide_collapse: bool,
    sc: &Surface,
    cx: &mut Cx,
) -> AnyElement {
    let s = &sc.surface;
    let height = header_height_dip_scaled(o) as f32;
    let layout = HeaderLayout::new(width, height);
    let HeaderLayout { size, inset, .. } = layout;
    let hover = cx.listener(|v, e: &bool, w, cx| v.on_chrome_hover(0, *e, w, cx));
    let down = cx.listener(|v, ev: &Down, w, cx| {
        if !v.renaming_title
            && v.search.is_none()
            && v.hit_resize_edge(ev.position, w, cx).is_empty()
        {
            cx.stop_propagation();
            v.start_win_drag(ev.position, false, false, w, cx);
        }
    });
    let header = row_center()
        .id(("expanded-title-band", uid(o.id)))
        .w_full()
        .h(px(height))
        .flex_shrink_0()
        .relative()
        .justify_center()
        .on_hover(hover)
        .on_mouse_down(MouseButton::Left, down);
    let header = bind_rmb(header, true, cx);
    let search_phase = v.overlays.val(OV_FILTER);
    let divider = scroll_divider(
        v.scroll_state.current_offset,
        s.mode == ThemeBackgroundMode::FullyTransparent,
        s,
    );
    if let Some(search) = search_row(v, width, height, sc, cx) {
        let row = search
            .relative()
            .top(px(-4. * (1. - search_phase)))
            .opacity(0.48 + 0.52 * search_phase);
        return header.child(row).children(divider).into_any_element();
    }
    if v.renaming_title {
        let edit = row_center()
            .w(px((width - 28.).clamp(40., 224.)))
            .px(px(8.))
            .h(px(30.))
            .bdr(9., s.inner_plate, sc.tokens.accent.alpha(0.72))
            .child(
                div()
                    .flex1_min0()
                    .child(plain_input(&v.rename_input).text_color(s.ink)),
            );
        return header
            .child(on_lmb_safe(edit, |_, _, _, _| {}, cx))
            .into_any_element();
    }
    let mut row = center_box()
        .rel_full()
        .relative()
        .top(px(3. * search_phase))
        .opacity(1.0 - 0.52 * search_phase);
    let (tab_x, tab_width) = layout.title_span(width, 132.);
    let tabs = super::tabs::strip(v, tab_width, sc, cx);
    let (start, center_width) = if tabs.is_some() {
        (tab_x, tab_width)
    } else {
        layout.title_span(width, 72.)
    };
    if center_width > 14. {
        let mut center = center_box()
            .abs_l_tb(start)
            .w(px(center_width))
            .overflow_hidden();
        if let Some(tabs) = tabs {
            center = center.child(tabs);
        } else if !o.hide_name {
            let font = (15. * organizer_visual_factor(o) as f32 * name_scale).clamp(12.5, 21.);
            let text = div()
                .min_w_0()
                .txt(font, FontWeight::SEMIBOLD, s.ink)
                .nowrap_clip()
                .text_ellipsis()
                .child(o.name.clone());
            let label = center_box()
                .id("drawer-title")
                .max_w_full()
                .min_w_0()
                .cursor_pointer()
                .pad_xy(3., 3.)
                .r(7.)
                .hover(|b| b.bg(s.inner_plate))
                .child(text);
            center = center.child(on_lmb_safe(
                label,
                |v, ev, w, cx| v.start_win_drag(ev.position, true, false, w, cx),
                cx,
            ));
        }
        row = row.child(center);
    }
    let mut left = row_center().abs_l_tb(inset);
    if let Some(chip) = selection(v, start - inset - GAP, sc, cx) {
        left = left.child(chip);
    } else if o.expansion_mode == XM::Collapsible {
        let alpha = if hide_collapse {
            v.overlays.val(OV_COL_REV)
        } else {
            1.
        };
        if alpha > 0.01 {
            let collapse = action("expanded-collapse-btn", Ic::ChevronsUp, size, sc)
                .opacity(alpha)
                .on_hover(cx.listener(|v, h: &bool, w, cx| v.on_chrome_hover(1, *h, w, cx)));
            left = left.child(on_lmb_safe(
                collapse,
                |v, _, _, cx| v.set_exp(false, cx),
                cx,
            ));
        }
    }
    let lang = v.ctrl(cx).language();
    let search_label = tr(lang, "搜索", "Search", "検索");
    let find = action("expanded-header-search-btn", Ic::Search, size, sc)
        .tooltip(move |w, cx| Tooltip::new(search_label).build(w, cx));
    let mut right = row_center().abs_r_tb(inset).g(GAP).child(on_lmb_safe(
        find,
        |v, _, w, cx| v.toggle_filter_bar(w, cx),
        cx,
    ));
    let (glyph, label) = if o.expanded_content_mode == EM::Icon {
        (Ic::List, tr(lang, "切换到列表", "List view", "リスト表示"))
    } else {
        (
            Ic::LayoutGrid,
            tr(lang, "切换到网格", "Grid view", "グリッド表示"),
        )
    };
    let mode = action("expanded-header-mode-switch-btn", glyph, size, sc)
        .opacity(0.78 + 0.22 * v.overlays.val(OV_HDR_ACT))
        .tooltip(move |w, cx| Tooltip::new(label).build(w, cx));
    right = right.child(on_lmb_safe(
        mode,
        |v, _, w, cx| v.switch_content_mode(w, cx),
        cx,
    ));
    let label = v.ctrl(cx).i18n().get("ContextManage");
    let settings = action("expanded-header-settings-btn", Ic::Settings, size, sc)
        .tooltip(move |w, cx| Tooltip::new(label).build(w, cx));
    right = right.child(on_lmb_safe(
        settings,
        |v, _, _, cx| v.ctrl(cx).open_console(),
        cx,
    ));
    let controls = if v.tx.is_in_morph() {
        crate::motion::LiquidMorphCurve::smoothstep(0.94, 1., v.tx.spring.value())
    } else {
        1.
    };
    header
        .child(
            row.child(left.opacity(controls))
                .child(right.opacity(controls)),
        )
        .children(divider)
        .into_any_element()
}
