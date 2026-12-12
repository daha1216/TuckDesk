//! Productivity windows: portable `.tucknote`
//! [`NoteWindowView`], portable `.tucktodo` [`TodoWindowView`], and shared chrome.

mod chrome;
pub const DOC_TITLE_HEIGHT: f32 = chrome::TITLE_HEIGHT;
pub mod note_window;
pub mod todo_window;

pub use note_window::NoteWindowView;
pub use todo_window::TodoWindowView;

use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity, Focusable as _,
    FontWeight, Hsla, Image, ImageFormat, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, RenderImage, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled as _, Subscription, SvgRenderer,
    Window, div, prelude::FluentBuilder as _, px, transparent_black,
};
use tuckpane_core::documents::{
    InlineImage, create_portable_note_filename, create_portable_todo_filename,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::{AppLanguage, NoteTheme};
use tuckpane_win32::organized_file::FileIdentity;
use tuckpane_win32::shell_ops::notify_shell_moved;
use tuckpane_win32::window::{hwnd_from_window_handle, set_topmost};

use crate::controller::AppController;
use crate::motion::{
    self, LazyFrameClock, LiquidSpring1D, SemanticIconKind, SemanticIconMotion, SemanticIconSample,
    SpringParams,
};
use crate::theme::{
    ResolvedNotePalette, apply_locale_typography, composite_over_opaque, hex_rgb,
    mix_premultiplied_srgb, resolve_note_palette, rgba_u8,
};
pub(crate) use crate::widgets::{
    DivExt, UiExt, any, box_shadow, cbox, col, icon_px, pick, row, row_b,
};

macro_rules! prod_helpers {
    ($($item:item)*) => { $($item)* };
}

pub(crate) const AUTO_SAVE_DEBOUNCE_MS: u64 = 350;
pub(crate) const ENTRANCE_RESPONSE_SECS: f32 = 0.14;
pub(crate) const PRODUCTIVITY_MIN_FONT_PX: f64 = 12.0;
pub(crate) const PRODUCTIVITY_MAX_FONT_PX: f64 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortableDocKind {
    Note,
    Todo,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveStatus {
    Idle,
    Saving,
    Saved,
    Error,
}
#[derive(Clone, Copy)]
pub(crate) enum DocCmd {
    Fold,
    LockPosition,
    Rename,
    Theme(NoteTheme),
    Feature,
    Pin,
    Close,
}

pub(crate) struct PortableDocShell {
    pub controller: Entity<AppController>,
    pub path: PathBuf,
    pub always_on_top: bool,
    topmost_default: bool,
    identity: Option<FileIdentity>,
    pub is_renaming: bool,
    pub title_input: Entity<InputState>,
    pub scroll_handle: ScrollHandle,
    pub save_generation: u64,
    pub save_status: SaveStatus,
    pub error_message: Option<String>,
    pub load_failed: bool,
    pub unfolded_height: Option<gpui_kit::Pixels>,
    position_locked: bool,
    options_open: bool,
    pub needs_initial_focus: bool,
    pub entrance_spring: LiquidSpring1D,
    pub icon_motion: SemanticIconMotion,
    pub anim_clock: LazyFrameClock,
}

prod_helpers! {
    impl PortableDocShell {
        pub(crate) fn new<V: 'static>(controller: Entity<AppController>, path: PathBuf,
            load_err: Option<String>, focus_init: bool, w: &mut Window, cx: &mut Context<V>) -> Self {
            let c = controller.read(cx);
            let (topmost, animate) = (c.settings().note_always_on_top, motion::should_animate_cx(c, cx));
            w.set_window_title(&extract_document_stem(&path));
            if let Ok(hwnd) = hwnd_from_window_handle(w) { let _ = set_topmost(hwnd, topmost); }
            let mut entrance_spring = LiquidSpring1D::new(pick(animate, 0.0, 1.0), SpringParams::from_response(ENTRANCE_RESPONSE_SECS, 0.92));
            if animate { entrance_spring.set_target(1.0); }
            let save_status = pick(load_err.is_some(), SaveStatus::Error, SaveStatus::Idle);
            Self {
                controller, path, always_on_top: topmost, topmost_default:topmost, identity:None, is_renaming: false,
                title_input: cx.new(|cx| InputState::new(w, cx)), scroll_handle: ScrollHandle::new(),
                load_failed: load_err.is_some(), unfolded_height: None, position_locked: false,options_open:false,
                save_generation: 0, save_status, error_message: load_err, needs_initial_focus: focus_init,
                entrance_spring, icon_motion: SemanticIconMotion::new(), anim_clock: LazyFrameClock::new(),
            }
        }
        pub(crate) fn i18n(&self, cx: &App) -> I18n { self.controller.read(cx).i18n() }
        pub(crate) fn sync_topmost(&mut self, topmost: bool, w: &Window) {
            if topmost==self.topmost_default {return;}
            self.topmost_default=topmost;
            if topmost != self.always_on_top {
                self.always_on_top = topmost;
                if let Ok(hwnd) = hwnd_from_window_handle(w) { let _ = set_topmost(hwnd, topmost); }
            }
        }
        pub(crate) fn record_save<V: 'static>(&mut self, res: Result<(), String>, cx: &mut Context<V>) -> bool {
            if res.is_ok() {self.identity=FileIdentity::read(&self.path).ok();}
            let ok = match res {
                Ok(()) => { (self.save_status, self.error_message) = (SaveStatus::Saved, None); true }
                Err(m) => { (self.save_status, self.error_message) = (SaveStatus::Error, Some(m)); false }
            };
            cx.notify(); ok
        }
        pub(crate) fn step_note_anims(&mut self, now: Instant, w: &mut Window, cx: &App) -> bool {
            if !motion::should_animate_cx(self.controller.read(cx), cx) {
                self.entrance_spring.snap(1.0); self.icon_motion.clear(); self.anim_clock.reset();
                motion::record_frame_probe("note", false); return true;
            }
            let icons = self.icon_motion.prune_expired(now);
            if !self.entrance_spring.is_settled() { let dt = self.anim_clock.step_at(now); self.entrance_spring.step(dt); }
            let spring = !self.entrance_spring.is_settled();
            self.anim_clock.reset_if_settled(!spring);
            let active = spring || icons;
            motion::record_frame_probe("note", active);
            if active { w.request_animation_frame(); }
            false
        }
    }
}

/// Local window preferences are deliberately excluded from the portable v1 document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentWindowState {
    pub identity: FileIdentity,
    pub pin: Option<bool>,
    pub locked: bool,
    pub unfolded_height: Option<f32>,
}

/// Native close, titlebar close and application exit must all honor a failed save.
pub trait DesktopDocument: gpui_kit::Render + Sized {
    fn path(&self) -> &Path;
    fn window_state(&self) -> Option<DocumentWindowState>;
    fn restore_window(
        &mut self,
        state: DocumentWindowState,
        w: &mut Window,
        cx: &mut Context<Self>,
    );
    fn prepare_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool;
}

fn save_pending(load_failed: bool, status: SaveStatus, write: impl FnOnce() -> bool) -> bool {
    load_failed || matches!(status, SaveStatus::Idle | SaveStatus::Saved) || write()
}

impl<V: PortableDocActions> DesktopDocument for V {
    fn path(&self) -> &Path {
        &self.shell().path
    }

    fn window_state(&self) -> Option<DocumentWindowState> {
        let sh = self.shell();
        Some(DocumentWindowState {
            identity: sh.identity?,
            pin: (sh.topmost_default != sh.always_on_top).then_some(sh.always_on_top),
            locked: sh.position_locked,
            unfolded_height: sh.unfolded_height.map(f32::from),
        })
    }
    fn restore_window(
        &mut self,
        state: DocumentWindowState,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sh = self.shell_mut();
        if sh.load_failed {
            return;
        }
        sh.identity = Some(state.identity);
        sh.position_locked = state.locked;
        if let Some(pin) = state.pin {
            sh.always_on_top = pin;
            if let Ok(h) = hwnd_from_window_handle(w) {
                let _ = set_topmost(h, pin);
            }
        }
        if state.unfolded_height.is_some() && sh.unfolded_height.is_none() {
            // Measure the actual, clamped native bounds on the current display.
            if let Err(e) = chrome::fold(sh, w, cx) {
                sh.error_message = Some(e);
            }
        }
    }

    fn prepare_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shell().load_failed {
            return true;
        }
        self.finish_edit(w, cx);
        if self.shell().is_renaming {
            self.commit_rename(w, cx);
            if self.shell().error_message.is_some() {
                return false;
            }
        }
        let ok = self.save_now(cx);
        if !ok && self.shell().unfolded_height.is_some() {
            self.exec_cmd(DocCmd::Fold, w, cx);
        }
        ok
    }
}

pub(crate) trait PortableDocActions: gpui_kit::Render + Sized + 'static {
    const ID_PREFIX: &'static str;
    const KIND: PortableDocKind;
    const FEAT_ICON_ID: u64;
    const PIN_ICON_ID: u64;

    fn shell(&self) -> &PortableDocShell;
    fn shell_mut(&mut self) -> &mut PortableDocShell;
    fn doc_meta(&self) -> (NoteTheme, f64, bool);
    fn doc_meta_mut(&mut self) -> (&mut NoteTheme, &mut f64);
    fn flush_save(&mut self, cx: &mut Context<Self>) -> bool;
    fn toggle_feature_action(&mut self, cx: &mut Context<Self>);
    fn before_begin_rename(&mut self) {}
    fn on_content_change(&mut self, _cx: &mut Context<Self>) {}
    fn title_progress(&self) -> Option<String> {
        None
    }
    fn finish_edit(&mut self, _w: &mut Window, _cx: &mut Context<Self>) {}
    fn handle_format(&mut self, _key: &str, _w: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }
    fn handle_paste(&mut self, _plain: bool, _w: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }
    fn save_now(&mut self, cx: &mut Context<Self>) -> bool {
        save_pending(self.shell().load_failed, self.shell().save_status, || {
            self.flush_save(cx)
        })
    }
    fn on_extra_escape(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.shell().load_failed {
            return;
        }
        self.on_content_change(cx);
        self.schedule_write(cx);
    }
    // A view preference can change without editing the portable document body.
    fn schedule_write(&mut self, cx: &mut Context<Self>) {
        if self.shell().load_failed {
            return;
        }
        let sh = self.shell_mut();
        sh.save_generation = sh.save_generation.wrapping_add(1);
        let gid = sh.save_generation;
        sh.save_status = SaveStatus::Saving;
        cx.notify();
        spawn_after(cx, AUTO_SAVE_DEBOUNCE_MS, move |v, cx| {
            if v.shell().save_generation == gid {
                let _ = v.save_now(cx);
            }
        });
    }

    fn exec_cmd(&mut self, cmd: DocCmd, w: &mut Window, cx: &mut Context<Self>) {
        if self.shell().load_failed && !matches!(cmd, DocCmd::Close) {
            return;
        }
        match cmd {
            DocCmd::LockPosition => {
                self.shell_mut().position_locked = !self.shell().position_locked;
                cx.notify();
            }
            DocCmd::Fold => {
                if let Err(error) = chrome::fold(self.shell_mut(), w, cx) {
                    self.shell_mut().error_message = Some(error);
                }
                cx.notify();
            }
            DocCmd::Rename => {
                self.before_begin_rename();
                let stem = extract_document_stem(&self.shell().path);
                let sh = self.shell_mut();
                sh.is_renaming = true;
                sh.title_input.update(cx, |i, cx| {
                    i.set_value(stem, w, cx);
                    i.select_all(w, cx);
                });
                sh.title_input.focus_handle(cx).focus(w, cx);
                cx.notify();
            }
            DocCmd::Theme(t) if self.doc_meta().0 != t => {
                *self.doc_meta_mut().0 = t;
                let c = self.shell().controller.clone();
                c.update(cx, |c, cx| {
                    c.mutate_state(cx, |s| s.global_settings.note_theme = t)
                });
                if Self::KIND == PortableDocKind::Todo {
                    self.on_content_change(cx);
                }
                self.schedule_write(cx);
            }
            DocCmd::Theme(_) => {}
            DocCmd::Feature => self.toggle_feature_action(cx),
            DocCmd::Pin => {
                let next = !self.shell().always_on_top;
                self.shell_mut().always_on_top = next;
                if let Ok(hwnd) = hwnd_from_window_handle(w) {
                    let _ = set_topmost(hwnd, next);
                }
                let ctrl = self.shell().controller.clone();
                if motion::should_animate_cx(ctrl.read(cx), cx) {
                    self.shell_mut()
                        .icon_motion
                        .trigger_now(Self::PIN_ICON_ID, SemanticIconKind::Pop);
                }
                cx.notify();
            }
            DocCmd::Close => {
                if self.prepare_close(w, cx) {
                    w.remove_window();
                }
            }
        }
    }

    fn follow_file_move(&mut self, old: &Path, new: &Path, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = tuckpane_core::models::remapped_path(&self.shell().path, old, new) {
            let sh = self.shell_mut();
            sh.identity = FileIdentity::read(&path).ok();
            sh.path = path;
            w.set_window_title(&extract_document_stem(&sh.path));
            cx.notify();
        }
    }

    fn commit_rename(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.shell().is_renaming {
            return;
        }
        self.shell_mut().is_renaming = false;
        if !self.save_now(cx) {
            return;
        }
        let cand = self.shell().title_input.read(cx).value().to_string();
        let (ctrl, todo) = (
            self.shell().controller.clone(),
            Self::KIND == PortableDocKind::Todo,
        );
        match rename_portable_file(&self.shell().path, &cand, todo, ctrl.read(cx).i18n()) {
            Ok(np) => {
                if np != self.shell().path {
                    ctrl.update(cx, |c, cx| c.file_moved(&self.shell().path, &np, cx));
                    self.shell_mut().path = np;
                    w.set_window_title(&extract_document_stem(&self.shell().path));
                    ctrl.update(cx, |c, cx| c.refresh_all_organizers(cx));
                }
                self.shell_mut().error_message = None;
            }
            Err(e) => self.shell_mut().error_message = Some(e),
        }
        cx.notify();
    }

    fn adjust_font(&mut self, delta: f64, cx: &mut Context<Self>) {
        let cur = self.doc_meta().1;
        let next = clamp_zoom_font_size(cur + delta);
        if (next - cur).abs() > f64::EPSILON {
            *self.doc_meta_mut().1 = next;
            self.schedule_write(cx);
        }
    }

    fn handle_doc_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.shell().load_failed {
            return;
        }
        let key = e.keystroke.key.as_str();
        let handled = if key == "escape" {
            if self.shell().options_open {
                self.shell_mut().options_open = false;
                true
            } else if self.shell().is_renaming {
                self.shell_mut().is_renaming = false;
                true
            } else {
                self.on_extra_escape(w, cx)
            }
        } else if e.keystroke.modifiers.control && key.eq_ignore_ascii_case("s") {
            self.finish_edit(w, cx);
            let _ = self.save_now(cx);
            true
        } else if e.keystroke.modifiers.control
            && key.eq_ignore_ascii_case("v")
            && !self.shell().is_renaming
            && self.shell().unfolded_height.is_none()
        {
            self.handle_paste(e.keystroke.modifiers.shift, w, cx)
        } else if e.keystroke.modifiers.control
            && !self.shell().is_renaming
            && self.shell().unfolded_height.is_none()
        {
            self.handle_format(key, w, cx)
        } else {
            false
        };
        if handled {
            w.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_doc_frame(
        &self,
        now: Instant,
        reduce: bool,
        body: AnyElement,
        footer: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (sh, pre) = (self.shell(), Self::ID_PREFIX);
        let theme = self.doc_meta().0;
        let (i18n, p) = (sh.i18n(cx), resolve_note_palette(theme));
        let titlebar = chrome::titlebar(self, p, i18n, now, reduce, cx);
        let err_bar = sh.error_message.clone().map(|msg| {
            let x = div()
                .id(fid(pre, "dismiss-error"))
                .cursor_pointer()
                .p_(2.0)
                .r(4.0)
                .text_color(p.muted);
            let x = x.on_click(cx.listener(|v, _, _, cx| {
                v.shell_mut().error_message = None;
                cx.notify();
            }));
            let mr = row(6.0).grow().ch2(
                icon_px(IconName::CircleAlert, 13.0, hex_rgb(0xEF4444)),
                div().fg_sz(11.5, p.text).child(msg),
            );
            let eb = row_b(8.0)
                .w_full()
                .flex_shrink_0()
                .pad(10.0, 6.0)
                .bg(red_a(pick(p.is_dark, 0.24, 0.14)));
            let action = if sh.save_status == SaveStatus::Error && !sh.load_failed {
                let label = lstr(i18n.language(), ["重试", "再試行", "Retry"]);
                any(chip(
                    fid(pre, "retry-save"),
                    IconName::RefreshCw,
                    label.into(),
                    [p.surface, p.border, p.text],
                )
                .on_click(stop_click(cx, |v, w, cx| {
                    v.finish_edit(w, cx);
                    v.save_now(cx);
                })))
            } else {
                any(x.child(Icon::new(IconName::X).size(px(12.0))))
            };
            eb.border_b_1().border_color(red_a(0.40)).ch2(mr, action)
        });
        let (ep, settled) = (
            sh.entrance_spring.value().clamp(0.0, 1.0),
            sh.entrance_spring.is_settled(),
        );
        let (alpha, rise) = pick(
            settled,
            (1.0, 0.0),
            (motion::brighten_opacity(ep), (1.0 - ep) * 4.0),
        );
        let bw = col(0.0)
            .size_full()
            .relative()
            .when(rise > 0.05, |d| d.top(px(rise)))
            .child(body);
        let r = col(0.0)
            .id(fid(pre, "window-root"))
            .size_full()
            .overflow_hidden();
        let r = r
            .r(17.0)
            .bg(p.editor)
            .when(p.is_glass, |d| {
                d.border_1().border_color(p.border.alpha(0.3))
            })
            .text_color(p.text);
        let r = r
            .when(alpha < 0.999, |d| d.opacity(alpha))
            .capture_key_down(cx.listener(Self::handle_doc_key))
            // GPUI dispatches bound actions before raw key handlers. Handle
            // Ctrl+V and the native context-menu paste through the same path.
            .capture_action(
                cx.listener(|v, _: &gpui_kit::component::input::Paste, w, cx| {
                    if !v.shell().load_failed
                        && !v.shell().is_renaming
                        && v.shell().unfolded_height.is_none()
                        && v.handle_paste(false, w, cx)
                    {
                        w.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            );
        let r = r.on_scroll(cx.listener(|v, e: &ScrollEvent, w, cx| {
            if !e.modifiers.control {
                return;
            }
            let dy = match e.delta {
                ScrollDelta::Lines(p) => p.y,
                ScrollDelta::Pixels(p) => f32::from(p.y),
            };
            if dy.abs() >= f32::EPSILON {
                w.prevent_default();
                cx.stop_propagation();
                v.adjust_font(pick(dy > 0.0, 1.0, -1.0), cx);
            }
        }));
        let r = r.child(titlebar);
        if sh.load_failed {
            let msg = sh.error_message.clone().unwrap_or_default();
            return apply_locale_typography(
                r.child(div().pad(12.0, 8.0).fg_sz(12.5, p.text).child(msg)),
                i18n.language(),
            );
        }
        if sh.unfolded_height.is_some() {
            return apply_locale_typography(r, i18n.language());
        }
        let r = r.opt_child(err_bar);
        apply_locale_typography(
            r.child(div().col_fill().overflow_hidden().child(bw))
                .opt_child(footer)
                .when(sh.options_open, |r| {
                    r.child(chrome::options(self, p, i18n, now, reduce, cx))
                }),
            i18n.language(),
        )
    }
}

prod_helpers! {
    pub(crate) fn subscribe_title_rename<V: PortableDocActions>(ti: &Entity<InputState>, w: &mut Window, cx: &mut Context<V>) -> Subscription {
        cx.subscribe_in(ti, w, |v, _, e: &InputEvent, w, cx| if matches!(e, InputEvent::PressEnter {
            .. } | InputEvent::Blur) && v.shell().is_renaming { v.commit_rename(w, cx); })
    }
    pub(crate) fn spawn_after<V: 'static>(cx: &mut Context<V>, ms: u64, on_fire: impl FnOnce(&mut V, &mut Context<V>) + 'static) {
        cx.spawn(async move |this, cx| { cx.background_executor().timer(Duration::from_millis(ms)).await;
            let _ = this.update(cx, on_fire); }).detach();
    }
    pub(crate) fn stop_click<V: 'static>(cx: &mut Context<V>, f: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static)
        -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |v, _, w, cx| { cx.stop_propagation(); f(v, w, cx); })
    }
    pub(crate) fn ibtn(id: ElementId, sz: f32, ic: IconName, c: [Hsla; 3]) -> Stateful<Div> {
        cbox(sz, sz, 4.0).id(id).cursor_pointer().text_color(c[0])
            .hover(move |s| s.bg(c[1]).text_color(c[2])).no_drag().child(Icon::new(ic).size(px((sz * 0.55).round())))
    }
    pub(crate) fn tog_btn(id: ElementId, geo: (f32, f32, f32), act: bool, s: &SolidColors) -> Stateful<Div> {
        let cl = transparent_black();
        let (bg, bdr, hbg, abg, hbdr) = pick(act, (s.tog, s.ab, s.tog, s.tog_p, s.ab), (cl, cl, s.hv, s.act, s.hb));
        cbox(geo.0, geo.1, geo.2).id(id).cursor_pointer().fill_bdr(bg, bdr).states_bdr(hbg, abg, hbdr)
    }
    pub(crate) fn chip(id: ElementId, ic: IconName, lbl: SharedString, c: [Hsla; 3]) -> Stateful<Div> {
        pill(4.0, 8.0, 3.0, 5.0).id(id).cursor_pointer().fill_bdr(c[0], c[1]).fg_sz(11.0, c[2]).no_drag().ch2(Icon::new(ic).size(px(11.0)), lbl)
    }
    pub(crate) fn pill(gap: f32, x: f32, y: f32, r: f32) -> Div { row(gap).pad_r(x, y, r) }
    pub(crate) fn tip<E: StatefulInteractiveElement>(el: E, text: SharedString)
        -> E { el.tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx)) }
    pub(crate) fn tr(i18n: I18n, key: &str) -> SharedString { i18n.get(key).to_string().into() }
    pub(crate) fn fid(pre: &str, suf: impl Display) -> ElementId { ElementId::Name(format!("{pre}-{suf}").into()) }
    pub(crate) fn scroll_list(id: &'static str, sh: &ScrollHandle, x: f32, y: f32, gap: f32) -> Stateful<Div> {
        col(gap).id(id).size_full().overflow_y_scroll().pad(x, y).track_scroll(sh)
    }
    pub(crate) fn scroll_shell(list: impl IntoElement, sh: &ScrollHandle, bg: Option<AnyElement>) -> AnyElement {
        any(div().relative().col_fill().overflow_hidden().opt_child(bg).child(list).vertical_scrollbar(sh))
    }
    pub(crate) fn pop_shadow(blur: f32) -> Vec<gpui_kit::BoxShadow> { box_shadow(rgba_u8(0, 0, 0, 0.28), 6.0, blur, false) }
    pub(crate) fn borderless_input(state: &Entity<InputState>, font_px: f32, fg: Hsla) -> Input {
        Input::new(state).appearance(false).bordered(false).focus_bordered(false).w_full().fg_sz(font_px, fg)
    }
    pub(crate) fn solid_colors(p: ResolvedNotePalette) -> SolidColors {
        let (d, m) = (p.is_dark, mix_premultiplied_srgb);
        let sf = composite_over_opaque(p.surface, d_hex(d, 0x161922, 0xFFFFFF));
        SolidColors {
            hv: m(sf, p.text, pick(d, 0.12, 0.08)), act: m(sf, p.text, pick(d, 0.22, 0.15)),
            tog: m(sf, p.accent, pick(d, 0.24, 0.18)), tog_p: m(sf, p.accent, pick(d, 0.34, 0.28)),
            hb: pick(d, white_a(0.14), rgba_u8(15, 23, 42, 0.12)), ab: p.accent.alpha(pick(d, 0.42, 0.34)),
            wash: pick(d, white_a(0.10), rgba_u8(0, 0, 0, 0.08)),
        }
    }
    pub(crate) fn semantic_icon_box(ic: IconName, base_px: f32, fg: Hsla, s: SemanticIconSample) -> Div {
        let el = icon_px(ic, pick(s.active, base_px * s.scale, base_px), fg);
        let slot = cbox(base_px, base_px, 0.0).flex_shrink_0();
        if s.active { slot.child(div().relative().left(px(s.offset_x_px)).top(px(s.offset_y_px)).center_flex().child(el)) } else { slot.child(el) }
    }
    pub(crate) fn white_a(a: f32) -> Hsla { rgba_u8(255, 255, 255, a) }
    pub(crate) fn red_a(a: f32) -> Hsla { rgba_u8(220, 38, 38, a) }
    pub(crate) fn d_hex(d: bool, dark: u32, light: u32) -> Hsla { hex_rgb(pick(d, dark, light)) }
    pub(crate) fn load_doc<T, E: Display>(path: &Path, i18n: I18n, err_key: &str, res: Result<T, E>, fb: impl FnOnce() -> T) -> (T, Option<String>) {
        match res { Ok(doc) => (doc, None), Err(e) => (fb(), Some(i18n.format(err_key, &[&extract_document_stem(path), &e.to_string()]))) }
    }
    pub(crate) fn extract_document_stem(path: &Path) -> String {
        path.file_stem().or_else(|| path.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
    pub(crate) fn rename_portable_file(cur: &Path, cand: &str, todo: bool, i18n: I18n) -> Result<PathBuf, String> {
        let (trimmed, k) = (cand.trim(), |a, b| pick(todo, a, b));
        if trimmed.is_empty() { return Err(i18n.get(k("TodoNameRequired", "NoteNameRequired")).to_string()); }
        let parent = cur.parent().ok_or_else(|| i18n.format(k("TodoSaveErrorFormat", "NoteSaveErrorFormat"), &["invalid parent directory"]))?;
        let name = if todo { create_portable_todo_filename(trimmed) } else { create_portable_note_filename(trimmed) };
        let target = parent.join(&name);
        if target == cur { return Ok(target); }
        let same = cur.file_name().and_then(|n| n.to_str()).is_some_and(|c| c.eq_ignore_ascii_case(&name));
        if !same && target.exists() { return Err(i18n.get(k("TodoNameDuplicate", "NoteNameDuplicate")).to_string()); }
        fs::rename(cur, &target).map_err(|e| e.to_string())?;
        notify_shell_moved(cur, &target);
        Ok(target)
    }
    pub(crate) fn clamp_zoom_font_size(size: f64)
        -> f64 { if size.is_finite() { size.clamp(PRODUCTIVITY_MIN_FONT_PX, PRODUCTIVITY_MAX_FONT_PX) } else { 14.0 } }
    pub(crate) fn decode_data_url_to_render_image(url: &str, svg: SvgRenderer) -> Option<(Arc<RenderImage>, u32, u32)> {
        let (hdr, payload) = InlineImage::is_valid_data_url(url).then(|| url.trim().split_once(','))??;
        let h = hdr.to_ascii_lowercase();
        let fmt = IMG_FMTS.iter().find_map(|&(m, _, f)| h.contains(m).then_some(f))?;
        let bytes = decode_base64(payload)?;
        let img = (!bytes.is_empty()).then(|| Image::from_bytes(fmt, bytes).to_image_data(svg).ok())??;
        let sz = img.size(0);
        Some((img, sz.width.0.max(1) as u32, sz.height.0.max(1) as u32))
    }
    pub(crate) fn detect_supported_image_format(path: Option<&Path>, b: &[u8]) -> Option<ImageFormat> {
        if let Ok(f) = image::guess_format(b) {
            return match f {
                image::ImageFormat::Png => Some(ImageFormat::Png), image::ImageFormat::Jpeg => Some(ImageFormat::Jpeg),
                image::ImageFormat::Gif => Some(ImageFormat::Gif), image::ImageFormat::WebP => Some(ImageFormat::Webp),
                _ => None,
            };
        }
        let ext = path?.extension()?.to_str()?.to_ascii_lowercase();
        IMG_FMTS.iter().find_map(|&(_, e, f)| (ext == e).then_some(f))
    }
    pub(crate) fn encode_image_bytes_to_data_url(fmt: ImageFormat, bytes: &[u8]) -> Option<String> {
        let mime = IMG_FMTS.iter().find_map(|&(m, _, f)| (f == fmt).then_some(m))?;
        let uri = (!bytes.is_empty()).then(|| format!("data:{mime};base64,{}", encode_base64(bytes)))?;
        InlineImage::is_valid_data_url(&uri).then_some(uri)
    }
    pub(crate) fn encode_base64(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for c in input.chunks(3) {
            let t = ((c[0] as u32) << 16) | ((*c.get(1).unwrap_or(&0) as u32) << 8) | (*c.get(2).unwrap_or(&0) as u32);
            let at = |s: u32| B64[((t >> s) & 0x3Fu32) as usize] as char;
            out.extend([at(18), at(12), pick(c.len() > 1, at(6), '='), pick(c.len() > 2, at(0), '=')]);
        }
        out
    }
    pub(crate) fn decode_base64(input: &str) -> Option<Vec<u8>> {
        let val = |b| match b { b'A'..=b'Z' => Some(b - b'A'), b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52), b'+' => Some(62), b'/' => Some(63), _ => None };
        let mut it = input.bytes().filter(|x| !x.is_ascii_whitespace());
        let mut out = Vec::with_capacity(input.len() * 3 / 4);
        while let Some(c0) = it.next() {
            let [c1, c2, c3] = [it.next()?, it.next()?, it.next()?];
            let (v0, v1) = (val(c0)?, val(c1)?);
            out.push((v0 << 2) | (v1 >> 4));
            if c2 == b'=' { return (c3 == b'=' && it.next().is_none()).then_some(out); }
            let v2 = val(c2)?;
            out.push((v1 << 4) | (v2 >> 2));
            if c3 == b'=' { return it.next().is_none().then_some(out); }
            out.push((v2 << 6) | val(c3)?);
        }
        Some(out)
    }
}

pub(crate) trait NoDragExt: InteractiveElement + Sized {
    fn no_drag(self) -> Self {
        self.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}
impl<T: InteractiveElement + Sized> NoDragExt for T {}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SolidColors {
    pub hv: Hsla,
    pub act: Hsla,
    pub tog: Hsla,
    pub tog_p: Hsla,
    pub hb: Hsla,
    pub ab: Hsla,
    pub wash: Hsla,
}
pub(crate) const fn lstr(l: AppLanguage, s: [&'static str; 3]) -> &'static str {
    match l {
        AppLanguage::ChineseSimplified => s[0],
        AppLanguage::Japanese => s[1],
        AppLanguage::English => s[2],
    }
}
const IMG_FMTS: &[(&str, &str, ImageFormat)] = &[
    ("image/png", "png", ImageFormat::Png),
    ("image/jpeg", "jpg", ImageFormat::Jpeg),
    ("image/jpg", "jpeg", ImageFormat::Jpeg),
    ("image/gif", "gif", ImageFormat::Gif),
    ("image/webp", "webp", ImageFormat::Webp),
];
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_never_overwrites_a_failed_load_or_discards_unsaved_changes() {
        assert!(save_pending(true, SaveStatus::Error, || panic!(
            "must not save a fallback document"
        )));
        assert!(save_pending(false, SaveStatus::Idle, || panic!(
            "unchanged file"
        )));
        assert!(!save_pending(false, SaveStatus::Saving, || false));
        assert!(save_pending(false, SaveStatus::Error, || true));
    }
    #[test]
    fn base64_roundtrip_matches_rfc4648_vectors() {
        for (r, e) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(r), e);
        }
        let s: Vec<u8> = (0u8..=255).collect();
        assert_eq!(
            decode_base64(&encode_base64(&s)).as_deref(),
            Some(s.as_slice())
        );
        assert!(decode_base64("not*valid!").is_none());
    }
    #[test]
    fn data_url_encoding_validates_against_core_inline_image_rules() {
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        assert_eq!(
            detect_supported_image_format(None, png),
            Some(ImageFormat::Png)
        );
        let uri = encode_image_bytes_to_data_url(ImageFormat::Png, png).expect("valid PNG URI");
        assert!(uri.starts_with("data:image/png;base64,") && InlineImage::is_valid_data_url(&uri));
    }
}
