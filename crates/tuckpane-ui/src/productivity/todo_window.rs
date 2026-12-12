//! Native GPUI `.tucktodo` interactive checklist window with 3s check-off undo
//! countdown, hybrid ~30fps/VSync cadence, drag-to-reorder, inline edit, and composer.

use std::path::PathBuf;
use std::time::Instant;

use chrono::Utc;
mod reminders;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, relative, transparent_black,
};
use tuckpane_core::documents::{DocumentStore, PortableTodoDocument, PortableTodoTask, TodoRules};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::NoteTheme;
use uuid::Uuid;

use crate::controller::{AppController, AppEvent};
use crate::motion::{self, LiquidMorphCurve, LiquidSpring1D, SemanticIconKind, icon_motion_id};
use crate::productivity::{
    DivExt as _, NoDragExt as _, PortableDocActions, PortableDocKind, PortableDocShell, UiExt as _,
    any, borderless_input, cbox, chip, clamp_zoom_font_size, col, d_hex, fid, ibtn, icon_px,
    load_doc, lstr, pick, pill, pop_shadow, red_a, row, scroll_list, scroll_shell, solid_colors,
    spawn_after, stop_click, subscribe_title_rename, tip, tr, white_a,
};
use crate::theme::{
    ResolvedNotePalette, composite_over_opaque, mix_premultiplied_srgb, resolve_note_palette,
    rgba_u8,
};

macro_rules! todo_helpers {
    ($($item:item)*) => { $($item)* };
}

const AMBIENT_COUNTDOWN_MS: u64 = 33;
const FADE_PREWARM_MS: i64 = 16;
const TODO_ICON_SEPARATORS: u64 = icon_motion_id("todo:titlebar:separators");
const TODO_ICON_PIN: u64 = icon_motion_id("todo:titlebar:pin");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TodoUndoCadence {
    Idle,
    AmbientThrottle { wait_ms: u64 },
    FullVsyncFade,
}

#[derive(Clone, Debug)]
struct TodoDragPayload {
    task_id: Uuid,
    label: SharedString,
    bg: Hsla,
    bdr: Hsla,
    fg: Hsla,
}
struct TodoDragGhost(TodoDragPayload);
impl Render for TodoDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let d = div()
            .pad_r(10.0, 6.0, 8.0)
            .max_w(px(260.0))
            .fill_bdr(self.0.bg, self.0.bdr);
        d.txt(12.5, FontWeight::MEDIUM, self.0.fg)
            .truncate()
            .shadow(pop_shadow(16.0))
            .child(self.0.label.clone())
    }
}

struct DeletedTask {
    removed: (usize, PortableTodoTask),
    due: Option<chrono::DateTime<Utc>>,
}

pub struct TodoWindowView {
    shell: PortableDocShell,
    document: PortableTodoDocument,
    show_separators: bool,
    composer_open: bool,
    completed_open: bool,
    deleted: Vec<DeletedTask>,
    postponed: std::collections::HashMap<Uuid, chrono::DateTime<Utc>>,
    composer_input: Entity<InputState>,
    editing_task_id: Option<Uuid>,
    edit_input: Entity<InputState>,
    context_menu_task_id: Option<Uuid>,
    check_pulse_task_id: Option<Uuid>,
    check_pulse_spring: LiquidSpring1D,
    ambient_timer_gen: u64,
    ambient_timer_scheduled: bool,
    archive_refresh_gen: u64,
    archive_refresh_scheduled: bool,
    _subscriptions: Vec<Subscription>,
}

impl TodoWindowView {
    pub fn new(
        ctrl: Entity<AppController>,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let result = DocumentStore::load_todo(&path);
        Self::from_loaded(ctrl, path, result, w, cx)
    }
    pub fn from_loaded(
        ctrl: Entity<AppController>,
        path: PathBuf,
        result: Result<PortableTodoDocument, tuckpane_core::documents::DocumentError>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let c = ctrl.read(cx);
        let (i18n, theme, seps, animate) = (
            c.i18n(),
            c.settings().note_theme,
            c.settings().todo_show_separators,
            motion::should_animate_cx(c, cx),
        );
        let (mut doc, err) = load_doc(&path, i18n, "PortableTodoOpenErrorFormat", result, || {
            PortableTodoDocument::new(theme)
        });
        doc.font_size = clamp_zoom_font_size(doc.font_size);
        let (has_done, comp_open) = (doc.tasks.iter().any(|t| t.done), doc.tasks.is_empty());
        let shell = PortableDocShell::new(ctrl.clone(), path, err, comp_open, w, cx);
        let add_ph = tr(i18n, "TodoAddPlaceholder");
        let composer_input = cx.new(|cx| InputState::new(w, cx).placeholder(add_ph));
        let edit_input = cx.new(|cx| InputState::new(w, cx));
        let subs = vec![
            subscribe_title_rename(&shell.title_input, w, cx),
            cx.subscribe_in(
                &composer_input,
                w,
                |v, _, ev: &InputEvent, w, cx| match ev {
                    InputEvent::PressEnter { .. } => v.submit_composer(w, cx),
                    InputEvent::Blur
                        if v.composer_input.read(cx).value().trim().is_empty()
                            && !v.document.tasks.is_empty() =>
                    {
                        v.composer_open = false;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&edit_input, w, |v, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    && v.editing_task_id.is_some()
                {
                    v.commit_edit(cx);
                }
            }),
            cx.subscribe_in(&ctrl, w, |v, ctrl, ev: &AppEvent, w, cx| match ev {
                AppEvent::FileMoved(old, new) => v.follow_file_move(old, new, w, cx),
                AppEvent::StateChanged | AppEvent::LanguageChanged(_) => {
                    let c = ctrl.read(cx);
                    let (top, sp, ph) = (
                        c.settings().note_always_on_top,
                        c.settings().todo_show_separators,
                        tr(c.i18n(), "TodoAddPlaceholder"),
                    );
                    v.shell.sync_topmost(top, w);
                    v.show_separators = sp;
                    v.composer_input
                        .update(cx, |i, cx| i.set_placeholder(ph, w, cx));
                    cx.notify();
                }
                AppEvent::AppearanceChanged(_) | AppEvent::RemindersChanged => cx.notify(),
                _ => {}
            }),
        ];
        let mut view = Self {
            shell,
            document: doc,
            show_separators: seps,
            composer_open: comp_open,
            completed_open: false,
            deleted: Vec::new(),
            postponed: Default::default(),
            composer_input,
            editing_task_id: None,
            edit_input,
            context_menu_task_id: None,
            check_pulse_task_id: None,
            check_pulse_spring: LiquidSpring1D::new(1.0, motion::SNAPPY_PILL_SPRING),
            ambient_timer_gen: 0,
            ambient_timer_scheduled: false,
            archive_refresh_gen: 0,
            archive_refresh_scheduled: false,
            _subscriptions: subs,
        };
        if !view.shell.load_failed {
            view.on_content_change(cx);
        }
        if has_done && !animate {
            view.schedule_archive_refresh(cx);
        }
        view
    }

    fn advance_anims(&mut self, now: Instant, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let now_utc = Utc::now();
        if !motion::should_animate_cx(self.shell.controller.read(cx), cx) {
            self.shell.entrance_spring.snap(1.0);
            self.check_pulse_spring.snap(1.0);
            self.check_pulse_task_id = None;
            self.shell.icon_motion.clear();
            self.shell.anim_clock.reset();
            self.cancel_ambient();
            if self
                .document
                .tasks
                .iter()
                .any(|t| t.done && !is_archived(t, now_utc))
            {
                if !self.archive_refresh_scheduled {
                    self.schedule_archive_refresh(cx);
                }
            } else {
                self.archive_refresh_scheduled = false;
            }
            motion::record_frame_probe("todo", false);
            return true;
        }
        self.archive_refresh_scheduled = false;
        let icons = self.shell.icon_motion.prune_expired(now);
        if !self.shell.entrance_spring.is_settled() || !self.check_pulse_spring.is_settled() {
            let dt = self.shell.anim_clock.step_at(now);
            if !self.shell.entrance_spring.is_settled() {
                self.shell.entrance_spring.step(dt);
            }
            if !self.check_pulse_spring.is_settled() {
                self.check_pulse_spring.step(dt);
            }
            if self.check_pulse_spring.is_settled() {
                self.check_pulse_task_id = None;
            }
        }
        let springs =
            !self.shell.entrance_spring.is_settled() || !self.check_pulse_spring.is_settled();
        self.shell.anim_clock.reset_if_settled(!springs);
        let cad = classify_todo_undo_cadence(&self.document.tasks, now_utc);
        let vsync = springs || icons || matches!(cad, TodoUndoCadence::FullVsyncFade);
        motion::record_frame_probe("todo", vsync);
        if vsync {
            self.cancel_ambient();
            w.request_animation_frame();
        } else if let TodoUndoCadence::AmbientThrottle { wait_ms } = cad {
            if !self.ambient_timer_scheduled {
                self.ambient_timer_gen = self.ambient_timer_gen.wrapping_add(1);
                self.ambient_timer_scheduled = true;
                let g = self.ambient_timer_gen;
                spawn_after(cx, wait_ms, move |v, cx| {
                    if v.ambient_timer_gen == g {
                        v.ambient_timer_scheduled = false;
                        cx.notify();
                    }
                });
            }
        } else {
            self.cancel_ambient();
        }
        false
    }

    todo_helpers! {
        pub fn path(&self) -> &PathBuf { &self.shell.path }
        fn cancel_ambient(&mut self) {
            if self.ambient_timer_scheduled { self.ambient_timer_gen = self.ambient_timer_gen.wrapping_add(1); self.ambient_timer_scheduled = false; }
        }
        fn schedule_archive_refresh(&mut self, cx: &mut Context<Self>) {
            let now = Utc::now();
            let Some(ms) = self.document.tasks.iter().filter_map(|t| {
                let dt = (now - t.completed_at_utc.filter(|_| t.done)?).num_milliseconds().max(0);
                (dt < TodoRules::COMPLETION_DELAY_MS).then_some((TodoRules::COMPLETION_DELAY_MS - dt).max(16) as u64)
            }).min() else { return; };
            self.archive_refresh_gen = self.archive_refresh_gen.wrapping_add(1);
            self.archive_refresh_scheduled = true;
            let g = self.archive_refresh_gen;
            spawn_after(cx, ms, move |v, cx| if v.archive_refresh_gen == g { v.archive_refresh_scheduled = false; cx.notify(); });
        }
        fn toggle_done(&mut self, id: Uuid, cx: &mut Context<Self>) {
            if let Some(due) = self.shell.controller.read(cx).reminder_for(&self.shell.path, id) {
                if !self.change_reminder(id, None, cx) { return; }
                self.postponed.insert(id, due);
            }
            if let Some(next) = toggle_in_batch(&mut self.document.tasks, id, Utc::now()) {
                self.context_menu_task_id = None;
                if next {
                    if motion::should_animate_cx(self.shell.controller.read(cx), cx) {
                        self.check_pulse_task_id = Some(id);
                        self.check_pulse_spring = LiquidSpring1D::new(0.76, motion::SNAPPY_PILL_SPRING);
                        self.check_pulse_spring.set_target(1.0);
                    } else { self.schedule_archive_refresh(cx); }
                } else if let Some(due) = self.postponed.remove(&id).filter(|d| *d > Utc::now()) {
                    self.change_reminder(id, Some(due), cx);
                }
                self.schedule_save(cx);
            }
        }
        fn submit_composer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let raw = self.composer_input.read(cx).value().to_string();
            self.submit_lines(&raw, w, cx);
        }
        fn submit_lines(&mut self, raw: &str, w: &mut Window, cx: &mut Context<Self>) {
            if add_lines(&mut self.document, raw) > 0 {
                self.composer_input.update(cx, |i, cx| i.set_value("", w, cx));
                self.composer_input.focus_handle(cx).focus(w, cx);
                let now = Utc::now();
                let active = self.document.tasks.iter().filter(|t| !is_archived(t, now)).count();
                self.shell.scroll_handle.scroll_to_item(active.saturating_sub(1));
                self.schedule_save(cx);
            }
        }
        fn begin_edit(&mut self, id: Uuid, w: &mut Window, cx: &mut Context<Self>) {
            let Some(txt) = self.document.tasks.iter().find(|t| t.id == id).map(|t| t.text.clone()) else { return; };
            (self.context_menu_task_id, self.editing_task_id) = (None, Some(id));
            self.edit_input.update(cx, |i, cx| { i.set_value(txt, w, cx); i.select_all(w, cx); });
            self.edit_input.focus_handle(cx).focus(w, cx); cx.notify();
        }
        fn commit_edit(&mut self, cx: &mut Context<Self>) {
            let Some(id) = self.editing_task_id.take() else { return; };
            let edited = self.edit_input.read(cx).value().to_string();
            if let Some(t) = self.document.tasks.iter_mut().find(|t| t.id == id) && TodoRules::update_text(t, &edited) {
                self.schedule_save(cx); return; }
            cx.notify();
        }
        fn delete_task(&mut self, id: Uuid, cx: &mut Context<Self>) {
            let due = self.shell.controller.read(cx).reminder_for(&self.shell.path, id);
            if due.is_some() && !self.change_reminder(id, None, cx) { return; }
            if self.editing_task_id == Some(id) { self.editing_task_id = None; }
            if self.context_menu_task_id == Some(id) { self.context_menu_task_id = None; }
            if let Some(removed) = take_task(&mut self.document.tasks, id) {
                if self.deleted.len() == 20 { self.deleted.remove(0); }
                self.deleted.push(DeletedTask { removed, due });
                if self.document.tasks.is_empty() { self.composer_open = true; }
                self.schedule_save(cx);
            }
        }
        fn move_task(&mut self, id: Uuid, target: usize, cx: &mut Context<Self>) {
            self.context_menu_task_id = None;
            let idx = target.min(self.document.tasks.len().saturating_sub(1));
            if TodoRules::move_task(&mut self.document, id, idx) { self.schedule_save(cx); }
        }
    }

    fn render_tasks(
        &self,
        p: &ResolvedNotePalette,
        i18n: I18n,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (now, animate) = (
            Utc::now(),
            motion::should_animate_cx(self.shell.controller.read(cx), cx),
        );
        let (fs, sol, acc, fg) = (
            self.document.font_size as f32,
            solid_colors(*p),
            p.accent,
            p.text,
        );
        let (chk_sz, cl, d) = (
            (fs * 1.24).clamp(17.0, 24.0),
            transparent_black(),
            p.is_dark,
        );
        let ed = composite_over_opaque(p.editor, d_hex(d, 0x161922, 0xFFFFFF));
        let comp = mix_premultiplied_srgb(ed, fg, pick(d, 0.07, 0.04));
        let comp_p = mix_premultiplied_srgb(ed, fg, pick(d, 0.16, 0.11));
        let acc_p = mix_premultiplied_srgb(acc, d_hex(d, 0x090D16, 0x0F172A), 0.18);
        let row_bdr = pick(d, white_a(0.12), rgba_u8(15, 23, 42, 0.10));
        let (chk_fg, dfg) = (d_hex(d, 0x0F172A, 0xFFFFFF), d_hex(d, 0xFECACA, 0xB91C1C));
        let ebg = pick(d, white_a(0.08), rgba_u8(0, 0, 0, 0.05));
        let (undo_l, edit_l, del_l, add_ph) = (
            tr(i18n, "TodoUndo"),
            tr(i18n, "TodoEdit"),
            tr(i18n, "TodoDelete"),
            SharedString::from(lstr(
                i18n.language(),
                ["添加待办", "タスクを追加", "Add a task"],
            )),
        );
        let mut list = scroll_list("todo-task-list", &self.shell.scroll_handle, 9.0, 3.0, 2.0);
        list = list.on_mouse_down(
            MouseButton::Left,
            cx.listener(|v, _, _, cx| {
                if v.context_menu_task_id.take().is_some() {
                    cx.notify();
                }
            }),
        );
        let (completed, active): (Vec<_>, Vec<_>) = self
            .document
            .tasks
            .iter()
            .enumerate()
            .partition(|(_, task)| is_archived(task, now));
        for (pos, &(idx, task)) in active.iter().enumerate() {
            let (tid, editing) = (task.id, self.editing_task_id == Some(task.id));
            let raw_op = TodoRules::get_opacity(task, now) as f32;
            let op = pick(
                task.done && !animate,
                1.0,
                motion::linear_exit_opacity(raw_op),
            );
            let col_ing = animate && task.done && raw_op < 0.995;
            let ct = pick(
                col_ing,
                LiquidMorphCurve::ease_out_cubic(raw_op.clamp(0.0, 1.0)),
                1.0,
            );
            let rem = completion_remaining_fraction(task, now);
            let pulse = pick(
                self.check_pulse_task_id == Some(tid),
                self.check_pulse_spring.value().clamp(0.70, 1.15),
                1.0,
            );
            let (cbg, cbdr, chbg, cabg, cabdr) = pick(
                task.done,
                (acc, acc, acc, acc_p, acc_p),
                (cl, p.border, sol.tog, sol.tog_p, acc),
            );
            let cb = cbox(chk_sz, chk_sz, chk_sz * 0.5)
                .id(fid("todo-check", tid))
                .cursor_pointer()
                .flex_shrink_0();
            let cb = cb.mt(px(2.0)).text_color(chk_fg).fill_bdr(cbg, cbdr);
            let cb = cb
                .hover(move |s| s.border_color(acc).bg(chbg))
                .active(move |s| s.bg(cabg).border_color(cabdr));
            let cb = cb
                .no_drag()
                .on_click(stop_click(cx, move |v, _, cx| v.toggle_done(tid, cx)));
            let checkbox = cb
                .opt_child(task.done.then(|| {
                    Icon::new(IconName::Check).size(px((chk_sz * 0.65 * pulse).max(9.0)))
                }));

            let center = if editing {
                let d = div()
                    .grow()
                    .pad_r(6.0, 2.0, 6.0)
                    .fill_bdr(ebg, acc)
                    .no_drag();
                any(d.child(borderless_input(&self.edit_input, fs, fg)))
            } else {
                let d = div()
                    .id(fid("todo-text", tid))
                    .grow()
                    .fg_sz(fs, pick(task.done, p.muted, fg));
                let d = d
                    .line_height(px((fs * 1.45).max(18.0)))
                    .when(task.done, |e| e.line_through());
                let d = d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                        if e.click_count >= 2 {
                            cx.stop_propagation();
                            v.begin_edit(tid, w, cx);
                        }
                    }),
                );
                any(d.child(task.text.clone()))
            };

            let right = if task.done {
                let u = pill(4.0, 9.0, 3.0, 999.0)
                    .id(fid("todo-undo", tid))
                    .cursor_pointer()
                    .flex_shrink_0();
                let u = u
                    .fill_bdr(sol.tog, acc.alpha(0.55))
                    .txt(11.5, FontWeight::SEMIBOLD, fg);
                let u = u.states_bdr(sol.tog_p, acc_p, acc).no_drag();
                let u = u.on_click(stop_click(cx, move |v, _, cx| v.toggle_done(tid, cx)));
                any(u.ch2(icon_px(IconName::Undo2, 11.0, acc), undo_l.clone()))
            } else if editing {
                any(div())
            } else {
                let due = self
                    .shell
                    .controller
                    .read(cx)
                    .reminder_for(&self.shell.path, tid);
                let label = due.map_or_else(
                    || {
                        lstr(
                            i18n.language(),
                            ["待办选项", "タスクのオプション", "Task options"],
                        )
                        .to_owned()
                    },
                    |dt| {
                        dt.with_timezone(&chrono::Local)
                            .format("%m-%d %H:%M")
                            .to_string()
                    },
                );
                let action = ibtn(
                    fid("todo-more", tid),
                    23.,
                    pick(due.is_some(), IconName::Bell, IconName::Ellipsis),
                    [pick(due.is_some(), acc, p.muted), sol.hv, fg],
                )
                .flex_shrink_0()
                .when(
                    due.is_none() && self.context_menu_task_id != Some(tid),
                    |b| b.opacity(0.).group_hover("todo-task", |s| s.opacity(1.)),
                )
                .on_click(stop_click(cx, move |v, _, cx| {
                    v.context_menu_task_id = (v.context_menu_task_id != Some(tid)).then_some(tid);
                    cx.notify();
                }));
                any(tip(action, label.into()))
            };

            let ctx_bar = (self.context_menu_task_id == Some(tid)).then(|| {
                let mut shift = |tag, ic, target| {
                    ibtn(fid(tag, tid), 22., ic, [p.muted, sol.wash, fg])
                        .on_click(stop_click(cx, move |v, _, cx| v.move_task(tid, target, cx)))
                };
                let up = pos
                    .checked_sub(1)
                    .map(|p| shift("todo-up", IconName::ChevronUp, active[p].0));
                let down = active
                    .get(pos + 1)
                    .map(|item| shift("todo-down", IconName::ChevronDown, item.0));
                let ce = chip(
                    fid("todo-ctx-edit", tid),
                    IconName::Pencil,
                    edit_l.clone(),
                    [p.surface, p.border.alpha(0.55), fg],
                );
                let ce = ce
                    .hover(move |s| s.border_color(acc))
                    .on_click(stop_click(cx, move |v, w, cx| v.begin_edit(tid, w, cx)));
                let cd = chip(
                    fid("todo-ctx-del", tid),
                    IconName::Trash,
                    del_l.clone(),
                    [red_a(pick(d, 0.22, 0.12)), red_a(0.40), dfg],
                );
                let cd = cd.on_click(stop_click(cx, move |v, _, cx| v.delete_task(tid, cx)));
                col(5.0)
                    .w_full()
                    .pt(px(5.0))
                    .opt_child((!task.done).then(|| self.render_reminders(tid, p, i18n, cx)))
                    .child(
                        row(6.0)
                            .flex_wrap()
                            .ch2(ce, cd)
                            .opt_child(up)
                            .opt_child(down),
                    )
            });

            let pl = TodoDragPayload {
                task_id: tid,
                label: task.text.clone().into(),
                bg: p.surface,
                bdr: acc,
                fg,
            };
            let grip = div()
                .absolute()
                .left(px(0.))
                .top(px(4.))
                .cursor_grab()
                .text_color(p.muted)
                .opacity(0.)
                .group_hover("todo-task", |s| s.opacity(0.72))
                .child(Icon::new(IconName::GripVertical).size(px(12.)));
            let main = div()
                .w_full()
                .relative()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(11.))
                .pl(px(14.))
                .pr(px(5.))
                .child(grip)
                .ch2(checkbox, center)
                .child(right);
            let bar = (task.done && animate && rem > 0.0).then(|| {
                let trk = div()
                    .w_full()
                    .h_(2.0)
                    .mt(px(5.0))
                    .rounded_full()
                    .bg(p.border.alpha(0.25));
                trk.overflow_hidden()
                    .child(div().h_full().w(relative(rem)).rounded_full().bg(acc))
            });
            let (sep, py, rad) = (
                p.border.alpha(0.45),
                pick(col_ing, 8.0 * ct, 8.0),
                pick(self.show_separators, 0.0, 7.0),
            );
            let mh = ((fs * 3.0 + 26.0) * ct).max(0.0);
            let it = col(0.0)
                .id(fid("todo-row", tid))
                .group("todo-task")
                .relative()
                .w_full()
                .pad_r(0.0, py, rad);
            let it = it
                .when(op < 0.999, |e| e.opacity(op))
                .when(col_ing, |e| e.overflow_hidden().max_h(px(mh)));
            let it = if self.show_separators {
                it.border_b_1()
                    .border_color(sep)
                    .hover(move |s| s.bg(sol.hv))
            } else {
                it.fill_bdr(cl, cl)
                    .hover(move |s| s.bg(sol.hv).border_color(row_bdr))
            };
            let it = it.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    v.context_menu_task_id = (v.context_menu_task_id != Some(tid)).then_some(tid);
                    cx.notify();
                }),
            );
            let it = it.on_drag(pl, |p, _, _, cx| {
                let c = p.clone();
                cx.new(|_| TodoDragGhost(c))
            });
            let it = it.drag_over::<TodoDragPayload>(move |s, _, _, _| {
                s.bg(acc.alpha(0.16)).border_t_2().border_color(acc)
            });
            let it = it.on_drop(cx.listener(move |v, d: &TodoDragPayload, _, cx| {
                if d.task_id != tid {
                    v.move_task(d.task_id, idx, cx);
                }
            }));
            list = list.child(it.child(main).opt_child(ctx_bar).opt_child(bar));
        }

        let composer = if self.composer_open {
            let c = pill(8.0, 10.0, 4.0, 8.0)
                .id("todo-composer-active")
                .w_full();
            let c = c
                .min_h(px((fs * 2.2).clamp(36.0, 56.0)))
                .fill_bdr(comp, acc)
                .no_drag();
            any(c.ch2(
                icon_px(IconName::Plus, 14.0, acc),
                borderless_input(&self.composer_input, fs, fg),
            ))
        } else {
            let c = pill(6.0, 10.0, 0.0, 8.0)
                .id("todo-composer-trigger")
                .cursor_pointer()
                .w_full();
            let c = c
                .h_((fs * 2.2).clamp(36.0, 54.0))
                .fg_sz(13.0, p.muted)
                .states_fg(sol.wash, comp_p, fg)
                .on_click(cx.listener(|v, _, w, cx| {
                    (v.composer_open, v.context_menu_task_id) = (true, None);
                    v.composer_input.focus_handle(cx).focus(w, cx);
                    cx.notify();
                }));
            any(c.ch2(Icon::new(IconName::Plus).size(px(14.0)), add_ph))
        };
        let add = col(0.)
            .w_full()
            .flex_shrink_0()
            .px(px(16.))
            .pb(px(9.))
            .child(div().h_(1.).bg(row_bdr).mb(px(6.)))
            .child(composer);
        if !completed.is_empty() {
            let label = lstr(i18n.language(), ["已完成", "完了", "Completed"]);
            let toggle = chip(
                "todo-show-completed".into(),
                pick(
                    self.completed_open,
                    IconName::ChevronDown,
                    IconName::ChevronRight,
                ),
                format!("{label}  {}", completed.len()).into(),
                [cl, cl, p.muted],
            )
            .on_click(stop_click(cx, |v, _, cx| {
                v.completed_open = !v.completed_open;
                cx.notify();
            }));
            list = list.child(row(4.0).pl(px(7.)).pt(px(8.)).child(toggle));
            if self.completed_open {
                for (_, task) in completed {
                    let tid = task.id;
                    let undo = tip(
                        ibtn(
                            fid("todo-restore", tid),
                            22.0,
                            IconName::Undo2,
                            [p.muted, sol.hv, acc],
                        ),
                        undo_l.clone(),
                    )
                    .on_click(stop_click(cx, move |v, _, cx| v.toggle_done(tid, cx)));
                    let delete = tip(
                        ibtn(
                            fid("todo-archive-delete", tid),
                            22.0,
                            IconName::Trash,
                            [p.muted, red_a(0.16), dfg],
                        ),
                        del_l.clone(),
                    )
                    .on_click(stop_click(cx, move |v, _, cx| v.delete_task(tid, cx)));
                    list = list.child(
                        row(6.0)
                            .w_full()
                            .pad(6.0, 4.0)
                            .child(undo)
                            .child(
                                div()
                                    .grow()
                                    .fg_sz(fs, p.muted)
                                    .line_through()
                                    .child(task.text.clone()),
                            )
                            .child(delete),
                    );
                }
            }
        }
        let undo = (!self.deleted.is_empty()).then(|| {
            let label = lstr(
                i18n.language(),
                ["撤销删除", "削除を取り消す", "Undo delete"],
            );
            chip(
                "todo-undo-delete".into(),
                IconName::Undo2,
                label.into(),
                [p.surface, p.border, acc],
            )
            .on_click(stop_click(cx, |v, _, cx| {
                if let Some(DeletedTask { removed, due }) = v.deleted.pop() {
                    let id = removed.1.id;
                    if is_archived(&removed.1, Utc::now()) {
                        v.completed_open = true;
                    }
                    restore_task(&mut v.document.tasks, removed);
                    if let Some(due) = due.filter(|d| *d > Utc::now()) {
                        v.change_reminder(id, Some(due), cx);
                    }
                    v.schedule_save(cx);
                }
            }))
        });
        any(col(0.0)
            .size_full()
            .child(scroll_shell(list, &self.shell.scroll_handle, None))
            .opt_child(undo.map(|u| row(0.0).flex_shrink_0().pad(16.0, 4.0).child(u)))
            .child(add))
    }
}

impl PortableDocActions for TodoWindowView {
    const ID_PREFIX: &'static str = "todo";
    const KIND: PortableDocKind = PortableDocKind::Todo;
    const FEAT_ICON_ID: u64 = TODO_ICON_SEPARATORS;
    const PIN_ICON_ID: u64 = TODO_ICON_PIN;

    fn shell(&self) -> &PortableDocShell {
        &self.shell
    }
    fn shell_mut(&mut self) -> &mut PortableDocShell {
        &mut self.shell
    }
    fn doc_meta(&self) -> (NoteTheme, f64, bool) {
        (
            self.document.theme,
            self.document.font_size,
            self.show_separators,
        )
    }
    fn doc_meta_mut(&mut self) -> (&mut NoteTheme, &mut f64) {
        (&mut self.document.theme, &mut self.document.font_size)
    }
    fn before_begin_rename(&mut self) {
        self.context_menu_task_id = None;
    }

    fn title_progress(&self) -> Option<String> {
        let done = self.document.tasks.iter().filter(|t| t.done).count();
        Some(format!("{done} / {}", self.document.tasks.len()))
    }

    fn on_content_change(&mut self, cx: &mut Context<Self>) {
        self.shell.controller.update(cx, |ctrl, cx| {
            ctrl.update_todo_preview(&self.shell.path, &self.document, cx)
        });
    }

    fn finish_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        if self.composer_open && !self.composer_input.read(cx).value().trim().is_empty() {
            self.submit_composer(w, cx);
        }
    }

    fn handle_paste(&mut self, _plain: bool, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.composer_open || !self.composer_input.focus_handle(cx).is_focused(w) {
            return false;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        if !text.contains(['\r', '\n']) {
            return false;
        }
        let input = self.composer_input.read(cx);
        let mut raw = input.value().to_string();
        raw.replace_range(input.selected_range(), &text);
        self.submit_lines(&raw, w, cx);
        true
    }

    fn flush_save(&mut self, cx: &mut Context<Self>) -> bool {
        let i18n = self.shell.i18n(cx);
        let res = DocumentStore::save_todo(&self.shell.path, &self.document).map_err(|e| {
            tracing::error!(path = %self.shell.path.display(), error = %e, "failed to save .tucktodo");
            i18n.format("TodoSaveErrorFormat", &[&e.to_string()])
        });
        self.shell.record_save(res, cx)
    }

    fn toggle_feature_action(&mut self, cx: &mut Context<Self>) {
        let next = !self.show_separators;
        self.show_separators = next;
        let ctrl = self.shell.controller.clone();
        if motion::should_animate_cx(ctrl.read(cx), cx) {
            self.shell
                .icon_motion
                .trigger_now(TODO_ICON_SEPARATORS, SemanticIconKind::Nudge);
        }
        ctrl.update(cx, |c, cx| {
            c.mutate_state(cx, |s| s.global_settings.todo_show_separators = next)
        });
        cx.notify();
    }

    fn on_extra_escape(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editing_task_id.take().is_some() || self.context_menu_task_id.take().is_some() {
            return true;
        }
        if self.composer_open {
            self.composer_input
                .update(cx, |i, cx| i.set_value("", w, cx));
            if !self.document.tasks.is_empty() {
                self.composer_open = false;
            }
            return true;
        }
        false
    }
}

impl Render for TodoWindowView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce = self.advance_anims(now, w, cx);
        if self.shell.needs_initial_focus {
            self.shell.needs_initial_focus = false;
            if self.composer_open {
                self.composer_input.focus_handle(cx).focus(w, cx);
            }
        }
        let (i18n, p) = (
            self.shell.i18n(cx),
            resolve_note_palette(self.document.theme),
        );
        let body = self.render_tasks(&p, i18n, cx);
        self.render_doc_frame(now, reduce, body, None, cx)
    }
}

todo_helpers! {
    fn classify_todo_undo_cadence(tasks: &[PortableTodoTask], now_utc: chrono::DateTime<Utc>) -> TodoUndoCadence {
        let fade_start = TodoRules::COMPLETION_DELAY_MS - TodoRules::FADE_DURATION_MS;
        let mut min_wait: Option<i64> = None;
        for t in tasks.iter().filter(|t| t.done) {
            let Some(done_at) = t.completed_at_utc else { continue; };
            let elapsed = (now_utc - done_at).num_milliseconds().max(0);
            if elapsed >= TodoRules::COMPLETION_DELAY_MS { continue; }
            let until = fade_start - elapsed;
            if until <= FADE_PREWARM_MS { return TodoUndoCadence::FullVsyncFade; }
            min_wait = Some(min_wait.map_or(until, |c| c.min(until)));
        }
        min_wait.map_or(TodoUndoCadence::Idle, |ms| TodoUndoCadence::AmbientThrottle { wait_ms: (ms as u64).clamp(1, AMBIENT_COUNTDOWN_MS) })
    }
    fn completion_remaining_fraction(task: &PortableTodoTask, now_utc: chrono::DateTime<Utc>) -> f32 {
        let (true, Some(done_at)) = (task.done, task.completed_at_utc) else { return 0.0; };
        let dt = now_utc - done_at;
        let ms = dt.num_microseconds().map_or_else(|| dt.num_milliseconds().max(0) as f32, |us| us.max(0) as f32 / 1000.0);
        (1.0 - ms / TodoRules::COMPLETION_DELAY_MS as f32).clamp(0.0, 1.0)
    }
}

// Keep completed tasks in the portable file. The delay only controls their location in the UI.
fn is_archived(task: &PortableTodoTask, now: chrono::DateTime<Utc>) -> bool {
    task.done
        && task
            .completed_at_utc
            .is_none_or(|at| (now - at).num_milliseconds() >= TodoRules::COMPLETION_DELAY_MS)
}

fn toggle_in_batch(
    tasks: &mut [PortableTodoTask],
    id: Uuid,
    now: chrono::DateTime<Utc>,
) -> Option<bool> {
    let next = !tasks.iter().find(|task| task.id == id)?.done;
    for task in tasks {
        if task.id == id || (next && task.done && !is_archived(task, now)) {
            TodoRules::set_done(task, next, now);
        }
    }
    Some(next)
}

fn add_lines(doc: &mut PortableTodoDocument, raw: &str) -> usize {
    raw.split(['\r', '\n'])
        .filter(|line| TodoRules::add(doc, line).is_ok())
        .count()
}

fn take_task(tasks: &mut Vec<PortableTodoTask>, id: Uuid) -> Option<(usize, PortableTodoTask)> {
    let index = tasks.iter().position(|t| t.id == id)?;
    Some((index, tasks.remove(index)))
}

fn restore_task(tasks: &mut Vec<PortableTodoTask>, (index, task): (usize, PortableTodoTask)) {
    tasks.insert(index.min(tasks.len()), task);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as D;

    #[test]
    fn checking_again_only_restarts_the_pending_batch_and_keeps_completed_rows() {
        let start = Utc::now();
        let at = |ms| start + D::milliseconds(ms);
        let mut doc = PortableTodoDocument::new(NoteTheme::RainBlue);
        for name in ["prior", "first", "second"] {
            TodoRules::add(&mut doc, name).unwrap();
        }
        let ids: Vec<_> = doc.tasks.iter().map(|t| t.id).collect();
        toggle_in_batch(&mut doc.tasks, ids[0], at(-3000));
        toggle_in_batch(&mut doc.tasks, ids[1], at(0));
        toggle_in_batch(&mut doc.tasks, ids[2], at(2500));
        assert!(is_archived(&doc.tasks[0], at(2500)));
        assert!(!is_archived(&doc.tasks[1], at(5499)));
        assert!(doc.tasks.iter().all(|t| is_archived(t, at(5500))));
        assert_eq!(
            classify_todo_undo_cadence(&doc.tasks, at(5500)),
            TodoUndoCadence::Idle
        );
        assert_eq!(
            toggle_in_batch(&mut doc.tasks, ids[1], at(5600)),
            Some(false)
        );
        assert!(!doc.tasks[1].done);
        assert_eq!(doc.tasks[2].completed_at_utc, Some(at(2500)));
    }

    #[test]
    fn pasted_lines_and_delete_undo_restore_order_and_completion() {
        let mut doc = PortableTodoDocument::new(NoteTheme::RainBlue);
        assert_eq!(add_lines(&mut doc, " a \r\n \r\n b\rc\n"), 3);
        let middle = doc.tasks[1].id;
        toggle_in_batch(&mut doc.tasks, middle, Utc::now());
        let removed = take_task(&mut doc.tasks, middle).unwrap();
        assert!(take_task(&mut doc.tasks, middle).is_none());
        restore_task(&mut doc.tasks, removed);
        assert_eq!(
            doc.tasks
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(doc.tasks[1].id, middle);
        assert!(doc.tasks[1].done);
    }

    #[test]
    fn completion_countdown_and_undo_cadence_match_three_second_window() {
        let now = Utc::now();
        let mut t1 = PortableTodoTask::new("Ship Motion Polish".into());
        assert_eq!(completion_remaining_fraction(&t1, now), 0.0);
        let cad =
            |ts: &[PortableTodoTask], ms| classify_todo_undo_cadence(ts, now + D::milliseconds(ms));
        assert_eq!(cad(std::slice::from_ref(&t1), 0), TodoUndoCadence::Idle);
        TodoRules::set_done(&mut t1, true, now);
        assert!((completion_remaining_fraction(&t1, now) - 1.0).abs() < 0.01);
        assert!(
            (completion_remaining_fraction(&t1, now + D::milliseconds(1500)) - 0.5).abs() < 0.02
        );
        assert_eq!(
            completion_remaining_fraction(&t1, now + D::milliseconds(3000)),
            0.0
        );
        assert_eq!(
            cad(std::slice::from_ref(&t1), 200),
            TodoUndoCadence::AmbientThrottle {
                wait_ms: AMBIENT_COUNTDOWN_MS
            }
        );
        assert_eq!(
            cad(std::slice::from_ref(&t1), 2720),
            TodoUndoCadence::AmbientThrottle { wait_ms: 20 }
        );
        assert_eq!(
            cad(std::slice::from_ref(&t1), 2750),
            TodoUndoCadence::FullVsyncFade
        );
        let mut t2 = PortableTodoTask::new("Fresh task".into());
        TodoRules::set_done(&mut t2, true, now + D::milliseconds(2600));
        assert_eq!(cad(&[t1, t2], 2750), TodoUndoCadence::FullVsyncFade);
    }
}
