//! Console settings & management window (`960×680` default, six navigation categories)
//! styled with the **A+B Adaptive Dual Theme**, plus shared declarative Console primitives.

mod display;
mod interaction;
mod manage;
mod menus;
mod system;
mod theme_page;
mod update;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as Ic;
use gpui_kit::base::{GlobalState as BaseGlobalState, TextSelection};
use gpui_kit::component::badge::Badge;
use gpui_kit::component::button::{Button, ButtonVariant as Bv, ButtonVariants as _};
use gpui_kit::component::collapsible::Collapsible;
use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, IndexPath, Sizable as _, TitleBar};
use gpui_kit::{
    AnyElement as AnyEl, App, AppContext as _, BorderStyle, Bounds, BoxShadow, Context, Corners,
    Div, Edges, ElementId as ElId, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseMoveEvent, ParentElement as _, Pixels, Render, SharedString as Sh,
    StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, point,
    prelude::FluentBuilder as _, px, quad, size,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::{AppLanguage, GlobalSettings as Gs, OrganizerDockEdge, ThemeTarget};

use crate::controller::{AppController, AppEvent};
use crate::dialogs::open_message_dialog;
use crate::motion::{
    self, LazyFrameClock, LiquidMorphCurve, LiquidSpring1D, SemanticIconKind, SemanticIconMotion,
    SemanticIconSample, within_dpi_deadband,
};
use crate::theme::{
    AppearancePreference as Ap, TuckPaneThemeTokens as Tokens, apply_locale_typography, hex_rgb,
    rgba_u8, sync_gpui_theme,
};
pub(crate) use crate::widgets::{
    MeasuredRectSlot, UiExt, any, bento_card, bold_reserved_label, bold_reserved_label_start,
    box_el, card_col, card_divider, card_row, col, icon_px, icon_tile, measure_bounds_on_prepaint,
    measure_container_on_prepaint, pick, row, row_b, setting_row, shadow_box, toast_pill, txt,
    txt_m, txt_sb,
};

use self::{
    display::DisplayPage, interaction::InteractionPage, manage::ManagePage, menus::MenusPage,
    system::SystemPage, theme_page::ThemePage, update::UpdatePage,
};

const TAB_REVEAL_Y: f32 = 8.0;
const TAB_FADE_SECS: f32 = 0.155;
const TOAST_AUTO_HIDE_MS: u64 = 3500;

pub(crate) fn is_installed_distribution() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(tuckpane_win32::updater::detect_installed_distribution)
}

pub(crate) fn edition_label(i18n: I18n) -> String {
    i18n.get(pick(
        is_installed_distribution(),
        "UpdateInstalledEdition",
        "UpdatePortableEdition",
    ))
    .to_string()
}

pub(crate) trait SelVal: Clone + PartialEq + 'static {}
impl<T: Clone + PartialEq + 'static> SelVal for T {}
pub(crate) type Opts<T> = Vec<SelectOption<T>>;
pub(crate) type Sel<T> = Entity<SelectState<Opts<T>>>;
pub(crate) type Sl = Entity<SliderState>;
pub(crate) type SlCfg = (f32, f32, f32, f32);
pub(crate) type Ctrl = Entity<AppController>;
pub(crate) type Inp = Entity<InputState>;

pub(crate) mod prelude {
    pub(crate) use gpui_kit::assets::IconName as Ic;
    pub(crate) use gpui_kit::component::button::{Button, ButtonVariants as _};
    pub(crate) use gpui_kit::component::{Disableable as _, Sizable as _};
    pub(crate) use gpui_kit::{
        AnyElement as AnyEl, App, AppContext as _, Context, Div, Entity, FontWeight, Hsla,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString as Sh,
        StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
        prelude::FluentBuilder as _, px,
    };
    pub(crate) use tuckpane_core::i18n::I18n;
    pub(crate) use tuckpane_core::models::{AppLanguage, GlobalSettings as Gs};

    pub(crate) use super::{
        BtnExt as _, Ctrl, GlidePill, IconCueRunner, Inp, InteractiveUiExt as _, Opts, PageCtx,
        Sel, SelectOption, Sl, ToggleSpec, TsSpec, UiExt as _, advance_pill_clock, alert_banner,
        any, box_el, build_indexed_sliders, card_col, card_row, col, collapsible_panel,
        enum_options, format_version_tag, gs_toggle, icon_px, icon_tile, is_installed_distribution,
        localize_dock_edge, mutate_gs, new_inp, new_select, new_slider, page_header,
        page_scroll_shell, pct, pick, readonly_path_box, resolve_default_storage_str, row, row_b,
        run_ctrl_op, section_header, semantic_button_content, set_inp, set_items, set_sel,
        setting_action_row, setting_section_card, setting_segmented_row, setting_select_row,
        setting_slider_row, setting_switch_row, shadow_box, show_error_dialog, slider_event_f64,
        spawn_path_picker, sub_select, sync_indexed_sliders, sync_select_items, sync_slider_value,
        tr, ts_spec, txt, txt_m, txt_sb,
    };
    pub(crate) use crate::motion::{SemanticIconKind, icon_motion_id};
    pub(crate) use crate::widgets::{StatusPillVariant as Spv, card_divider, status_pill};
}

pub(crate) struct ToggleSpec(
    pub &'static str,
    pub &'static str,
    pub fn(&Gs) -> bool,
    pub fn(&mut Gs, bool),
);
pub(crate) struct TsSpec {
    pub tog: ToggleSpec,
    pub cid: &'static str,
    pub skey: &'static str,
}
macro_rules! gs_toggle {
    ($id:literal, $key:literal, $f:ident) => {
        crate::console::ToggleSpec($id, $key, |g| g.$f, |g, v| g.$f = v)
    };
}
macro_rules! ts_spec {
    ($id:literal, $key:literal, $f:ident, $cid:literal, $sk:literal) => {
        crate::console::TsSpec {
            tog: gs_toggle!($id, $key, $f),
            cid: $cid,
            skey: $sk,
        }
    };
}
pub(crate) use gs_toggle;
pub(crate) use ts_spec;

macro_rules! console_items {
    ($($item:item)*) => { $($item)* };
}
console_items! {
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct SelectOption<V: Clone + PartialEq> { pub label: Sh, pub value: V }
    impl<V: Clone + PartialEq> SelectOption<V> {
        pub fn new(label: impl Into<Sh>, value: V) -> Self { Self { label: label.into(), value } }
    }
    impl<V: Clone + PartialEq> SelectItem for SelectOption<V> {
        type Value = V;
        fn title(&self) -> Sh { self.label.clone() }
        fn value(&self) -> &Self::Value { &self.value }
    }
    /// Six top-level pages. Secondary views share the navigation indicator.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum ConsoleTab { System,Theme,Interaction,Organizers,Auto,Update,Display,Menus,Stations }
    impl ConsoleTab {
        pub const ALL: [Self; 6] = [Self::System,Self::Theme,Self::Interaction,Self::Organizers,Self::Auto,Self::Update];
        const fn parent(self) -> Self {
            match self { Self::Display | Self::Menus => Self::Interaction, Self::Stations => Self::Organizers,_=> self }
        }
        const fn meta(self) -> (&'static str, Ic, &'static str) {
            match self {
                Self::System => ("NavSystem", Ic::Settings, "system"), Self::Display => ("NavDisplay", Ic::Eye, "display"),
                Self::Menus => ("NavMenus", Ic::List, "menus"), Self::Interaction => ("NavInteraction", Ic::MousePointerClick, "interaction"),
                Self::Theme => ("NavTheme", Ic::Palette, "theme"), Self::Organizers => ("NavDrawers", Ic::LayoutGrid, "organizers"),
                Self::Stations => ("NavStations", Ic::PanelRight, "stations"), Self::Auto=>("NavAuto",Ic::Sparkles,"auto"),
                Self::Update => ("NavUpdate", Ic::Download, "update"),
            }
        }
        pub const fn label_key(self) -> &'static str { self.meta().0 }
        pub const fn icon(self) -> Ic { self.meta().1 }
        pub const fn index(self) -> usize { self.parent() as usize }
        pub const fn slug(self) -> &'static str { self.meta().2 }
        pub const fn manage_category(self) -> Option<ThemeTarget> {
            match self { Self::Organizers => Some(ThemeTarget::Organizer),
                Self::Stations => Some(ThemeTarget::Station), _ => None }
        }
    }
}

fn brand_mark(size: f32) -> impl IntoElement {
    static LOGO: OnceLock<Arc<gpui_kit::Image>> = OnceLock::new();
    gpui_kit::img(
        LOGO.get_or_init(|| {
            Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                include_bytes!("../../../tuckpane-app/assets/TuckDesk.png").to_vec(),
            ))
        })
        .clone(),
    )
    .size(px(size))
}

/// Top-level Console settings & management window view (`960×680` default).
pub struct ConsoleWindowView {
    controller: Ctrl,
    active_tab: ConsoleTab,
    system_page: Entity<SystemPage>,
    display_page: Entity<DisplayPage>,
    menus_page: Entity<MenusPage>,
    interaction_page: Entity<InteractionPage>,
    theme_page: Entity<ThemePage>,
    manage_page: Entity<ManagePage>,
    update_page: Entity<UpdatePage>,
    sidebar_pill: GlidePill,
    appearance_pill: GlidePill,
    tab_reveal_y: LiquidSpring1D,
    tab_fade_elapsed: f32,
    tab_fade_active: bool,
    toast_message: Option<String>,
    toast_seq: u64,
    anim_clock: LazyFrameClock,
    _subscriptions: Vec<Subscription>,
}

impl ConsoleWindowView {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let (pref, lang) = (ctrl.read(cx).appearance(), ctrl.read(cx).language());
        let _ = sync_gpui_theme(pref, lang, Some(w), cx);
        let c = &ctrl;
        let sub_ctrl = cx.subscribe_in(&ctrl, w, |this, _, ev: &AppEvent, w, cx| {
            match ev {
                AppEvent::LanguageChanged(_) => {
                    this.system_page
                        .update(cx, |p, cx| p.sync_from_controller(w, cx));
                    this.display_page
                        .update(cx, |p, cx| p.sync_from_controller(w, cx));
                    this.interaction_page
                        .update(cx, |p, cx| p.sync_from_controller(w, cx));
                    this.manage_page
                        .update(cx, |p, cx| p.sync_from_controller(w, cx));
                }
                AppEvent::AppearanceChanged(p) => this.retarget_appearance(*p, w, cx),
                AppEvent::TransferChanged => this
                    .system_page
                    .update(cx, |page, cx| page.transfer_changed(cx)),

                AppEvent::SaveStatusChanged
                | AppEvent::WindowAvailabilityChanged
                | AppEvent::OrganizersCreated(_)
                | AppEvent::UpdateStateChanged => {}
                AppEvent::StatusMessage(msg) => this.show_toast(msg.clone(), cx),
                _ => return,
            }
            cx.notify();
        });
        let sub_app = cx.observe_window_appearance(w, |this, w, cx| {
            let c = this.controller.read(cx);
            if c.appearance() == Ap::System {
                let _ = sync_gpui_theme(Ap::System, c.language(), Some(w), cx);
                cx.notify();
            }
        });
        Self {
            system_page: cx.new(|cx| SystemPage::new(c.clone(), w, cx)),
            display_page: cx.new(|cx| DisplayPage::new(c.clone(), w, cx)),
            menus_page: cx.new(|cx| MenusPage::new(c.clone(), cx)),
            interaction_page: cx.new(|cx| InteractionPage::new(c.clone(), w, cx)),
            theme_page: cx.new(|cx| ThemePage::new(c.clone(), w, cx)),
            manage_page: cx.new(|cx| ManagePage::new(c.clone(), ThemeTarget::Organizer, w, cx)),
            update_page: cx.new(|cx| UpdatePage::new(c.clone(), cx)),
            controller: ctrl,
            active_tab: ConsoleTab::System,
            sidebar_pill: GlidePill::new(0),
            appearance_pill: GlidePill::new(ap_idx(pref)),
            tab_reveal_y: LiquidSpring1D::new(0.0, motion::SNAPPY_PILL_SPRING),
            tab_fade_elapsed: TAB_FADE_SECS,
            tab_fade_active: false,
            toast_message: None,
            toast_seq: 0,
            anim_clock: LazyFrameClock::new(),
            _subscriptions: vec![sub_ctrl, sub_app],
        }
    }

    fn show_toast(&mut self, msg: String, cx: &mut Context<Self>) {
        if msg.trim().is_empty() {
            return;
        }
        self.toast_seq = self.toast_seq.wrapping_add(1).max(1);
        let seq = self.toast_seq;
        self.toast_message = Some(msg);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_AUTO_HIDE_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_seq == seq {
                    view.toast_message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn retarget_appearance(&mut self, pref: Ap, w: &Window, cx: &Context<Self>) {
        let anim = motion::should_animate_cx(self.controller.read(cx), cx);
        self.appearance_pill
            .sync_target(ap_idx(pref), anim, w.scale_factor());
    }
    fn has_active_anim(&self) -> bool {
        !self.sidebar_pill.is_settled()
            || !self.appearance_pill.is_settled()
            || !self.tab_reveal_y.is_settled()
            || self.tab_fade_active
    }

    fn advance_frame_animations(&mut self, w: &mut Window, cx: &Context<Self>) {
        let c = self.controller.read(cx);
        let (anim, pref, sc) = (
            motion::should_animate_cx(c, cx),
            c.appearance(),
            w.scale_factor(),
        );
        self.sidebar_pill
            .sync_target(self.active_tab.index(), anim, sc);
        self.appearance_pill.sync_target(ap_idx(pref), anim, sc);
        if !anim || !self.has_active_anim() {
            if !anim && self.has_active_anim() {
                self.sidebar_pill.snap_to_current();
                self.appearance_pill.snap_to_current();
                self.tab_reveal_y.snap(0.0);
                (self.tab_fade_elapsed, self.tab_fade_active) = (TAB_FADE_SECS, false);
            }
            self.anim_clock.reset();
            motion::record_frame_probe("console", false);
            return;
        }
        let dt = self.anim_clock.step();
        step_pills(
            &mut [&mut self.sidebar_pill, &mut self.appearance_pill],
            dt,
            sc,
        );
        self.tab_reveal_y.step_deadband(dt, sc);
        if self.tab_fade_active {
            self.tab_fade_elapsed = (self.tab_fade_elapsed + dt).min(TAB_FADE_SECS);
            self.tab_fade_active = self.tab_fade_elapsed < TAB_FADE_SECS;
        }
        let active = self.has_active_anim();
        self.anim_clock.reset_if_settled(!active);
        motion::record_frame_probe("console", active);
        if active {
            w.request_animation_frame();
        }
    }

    #[doc(hidden)]
    pub fn qa_material(&self, station: bool, solid: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.controller.read(cx).paths().is_test_mode {
            return;
        }
        self.theme_page
            .update(cx, |v, cx| v.qa_material(station, solid, w, cx));
    }
    pub fn select_tab(&mut self, tab: ConsoleTab, w: &mut Window, cx: &mut Context<Self>) {
        let prev = self.active_tab;
        self.active_tab = tab;
        if prev != tab {
            let anim = motion::should_animate_cx(self.controller.read(cx), cx);
            self.sidebar_pill
                .sync_target(tab.index(), anim, w.scale_factor());
            if anim {
                let y = pick(tab.index() > prev.index(), TAB_REVEAL_Y, -TAB_REVEAL_Y);
                self.tab_reveal_y = LiquidSpring1D::new(y, motion::SNAPPY_PILL_SPRING);
                self.tab_reveal_y.set_target(0.0);
                (self.tab_fade_elapsed, self.tab_fade_active) = (0.0, true);
            } else {
                self.tab_reveal_y.snap(0.0);
                (self.tab_fade_elapsed, self.tab_fade_active) = (TAB_FADE_SECS, false);
            }
        }
        match tab {
            ConsoleTab::System | ConsoleTab::Auto => self.system_page.update(cx, |p, cx| {
                p.auto_page = tab == ConsoleTab::Auto;
                p.sync_from_controller(w, cx)
            }),
            ConsoleTab::Display => self
                .display_page
                .update(cx, |p, cx| p.sync_from_controller(w, cx)),
            ConsoleTab::Interaction => self
                .interaction_page
                .update(cx, |p, cx| p.sync_from_controller(w, cx)),
            ConsoleTab::Theme => self
                .theme_page
                .update(cx, |p, cx| p.sync_from_controller(w, cx)),
            _ => {
                if let Some(cat) = tab.manage_category() {
                    self.manage_page
                        .update(cx, |p, cx| p.set_category(cat, w, cx));
                }
            }
        }
        cx.notify();
    }

    fn render_title_bar(&self, t: &Tokens, i18n: I18n, cx: &mut Context<Self>) -> AnyEl {
        let logo = brand_mark(27.0);
        let mut title = i18n.get("AppTitle").to_string();
        if self.controller.read(cx).paths().is_test_mode {
            title.push_str("  ·  Preview");
        }
        let ttl = txt_sb(15., t.ink_primary, title);
        let brand = row(10.0).pl(px(4.0)).ch2(logo, ttl);
        let bar = TitleBar::new()
            .h_(43.0)
            .bg(t.sidebar)
            .border_color(t.border);
        let bar = bar.child(row(0.).w_full().child(brand));
        let end_sel = |w: &mut Window, cx: &mut App| {
            BaseGlobalState::suppress_text_selection(cx);
            TextSelection::end(w, cx);
        };
        let d = div()
            .id("console-titlebar-drag-guard")
            .w_full()
            .flex_shrink_0();
        let d = d.on_mouse_down(MouseButton::Left, move |_, w, cx| end_sel(w, cx));
        let d = d.on_mouse_move(move |ev: &MouseMoveEvent, w, cx| {
            if ev.pressed_button == Some(MouseButton::Left) {
                end_sel(w, cx);
            }
        });
        any(d.child(bar))
    }

    fn appearance_selector(
        &self,
        t: &Tokens,
        lang: AppLanguage,
        cur: Ap,
        cx: &mut Context<Self>,
    ) -> Div {
        let (view, ctrl) = (cx.entity().downgrade(), self.controller.clone());
        let items: Vec<_> = Ap::ALL
            .into_iter()
            .map(|p| (None, p.label(lang).into()))
            .collect();
        let on_sel = move |idx: usize, w: &mut Window, cx: &mut App| {
            let pref = Ap::ALL[idx.min(2)];
            let _ = view.update(cx, |this, cx| this.retarget_appearance(pref, w, cx));
            ctrl.update(cx, |c, cx| c.set_appearance(pref, Some(w), cx));
        };
        let pill = glide_segmented(
            "console-appearance",
            t,
            &self.appearance_pill,
            &items,
            ap_idx(cur),
            SegStyle::Sidebar,
            on_sel,
        );
        let pill = pill.on_mouse_down(MouseButton::Left, |_, w, cx| {
            w.prevent_default();
            BaseGlobalState::suppress_text_selection(cx);
        });
        pill.w_full().justify_center()
    }

    fn render_sidebar(
        &self,
        t: &Tokens,
        i18n: I18n,
        ver: &str,
        has_upd: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = i18n.language();
        let pbg = t.active_pill;
        let (hbg, abg) = (t.control_bg_hover, t.control_bg_active);
        let ul = self.sidebar_pill.render_underlay(10.0, pbg, None);
        let mc = measure_container_on_prepaint(self.sidebar_pill.rects());
        let mut nav = col(5.0).relative().grow_y().pad(12., 18.).ch2(mc, ul);

        for (idx, tab) in ConsoleTab::ALL.iter().copied().enumerate() {
            let (active, badge) = (
                tab == self.active_tab.parent(),
                tab == ConsoleTab::Update && has_upd,
            );
            let selected = hex_rgb(pick(t.is_dark, 0xA6CDFF, 0x1E50A6));
            let ic = icon_px(tab.icon(), 17., pick(active, selected, t.ink_secondary));
            let ic_el = if badge {
                any(Badge::new().dot().color(t.accent).child(ic))
            } else {
                any(ic)
            };
            let bl = bold_reserved_label_start(
                i18n.get(tab.label_key()).to_string(),
                FontWeight::MEDIUM,
                FontWeight::SEMIBOLD,
                active,
            );
            let fg = pick(active, selected, t.ink_primary);
            let it = row(10.0)
                .id(Sh::from(format!("console-nav-{}", tab.label_key())))
                .relative();
            let it = it.h_(41.).pl(px(13.)).pr(px(10.)).r(10.).text_color(fg);
            let it = it
                .hover_press(active, hbg, abg)
                .click(cx, move |t, w, cx| t.select_tab(tab, w, cx));
            let mb = measure_bounds_on_prepaint(self.sidebar_pill.rects(), idx);
            let it = it
                .ch2(mb, ic_el)
                .child(div().grow_clip().ts(13.0).child(bl));
            nav = nav.child(it.when(badge, |d| {
                d.child(
                    txt_sb(10.5, t.accent_foreground, "1")
                        .pill(6.0, 1.0, t.accent)
                        .tab_nums(),
                )
            }));
        }

        let is_upd = self.active_tab == ConsoleTab::Update;
        let chip = format!(
            "{} · {}",
            format_version_tag(ver, "v0.1.0"),
            edition_label(i18n)
        );
        let cur = self.controller.read(cx).appearance();
        let selector = self.appearance_selector(t, lang, cur, cx);
        let vc = pick(is_upd || has_upd, t.accent, t.ink_secondary);
        let fb = row_b(4.)
            .id("console-sidebar-footer-version")
            .w_full()
            .pad_r(7., 6., 7.)
            .hover_press(false, hbg, abg)
            .click(cx, |t, w, cx| t.select_tab(ConsoleTab::Update, w, cx))
            .ch2(
                txt_m(11., vc, chip).min_w_0().truncate().tab_nums(),
                icon_px(Ic::ChevronRight, 12., vc),
            );
        let ft = col(8.).flex_shrink_0().pad(12., 14.).ch2(selector, fb);
        let sb = col(0.0)
            .w_(196.0)
            .flex_shrink_0()
            .h_full()
            .bg(t.sidebar)
            .border_r_1();
        sb.border_color(t.border).justify_between().ch2(nav, ft)
    }
}

impl Render for ConsoleWindowView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance_frame_animations(w, cx);
        let c = self.controller.read(cx);
        let u = c.update_state();
        let (t, i18n, cur_ver) = (c.tokens(w), c.i18n(), u.current_version.clone());
        let (has_upd, last_err) = (
            u.available_version.is_some(),
            c.last_error().map(str::to_string),
        );
        let (wp, wp_r) = (
            c.is_state_write_protected(),
            c.state_write_protection_reason().map(str::to_string),
        );
        let lang = i18n.language();
        let page = match self.active_tab {
            ConsoleTab::System | ConsoleTab::Auto => any(self.system_page.clone()),
            ConsoleTab::Display => any(self.display_page.clone()),
            ConsoleTab::Menus => any(self.menus_page.clone()),
            ConsoleTab::Interaction => any(self.interaction_page.clone()),
            ConsoleTab::Theme => any(self.theme_page.clone()),
            ConsoleTab::Update => any(self.update_page.clone()),
            ConsoleTab::Organizers | ConsoleTab::Stations => any(self.manage_page.clone()),
        };
        let failed = c
            .failed_window()
            .and_then(|id| c.organizer(id).map(|o| (id, o.name.clone())));
        let unsaved = c.save_error().map(str::to_owned);
        let wp_banner = (wp && unsaved.is_none()).then(|| {
            let body = tr(lang, "启动时无法安全读取配置文件，已暂停自动保存以防止覆盖原有配置。请检查文件占用或修复后再重新加载。", "The configuration file could not be read cleanly at startup. Automatic saving is paused to prevent overwriting your existing configuration.", "起動時に設定ファイルを安全に読み込めなかったため、既存設定の上書きを防ぐため自動保存を一時停止しています。状態を確認後に再読み込みしてください。");
            let detail = wp_r.filter(|r| !r.trim().is_empty()).map_or_else(|| body.to_string(), |r| format!("{body} ({r})"));
            let ttl = tr(lang, "配置已进入只读保护模式", "Configuration is write-protected", "設定は書き込み保護モードです");
            let rl = Button::new("console-reload-protected-state").secondary().xsmall().ic(Ic::RefreshCw, 12.5);
            let rl = rl.label(tr(lang, "重新加载", "Reload", "再読み込み")).click(cx, |t, _, cx| {
                t.controller.update(cx, |c, cx| if let Err(e) = c.reload_state_and_unlock(cx) { c.set_toast(e, cx); });
            });
            alert_banner(&t, t.warning_bg, t.warning.alpha(0.42), t.warning, Some(ttl.into()), detail, rl)
        });
        let save_banner = unsaved.map(|message| {
            let title = tr(
                lang,
                "更改尚未保存",
                "Changes not saved",
                "変更が保存されていません",
            );
            let button = Button::new("retry-settings-save")
                .secondary()
                .xsmall()
                .label(tr(lang, "重试保存", "Retry save", "再保存"))
                .click(cx, |this, _, cx| {
                    this.controller.update(cx, |c, cx| c.retry_save(cx))
                });
            alert_banner(
                &t,
                t.danger_bg,
                t.danger.alpha(0.35),
                t.danger,
                Some(title.into()),
                message,
                button,
            )
        });
        let window_banner = failed.map(|(id, name)| {
            let title = tr(
                lang,
                "抽屉已保存，窗口未能打开",
                "Drawer saved but window unavailable",
                "引き出しを保存しましたが、ウィンドウを開けませんでした",
            );
            let button = Button::new("retry-drawer-window")
                .secondary()
                .xsmall()
                .label(tr(lang, "重新打开", "Open again", "開き直す"))
                .click(cx, move |this, _, cx| {
                    this.controller.read(cx).focus_and_expand_organizer(id)
                });
            alert_banner(
                &t,
                t.warning_bg,
                t.warning.alpha(0.42),
                t.warning,
                Some(title.into()),
                name.to_string(),
                button,
            )
        });
        let err_banner = last_err.map(|msg| {
            let dis = Button::new("console-dismiss-error")
                .ghost()
                .xsmall()
                .ic(Ic::X, 13.0);
            let dis = dis.click(cx, |t, _, cx| {
                t.controller.update(cx, |c, cx| c.clear_error(cx))
            });
            alert_banner(
                &t,
                t.danger_bg,
                t.danger.alpha(0.35),
                t.danger,
                None,
                msg,
                dis,
            )
        });
        let ry = self.tab_reveal_y.value();
        let fp = (self.tab_fade_elapsed / TAB_FADE_SECS).clamp(0.0, 1.0);
        let ra = pick(
            self.tab_fade_active,
            motion::brighten_opacity(LiquidMorphCurve::ease_out_cubic(fp)),
            1.0,
        );
        let st = div()
            .size_full()
            .relative()
            .when(ry.abs() > 0.05, |d| d.top(px(ry)));
        let subs: &[(ConsoleTab, &str)] = match self.active_tab.parent() {
            ConsoleTab::Interaction => &[
                (ConsoleTab::Interaction, "InteractionTitle"),
                (ConsoleTab::Display, "NavDisplay"),
                (ConsoleTab::Menus, "NavMenus"),
            ],
            ConsoleTab::Organizers => &[
                (ConsoleTab::Organizers, "NavOrganizers"),
                (ConsoleTab::Stations, "NavStations"),
            ],
            _ => &[],
        };
        let page = if subs.is_empty() {
            page
        } else {
            let mut tabs = row(18.)
                .px(px(28.))
                .pt(px(9.))
                .border_b_1()
                .border_color(t.border);
            for &(sub, key) in subs {
                let selected = self.active_tab == sub;
                let line = if selected {
                    t.accent
                } else {
                    gpui_kit::transparent_black()
                };
                let fg = if selected {
                    t.ink_primary
                } else {
                    t.ink_secondary
                };
                let hover = t.ink_primary;
                let tab = txt_m(13., fg, i18n.get(key).to_string())
                    .id(sub.slug())
                    .cursor_pointer()
                    .px(px(4.))
                    .py(px(9.))
                    .border_b_2()
                    .border_color(line)
                    .fw(selected)
                    .hover(move |st| st.text_color(hover))
                    .click(cx, move |t, w, cx| t.select_tab(sub, w, cx));
                tabs = tabs.child(tab);
            }
            any(col(0.0)
                .size_full()
                .ch2(tabs, div().grow_y().overflow_hidden().child(page)))
        };
        let st = st.when(ra < 0.999, |d| d.opacity(ra)).child(page);
        let has_b = save_banner.is_some()
            || wp_banner.is_some()
            || err_banner.is_some()
            || window_banner.is_some();
        let bwrap = col(8.0)
            .px(px(24.0))
            .pt(px(12.0))
            .opt_child(wp_banner)
            .opt_child(save_banner)
            .opt_child(window_banner)
            .opt_child(err_banner);
        let toast_overlay = self.toast_message.clone().map(|msg| {
            let pill = toast_pill(&t, "")
                .id("console-toast-pill")
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .max_w(px(560.0))
                .ch2(
                    txt_m(12.5, t.ink_primary, msg).min_w_0().truncate(),
                    icon_px(Ic::X, 12.5, t.ink_muted),
                )
                .click(cx, |this, _, cx| {
                    this.toast_seq = this.toast_seq.wrapping_add(1).max(1);
                    this.toast_message = None;
                    cx.notify();
                });
            div()
                .absolute()
                .bottom(px(18.0))
                .left_0()
                .right_0()
                .px(px(24.0))
                .flex()
                .justify_center()
                .child(pill)
        });
        let right = col(0.0)
            .relative()
            .grow()
            .min_h_0()
            .when(has_b, |d| d.child(bwrap));
        let right = right
            .child(div().grow_y().overflow_hidden().child(st))
            .opt_child(toast_overlay);
        let sb = self.render_sidebar(&t, i18n, &cur_ver, has_upd, cx);
        let body = div().grow_y().flex().flex_row().ch2(sb, right);
        let tb = self.render_title_bar(&t, i18n, cx);
        let root = col(0.0)
            .size_full()
            .bg(t.canvas)
            .text_color(t.ink_primary)
            .ch2(tb, body);
        apply_locale_typography(root, lang)
    }
}

pub(crate) struct GlidePill {
    rects: MeasuredRectSlot,
    active_key: usize,
    initialized: bool,
    axes: [LiquidSpring1D; 4],
}
impl GlidePill {
    pub fn new(active_key: usize) -> Self {
        let axes = std::array::from_fn(|_| LiquidSpring1D::new(0.0, motion::SNAPPY_PILL_SPRING));
        Self {
            rects: MeasuredRectSlot::new(),
            active_key,
            initialized: false,
            axes,
        }
    }
    pub fn rects(&self) -> &MeasuredRectSlot {
        &self.rects
    }
    pub fn is_settled(&self) -> bool {
        self.axes.iter().all(LiquidSpring1D::is_settled)
    }
    fn current_rect(&self) -> [f32; 4] {
        std::array::from_fn(|i| self.axes[i].value())
    }
    fn measured(&self, k: usize) -> Option<[f32; 4]> {
        self.rects.get_local_f32(k).map(|(x, y, w, h)| [x, y, w, h])
    }
    fn snap_rect(&mut self, r: [f32; 4]) {
        self.axes.iter_mut().zip(r).for_each(|(a, v)| a.snap(v));
        self.initialized = true;
    }
    fn retarget_rect(&mut self, r: [f32; 4], sc: f32) {
        for (a, t) in self.axes.iter_mut().zip(r) {
            if within_dpi_deadband(a.value(), t, sc) && a.velocity().abs() <= 0.1 {
                a.snap(t);
            } else {
                a.set_target(t);
            }
        }
    }
    pub fn sync_target(&mut self, key: usize, anim: bool, sc: f32) {
        let prev = self.active_key;
        if key != prev {
            if (!self.initialized || self.is_settled())
                && let Some(pr) = self.measured(prev)
            {
                self.snap_rect(pr);
            }
            self.active_key = key;
            let Some(t) = self.measured(key) else {
                let c = self.current_rect();
                self.snap_rect(c);
                self.initialized = false;
                return;
            };
            if !self.initialized || !anim {
                self.snap_rect(t);
            } else {
                self.retarget_rect(t, sc);
            }
            return;
        }
        let Some(m) = self.measured(key) else { return };
        let same = |r: [f32; 4]| (0..4).all(|i| within_dpi_deadband(r[i], m[i], sc));
        if !self.initialized || (self.is_settled() && !same(self.current_rect())) {
            self.snap_rect(m);
        } else if !self.is_settled() && !same(std::array::from_fn(|i| self.axes[i].target())) {
            self.retarget_rect(m, sc);
        }
    }
    pub fn step(&mut self, dt: f32, sc: f32) {
        for a in &mut self.axes {
            a.step_deadband(dt, sc);
        }
    }
    pub fn snap_to_current(&mut self) {
        if let Some(m) = self.measured(self.active_key) {
            self.snap_rect(m);
        } else {
            self.axes.iter_mut().for_each(|a| a.snap(a.target()));
        }
    }
    pub fn render_underlay(&self, r: f32, bg: Hsla, bar: Option<Hsla>) -> AnyEl {
        self.render_underlay_with_shadow(r, bg, gpui_kit::transparent_black(), bar, None)
    }
    pub fn render_underlay_with_shadow(
        &self,
        r: f32,
        bg: Hsla,
        bd: Hsla,
        bar: Option<Hsla>,
        sh: Option<BoxShadow>,
    ) -> AnyEl {
        let (sp, sq, key) = (self.rects.clone(), self.rects.clone(), self.active_key);
        let (anim, sr) = (self.initialized && !self.is_settled(), self.current_rect());
        let cv = canvas(
            move |b, _, _| sp.set_container(b),
            move |cb: Bounds<Pixels>, _, w, _| {
                let rect = if anim {
                    Some(sr)
                } else {
                    sq.get_local_f32(key).map(|(x, y, w, h)| [x, y, w, h])
                };
                let Some([lx, ly, lw, lh]) = rect else { return };
                if ![lx, ly, lw, lh].into_iter().all(f32::is_finite) || lw <= 1.0 || lh <= 1.0 {
                    return;
                }
                let pb = Bounds::new(
                    point(cb.origin.x + px(lx), cb.origin.y + px(ly)),
                    size(px(lw), px(lh)),
                );
                let cr = Corners::all(px(r));
                if let Some(sh) = sh {
                    w.paint_drop_shadows(pb, cr, &[sh]);
                }
                let bw = Edges::all(px(pick(bd.a > 0.001, 1.0, 0.0)));
                w.paint_quad(quad(pb, cr, bg, bw, bd, BorderStyle::Solid));
                if let Some(acc) = bar {
                    let bh = 16.0_f32.min((lh - 8.0).max(4.0));
                    let bp = point(
                        cb.origin.x + px(lx + 4.0),
                        cb.origin.y + px(ly + (lh - bh) * 0.5),
                    );
                    let bb = Bounds::new(bp, size(px(3.0), px(bh)));
                    let tr = gpui_kit::transparent_black();
                    w.paint_quad(quad(
                        bb,
                        Corners::all(px(1.5)),
                        acc,
                        Edges::all(px(0.0)),
                        tr,
                        BorderStyle::Solid,
                    ));
                }
            },
        );
        any(cv.absolute().inset_0())
    }
}

console_items! {
    pub(crate) struct IconCueRunner { motion: SemanticIconMotion, now: Instant, reduced: bool }
    impl IconCueRunner {
        pub fn new() -> Self { Self { motion: SemanticIconMotion::new(), now: Instant::now(), reduced: false } }
        pub fn advance(&mut self, ctrl: &Ctrl, probe: &'static str, w: &mut Window, cx: &App) -> bool {
            self.now = Instant::now();
            if !motion::should_animate_cx(ctrl.read(cx), cx) {
                self.motion.clear(); self.reduced = true; motion::record_frame_probe(probe, false); return true;
            }
            self.reduced = false;
            let active = self.motion.prune_expired(self.now);
            motion::record_frame_probe(probe, active);
            if active { w.request_animation_frame(); }
            false
        }
        pub fn fire(&mut self, ctrl: &Ctrl, id: u64, kind: SemanticIconKind, cx: &App) {
            if motion::should_animate_cx(ctrl.read(cx), cx) { self.motion.trigger_now(id, kind); }
        }
        pub fn sample(&self, id: u64) -> SemanticIconSample { self.motion.sample(id, self.now, self.reduced) }
        pub fn btn(&self, id: impl Into<ElId>, ic: Ic, cue: u64, lbl: impl Into<Sh>) -> Button {
            Button::new(id).secondary().small().child(semantic_button_content(ic, 13.5, self.sample(cue), lbl))
        }
    }
    pub(crate) trait InteractiveUiExt: StatefulInteractiveElement + Styled + Sized {
        fn hover_press(self, active: bool, hbg: Hsla, abg: Hsla) -> Self {
            self.cursor_pointer().hover(move |s| if active { s } else { s.bg(hbg) }).active(move |s| if active { s } else { s.bg(abg) })
        }
        fn click<V: 'static>(self, cx: &mut Context<V>, f: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static) -> Self {
            self.on_click(cx.listener(move |v, _, w, cx| f(v, w, cx)))
        }
    }
    impl<T: StatefulInteractiveElement + Styled + Sized> InteractiveUiExt for T {}
    pub(crate) trait BtnExt: Sized {
        fn ic(self, ic: Ic, sz: f32) -> Self;
        fn click<V: 'static>(self, cx: &mut Context<V>, f: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static) -> Self;
    }
    impl BtnExt for Button {
        fn ic(self, ic: Ic, sz: f32) -> Self { self.icon(Icon::new(ic).size(px(sz))) }
        fn click<V: 'static>(self, cx: &mut Context<V>, f: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static) -> Self {
            self.on_click(cx.listener(move |v, _, w, cx| f(v, w, cx)))
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SegStyle {
    Sidebar,
    Accent,
}
const SEG_GEO: [(f32, f32, f32, f32, f32, f32, f32); 2] = [
    (10.0, 3.0, 1.0, 7.0, 5.0, 11.5, 12.5),
    (10.0, 3.0, 4.0, 12.0, 5.0, 12.5, 13.0),
];

pub(crate) fn glide_segmented<F: Fn(usize, &mut Window, &mut App) + 'static>(
    id: impl Into<ElId>,
    t: &Tokens,
    pill: &GlidePill,
    items: &[(Option<Ic>, Sh)],
    selected: usize,
    style: SegStyle,
    on_select: F,
) -> Div {
    let (cb, base_id, dk) = (Arc::new(on_select), id.into(), t.is_dark);
    let (r_bar, pad, gap, px_i, py_i, tsz, isz) = SEG_GEO[style as usize];
    let (trk, pbg, pbd, afg, sh) = match style {
        SegStyle::Sidebar => {
            let sc = pick(dk, rgba_u8(0, 0, 0, 0.28), rgba_u8(15, 23, 42, 0.06));
            (
                hex_rgb(pick(dk, 0x2C2B2D, 0xE9EAF0)),
                hex_rgb(pick(dk, 0x464447, 0xFFFFFF)),
                pick(dk, rgba_u8(255, 255, 255, 0.12), t.border),
                t.ink_primary,
                Some(shadow_box(sc, 1.0, 3.0)),
            )
        }
        SegStyle::Accent => (
            t.sidebar,
            t.active_pill,
            t.accent.alpha(pick(dk, 0.28, 0.18)),
            t.accent,
            None,
        ),
    };
    let (hbg, abg, ink) = (t.control_bg_hover, t.control_bg_active, t.ink_primary);
    let mc = measure_container_on_prepaint(pill.rects());
    let mut bar = card_row(r_bar, trk, t.border, gap)
        .relative()
        .p_(pad)
        .child(mc);
    if !items.is_empty() {
        bar = bar.child(pill.render_underlay_with_shadow(7.0, pbg, pbd, None, sh));
    }
    for (idx, (ic, lbl)) in items.iter().enumerate() {
        let (active, cb) = (idx == selected, Arc::clone(&cb));
        let fg = pick(active, afg, t.ink_secondary);
        let sid = ElId::Name(format!("{base_id:?}-seg-{idx}").into());
        let seg = row(4.5)
            .id(sid)
            .relative()
            .cursor_pointer()
            .pad_r(px_i, py_i, 7.0);
        let seg = seg
            .justify_center()
            .whitespace_nowrap()
            .ts(tsz)
            .text_color(fg);
        let seg = seg.hover(move |s| if active { s } else { s.bg(hbg).text_color(ink) });
        let seg = seg.active(move |s| if active { s } else { s.bg(abg) });
        let seg = seg.on_click(move |_, w, cx| cb(idx, w, cx));
        let seg = seg.child(measure_bounds_on_prepaint(pill.rects(), idx));
        let seg = seg.when_some(*ic, |d, i| d.child(icon_px(i, isz, fg)));
        let bl = bold_reserved_label(
            lbl.clone(),
            FontWeight::MEDIUM,
            FontWeight::SEMIBOLD,
            active,
        );
        bar = bar.child(seg.child(bl));
    }
    bar
}

console_items! {
    #[derive(Clone, Copy)]
    pub(crate) struct PageCtx<'a> { pub t: &'a Tokens, pub i18n: I18n, pub lang: AppLanguage, pub ctrl: &'a Ctrl }
    impl<'a> PageCtx<'a> {
        pub fn new(t: &'a Tokens, i18n: I18n, ctrl: &'a Ctrl) -> Self { Self { t, i18n, lang: i18n.language(), ctrl } }
        pub fn s(self, key: &str) -> String { self.i18n.get(key).to_string() }
        pub fn tr(self, zh: &'static str, en: &'static str, ja: &'static str) -> &'static str { tr(self.lang, zh, en, ja) }
        pub fn header(self, key: &str, zh: &'static str, en: &'static str, ja: &'static str)
            -> Div { page_header(self.t, self.s(key), Some(self.tr(zh, en, ja).into())) }
        pub fn sec(self, ic: Ic, ttl: impl Into<Sh>, body: impl IntoElement) -> Div { setting_section_card(self.t, ic, ttl, None, None, body) }
        pub fn card(self, ic: Ic, ttl: impl Into<Sh>, rows: impl IntoIterator<Item = AnyEl>)
            -> Div { self.sec(ic, ttl, divided_column(self.t, 2.0, rows)) }
        pub fn card_w(self, ic: Ic, ttl: impl Into<Sh>, trail: Option<AnyEl>, gap: f32, rows: impl IntoIterator<Item = AnyEl>) -> Div {
            setting_section_card(self.t, ic, ttl, trail, None, divided_column(self.t, gap, rows))
        }
        pub fn tog(self, s: &Gs, sp: &ToggleSpec) -> AnyEl {
            let (c, set, lbl, on) = (self.ctrl.clone(), sp.3, self.s(sp.1), (sp.2)(s));
            any(setting_switch_row(self.t, sp.0, lbl, None, on, false, move |v, _, cx| { let n = *v; mutate_gs(&c, cx, |g| set(g, n)); }))
        }
        pub fn sl(self, key: &str, sl: &Sl, val: impl Into<Sh>, w: f32)
            -> AnyEl { any(setting_slider_row(self.t, self.s(key), None, sl, val, false, w)) }
        pub fn sel<T: SelVal>(self, key: &str, s: &Sel<T>, w: f32) -> AnyEl { any(setting_select_row(self.t, self.s(key), None, s, w, false)) }

        pub fn tsl(self, s: &Gs, sp: &TsSpec, sl: &Sl, val: impl Into<Sh>) -> AnyEl {
            let on = (sp.tog.2)(s);
            let inner = setting_slider_row(self.t, self.s(sp.skey), None, sl, val, !on, 176.0);
            any(col(0.0).w_full().ch2(self.tog(s, &sp.tog), dependent_collapsible(self.t, sp.cid, on, inner)))
        }
        fn btn(self, id: &'static str, v: Bv, ic: Option<Ic>, sz: f32, key: &str) -> Button {
            let b = Button::new(id).with_variant(v).small().label(self.s(key));
            match ic { Some(i) => b.ic(i, sz), None => b }
        }
        pub fn bp(self, id: &'static str, ic: Option<Ic>, key: &str) -> Button { self.btn(id, Bv::Primary, ic, 13.5, key) }
        pub fn bs(self, id: &'static str, ic: Option<Ic>, key: &str) -> Button { self.btn(id, Bv::Secondary, ic, 13.0, key) }
        pub fn bg(self, id: &'static str, ic: Option<Ic>, key: &str) -> Button { self.btn(id, Bv::Ghost, ic, 13.0, key) }
        pub fn ibtn(self, r: &IconCueRunner, id: impl Into<ElId>, ic: Ic, cue: u64, key: &str) -> Button { r.btn(id, ic, cue, self.s(key)) }
    }
}

pub(crate) const fn tr(
    l: AppLanguage,
    zh: &'static str,
    en: &'static str,
    ja: &'static str,
) -> &'static str {
    match l {
        AppLanguage::ChineseSimplified => zh,
        AppLanguage::English => en,
        AppLanguage::Japanese => ja,
    }
}
#[cfg(test)]
const fn sidebar_portable_label(l: AppLanguage) -> &'static str {
    tr(l, "便携版", "Portable", "ポータブル版")
}
const fn ap_idx(p: Ap) -> usize {
    match p {
        Ap::System => 0,
        Ap::Light => 1,
        Ap::Dark => 2,
    }
}

console_items! {
    pub(crate) fn pct(v: f64) -> String { format!("{:.0}%", (v * 100.0).round()) }
    pub(crate) fn mutate_gs(ctrl: &Ctrl, cx: &mut App, f: impl FnOnce(&mut Gs)) {
        ctrl.update(cx, |c, cx| c.mutate_state(cx, |s| f(&mut s.global_settings)));
    }
    pub(crate) fn step_pills(pills: &mut [&mut GlidePill], dt: f32, sc: f32) { for p in pills.iter_mut() { if !p.is_settled() { p.step(dt, sc); } } }
    pub(crate) fn advance_pill_clock(anim: bool, clock: &mut LazyFrameClock, probe: &'static str, pills: &mut [&mut GlidePill], w: &mut Window) {
        let any_a = |ps: &[&mut GlidePill]| ps.iter().any(|p| !p.is_settled());
        if !anim || !any_a(pills) {
            if !anim && any_a(pills) { pills.iter_mut().for_each(|p| p.snap_to_current()); }
            clock.reset(); motion::record_frame_probe(probe, false); return;
        }
        step_pills(pills, clock.step(), w.scale_factor());
        let active = any_a(pills);
        clock.reset_if_settled(!active); motion::record_frame_probe(probe, active);
        if active { w.request_animation_frame(); }
    }
    pub(crate) fn semantic_button_content(icon: Ic, sz: f32, s: SemanticIconSample, lbl: impl Into<Sh>) -> Div {
        let ic = Icon::new(icon).size(px(pick(s.active, sz * s.scale, sz)));
        let slot = if s.active { any(div().relative().left(px(s.offset_x_px)).top(px(s.offset_y_px)).center_flex().child(ic)) } else { any(ic) };
        row(6.0).ch2(div().wh(sz, sz).flex_shrink_0().center_flex().child(slot),
            div().min_w_0().whitespace_nowrap().text_ellipsis().child(lbl.into()))
    }
    pub(crate) fn page_header(t: &Tokens, ttl: impl Into<Sh>, sub: Option<Sh>) -> Div {
        col(3.0).mb(px(4.0)).child(txt_sb(22.0, t.ink_primary, ttl)).opt_child(sub.map(|s| txt(12.5, t.ink_secondary, s)))
    }
    pub(crate) fn page_scroll_shell(id: &'static str, gap: f32, hdr: impl IntoElement, secs: impl IntoIterator<Item = AnyEl>) -> AnyEl {
        let mut c = col(gap).w_full().max_w(px(780.0)).mx_auto().px(px(28.0)).pt(px(22.0)).pb(px(32.0)).child(hdr);
        for s in secs { c = c.child(s); }
        any(div().id(id).size_full().overflow_y_scrollbar().child(c))
    }
    pub(crate) fn section_header(t: &Tokens, ic: Ic, ttl: impl Into<Sh>, trail: Option<AnyEl>) -> Div {
        row_b(0.0).px(px(4.0)).child(row(6.0).ch2(icon_px(ic, 13.0, t.ink_muted), txt_sb(12.0, t.ink_secondary, ttl))).opt_child(trail)
    }
    pub(crate) fn divided_column(t: &Tokens, gap: f32, items: impl IntoIterator<Item = AnyEl>) -> Div {
        let mut c = col(gap).w_full();
        for (i, it) in items.into_iter().enumerate() { if i > 0 { c = c.child(card_divider(t)); } c = c.child(it); }
        c
    }
    pub(crate) fn setting_section_card(t: &Tokens, ic: Ic, ttl: impl Into<Sh>, trail: Option<AnyEl>, desc: Option<Sh>, body: impl IntoElement) -> Div {
        col(6.0).w_full().ch2(section_header(t, ic, ttl, trail), bento_card(t, Option::<Sh>::None, desc, body))
    }
    pub(crate) fn setting_switch_row<F: Fn(&bool, &mut Window, &mut App) + 'static>(
        t: &Tokens, id: impl Into<ElId>, ttl: impl Into<Sh>, desc: Option<Sh>, checked: bool, dis: bool, on_change: F,
    ) -> Div {
        setting_row(t, ttl, desc, Switch::new(id).checked(checked).disabled(dis).on_change(on_change))
    }
    pub(crate) fn setting_slider_row(t: &Tokens, ttl: impl Into<Sh>, desc: Option<Sh>, sl: &Sl, val: impl Into<Sh>, dis: bool, w: f32) -> Div {
        let (fg, sfg) = pick(dis, (t.ink_disabled, t.ink_disabled), (t.ink_primary, t.ink_secondary));
        let ttl=ttl.into();
        let left = col(2.0).grow().child(txt_m(13.0, fg, ttl.clone())).opt_child(desc.map(|x| txt(12.0, sfg, x)));
        let vtxt = txt_m(12.5, sfg, val).w_(58.0).flex().justify_end().tab_nums();
        row_b(14.0).w_full().py(px(6.0)).ch2(left, row(10.0).flex_shrink_0().ch2(div().w_(w).child(Slider::new(sl).accessibility_label(ttl).disabled(dis)), vtxt))
    }
    pub(crate) fn setting_select_row<T: SelVal>(t: &Tokens, ttl: impl Into<Sh>, desc: Option<Sh>, sel: &Sel<T>, w: f32, dis: bool) -> Div {
        setting_row(t, ttl, desc, div().w_(w).child(Select::new(sel).small().disabled(dis)))
    }
    pub(crate) fn setting_action_row(t: &Tokens, ttl: impl Into<Sh>, desc: Option<Sh>, trail: impl IntoElement) -> Div { setting_row(t, ttl, desc, trail) }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn setting_segmented_row<F: Fn(usize, &mut Window, &mut App) + 'static>(
        t: &Tokens, ttl: impl Into<Sh>, desc: Option<Sh>, id: impl Into<ElId>, items: &[Sh], sel: usize, pill: &GlidePill, on_sel: F,
    ) -> Div {
        let pairs: Vec<_> = items.iter().cloned().map(|s| (None, s)).collect();
        setting_row(t, ttl, desc, glide_segmented(id, t, pill, &pairs, sel, SegStyle::Accent, on_sel))
    }
    pub(crate) fn collapsible_panel(mid: &'static str, open: bool, body: Div) -> Collapsible {
        Collapsible::new().w_full().open(open).motion_id(mid).content(body.w_full())
    }
    pub(crate) fn dependent_collapsible(t: &Tokens, mid: &'static str, open: bool, content: impl IntoElement) -> Collapsible {
        let line = div().w_full().pl(px(14.0)).border_l_2().border_color(t.accent.alpha(pick(t.is_dark, 0.35, 0.25))).child(content);
        collapsible_panel(mid, open, div().pl(px(6.0)).pt(px(2.0)).pb(px(4.0)).child(line))
    }
    pub(crate) fn alert_banner(t: &Tokens, bg: Hsla, bd: Hsla, ic_c: Hsla, ttl: Option<Sh>, body: impl Into<Sh>, act: impl IntoElement) -> Div {
        let text = match ttl {
            Some(hd) => col(2.0).grow().ch2(txt_sb(13.0, t.ink_primary, hd), txt(12.0, t.ink_secondary, body)),
            None => txt(12.5, t.ink_primary, body).grow(),
        };
        card_row(10.0, bg, bd, 12.0).pad(14.0, 10.0).justify_between().ch2(row(10.0).grow().ch2(icon_px(Ic::TriangleAlert, 16.0, ic_c), text), act)
    }
    pub(crate) fn readonly_path_box(t: &Tokens, path: impl Into<Sh>) -> Div {
        card_row(8.0, t.sidebar, t.border, 0.0).grow_clip().h_(34.0).px(px(10.0)).child(txt(12.5, t.ink_secondary, path).min_w_0().truncate())
    }
    pub(crate) fn new_slider<V: 'static>(min: f32, max: f32, step: f32, def: f32, cx: &mut Context<V>) -> Sl {
        let (lo, hi) = pick(min <= max, (min, max), (max, min));
        cx.new(|_| SliderState::new().min(lo).max(hi).step(step).default_value(def.clamp(lo, hi)))
    }
    pub(crate) fn new_inp<V: 'static>(ph: Sh, init: Option<&str>, w: &mut Window, cx: &mut Context<V>) -> Inp {
        let val = init.filter(|v| !v.is_empty()).map(str::to_string);
        cx.new(|cx| { let mut i = InputState::new(w, cx).placeholder(ph); if let Some(v) = val { i.set_value(v, w, cx); } i })
    }
    pub(crate) fn set_inp(inp: &Inp, val: String, w: &mut Window, cx: &mut App) { inp.update(cx, |i, cx| i.set_value(val, w, cx)); }
    pub(crate) fn new_select<V: 'static, T: SelVal>(items: Opts<T>, sel: Option<&T>, w: &mut Window, cx: &mut Context<V>) -> Sel<T> {
        let idx = sel.and_then(|v| items.iter().position(|o| &o.value == v)).map(IndexPath::new);
        cx.new(|cx| SelectState::new(items, idx, w, cx))
    }
    pub(crate) fn set_sel<T: SelVal>(sel: &Sel<T>, v: &T, w: &mut Window, cx: &mut App) { sel.update(cx, |s, cx| s.set_selected_value(v, w, cx)); }
    pub(crate) fn set_items<T: SelVal>(sel: &Sel<T>, items: Opts<T>, w: &mut Window, cx: &mut App) { sel.update(cx, |s, cx| s.set_items(items, w, cx)); }
    pub(crate) fn sync_select_items<T: SelVal>(sel: &Sel<T>, items: Opts<T>, cur: Option<&T>, w: &mut Window, cx: &mut App) {
        sel.update(cx, |s, cx| { s.set_items(items, w, cx);
            match cur { Some(v) => s.set_selected_value(v, w, cx), None => s.set_selected_index(None, w, cx) } });
    }
    pub(crate) fn enum_options<V: Clone + PartialEq>(i18n: I18n, pairs: &[(&'static str, V)]) -> Opts<V> {
        pairs.iter().map(|(k, v)| SelectOption::new(i18n.get(k).to_string(), v.clone())).collect()
    }
    pub(crate) fn slider_event_f64(ev: &SliderEvent) -> f64 { match ev { SliderEvent::Change(v) | SliderEvent::Release(v) => v.end() as f64 } }
    pub(crate) fn sync_slider_value(sl: &Sl, target: f32, eps: f32, w: &mut Window, cx: &mut App) {
        if (sl.read(cx).value().end() - target).abs() > eps { sl.update(cx, |s, cx| s.set_value(target, w, cx)); }
    }
    pub(crate) fn show_error_dialog(w: &mut Window, cx: &mut App, i18n: I18n, key: &str, msg: impl Into<String>) {
        open_message_dialog(w, cx, i18n.get(key).to_string(), msg.into(), i18n.get("OrganizerCreationAcknowledge").to_string());
    }
    pub(crate) fn format_version_tag(raw: &str, fallback: &str) -> String {
        let s = raw.trim();
        if s.is_empty() { fallback.to_string() } else if s.starts_with(['v', 'V']) { s.to_string() } else { format!("v{s}") }
    }
    pub(crate) fn resolve_default_storage_str(ctrl: &AppController) -> String {
        ctrl.paths().resolve_default_storage_directory(ctrl.settings()).map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ctrl.paths().windows_root().to_string_lossy().into_owned())
    }
    pub(crate) fn localize_dock_edge(i18n: I18n, edge: OrganizerDockEdge) -> String {
        i18n.get(match edge {
            OrganizerDockEdge::Left => "DockLeft", OrganizerDockEdge::Top => "DockTop",
            OrganizerDockEdge::Right => "DockRight", OrganizerDockEdge::Bottom => "DockBottom",
        }).to_string()
    }
    pub(crate) fn build_indexed_sliders<V: 'static, const N: usize>(
        cfg: &[SlCfg; N], s: &Gs, read: fn(&Gs, usize) -> f32, write: fn(&mut Gs, usize, f64), ctrl: &Ctrl, w: &mut Window, cx: &mut Context<V>,
    ) -> ([Sl; N], Vec<Subscription>) {
        let sliders = std::array::from_fn(|i| new_slider(cfg[i].0, cfg[i].1, cfg[i].2, read(s, i), cx));
        let subs = (0..N).map(|i| { let c = ctrl.clone();
            cx.subscribe_in(&sliders[i], w, move |_, _, ev: &SliderEvent, _, cx| { let v = slider_event_f64(ev);
            mutate_gs(&c, cx, |g| write(g, i, v)); }) }).collect();
        (sliders, subs)
    }
    pub(crate) fn sync_indexed_sliders<const N: usize>(
        sliders: &[Sl; N], cfg: &[SlCfg; N], s: &Gs, read: fn(&Gs, usize) -> f32, w: &mut Window, cx: &mut App,
    ) {
        for i in 0..N { sync_slider_value(&sliders[i], read(s, i), cfg[i].3, w, cx); }
    }
    pub(crate) fn sub_select<V: 'static, T: SelVal>(
        sel: &Sel<T>, w: &mut Window, cx: &mut Context<V>, mut f: impl FnMut(&mut V, &Sel<T>, &T, &mut Window, &mut Context<V>) + 'static,
    ) -> Subscription {
        cx.subscribe_in(sel, w, move |this, s, ev: &SelectEvent<Opts<T>>, w, cx| if let SelectEvent::Confirm(Some(v)) = ev { f(this, s, v, w, cx); })
    }
    pub(crate) fn run_ctrl_op<T>(
        ctrl: &Ctrl, w: &mut Window, cx: &mut App, err_key: &str, op: impl FnOnce(&mut AppController, &mut Context<AppController>) -> Result<T, String>,
    ) -> Option<T> {
        match ctrl.update(cx, op) { Ok(v) => Some(v), Err(e) => { show_error_dialog(w, cx, ctrl.read(cx).i18n(), err_key, e); None } }
    }
    pub(crate) fn spawn_path_picker<V: 'static>(
        ctrl: &Ctrl, tk: &'static str, ek: &'static str, folder: bool, w: &mut Window, cx: &mut Context<V>,
        on_pick: impl FnOnce(&mut V, Result<PathBuf, String>, &mut Window, &mut Context<V>) + 'static,
    ) {
        let (ttl, ctrl) = (ctrl.read(cx).i18n().get(tk).to_string(), ctrl.clone());
        cx.spawn_in(w, async move |this, cx| {
            let opts = tuckpane_win32::shell_ops::FilePickerOptions { title: Some(ttl), ok_button_label: None };
            let res = cx.background_executor().spawn(async move {
                let r = if folder { tuckpane_win32::shell_ops::pick_single_folder(None, &opts) } else {
                    tuckpane_win32::shell_ops::pick_single_file(None, &opts) };
                r.map_err(|e| e.to_string())
            }).await;
            let _ = this.update_in(cx, |v, w, cx| match res {
                Ok(Some(p)) => on_pick(v, Ok(p), w, cx),
                Ok(None) => {}
                Err(e) => { let i18n = ctrl.read(cx).i18n(); show_error_dialog(w, cx, i18n, ek, e.clone()); on_pick(v, Err(e), w, cx); }
            });
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_console_categories_have_localized_labels_in_all_locales() {
        assert_eq!(ConsoleTab::ALL.len(), 6);
        let mut slugs = std::collections::HashSet::new();
        for (idx, tab) in ConsoleTab::ALL.iter().copied().enumerate() {
            assert!(tab.index() == idx && slugs.insert(tab.slug()));
        }
        for lang in I18n::all_languages() {
            let i18n = I18n::new(lang);
            for tab in ConsoleTab::ALL {
                assert!(
                    i18n.get_exact(tab.label_key())
                        .is_some_and(|s| !s.trim().is_empty())
                );
            }
            assert!(!sidebar_portable_label(lang).is_empty());
        }
    }

    #[test]
    fn glide_pill_tracks_measured_rects_and_ignores_fractional_dpi_jitter() {
        let mut pill = GlidePill::new(ConsoleTab::System.index());
        let b = |x, y, w, h| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        pill.rects().set_container(b(0.0, 48.0, 184.0, 632.0));
        pill.rects()
            .set(ConsoleTab::System.index(), b(10.0, 60.0, 164.0, 36.0));
        pill.rects()
            .set(ConsoleTab::Theme.index(), b(10.0, 216.0, 164.0, 36.0));
        pill.sync_target(ConsoleTab::System.index(), true, 1.5);
        assert!(pill.is_settled() && pill.current_rect() == [10.0, 12.0, 164.0, 36.0]);
        pill.rects()
            .set(ConsoleTab::System.index(), b(10.004, 59.996, 164.002, 36.0));
        pill.sync_target(ConsoleTab::System.index(), true, 1.5);
        assert!(pill.is_settled());
        pill.sync_target(ConsoleTab::Theme.index(), true, 1.5);
        assert!(!pill.is_settled());
        for _ in 0..120 {
            pill.step(1.0 / 60.0, 1.5);
            if pill.is_settled() {
                break;
            }
        }
        assert!(pill.is_settled() && pill.current_rect() == [10.0, 168.0, 164.0, 36.0]);
    }
}
