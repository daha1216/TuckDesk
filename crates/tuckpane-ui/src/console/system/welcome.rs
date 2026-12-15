use super::*;
use crate::controller::AppController;

#[derive(Default)]
pub(super) struct Welcome {
    items: Vec<(&'static str, Vec<String>)>,
    skip: std::collections::HashSet<&'static str>,
    ready: bool,
}

pub(super) fn name(lang: AppLanguage, preset: &str) -> &'static str {
    match preset {
        "documents" => tr(lang, "文档", "Documents", "書類"),
        "images" => tr(lang, "图片", "Images", "画像"),
        "media" => tr(lang, "音视频", "Media", "メディア"),
        "archives" => tr(lang, "压缩包", "Archives", "アーカイブ"),
        "shortcuts" => tr(lang, "快捷方式", "Shortcuts", "ショートカット"),
        _ => tr(lang, "安装包", "Installers", "インストーラー"),
    }
}

impl SystemPage {
    pub(super) fn start_suggestions(ctrl: &Ctrl, cx: &mut Context<Self>) {
        let c = ctrl.read(cx);
        if !c.fresh_install() {
            return;
        }
        let desktop = c.paths().desktop_root.clone();
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move { AppController::suggest_desktop(&desktop) })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.welcome.items = items;
                t.welcome.ready = true;
                cx.notify()
            });
        })
        .detach();
    }

    pub(super) fn welcome_card(&self, p: PageCtx<'_>, cx: &mut Context<Self>) -> AnyEl {
        let mut body = col(10.0);
        let title = p.tr(
            "欢迎使用 TuckDesk",
            "Welcome to TuckDesk",
            "TuckDesk へようこそ",
        );
        let intro=p.tr("勾选想整理的类别。确认后将文件移到对应抽屉，应用程序仅创建快捷方式。可从托盘撤销本次整理。","Choose categories to move into drawers. Applications stay in place. Undo from the tray.","整理する項目を選択します。アプリはショートカットを作成します。トレイから元に戻せます。");
        body = body.child(txt(12.0, p.t.ink_secondary, intro));
        let mut count = 0;
        for &(key, ref sample) in &self.welcome.items {
            let enabled = !self.welcome.skip.contains(key);
            if enabled {
                count += sample.len();
            }
            let label = format!("{} · {}", name(p.lang, key), sample.len());
            let hint = sample
                .iter()
                .take(3)
                .filter_map(|s| Path::new(s).file_name())
                .map(|s| s.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" · ");
            let page = cx.entity().downgrade();
            let row = setting_switch_row(
                p.t,
                key,
                label,
                Some(hint.into()),
                enabled,
                false,
                move |val, _, cx| {
                    let _ = page.update(cx, |pg, cx| {
                        if *val {
                            pg.welcome.skip.remove(key);
                        } else {
                            pg.welcome.skip.insert(key);
                        }
                        cx.notify();
                    });
                },
            );
            body = body.child(row);
        }
        let mut actions = row(6.0).flex_wrap();
        if self.welcome.ready && count > 0 {
            let label = format!(
                "{} · {count}",
                p.tr("创建抽屉并整理", "Create and organize", "作成して整理")
            );
            let go = Button::new("confirm-suggestions")
                .primary()
                .small()
                .label(label)
                .click(cx, |pg, _, cx| {
                    let lang = pg.controller.read(cx).language();
                    let approved = pg
                        .welcome
                        .items
                        .iter()
                        .filter(|(k, _)| !pg.welcome.skip.contains(k))
                        .map(|(key, items)| (*key, name(lang, key), items.clone()))
                        .collect();
                    pg.controller.update(cx, |c, cx| {
                        let msg = match c.accept_suggestions(approved, cx) {
                            Ok(()) => c.transfer_label().to_owned(),
                            Err(e) => e,
                        };
                        c.set_toast(msg, cx);
                    });
                    cx.notify();
                });
            actions = actions.child(go);
        }
        let empty = Button::new("empty-drawer")
            .secondary()
            .small()
            .label(p.tr("新建空抽屉", "Create empty drawer", "空の引き出しを作成"))
            .click(cx, |pg, _, cx| {
                pg.controller.update(cx, |c, cx| {
                    if let Err(e) = c.create_organizer(Default::default(), cx) {
                        c.set_toast(e, cx)
                    }
                });
                cx.notify();
            });
        let skip = Button::new("dismiss-suggestions")
            .ghost()
            .small()
            .label(p.tr("跳过", "Skip", "スキップ"))
            .click(cx, |pg, _, cx| {
                pg.controller.update(cx, |c, cx| c.dismiss_suggestions(cx));
                cx.notify();
            });
        any(p.sec(Ic::Sparkles, title, body.child(actions.ch2(empty, skip))))
    }
}
