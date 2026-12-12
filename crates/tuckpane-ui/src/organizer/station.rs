//! A separate list for temporary references. Folder grid commands (rename,
//! cut, recycle) never receive any of these items.
use super::{Cx, OrganizerWindowView as View};
use crate::console::tr;
use crate::organizer::shared::{
    OrgUiExt as _, SurfaceContext, bg_states, center_box, icon_el, on_lmb_safe, row_center, uid,
};
use gpui_kit::assets::IconName as Ic;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use tuckpane_core::models::{StationContent, StationEntry};
use tuckpane_win32::clipboard_history::{HistoryError, read_text_history};
use uuid::Uuid;

#[derive(Default)]
enum History {
    #[default]
    Closed,
    Pending,
    Ready(Vec<String>),
    Error(HistoryError),
}

#[derive(Default)]
pub(super) struct StationPanel {
    pub(super) drag: Option<(super::Pt, std::path::PathBuf)>,
    files: bool,
    latest: Option<Uuid>,
    history: History,
    request: u64,
    check: u64,
    missing: std::collections::HashSet<Uuid>,
    confirm_clear: bool,
}

impl StationPanel {
    pub(super) fn new(controller: &super::AppC, id: Uuid) -> Self {
        let latest = controller.state().station_items(id).first().map(|r| r.id);
        Self {
            files: latest.is_none()
                && controller
                    .folder_snapshot(id)
                    .is_some_and(|s| !s.items.is_empty()),
            latest,
            ..Self::default()
        }
    }

    pub(super) fn close_history(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.drag = None;
        self.history = History::Closed;
        self.confirm_clear = false;
    }

    pub(super) fn dismiss_history(&mut self) -> bool {
        let open = !matches!(self.history, History::Closed) || self.confirm_clear;
        self.close_history();
        open
    }

    pub(super) fn observe(&mut self, records: &[StationEntry]) -> bool {
        let latest = records.first().map(|r| r.id);
        if latest != self.latest {
            self.latest = latest;
            self.files = false;
            self.close_history();
            return true;
        }
        false
    }
}

fn button(
    key: (&'static str, u64),
    label: impl Into<String>,
    sc: &SurfaceContext,
    cx: &mut Cx,
    action: impl Fn(&mut View, &mut Cx) + 'static,
) -> AnyElement {
    let (s, t) = (&sc.surface, &sc.tokens);
    let el = row_center()
        .id(key)
        .cursor_pointer()
        .flex_shrink_0()
        .pad_xy(7.0, 4.0)
        .r(7.0)
        .bg(s.inner_plate)
        .txt(11.0, FontWeight::MEDIUM, s.ink)
        .whitespace_nowrap()
        .child(label.into());
    let el = bg_states(el, t.control_bg_hover, t.control_bg_active);
    on_lmb_safe(el, move |v, _, _, cx| action(v, cx), cx).into_any_element()
}

fn tool(
    key: (&'static str, u64),
    icon: Ic,
    label: &'static str,
    sc: &SurfaceContext,
    cx: &mut Cx,
    action: impl Fn(&mut View, &mut Cx) + 'static,
) -> AnyElement {
    let fg = sc.surface.ink_muted;
    let item = center_box()
        .id(key)
        .sq(26.)
        .r(7.)
        .cursor_pointer()
        .flex_shrink_0()
        .child(icon_el(icon, 14., fg))
        .tooltip(move |w, cx| Tooltip::new(label).build(w, cx));
    let item = bg_states(item, sc.surface.inner_plate, sc.tokens.active_pill);
    on_lmb_safe(item, move |v, _, _, cx| action(v, cx), cx).into_any_element()
}

fn compact_preview(text: &str) -> String {
    text.chars()
        .take(160)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

impl View {
    pub(super) fn refresh_station_references(&mut self, cx: &mut Cx) {
        let id = self.organizer_id;
        let c = self.ctrl(cx);
        let records = c.state().station_items(id);
        if records.is_empty() || c.paths().is_test_mode {
            return;
        }
        let paths: Vec<_> = records
            .iter()
            .filter_map(|item| {
                let path = match &item.content {
                    StationContent::Reference(path) => path.clone(),
                    StationContent::Screenshot => c.paths().station_screenshot_path(item.id),
                    StationContent::Text(_) => return None,
                };
                Some((item.id, path))
            })
            .collect();
        self.station.check = self.station.check.wrapping_add(1);
        let check = self.station.check;
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let missing = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .filter_map(|(id, path)| {
                            (!path.is_absolute() || !path.exists()).then_some(id)
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if check == v.station.check && v.station.missing != missing {
                    v.station.missing = missing;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn show_station_tray(&self, cx: &Cx) -> bool {
        !self.station.files && self.search.is_none() && self.ctrl(cx).is_station(self.organizer_id)
    }

    fn toggle_history(&mut self, cx: &mut Cx) {
        let was_closed = matches!(self.station.history, History::Closed);
        self.station.close_history();
        if was_closed && !self.ctrl(cx).paths().is_test_mode {
            self.station.history = History::Pending;
            let request = self.station.request;
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async { read_text_history() })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if request != v.station.request {
                        return;
                    }
                    v.station.history = match result {
                        Ok(items) => History::Ready(items),
                        Err(e) => History::Error(e),
                    };
                    cx.notify();
                });
            })
            .detach();
        } else if was_closed {
            self.station.history = History::Error(HistoryError::Unavailable);
        }
        cx.notify();
    }

    pub(super) fn station_toggle(&self, sc: &SurfaceContext, cx: &mut Cx) -> AnyElement {
        let c = self.ctrl(cx);
        let l = c.language();
        let label = if self.station.files {
            format!(
                "{} {}",
                tr(l, "暂存", "Shelf", "一時保存"),
                c.state().station_items(self.organizer_id).len()
            )
        } else {
            tr(l, "文件", "Files", "ファイル").to_owned()
        };
        button(("station-mode", 0), label, sc, cx, |v, cx| {
            v.station.files = !v.station.files;
            v.station.close_history();
            v.clear_selection(cx);
            cx.notify();
        })
    }

    pub(super) fn shelf_header(
        &self,
        title: String,
        sc: &SurfaceContext,
        cx: &mut Cx,
    ) -> AnyElement {
        let c = self.ctrl(cx);
        let lang = c.language();
        let t = |zh, en, ja| tr(lang, zh, en, ja);
        let records = c.state().station_items(self.organizer_id).len();
        let legacy = c
            .folder_snapshot(self.organizer_id)
            .is_some_and(|sn| !sn.items.is_empty());
        let s = &sc.surface;
        let reading = !matches!(self.station.history, History::Closed);
        let mut bar = row_center().size_full().pl(px(14.)).pr(px(48.)).g(5.);
        if reading {
            let back = tool(
                ("station-back", 0),
                Ic::ChevronLeft,
                t("返回暂存", "Back", "戻る"),
                sc,
                cx,
                Self::toggle_history,
            );
            let heading = t("剪贴板历史", "Clipboard history", "クリップボード履歴");
            return bar
                .child(back)
                .child(
                    div()
                        .flex1_min0()
                        .nowrap_clip()
                        .txt(13., FontWeight::SEMIBOLD, s.ink)
                        .child(heading),
                )
                .into_any_element();
        }
        let name = div()
            .min_w_0()
            .nowrap_clip()
            .txt(13.5, FontWeight::SEMIBOLD, s.ink)
            .child(title);
        let count = center_box()
            .flex_shrink_0()
            .pad_xy(6., 1.)
            .rounded_full()
            .bg(s.inner_plate)
            .txt(11., FontWeight::MEDIUM, s.ink_muted)
            .child(records.to_string());
        bar = bar
            .child(icon_el(Ic::Inbox, 17., sc.tokens.accent))
            .child(name)
            .child(count)
            .child(div().flex_1());
        if legacy {
            bar = bar.child(tool(
                ("station-legacy", 0),
                Ic::Files,
                t("查看原有文件", "View stored files", "保存済みファイル"),
                sc,
                cx,
                |v, cx| {
                    v.station.files = true;
                    v.station.close_history();
                    v.clear_selection(cx);
                    cx.notify();
                },
            ));
        }
        bar = bar.child(tool(
            ("station-history", 0),
            Ic::ClipboardList,
            t("剪贴板历史", "Clipboard history", "クリップボード履歴"),
            sc,
            cx,
            Self::toggle_history,
        ));
        if records > 0 {
            let label = if self.station.confirm_clear {
                t("确认清空", "Confirm", "確定")
            } else {
                t("清空", "Clear", "クリア")
            };
            bar = bar.child(button(("station-clear", 0), label, sc, cx, |v, cx| {
                if v.station.confirm_clear {
                    let result = v.upd(cx, |c, cx| c.remove_from_station(v.organizer_id, None, cx));
                    v.toast_err(result, cx);
                }
                v.station.confirm_clear = !v.station.confirm_clear;
                cx.notify();
            }));
        }
        bar.into_any_element()
    }

    pub(super) fn render_station_tray(&self, sc: &SurfaceContext, cx: &mut Cx) -> AnyElement {
        let s = &sc.surface;
        let lang = self.ctrl(cx).language();
        let t = |zh, en, ja| tr(lang, zh, en, ja);
        let reading = !matches!(self.station.history, History::Closed);
        let total = self.ctrl(cx).state().station_items(self.organizer_id).len();
        let hint = match &self.station.history {
            History::Closed if total == 0 => Some(t(
                "拖入文件或粘贴文本、链接和截图",
                "Drop files or paste text, links and images",
                "ファイルをドロップ、テキスト・リンク・画像を貼り付け",
            )),
            History::Pending => Some(t("正在读取…", "Loading…", "読み込み中…")),
            History::Ready(items) if items.is_empty() => {
                Some(t("没有文本记录", "No text entries", "テキスト履歴なし"))
            }
            History::Error(HistoryError::Disabled) => Some(t(
                "Windows 未启用剪贴板历史",
                "Clipboard history is off in Windows",
                "Windows のクリップボード履歴が無効です",
            )),
            History::Error(HistoryError::Unavailable) => Some(t(
                "无法读取剪贴板历史",
                "Clipboard history unavailable",
                "履歴を読み取れません",
            )),
            _ => None,
        };
        let mut list = div()
            .id(("station-entries", reading as u64))
            .col_box()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .g(5.0);
        if let Some(hint) = hint {
            list = list.child(
                div()
                    .pad_xy(8.0, 16.0)
                    .txt(12.0, FontWeight::NORMAL, s.ink_muted)
                    .child(hint),
            );
        }
        let row = |label: String, icon: Ic, key: u64| {
            let accent = sc.tokens.accent;
            let hint = label.clone();
            let mark = center_box()
                .flex_shrink_0()
                .sq(30.)
                .r(9.)
                .bg(accent.alpha(0.12))
                .child(icon_el(icon, 16., accent));
            row_center()
                .id(("station-row", key))
                .w_full()
                .flex_shrink_0()
                .g(3.)
                .r(10.)
                .pad_xy(5., 6.)
                .child(mark)
                .child(
                    div()
                        .flex1_min0()
                        .pl(px(5.))
                        .nowrap_clip()
                        .txt(12.5, FontWeight::NORMAL, s.ink)
                        .child(label),
                )
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
        };
        match &self.station.history {
            History::Ready(entries) => {
                for (index, text) in entries.iter().enumerate() {
                    list = list.child(
                        row(compact_preview(text), Ic::FileText, index as u64).child(button(
                            ("station-save-history", index as u64),
                            t("暂存", "Keep", "一時保存"),
                            sc,
                            cx,
                            move |v, cx| {
                                if let History::Ready(history) = &v.station.history
                                    && let Some(text) = history.get(index).cloned()
                                {
                                    let result =
                                        v.upd(cx, |c, cx| c.stage_text(v.organizer_id, text, cx));
                                    v.toast_err(result, cx);
                                }
                            },
                        )),
                    );
                }
            }
            History::Closed => {
                let rows: Vec<_> = self
                    .ctrl(cx)
                    .state()
                    .station_items(self.organizer_id)
                    .iter()
                    .map(|item| {
                        let id = item.id;
                        let (title, can_open) = match &item.content {
                            StationContent::Reference(p) => (
                                p.file_name()
                                    .unwrap_or(p.as_os_str())
                                    .to_string_lossy()
                                    .into_owned(),
                                true,
                            ),
                            StationContent::Text(text) => {
                                (compact_preview(text), item.content.web_link().is_some())
                            }
                            StationContent::Screenshot => (
                                t("截图", "Screenshot", "スクリーンショット").to_owned(),
                                true,
                            ),
                        };
                        let title = if self.station.missing.contains(&id) {
                            format!("{} · {title}", t("不可用", "Unavailable", "利用不可"))
                        } else {
                            title
                        };
                        let file = match &item.content {
                            StationContent::Reference(p) => Some(p.clone()),
                            StationContent::Screenshot => {
                                Some(self.ctrl(cx).paths().station_screenshot_path(id))
                            }
                            StationContent::Text(_) => None,
                        };
                        let icon = match &item.content {
                            StationContent::Text(_) if can_open => Ic::Link,
                            StationContent::Text(_) => Ic::FileText,
                            StationContent::Reference(_) => Ic::Paperclip,
                            StationContent::Screenshot => Ic::Image,
                        };
                        (id, title, can_open, file, icon)
                    })
                    .collect();
                for (id, title, can_open, file, icon) in rows {
                    let hover = s.inner_plate;
                    let mut line = row(title, icon, uid(id)).hover(move |d| d.bg(hover));
                    if let Some(path) = file {
                        line = on_lmb_safe(
                            line.cursor_grab(),
                            move |v, ev, _, cx| {
                                v.aux.drag_btn_down = super::is_primary_mouse_button_down();
                                v.station.drag = Some((ev.position, path.clone()));
                                v.sync_busy(cx);
                            },
                            cx,
                        );
                    }
                    if can_open {
                        line = line.child(tool(
                            ("station-open", uid(id)),
                            Ic::ExternalLink,
                            t("打开", "Open", "開く"),
                            sc,
                            cx,
                            move |v, cx| {
                                let result = v.upd(cx, |c, cx| {
                                    c.use_station_item(v.organizer_id, id, true, cx)
                                });
                                v.toast_err(result, cx);
                            },
                        ));
                    }
                    line = line.child(tool(
                        ("station-copy", uid(id)),
                        Ic::Copy,
                        t("复制", "Copy", "コピー"),
                        sc,
                        cx,
                        move |v, cx| {
                            let result = v.upd(cx, |c, cx| {
                                c.use_station_item(v.organizer_id, id, false, cx)
                            });
                            match result {
                                Ok(()) => v.toast_key("Copied", None, cx),
                                Err(reason) => v.show_toast(reason, cx),
                            }
                        },
                    ));
                    list = list.child(line.child(tool(
                        ("station-remove", uid(id)),
                        Ic::X,
                        t("移除", "Remove", "除外"),
                        sc,
                        cx,
                        move |v, cx| {
                            let result = v.upd(cx, |c, cx| {
                                c.remove_from_station(v.organizer_id, Some(id), cx)
                            });
                            v.toast_err(result, cx);
                        },
                    )));
                }
            }
            _ => {}
        }
        let paste = (!reading).then(|| {
            let button = row_center()
                .id("station-add")
                .w_full()
                .justify_center()
                .g(6.)
                .r(9.)
                .py(px(9.))
                .cursor_pointer()
                .flex_shrink_0()
                .bg(s.inner_plate)
                .txt(11.5, FontWeight::MEDIUM, s.ink_muted)
                .child(icon_el(Ic::ClipboardPaste, 14., s.ink_muted))
                .child(t(
                    "拖到这里暂存，或点击粘贴",
                    "Drop here or click to paste",
                    "ドロップまたはクリックで貼り付け",
                ));
            on_lmb_safe(button, |v, _, _, cx| v.paste_clip(cx), cx)
        });
        div()
            .col_box()
            .size_full()
            .g(7.)
            .px(px(5.))
            .pt(px(4.))
            .child(list)
            .children(paste)
            .into_any_element()
    }
}
