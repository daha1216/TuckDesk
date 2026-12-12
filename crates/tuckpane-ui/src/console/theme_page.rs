//! Edit one default material at a time, with a live, local preview.
mod preview;

use super::{SegStyle, glide_segmented};
use gpui_kit::Anchor;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::slider::SliderEvent;
use tuckpane_core::models::{
    OrganizerTextColor as TextCol, THEME_PRESET_SWATCHES, ThemeBackgroundMode as BgMode,
    ThemeTarget as Tt, ThemeValues,
};

use crate::console::prelude::*;
use crate::motion::{self, LazyFrameClock};
use crate::theme::{argb_to_hsla, hsla_to_argb};
use crate::widgets::color_swatch_row;

const THEME_SLIDER_W: f32 = 196.0;
const BLUR_LO: f32 = Gs::MINIMUM_THEME_BLUR_STRENGTH as f32;
const BLUR_HI: f32 = Gs::MAXIMUM_THEME_BLUR_STRENGTH as f32;

pub(crate) struct ThemePage {
    controller: Ctrl,
    target: Tt,
    opacity_slider: Sl,
    blur_slider: Sl,
    radius_slider: Sl,
    color_picker: Entity<ColorPickerState>,
    target_pill: GlidePill,
    mode_pill: GlidePill,
    text_color_pill: GlidePill,
    anim_clock: LazyFrameClock,
    _subscriptions: Vec<Subscription>,
}

impl ThemePage {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let init = Tt::Organizer;
        let (vals, text_col) = {
            let s = ctrl.read(cx).settings();
            (s.get_theme(init), s.organizer_text_color)
        };
        let opacity_slider = new_slider(0.0, 1.0, 0.01, active_op(vals) as f32, cx);
        let blur_slider = new_slider(BLUR_LO, BLUR_HI, 0.05, vals.blur_strength as f32, cx);
        let radius_slider = new_slider(
            0.0,
            36.0,
            1.0,
            ctrl.read(cx).settings().material_radii
                [crate::theme::material_radius_index(init, vals.solid_color_mode)]
                as f32,
            cx,
        );
        let s4 = cx.subscribe_in(&radius_slider, w, |t, _, ev: &SliderEvent, _, cx| {
            let v = slider_event_f64(ev).round().clamp(0.0, 36.0);
            mutate_gs(&t.controller, cx, |g| {
                let index = crate::theme::material_radius_index(
                    t.target,
                    g.get_theme(t.target).solid_color_mode,
                );
                g.material_radii[index] = v;
            });
        });
        let col0 = argb_to_hsla(vals.color_argb | 0xFF00_0000);
        let color_picker = cx.new(|cx| ColorPickerState::new(w, cx).default_value(col0));
        let s1 = cx.subscribe_in(&opacity_slider, w, |t, _, ev: &SliderEvent, _, cx| {
            let v = 1.0 - slider_event_f64(ev);
            t.mutate_theme(cx, |cur| {
                if cur.solid_color_mode {
                    cur.solid_opacity = Gs::normalize_solid_theme_opacity(v);
                } else {
                    cur.transparency = Gs::normalize_theme_transparency(v);
                }
            });
        });
        let s2 = cx.subscribe_in(&blur_slider, w, |t, _, ev: &SliderEvent, _, cx| {
            let v = slider_event_f64(ev);
            t.mutate_theme(cx, |cur| {
                cur.blur_strength = Gs::normalize_theme_blur_strength(v)
            });
        });
        let s3 = cx.subscribe_in(&color_picker, w, |t, _, ev: &ColorPickerEvent, _, cx| {
            if let ColorPickerEvent::Change(Some(color)) = ev {
                let argb = hsla_to_argb(*color) | 0xFF00_0000;
                t.mutate_theme(cx, |cur| cur.color_argb = argb);
            }
        });
        Self {
            controller: ctrl,
            target: init,
            opacity_slider,
            blur_slider,
            radius_slider,
            color_picker,
            target_pill: GlidePill::new(target_idx(init)),
            mode_pill: GlidePill::new(mode_idx(vals.background_mode())),
            text_color_pill: GlidePill::new(text_color_idx(text_col)),
            anim_clock: LazyFrameClock::new(),
            _subscriptions: vec![s1, s2, s3, s4],
        }
    }

    fn mutate_theme(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut ThemeValues)) {
        let target = self.target;
        mutate_gs(&self.controller, cx, |g| {
            let mut cur = g.get_theme(target);
            f(&mut cur);
            g.set_theme(target, cur);
        });
    }

    pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let (vals, text_col, anim) = (
            c.settings().get_theme(self.target),
            c.settings().organizer_text_color,
            motion::should_animate_cx(c, cx),
        );
        let r = c.settings().material_radii
            [crate::theme::material_radius_index(self.target, vals.solid_color_mode)];
        sync_slider_value(&self.radius_slider, r as f32, 0.01, w, cx);
        sync_slider_value(&self.opacity_slider, active_op(vals) as f32, 0.004, w, cx);
        sync_slider_value(&self.blur_slider, vals.blur_strength as f32, 0.01, w, cx);
        let col = argb_to_hsla(vals.color_argb | 0xFF00_0000);
        self.color_picker
            .update(cx, |pk, cx| pk.set_value(col, w, cx));
        self.mode_pill
            .sync_target(mode_idx(vals.background_mode()), anim, w.scale_factor());
        self.text_color_pill
            .sync_target(text_color_idx(text_col), anim, w.scale_factor());
        cx.notify();
    }

    fn select_target(&mut self, target: Tt, w: &mut Window, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        self.target = target;
        let anim = motion::should_animate_cx(self.controller.read(cx), cx);
        self.target_pill
            .sync_target(target_idx(target), anim, w.scale_factor());
        self.sync_from_controller(w, cx);
    }

    fn set_mode(&mut self, mode: BgMode, w: &mut Window, cx: &mut Context<Self>) {
        self.mutate_theme(cx, |cur| {
            cur.solid_color_mode = mode == BgMode::Solid;
            cur.fully_transparent = false;
        });
        self.sync_from_controller(w, cx);
    }

    fn set_text_color(&mut self, next: TextCol, w: &mut Window, cx: &mut Context<Self>) {
        let anim = motion::should_animate_cx(self.controller.read(cx), cx);
        self.text_color_pill
            .sync_target(text_color_idx(next), anim, w.scale_factor());
        mutate_gs(&self.controller, cx, |g| g.organizer_text_color = next);
        cx.notify();
    }

    pub(super) fn qa_material(
        &mut self,
        station: bool,
        solid: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_target(if station { Tt::Station } else { Tt::Organizer }, w, cx);
        self.set_mode(if solid { BgMode::Solid } else { BgMode::Glass }, w, cx);
    }

    fn reset_visible(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        mutate_gs(&self.controller, cx, |g| reset_material(g, self.target));
        self.sync_from_controller(w, cx);
    }
}

impl Render for ThemePage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (animate, tokens, i18n, settings, values) = {
            let c = self.controller.read(cx);
            let s = c.settings().clone();
            (
                motion::should_animate_cx(c, cx),
                c.tokens(w),
                c.i18n(),
                s.clone(),
                s.get_theme(self.target),
            )
        };
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let (t, mode, sc) = (p.t, values.background_mode(), w.scale_factor());
        self.target_pill
            .sync_target(target_idx(self.target), animate, sc);
        self.mode_pill.sync_target(mode_idx(mode), animate, sc);
        self.text_color_pill.sync_target(
            text_color_idx(settings.organizer_text_color),
            animate,
            sc,
        );
        let pills = &mut [
            &mut self.target_pill,
            &mut self.mode_pill,
            &mut self.text_color_pill,
        ];
        advance_pill_clock(animate, &mut self.anim_clock, "console.theme", pills, w);

        let t_lbls: Vec<Sh> = ["ThemeTargetOrganizer", "NavStations"]
            .into_iter()
            .map(|k| p.s(k).into())
            .collect();
        let (pg_t, pg_sw, pg_m, pg_tc) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );
        let (c_sw, cur_t, pk_ref) = (
            self.controller.clone(),
            self.target,
            self.color_picker.clone(),
        );
        let featured: Vec<_> = THEME_PRESET_SWATCHES
            .iter()
            .map(|&a| argb_to_hsla(a | 0xFF00_0000))
            .collect();

        let on_t = move |idx: usize, w: &mut Window, cx: &mut App| {
            let next = [Tt::Organizer, Tt::Station][idx.min(1)];
            let _ = pg_t.update(cx, |pg, cx| pg.select_target(next, w, cx));
        };
        let pairs: Vec<_> = t_lbls.into_iter().map(|s| (None, s)).collect();
        let target = glide_segmented(
            "theme-target-tabs",
            t,
            &self.target_pill,
            &pairs,
            target_idx(self.target),
            SegStyle::Accent,
            on_t,
        );
        let on_sw = move |argb: u32, w: &mut Window, cx: &mut App| {
            mutate_gs(&c_sw, cx, |g| {
                let mut cur = g.get_theme(cur_t);
                cur.color_argb = argb | 0xFF00_0000;
                g.set_theme(cur_t, cur);
            });
            pk_ref.update(cx, |pk, cx| {
                pk.set_value(argb_to_hsla(argb | 0xFF00_0000), w, cx)
            });
            let _ = pg_sw.update(cx, |_, cx| cx.notify());
        };
        let sw = color_swatch_row(
            "theme-color-swatches",
            t,
            &THEME_PRESET_SWATCHES,
            values.color_argb,
            on_sw,
        );
        let pk = ColorPicker::new(&self.color_picker)
            .small()
            .anchor(Anchor::TopRight);
        let pk = pk.featured_colors(featured).label(p.s("ThemeCustomColor"));
        let c_row = row_b(10.)
            .w_full()
            .py(px(6.))
            .flex_wrap()
            .child(txt_m(13., t.ink_primary, p.s("ThemeColorLabel")))
            .ch2(sw, pk);
        let tc_lbls: Vec<Sh> = [
            "OrganizerTextColorAuto",
            "OrganizerTextColorWhite",
            "OrganizerTextColorBlack",
        ]
        .into_iter()
        .map(|k| p.s(k).into())
        .collect();
        let on_tc = move |idx: usize, w: &mut Window, cx: &mut App| {
            let next = [TextCol::Auto, TextCol::White, TextCol::Black][idx.min(2)];
            let _ = pg_tc.update(cx, |pg, cx| pg.set_text_color(next, w, cx));
        };
        let tc_row = any(setting_segmented_row(
            t,
            p.s("OrganizerTextColorTitle"),
            None,
            "theme-text-color-tabs",
            &tc_lbls,
            text_color_idx(settings.organizer_text_color),
            &self.text_color_pill,
            on_tc,
        ));
        let m_lbls: Vec<Sh> = vec![p.s("ThemeGlassMode").into(), p.s("ThemeSolidMode").into()];
        let bl_sl = setting_slider_row(
            t,
            p.s("ThemeBlurStrengthLabel"),
            None,
            &self.blur_slider,
            format!("{:.0} px", values.blur_strength * 24.0),
            false,
            THEME_SLIDER_W,
        );
        let bl_rev = collapsible_panel(
            "theme-blur-slider",
            mode == BgMode::Glass,
            col(4.0).pt(px(4.0)).ch2(card_divider(t), bl_sl),
        );
        let op_sl = setting_slider_row(
            t,
            p.s("ThemeTransparencyLabel"),
            None,
            &self.opacity_slider,
            pct(active_op(values)),
            false,
            THEME_SLIDER_W,
        );
        let sl_b = col(3.0)
            .w_full()
            .pt(px(3.0))
            .ch2(card_divider(t), c_row)
            .ch2(card_divider(t), op_sl)
            .child(bl_rev)
            .child(card_divider(t))
            .child(p.sl(
                "CornerRadius",
                &self.radius_slider,
                format!(
                    "{:.0} px",
                    settings.material_radii
                        [crate::theme::material_radius_index(self.target, values.solid_color_mode)]
                ),
                THEME_SLIDER_W,
            ));
        let sl_rev = collapsible_panel(
            "theme-glass-sliders",
            mode != BgMode::FullyTransparent,
            sl_b,
        );
        let on_m = move |idx: usize, w: &mut Window, cx: &mut App| {
            let next = [BgMode::Glass, BgMode::Solid][idx.min(1)];
            let _ = pg_m.update(cx, |pg, cx| pg.set_mode(next, w, cx));
        };
        let m_row = setting_segmented_row(
            t,
            p.s("ThemeModeLabel"),
            None,
            "theme-mode-tabs",
            &m_lbls,
            mode_idx(mode),
            &self.mode_pill,
            on_m,
        );
        let reset = Button::new("reset-visible-material")
            .ghost()
            .xsmall()
            .ic(Ic::RotateCcw, 13.)
            .label(p.tr("重置当前材质", "Reset material", "現在の素材をリセット"))
            .click(cx, |page, w, cx| page.reset_visible(w, cx));
        let mat_t = p.tr("默认外观", "Default appearance", "既定の外観");
        let material = setting_section_card(
            t,
            Ic::Palette,
            mat_t,
            Some(any(reset)),
            None,
            col(0.).w_full().ch2(m_row, sl_rev),
        );
        let head = row_b(8.)
            .w_full()
            .ch2(page_header(t, p.s("NavTheme"), None), target);
        let sample = preview::render(p, self.target, values, &settings);
        let rest = p.card(
            Ic::SlidersHorizontal,
            p.tr("文字与动效", "Text and motion", "文字と動き"),
            [
                tc_row,
                p.tog(
                    &settings,
                    &gs_toggle!("theme-reduce-motion", "ReduceMotion", reduce_motion),
                ),
            ],
        );
        page_scroll_shell(
            "console-theme-scroll",
            12.,
            head,
            [sample, any(material), any(rest)],
        )
    }
}

macro_rules! theme_page_fns {
    ($($item:item)*) => { $($item)* };
}
theme_page_fns! {
    const fn target_idx(t: Tt) -> usize { match t { Tt::Station => 1, _ => 0 } }
    const fn mode_idx(m: BgMode)->usize {matches!(m, BgMode::Solid) as usize}
    const fn text_color_idx(c: TextCol) -> usize {
        match c {
            TextCol::Auto => 0,
            TextCol::White => 1,
            TextCol::Black => 2,
        }
    }
    fn active_op(v: ThemeValues) -> f64 { 1.0 - pick(v.solid_color_mode, v.solid_opacity, v.transparency) }
}

fn reset_material(gs: &mut Gs, target: Tt) {
    use tuckpane_core::models::NewUserDefaults as Defaults;
    let mut active = gs.get_theme(target);
    active.fully_transparent = false;
    active.color_argb = Defaults::material_color(active.solid_color_mode);
    if active.solid_color_mode {
        active.solid_opacity = 1.;
    } else {
        active.transparency = Defaults::GLASS_OPACITY;
        active.blur_strength = Gs::DEFAULT_THEME_BLUR_STRENGTH;
    }
    gs.material_radii[crate::theme::material_radius_index(target, active.solid_color_mode)] =
        Defaults::CORNER_RADIUS_PX;
    gs.set_theme(target, active);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuckpane_core::models::NewUserDefaults;

    #[test]
    fn first_switch_from_v16_preserves_custom_color_on_return() {
        let mut gs = Gs::default();
        let mut current = gs.get_theme(Tt::Organizer);
        current.color_argb = 0xFFB4_5787;
        current.solid_color_mode = false;
        gs.set_theme(Tt::Organizer, current);
        gs.inactive_material_colors = [None; 2];
        current.solid_color_mode = true;
        gs.set_theme(Tt::Organizer, current);
        let mut switched = gs.get_theme(Tt::Organizer);
        assert_eq!(switched.color_argb, NewUserDefaults::SOLID_COLOR_ARGB);
        switched.solid_color_mode = false;
        gs.set_theme(Tt::Organizer, switched);
        assert_eq!(gs.get_theme(Tt::Organizer).color_argb, current.color_argb);
    }

    #[test]
    fn resetting_one_material_keeps_the_other_and_the_station() {
        let mut gs = NewUserDefaults::create_state().global_settings;
        let station = gs.get_theme(Tt::Station);
        let mut solid = gs.get_theme(Tt::Organizer);
        solid.color_argb = 0xFF62_4871;
        solid.solid_opacity = 0.8;
        gs.set_theme(Tt::Organizer, solid);
        gs.material_radii = [31., 2., 25., 23.];
        let mut glass = solid;
        glass.solid_color_mode = false;
        glass.color_argb = 0xff12_3456;
        glass.blur_strength = 1.8;
        glass.transparency = 0.2;
        gs.set_theme(Tt::Organizer, glass);
        reset_material(&mut gs, Tt::Organizer);
        let mut value = gs.get_theme(Tt::Organizer);
        assert!(!value.solid_color_mode);
        assert_eq!(value.color_argb, NewUserDefaults::GLASS_COLOR_ARGB);
        assert_eq!((value.transparency, value.blur_strength), (0.64, 1.0));
        assert_eq!(gs.material_radii, [31., 19., 25., 23.]);
        assert_eq!(gs.get_theme(Tt::Station).color_argb, station.color_argb);
        value.solid_color_mode = true;
        gs.set_theme(Tt::Organizer, value);
        let original = gs.get_theme(Tt::Organizer);
        assert_eq!(
            (original.color_argb, original.solid_opacity),
            (solid.color_argb, 0.8)
        );
        reset_material(&mut gs, Tt::Organizer);
        let original = gs.get_theme(Tt::Organizer);
        assert_eq!(
            (original.color_argb, original.solid_opacity),
            (NewUserDefaults::SOLID_COLOR_ARGB, 1.)
        );
        assert_eq!(gs.material_radii, [19., 19., 25., 23.]);
    }
}
