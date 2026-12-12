//! The same compact title, progress badge and local menu in both editors.
use super::*;

pub(super) const TITLE_HEIGHT: f32 = 48.0;
const HEADER: &str = "document-header";

pub(super) fn titlebar<V: PortableDocActions>(
    v: &V,
    p: ResolvedNotePalette,
    i18n: I18n,
    now: Instant,
    reduce: bool,
    cx: &mut Context<V>,
) -> AnyElement {
    let sh = v.shell();
    let pre = V::ID_PREFIX;
    let sol = solid_colors(p);
    let folded = sh.unfolded_height.is_some();
    let (rk, xk) = match V::KIND {
        PortableDocKind::Note => ("NoteRenameHint", "CloseNote"),
        PortableDocKind::Todo => ("TodoRenameHint", "CloseTodo"),
    };
    let hint = if folded {
        ["展开", "展開", "Expand"]
    } else {
        ["收起", "折りたたむ", "Collapse"]
    };
    let fold = ibtn(
        fid(pre, "fold"),
        26.,
        pick(folded, IconName::ChevronDown, IconName::ChevronUp),
        [p.muted, sol.wash, p.text],
    )
    .flex_shrink_0()
    .opacity(0.68)
    .group_hover(HEADER, |s| s.opacity(1.))
    .on_click(stop_click(cx, |v, w, cx| v.exec_cmd(DocCmd::Fold, w, cx)));
    let title = if sh.is_renaming {
        any(row(0.)
            .grow()
            .h_pad_r(30., 5., 7.)
            .fill_bdr(p.editor, p.accent)
            .no_drag()
            .child(
                borderless_input(&sh.title_input, 15., p.text).font_weight(FontWeight::SEMIBOLD),
            ))
    } else {
        let label = div()
            .id(fid(pre, "title-btn"))
            .cursor_pointer()
            .min_w(px(0.))
            .truncate()
            .pad_r(5., 3., 6.)
            .txt(15.5, FontWeight::SEMIBOLD, p.text)
            .hover(move |s| s.bg(sol.wash))
            .no_drag()
            .on_click(stop_click(cx, |v, w, cx| v.exec_cmd(DocCmd::Rename, w, cx)));
        any(tip(
            label.child(extract_document_stem(&sh.path)),
            tr(i18n, rk),
        ))
    };
    let mut left = row(4.)
        .grow()
        .min_w(px(0.))
        .ch2(tip(fold, lstr(i18n.language(), hint).into()), title);
    if let Some(progress) = v.title_progress().filter(|_| !sh.is_renaming) {
        left = left.child(
            div()
                .flex_shrink_0()
                .tab_nums()
                .pad_r(7., 2., 10.)
                .bg(p.accent.alpha(if p.is_dark { 0.16 } else { 0.12 }))
                .txt(11., FontWeight::SEMIBOLD, p.accent)
                .child(progress),
        );
    }
    let mut right = row(2.).flex_shrink_0();
    if !sh.load_failed {
        let on = sh.always_on_top;
        let pin = cbox(26., 26., 7.)
            .id(fid(pre, "pin"))
            .cursor_pointer()
            .when(!on, |el| {
                el.opacity(0.62).group_hover(HEADER, |s| s.opacity(1.))
            })
            .when(on, |el| el.bg(p.accent.alpha(0.13)))
            .hover(move |s| s.bg(sol.wash))
            .no_drag()
            .on_click(stop_click(cx, |v, w, cx| v.exec_cmd(DocCmd::Pin, w, cx)))
            .child(semantic_icon_box(
                IconName::Pin,
                14.,
                pick(on, p.accent, p.muted),
                sh.icon_motion.sample(V::PIN_ICON_ID, now, reduce),
            ));
        right = right.child(tip(pin, tr(i18n, "NoteAlwaysOnTopTitle")));
        if !folded {
            let more = ibtn(
                fid(pre, "more"),
                26.,
                pick(sh.position_locked, IconName::Lock, IconName::Ellipsis),
                [p.muted, sol.wash, p.text],
            )
            .when(sh.options_open, |el| el.bg(sol.wash))
            .when(!sh.options_open && !sh.position_locked, |el| {
                el.opacity(0.62).group_hover(HEADER, |s| s.opacity(1.))
            })
            .on_click(stop_click(cx, |v, _, cx| {
                v.shell_mut().options_open = true;
                cx.notify();
            }));
            right = right.child(tip(
                more,
                lstr(i18n.language(), ["更多", "その他", "More"]).into(),
            ));
        }
    }
    let close = ibtn(
        fid(pre, "close"),
        26.,
        IconName::X,
        [p.muted, red_a(0.18), p.text],
    )
    .opacity(0.62)
    .group_hover(HEADER, |s| s.opacity(1.))
    .on_click(stop_click(cx, |v, w, cx| v.exec_cmd(DocCmd::Close, w, cx)));
    let bar = row_b(6.)
        .id(fid(pre, "titlebar"))
        .group(HEADER)
        .w_full()
        .h_(TITLE_HEIGHT)
        .px(px(12.))
        .flex_shrink_0()
        .when(!sh.position_locked, |el| {
            el.on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_move())
        });
    any(bar.ch2(left, right.child(tip(close, tr(i18n, xk)))))
}

pub(super) fn options<V: PortableDocActions>(
    v: &V,
    p: ResolvedNotePalette,
    i18n: I18n,
    now: Instant,
    reduce: bool,
    cx: &mut Context<V>,
) -> Div {
    let sh = v.shell();
    let owner = cx.entity().downgrade();
    let (feature, feature_key, color_key) = match V::KIND {
        PortableDocKind::Note => (IconName::Rows3, "NoteRuledLines", "NoteColor"),
        PortableDocKind::Todo => (IconName::SeparatorHorizontal, "TodoSeparators", "TodoColor"),
    };
    let (active, font, enabled) = v.doc_meta();
    let locked = sh.position_locked;
    let sample = sh.icon_motion.sample(V::FEAT_ICON_ID, now, reduce);
    let lang = i18n.language();
    let (bg, ink, hint) = (
        d_hex(p.is_dark, 0x333235, 0xffffff),
        d_hex(p.is_dark, 0xf6f5f4, 0x232227),
        d_hex(p.is_dark, 0xbfbec4, 0x686871),
    );
    let line = ink.alpha(0.10);
    let wash = ink.alpha(0.08);
    let accent = d_hex(p.is_dark, 0x96c6ff, 0x2863b6);
    let cmd = |cmd: DocCmd| {
        let owner = owner.clone();
        move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            let _ = owner.update(cx, |v, cx| {
                v.exec_cmd(cmd, w, cx);
                if matches!(cmd, DocCmd::Theme(_)) {
                    v.shell_mut().options_open = false;
                }
                cx.notify();
            });
        }
    };
    let mut colors = row_b(4.).w_full();
    for &theme in NoteTheme::all() {
        let cp = resolve_note_palette(theme);
        let selected = theme == active;
        let swatch = cbox(25., 25., 13.)
            .id(fid("doc-swatch", theme.as_i32()))
            .cursor_pointer()
            .p_(2.)
            .border_1()
            .border_color(pick(selected, accent, line))
            .hover(move |s| s.border_color(accent))
            .on_click(cmd(DocCmd::Theme(theme)))
            .child(
                div()
                    .center_flex()
                    .size_full()
                    .rounded_full()
                    .bg(cp.editor)
                    .when(selected, |c| {
                        c.child(icon_px(IconName::Check, 12., cp.text))
                    }),
            );
        colors = colors.child(tip(swatch, tr(i18n, cp.name_key)));
    }
    let mut card = col(5.)
        .w_(236.)
        .p_(10.)
        .r(13.)
        .fill_bdr(bg, line)
        .shadow(pop_shadow(18.))
        .child(
            row_b(6.)
                .px(px(5.))
                .fg_sz(11.5, hint)
                .ch2(tr(i18n, color_key), tr(i18n, active.palette().name_key)),
        )
        .child(colors)
        .child(div().my(px(3.)).h_(1.).bg(line));
    let lock = lstr(lang, ["锁定位置", "位置を固定", "Lock position"]);
    for (name, icon, label, on, action) in [
        (
            "feature",
            feature,
            tr(i18n, feature_key),
            enabled,
            DocCmd::Feature,
        ),
        (
            "lock",
            IconName::Lock,
            lock.into(),
            locked,
            DocCmd::LockPosition,
        ),
    ] {
        let icon = if name == "feature" {
            any(semantic_icon_box(icon, 14., hint, sample))
        } else {
            any(icon_px(icon, 14., hint))
        };
        let row = row(9.)
            .w_full()
            .h_pad_r(29., 7., 6.)
            .id(fid("document", name))
            .cursor_pointer()
            .states_full(wash, wash, transparent_black(), ink)
            .on_click(cmd(action))
            .ch2(icon, div().grow().fg_sz(12.5, ink).child(label))
            .when(on, |r| r.child(icon_px(IconName::Check, 14., accent)));
        card = card.child(row);
    }
    let zoom = |tag, icon, delta| {
        let owner = owner.clone();
        ibtn(fid("document", tag), 25., icon, [hint, wash, ink]).on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = owner.update(cx, |v, cx| v.adjust_font(delta, cx));
        })
    };
    let menu = card
        .child(
            row_b(6.).pad(7., 2.).fg_sz(12.5, ink).ch2(
                lstr(lang, ["字号", "文字サイズ", "Text size"]),
                row(6.)
                    .child(zoom("minus", IconName::Minus, -1.))
                    .child(
                        div()
                            .tab_nums()
                            .fg_sz(12., hint)
                            .child(format!("{font:.0} px")),
                    )
                    .child(zoom("plus", IconName::Plus, 1.)),
            ),
        )
        .id("editor-options")
        .absolute()
        .top(px(43.))
        .right(px(14.))
        .max_h(gpui_kit::relative(0.77))
        .overflow_y_scroll()
        .occlude()
        .no_drag();
    div()
        .absolute()
        .inset_0()
        .size_full()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|v, _, _, cx| {
                cx.stop_propagation();
                v.shell_mut().options_open = false;
                cx.notify();
            }),
        )
        .child(menu)
}

/// GPUI's Window::resize takes a client size and adds native border offsets.
/// Use the same physical coordinate space for reading and writing the window,
/// or each fold/expand pair grows a borderless resizable editor on Windows.
pub(super) fn fold(
    shell: &mut PortableDocShell,
    w: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    use tuckpane_win32::{
        display::{PhysicalRect, display_from_window},
        window::{get_window_bounds, set_window_bounds},
    };
    let hwnd = hwnd_from_window_handle(w).map_err(|e| e.to_string())?;
    let bounds = get_window_bounds(hwnd).map_err(|e| e.to_string())?;
    let scale = w.scale_factor().max(1.);
    let saved = shell.unfolded_height;
    let next = if saved.is_some() {
        None
    } else {
        Some(px(bounds.height() as f32 / scale))
    };
    let height = saved.map_or(TITLE_HEIGHT, f32::from);
    let mut target = PhysicalRect::from_xywh(
        bounds.left,
        bounds.top,
        bounds.width(),
        (height * scale).round() as i32,
    );
    if saved.is_some()
        && let Ok(display) = display_from_window(hwnd)
    {
        target = target.clamp_inside(display.work_area);
    }
    set_window_bounds(hwnd, target).map_err(|e| e.to_string())?;
    shell.unfolded_height = next;
    // Window::bounds_changed synchronously enters bounds observers, including
    // the editor itself. Finish the input callback before notifying them.
    w.defer(cx, |window, cx| window.bounds_changed(cx));
    Ok(())
}
