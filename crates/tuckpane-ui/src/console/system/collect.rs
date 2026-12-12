use super::*;
use gpui_kit::component::button::ButtonVariant as Bv;

impl SystemPage {
    pub(super) fn collection_header(&self, p: PageCtx<'_>) -> Div {
        p.header("FileMenuCommand",
            "选择目标后会移动桌面文件。其他位置的文件和可执行程序只添加快捷方式。",
            "Desktop files will be moved. Files elsewhere and executables are added as shortcuts.",
            "デスクトップのファイルは移動し、その他の場所のファイルと実行ファイルはショートカットとして追加します。")
    }

    fn choose_target(&mut self, target: Option<Uuid>, w: &mut Window, cx: &mut Context<Self>) {
        run_ctrl_op(&self.controller, w, cx, "FileMenuCollectError", |c, cx| {
            c.collect_into(target, cx)
        });
        cx.notify();
    }

    pub(super) fn collection_card(&self, p: PageCtx<'_>, cx: &mut Context<Self>) -> AnyEl {
        let c = self.controller.read(cx);
        let paths = c.pending_collection();
        let n = paths.len();
        let mut files = col(4.0);
        for path in paths {
            files = files.child(txt(12.0, p.t.ink_secondary, path.display().to_string()));
        }
        let targets = c.collection_targets();
        let mut body = col(12.0);
        for recent in [true, false] {
            let mut buttons = row(8.0).flex_wrap();
            let mut has_targets = false;
            for (id, name, is_recent) in &targets {
                if *is_recent != recent {
                    continue;
                }
                let id = *id;
                has_targets = true;
                let btn = Button::new(Sh::from(format!("collect-{id}")))
                    .with_variant(Bv::Secondary)
                    .small()
                    .label(name.clone())
                    .click(cx, move |t, w, cx| t.choose_target(Some(id), w, cx));
                buttons = buttons.child(btn);
            }
            if has_targets {
                let label = if recent {
                    p.tr("最近使用", "Recent drawers", "最近使った引き出し")
                } else {
                    p.tr("选择抽屉", "Choose a drawer", "引き出しを選ぶ")
                };
                body = body.child(col(6.0).ch2(txt_m(13.0, p.t.ink_primary, label), buttons));
            }
        }
        let create = p
            .bp("collect-create", Some(Ic::Plus), "FileMenuCreate")
            .click(cx, |t, w, cx| t.choose_target(None, w, cx));
        let cancel = p
            .bg("collect-cancel", None, "Cancel")
            .click(cx, |t, _, cx| {
                t.controller.update(cx, |c, cx| c.cancel_collection(cx));
                cx.notify();
            });
        let body = body
            .child(row(8.0).ch2(create, cancel))
            .ch2(card_divider(p.t), files);
        let title = p.i18n.format("FileMenuCountFormat", &[&n.to_string()]);
        any(p.sec(Ic::FolderOpen, title, body))
    }
}
