//! A drawer appearance editor with its own native popup and independent focus.
use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::{
    Sizable as _,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    slider::{Slider, SliderEvent},
};
use gpui_kit::{
    Anchor, AppContext as _, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use tuckpane_core::models::{NewUserDefaults, ThemeTarget};
use uuid::Uuid;

use super::shared::{OrgUiExt as _, center_box, icon_el, row_center};
use super::{AppC, OrganizerWindowView as Drawer};
use crate::console::{Sl, new_slider, slider_event_f64, sync_slider_value};
use crate::controller::AppEvent;
use crate::controller::appearance::{AppearanceChange, DrawerAppearance, Property};
use crate::theme::{TuckPaneThemeTokens as Tokens, argb_to_hsla, hsla_to_argb};

type Cx<'a> = Context<'a, DrawerAppearanceView>;
pub struct DrawerAppearanceView {
    controller: Entity<AppC>,
    organizer_id: Uuid,
    generation: u64,
    focus: FocusHandle,
    target: ThemeTarget,
    look: DrawerAppearance,
    picker: Entity<ColorPickerState>,
    sliders: [Sl; 3],
    copied: bool,
    _subscriptions: Vec<Subscription>,
}

fn positions(a: DrawerAppearance) -> [f32; 3] {
    let t = a.theme;
    let opacity = if t.solid_color_mode {
        t.solid_opacity
    } else {
        t.transparency
    };
    [
        ((1. - opacity) * 100.).round() as f32,
        a.blur_px() as f32,
        a.radius(),
    ]
}

impl Drawer {
    pub(super) fn open_personalization(&mut self, w: &mut Window, cx: &mut super::Cx) {
        let id = self.organizer_id;
        if self.search.is_some() {
            self.close_filter_bar(w, cx);
        }
        if !self.ctrl(cx).is_organizer_expanded(id) {
            self.set_exp(true, cx);
        }
        self.ctrl(cx).open_drawer_appearance(id);
    }
    pub(super) fn close_personalization(&mut self, _: &mut Window, cx: &mut super::Cx) {
        if self.ctrl(cx).appearance_editor() == Some(self.organizer_id) {
            self.ctrl(cx).close_drawer_appearance(0);
        }
    }
}

impl DrawerAppearanceView {
    pub fn new(
        controller: Entity<AppC>,
        organizer_id: Uuid,
        generation: u64,
        station: bool,
        auto_close: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        let target = if station {
            ThemeTarget::Station
        } else {
            ThemeTarget::Organizer
        };
        let look = DrawerAppearance::resolve(controller.read(cx).state(), organizer_id, target);
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let [alpha, blur, radius] = positions(look);
        let sliders = [
            new_slider(0., 100., 1., alpha, cx),
            new_slider(
                0.,
                (2. * NewUserDefaults::GLASS_BLUR_PX) as f32,
                1.,
                blur,
                cx,
            ),
            new_slider(0., 36., 1., radius, cx),
        ];
        let mut subs = Vec::new();
        for (index, slider) in sliders.iter().enumerate() {
            subs.push(
                cx.subscribe_in(slider, w, move |v, _, ev: &SliderEvent, _, cx| {
                    let panel = &*v;
                    let value = slider_event_f64(ev).round();
                    if value == f64::from(positions(panel.look)[index]) {
                        return;
                    }
                    let (property, value) = match index {
                        0 => (
                            Property::Opacity(panel.look.theme.solid_color_mode),
                            1. - value / 100.,
                        ),
                        1 => (Property::Blur, value / NewUserDefaults::GLASS_BLUR_PX),
                        _ => (Property::Radius(panel.look.theme.solid_color_mode), value),
                    };
                    v.change_appearance(AppearanceChange::Field(property, Some(value.into())), cx);
                }),
            );
        }
        let picker = cx.new(|cx| {
            ColorPickerState::new(w, cx).default_value(argb_to_hsla(look.theme.color_argb))
        });
        subs.push(
            cx.subscribe_in(&picker, w, |v, _, ev: &ColorPickerEvent, _, cx| {
                if let ColorPickerEvent::Change(Some(color)) = ev {
                    let panel = &*v;
                    let value = hsla_to_argb(*color) | 0xFF00_0000;
                    if value != panel.look.theme.color_argb {
                        let p = Property::Color(panel.look.theme.solid_color_mode);
                        v.change_appearance(AppearanceChange::Field(p, Some(value.into())), cx);
                    }
                }
            }),
        );
        subs.push(cx.subscribe_in(&controller, w, |v, ctrl, ev, w, cx| {
            if matches!(
                ev,
                AppEvent::StateChanged
                    | AppEvent::AppearanceChanged(_)
                    | AppEvent::LanguageChanged(_)
            ) || matches!(ev,AppEvent::DrawerAppearanceChanged(id) if *id==v.organizer_id)
            {
                v.sync(ctrl, v.organizer_id, w, cx);
                cx.notify();
            }
        }));
        if auto_close {
            subs.push(cx.observe_window_activation(w, |v, w, cx| {
                if !w.is_window_active() {
                    v.close_personalization(w, cx);
                }
            }));
        }
        Self {
            controller,
            organizer_id,
            generation,
            focus,
            target,
            look,
            picker,
            sliders,
            copied: false,
            _subscriptions: subs,
        }
    }

    fn ctrl<'a>(&self, cx: &'a Cx) -> &'a AppC {
        self.controller.read(cx)
    }

    pub fn qa_material(&mut self, glass: bool, cx: &mut Cx) {
        if !self.ctrl(cx).paths().is_test_mode {
            return;
        }
        if glass {
            self.change_appearance(
                AppearanceChange::Field(Property::Solid, Some(false.into())),
                cx,
            );
            self.change_appearance(
                AppearanceChange::Field(Property::Color(false), Some(0xff253349_u32.into())),
                cx,
            );
            self.change_appearance(
                AppearanceChange::Field(Property::Opacity(false), Some(0.76.into())),
                cx,
            );
        } else {
            self.change_appearance(AppearanceChange::Reset, cx);
        }
    }
    fn change_appearance(&mut self, change: AppearanceChange, cx: &mut Cx) {
        let id = self.organizer_id;
        self.controller.update(cx, |c, cx| {
            if let Err(msg) = c.update_appearance(id, change, cx) {
                c.set_toast(msg, cx);
            }
        });
    }
    fn close_personalization(&self, _: &mut Window, cx: &mut Cx) {
        self.ctrl(cx).close_drawer_appearance(self.generation);
    }

    pub(super) fn sync(&mut self, c: &Entity<AppC>, id: Uuid, w: &mut Window, cx: &mut Cx) {
        let next = DrawerAppearance::resolve(c.read(cx).state(), id, self.target);
        if self.look == next {
            return;
        }
        self.copied = false;
        let old = std::mem::replace(&mut self.look, next);
        if old.theme.color_argb != next.theme.color_argb {
            self.picker.update(cx, |p, cx| {
                p.set_value(argb_to_hsla(next.theme.color_argb), w, cx)
            });
        }
        for (slider, value) in self.sliders.iter().zip(positions(next)) {
            sync_slider_value(slider, value, 0.01, w, cx);
        }
        cx.notify();
    }

    fn content(&self, w: &Window, cx: &mut Cx) -> Div {
        let v = self;
        let id = v.organizer_id;
        let t = v.ctrl(cx).tokens(w);
        let i = v.ctrl(cx).i18n();
        let label = |key| i.get(key).to_string();
        let solid = self.look.theme.solid_color_mode;
        let btn = |active: bool| {
            center_box()
                .cursor_pointer()
                .r(7.)
                .pad_xy(6., 4.)
                .txt(
                    12.,
                    FontWeight::MEDIUM,
                    if active { t.accent } else { t.ink_primary },
                )
                .bg(if active { t.active_pill } else { t.control_bg })
                .hover(|s| s.bg(t.control_bg_hover))
        };
        let close = on_lmb_stop(
            btn(false).child(icon_el(Ic::X, 13., t.ink_secondary)),
            |v, _, w, cx| v.close_personalization(w, cx),
            cx,
        );
        let header = row_center()
            .justify_between()
            .flex_shrink_0()
            .txt(13., FontWeight::SEMIBOLD, t.ink_primary)
            .child(
                row_center()
                    .min_w_0()
                    .g(7.)
                    .child(icon_el(Ic::Palette, 16., t.accent))
                    .child(label("DrawerPersonalize"))
                    .child(
                        div()
                            .min_w_0()
                            .nowrap_clip()
                            .txt(11.5, FontWeight::NORMAL, t.ink_secondary)
                            .child(
                                v.ctrl(cx)
                                    .organizer(id)
                                    .map(|o| o.name.clone())
                                    .unwrap_or_default(),
                            ),
                    ),
            )
            .child(close);
        let mut modes = row_center().g(4.).flex_wrap();
        for (choice, key) in [(true, "ThemeSolidMode"), (false, "ThemeGlassMode")] {
            let button = btn(solid == choice).flex_1().child(label(key));
            modes = modes.child(on_lmb_stop(
                button,
                move |v, _, _, cx| {
                    if solid != choice {
                        v.change_appearance(
                            AppearanceChange::Field(Property::Solid, Some(choice.into())),
                            cx,
                        );
                    }
                },
                cx,
            ));
        }
        modes = modes.children(reset_field(v, Property::Solid, &t, cx));
        let color = ColorPicker::new(&self.picker)
            .small()
            .anchor(Anchor::TopRight)
            .label(format!("#{:06X}", self.look.theme.color_argb & 0xFFFFFF));
        let color_row = row_center()
            .g(4.)
            .child(div().flex_1().child(label("ThemeColorLabel")))
            .child(color)
            .children(reset_field(v, Property::Color(solid), &t, cx));
        let colors = [
            0xff2f2d2d, 0xff252429, 0xff253349, 0xff24403c, 0xff5d465a, 0xffb09778, 0xffd9e1ed,
            0xfff6f6f4,
        ];
        let mut palette = row_center().w_full().justify_between().px(px(1.));
        for color in colors {
            let active = self.look.theme.color_argb == color;
            let rim = if active { t.accent } else { t.border };
            let swatch = center_box()
                .sq(26.)
                .rounded_full()
                .border_color(rim)
                .border_1()
                .cursor_pointer()
                .hover(|s| s.border_color(t.accent))
                .child(
                    div()
                        .sq(if active { 19. } else { 24. })
                        .rounded_full()
                        .bg(argb_to_hsla(color)),
                );
            palette = palette.child(on_lmb_stop(
                swatch,
                move |v, _, _, cx| {
                    if !active {
                        v.change_appearance(
                            AppearanceChange::Field(Property::Color(solid), Some(color.into())),
                            cx,
                        );
                    }
                },
                cx,
            ));
        }
        let mut body = div()
            .col_box()
            .g(12.)
            .child(modes)
            .child(color_row)
            .child(palette);
        let positions = positions(self.look);
        for (index, (key, property, suffix)) in [
            ("ThemeTransparencyLabel", Property::Opacity(solid), "%"),
            ("ThemeBlurStrengthLabel", Property::Blur, " px"),
            ("CornerRadius", Property::Radius(solid), " px"),
        ]
        .into_iter()
        .enumerate()
        {
            let disabled = solid && index == 1;
            let row = row_center()
                .g(4.)
                .child(div().flex_1().child(label(key)))
                .child(if disabled {
                    "—".to_string()
                } else {
                    format!("{:.0}{suffix}", positions[index])
                })
                .children(
                    (!disabled)
                        .then(|| reset_field(v, property, &t, cx))
                        .flatten(),
                );
            let track = div().w_full().px(px(9.)).child(
                Slider::new(&self.sliders[index])
                    .accessibility_label(label(key))
                    .disabled(disabled),
            );
            let row = if disabled { row.opacity(0.55) } else { row };
            let track = if disabled { track.opacity(0.45) } else { track };
            body = body.child(div().col_box().g(2.).child(row).child(track));
        }
        let target = self.target;
        let copy = btn(false).g(4.).child(label("DrawerCopyAppearance"));
        let copy = if self.copied {
            copy.child(icon_el(Ic::Check, 12., t.success))
        } else {
            copy
        };
        let copy = on_lmb_stop(
            copy,
            move |v, _, _, cx| {
                v.controller
                    .update(cx, |c, _| c.copy_appearance(id, target));
                v.copied = true;
                cx.notify();
            },
            cx,
        );
        let mut actions = row_center()
            .w_full()
            .flex_wrap()
            .g(5.)
            .pt(px(9.))
            .border_t_1()
            .border_color(t.border)
            .child(copy);
        if v.ctrl(cx).can_paste_appearance() {
            let paste = btn(false).child(label("DrawerPasteAppearance"));
            actions = actions.child(on_lmb_stop(
                paste,
                |v, _, _, cx| v.change_appearance(AppearanceChange::Paste, cx),
                cx,
            ));
        }
        let reset = btn(false).child(label("DrawerResetAppearance"));
        actions = actions.child(on_lmb_stop(
            reset,
            |v, _, _, cx| v.change_appearance(AppearanceChange::Reset, cx),
            cx,
        ));
        let scroll = div()
            .id("appearance-scroll")
            .overflow_y_scroll()
            .min_h_0()
            .child(body.child(actions));
        div()
            .col_box()
            .size_full()
            .g(14.)
            .pad(15.)
            .bdr(16., t.elevated, t.border)
            .txt(12., FontWeight::NORMAL, t.ink_secondary)
            .child(header)
            .child(scroll)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key == "escape" {
                    v.close_personalization(w, cx);
                }
            }))
    }
}

impl Render for DrawerAppearanceView {
    fn render(&mut self, w: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let lang = self.ctrl(cx).language();
        crate::theme::apply_locale_typography(self.content(w, cx), lang)
    }
}

fn on_lmb_stop<E: InteractiveElement>(
    el: E,
    f: impl Fn(&mut DrawerAppearanceView, &MouseDownEvent, &mut Window, &mut Cx) + 'static,
    cx: &mut Cx,
) -> E {
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |v, e, w, cx| {
            cx.stop_propagation();
            f(v, e, w, cx);
        }),
    )
}

fn reset_field(v: &DrawerAppearanceView, p: Property, t: &Tokens, cx: &mut Cx) -> Option<Div> {
    if !v.ctrl(cx).has_local_field(v.organizer_id, p) {
        return None;
    }
    let button = center_box()
        .sq(19.)
        .cursor_pointer()
        .rounded_full()
        .hover(|s| s.bg(t.control_bg_hover))
        .child(icon_el(Ic::RotateCcw, 12., t.accent));
    Some(on_lmb_stop(
        button,
        move |v, _, _, cx| v.change_appearance(AppearanceChange::Field(p, None), cx),
        cx,
    ))
}
