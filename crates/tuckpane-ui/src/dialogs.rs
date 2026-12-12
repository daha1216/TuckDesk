//! Reusable modal dialog helpers built on `gpui-kit` (`DialogEntrance::FadeSlide`,
//! one-shot dismissal guards, and solid pre-blended theme tokens without `.opacity()`).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Dialog, DialogEntrance, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, AppContext as _, Focusable as _, ParentElement as _, SharedString, Styled as _, Window,
    div, px,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::OrganizerDeleteDisposition;

use crate::controller::TuckPaneAppState;
use crate::theme::{AppearancePreference, TuckPaneThemeTokens};
use crate::widgets::UiExt as _;

macro_rules! dlg_helpers {
    ($($item:item)*) => { $($item)* };
}
dlg_helpers! {
    fn resolve_tokens(w: &Window, cx: &App) -> TuckPaneThemeTokens {
        TuckPaneAppState::try_global(cx).map_or_else(|| TuckPaneThemeTokens::resolve(AppearancePreference::System,
            w.appearance()), |s| s.controller.read(cx).tokens(w))
    }
    fn dialog_shell(d: Dialog, title: SharedString, t: &TuckPaneThemeTokens, res: &Rc<Cell<bool>>) -> Dialog {
        let flag = Rc::clone(res);
        d.entrance(DialogEntrance::FadeSlide).bg(t.elevated).border_color(t.border).title(title).on_cancel(move |_, _, _| { flag.set(true); true })
    }
    fn secondary_btn(id: &'static str, lbl: SharedString, t: &TuckPaneThemeTokens) -> Button {
        Button::new(id).secondary().label(lbl).fill_bdr(t.control_bg, t.border).text_color(t.ink_primary)
    }
    fn action_btn(id: &'static str, lbl: SharedString, t: &TuckPaneThemeTokens, danger: bool, dis: bool) -> Button {
        let b = if danger { Button::new(id).danger() } else { Button::new(id).primary() }.label(lbl);
        if !dis { return b; }
        b.disabled(true).fill_bdr(t.control_bg_disabled, t.border).text_color(t.ink_disabled)
    }
    fn close_once(btn: Button, res: &Rc<Cell<bool>>, fire: impl Fn(&mut Window, &mut App) + 'static) -> Button {
        let flag = Rc::clone(res);
        btn.on_click(move |_, w, cx| if !flag.replace(true) { w.close_dialog(cx); fire(w, cx); })
    }
    fn body_text(text: SharedString) -> gpui_kit::Div { div().py(px(8.0)).ts(13.0).child(text) }
}

#[allow(clippy::too_many_arguments)]
pub fn open_text_input_dialog<F: Fn(String, &mut Window, &mut App) + 'static>(
    w: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    placeholder: impl Into<SharedString>,
    initial_value: &str,
    ok_label: impl Into<SharedString>,
    cancel_label: impl Into<SharedString>,
    on_confirm: F,
) {
    let (title, ph, ok_l, cn_l, init) = (
        title.into(),
        placeholder.into(),
        ok_label.into(),
        cancel_label.into(),
        initial_value.to_string(),
    );
    let input = cx.new(|cx| {
        let mut s = InputState::new(w, cx).placeholder(ph.clone());
        if !init.is_empty() {
            s.set_value(init, w, cx);
        }
        s
    });
    let (first, res, on_confirm) = (
        Rc::new(Cell::new(true)),
        Rc::new(Cell::new(false)),
        Rc::new(on_confirm),
    );
    w.open_dialog(cx, move |dialog, w, cx| {
        let t = resolve_tokens(w, cx);
        if first.replace(false) {
            input.focus_handle(cx).focus(w, cx);
        }
        let can_ok = !input.read(cx).value().trim().is_empty() && !res.get();
        let mk_sub = |close_win: bool| {
            let (inp, cb, r) = (input.clone(), Rc::clone(&on_confirm), Rc::clone(&res));
            move |w: &mut Window, cx: &mut App| -> bool {
                if r.get() {
                    return true;
                }
                let trimmed = inp.read(cx).value().trim().to_string();
                if trimmed.is_empty() {
                    return false;
                }
                r.set(true);
                if close_win {
                    w.close_dialog(cx);
                }
                cb(trimmed, w, cx);
                true
            }
        };
        let (sub_ok, sub_btn) = (mk_sub(false), mk_sub(true));
        let ok_b = action_btn("tuckpane-input-ok", ok_l.clone(), &t, false, !can_ok).on_click(
            move |_, w, cx| {
                let _ = sub_btn(w, cx);
            },
        );
        let cn_b = close_once(
            secondary_btn("tuckpane-input-cancel", cn_l.clone(), &t),
            &res,
            |_, _| {},
        );
        dialog_shell(dialog, title.clone(), &t, &res)
            .on_ok(move |_, w, cx| sub_ok(w, cx))
            .child(div().py(px(8.0)).child(Input::new(&input)))
            .footer(DialogFooter::new().ch2(cn_b, ok_b))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOrganizerChoice {
    MoveFolderToDesktop,
    KeepFilesInPlace,
    MoveToRecycleBin,
}

pub(crate) fn open_unlink_dialog(
    w: &mut Window,
    cx: &mut App,
    i18n: I18n,
    name: &str,
    on_unlink: impl Fn(&mut Window, &mut App) + 'static,
) {
    let lang = i18n.language();
    let label = crate::console::tr(lang, "解除关联", "Unlink", "関連付けを解除");
    let title: SharedString = format!("{label} · {name}").into();
    let body = crate::console::tr(
        lang,
        "仅移除 TuckDesk 中的关联。原文件夹和文件将保留在原处。",
        "Only the link in TuckDesk will be removed. The original folder and files will stay in place.",
        "TuckDesk の関連付けだけを解除します。フォルダーとファイルは元の場所に残ります。",
    );
    let (res, action) = (Rc::new(Cell::new(false)), Rc::new(on_unlink));
    w.open_dialog(cx, move |dialog, w, cx| {
        let t = resolve_tokens(w, cx);
        let cancel = close_once(
            secondary_btn("unlink-cancel", i18n.get("Cancel").to_string().into(), &t),
            &res,
            |_, _| {},
        );
        let action = Rc::clone(&action);
        let unlink = close_once(
            action_btn("unlink-confirm", label.into(), &t, false, false),
            &res,
            move |w, cx| action(w, cx),
        );
        dialog_shell(dialog, title.clone(), &t, &res)
            .child(body_text(body.into()))
            .footer(DialogFooter::new().ch2(cancel, unlink))
    });
}

pub fn open_delete_organizer_dialog<
    F: Fn(OrganizerDeleteDisposition, &mut Window, &mut App) + 'static,
>(
    w: &mut Window,
    cx: &mut App,
    i18n: I18n,
    organizer_name: &str,
    on_choose: F,
) {
    let title: SharedString = i18n.format("DeleteTitleFormat", &[organizer_name]).into();
    let body: SharedString = i18n
        .format("DeleteChoiceMessageFormat", &[organizer_name])
        .into();
    let (mv_l, kp_l, cn_l): (SharedString, SharedString, SharedString) = (
        i18n.get("DeleteMoveFolderToDesktop").to_string().into(),
        i18n.get("DeleteKeepFolderInPlace").to_string().into(),
        i18n.get("Cancel").to_string().into(),
    );
    let (res, on_choose) = (Rc::new(Cell::new(false)), Rc::new(on_choose));
    w.open_dialog(cx, move |dialog, w, cx| {
        let t = resolve_tokens(w, cx);
        let (ck, cm) = (Rc::clone(&on_choose), Rc::clone(&on_choose));
        let b_cn = close_once(
            secondary_btn("tuckpane-del-cancel", cn_l.clone(), &t),
            &res,
            |_, _| {},
        );
        let b_kp = close_once(
            secondary_btn("tuckpane-del-keep", kp_l.clone(), &t),
            &res,
            move |w, cx| ck(OrganizerDeleteDisposition::KeepFilesInPlace, w, cx),
        );
        let b_mv = close_once(
            action_btn("tuckpane-del-move", mv_l.clone(), &t, true, false),
            &res,
            move |w, cx| cm(OrganizerDeleteDisposition::MoveFolderToDesktop, w, cx),
        );
        dialog_shell(dialog, title.clone(), &t, &res)
            .child(body_text(body.clone()))
            .footer(DialogFooter::new().ch2(b_cn, b_kp).child(b_mv))
    });
}

pub fn open_delete_organizer_dialog_with_recycle<
    F: Fn(DeleteOrganizerChoice, &mut Window, &mut App) + 'static,
>(
    w: &mut Window,
    cx: &mut App,
    i18n: I18n,
    organizer_name: &str,
    on_choose: F,
) {
    let lang = i18n.language();
    let title: SharedString = i18n.format("DeleteTitleFormat", &[organizer_name]).into();
    let recycle_hint = match lang {
        tuckpane_core::models::AppLanguage::ChineseSimplified => {
            "移入回收站会将保存文件夹及其中文件移入系统回收站（可从回收站恢复）。"
        }
        tuckpane_core::models::AppLanguage::English => {
            "Move to Recycle Bin sends the storage folder and its files to the Recycle Bin."
        }
        tuckpane_core::models::AppLanguage::Japanese => {
            "ゴミ箱へ移動を選ぶと、保存フォルダとファイルをシステムのゴミ箱へ移動します。"
        }
    };
    let body: SharedString = format!(
        "{}\n{}",
        i18n.format("DeleteChoiceMessageFormat", &[organizer_name]),
        recycle_hint
    )
    .into();
    let rb_label: SharedString = match lang {
        tuckpane_core::models::AppLanguage::ChineseSimplified => "移入回收站",
        tuckpane_core::models::AppLanguage::English => "Move to Recycle Bin",
        tuckpane_core::models::AppLanguage::Japanese => "ゴミ箱へ移動",
    }
    .into();
    let (mv_l, kp_l, cn_l): (SharedString, SharedString, SharedString) = (
        i18n.get("DeleteMoveFolderToDesktop").to_string().into(),
        i18n.get("DeleteKeepFolderInPlace").to_string().into(),
        i18n.get("Cancel").to_string().into(),
    );
    let (res, on_choose) = (Rc::new(Cell::new(false)), Rc::new(on_choose));
    w.open_dialog(cx, move |dialog, w, cx| {
        let t = resolve_tokens(w, cx);
        let (ck, cm, cr) = (
            Rc::clone(&on_choose),
            Rc::clone(&on_choose),
            Rc::clone(&on_choose),
        );
        let b_cn = close_once(
            secondary_btn("tuckpane-del-cancel", cn_l.clone(), &t),
            &res,
            |_, _| {},
        );
        let b_kp = close_once(
            secondary_btn("tuckpane-del-keep", kp_l.clone(), &t),
            &res,
            move |w, cx| ck(DeleteOrganizerChoice::KeepFilesInPlace, w, cx),
        );
        let b_mv = close_once(
            secondary_btn("tuckpane-del-move", mv_l.clone(), &t),
            &res,
            move |w, cx| cm(DeleteOrganizerChoice::MoveFolderToDesktop, w, cx),
        );
        let b_rb = close_once(
            action_btn("tuckpane-del-recycle", rb_label.clone(), &t, true, false),
            &res,
            move |w, cx| cr(DeleteOrganizerChoice::MoveToRecycleBin, w, cx),
        );
        dialog_shell(dialog, title.clone(), &t, &res)
            .child(body_text(body.clone()))
            .footer(DialogFooter::new().ch2(b_cn, b_kp).ch2(b_mv, b_rb))
    });
}

pub fn open_message_dialog(
    w: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    ok_label: impl Into<SharedString>,
) {
    let (title, msg, ok_l, res) = (
        title.into(),
        message.into(),
        ok_label.into(),
        Rc::new(Cell::new(false)),
    );
    w.open_dialog(cx, move |dialog, w, cx| {
        let (t, rk) = (resolve_tokens(w, cx), Rc::clone(&res));
        let ok_b = close_once(
            action_btn("tuckpane-msg-ok", ok_l.clone(), &t, false, false),
            &res,
            |_, _| {},
        );
        dialog_shell(dialog, title.clone(), &t, &res)
            .on_ok(move |_, _, _| {
                rk.set(true);
                true
            })
            .child(body_text(msg.clone()))
            .footer(DialogFooter::new().child(ok_b))
    });
}
