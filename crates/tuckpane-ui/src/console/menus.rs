//! **右键菜单 (Menus)** tab — All 19 `OrganizerMenuVisibility::ACTIONS` toggles in 4 cards.

use gpui_kit::component::switch::Switch;
use tuckpane_core::models::OrganizerMenuVisibility as Mv;

use crate::console::prelude::*;

macro_rules! menu_specs {
    ($($item:item)*) => { $($item)* };
}
menu_specs! {
    const MENU_GROUPS: [(Ic, &str, &str, &str, &[&str]); 4] = [
        (Ic::SquarePlus, "新建与内容", "Create & Content", "新規作成と内容", &["ContextAddItem", "ContextNewFolder", "ContextNewNote", "ContextNewTodo", "ContextPaste"]),
        (Ic::AppWindow, "窗口管理", "Window Management", "ウィンドウ管理", &["ContextDeleteWindow", "ContextOpenStorage", "ContextRename", "ContextManage", "ContextDuplicate"]),
        (Ic::Layers, "模式与外观", "Mode & Appearance", "モードと外観", &["ContextSwitchPlacement", "ContextSwitchContent", "ContextSwitchExpansion", "ContextHideName"]),
        (Ic::ArrowUpDown, "排序与桌面整理", "Sorting & Desktop", "並び替えとデスクトップ整理", &["ContextSort", "ContextTidyEdgeStack", "ContextAlignToDesktopGrid", "ContextImportDesktopSelection", "ContextCompactGridGaps"]),
    ];
    fn action_scope_label(key: &str, lang: AppLanguage) -> Option<&'static str> {
        match key {
            "ContextRename" | "ContextDuplicate" => Some(tr(lang, "非中转站", "Excludes Stations", "ステーション以外")),
            "ContextSwitchPlacement" | "ContextSwitchContent" | "ContextSwitchExpansion" | "ContextHideName" | "ContextCompactGridGaps" => Some(tr(lang, "常规抽屉", "Organizers only", "通常ウィンドウのみ")),
            "ContextTidyEdgeStack" | "ContextAlignToDesktopGrid" => Some(tr(lang, "仅悬浮窗", "Floating only", "フローティングのみ")),
            _ => None,
        }
    }
}

pub(crate) struct MenusPage {
    controller: Ctrl,
}
impl MenusPage {
    pub fn new(controller: Ctrl, _cx: &mut Context<Self>) -> Self {
        Self { controller }
    }
}

impl Render for MenusPage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.controller.read(cx);
        let (tokens, i18n, settings) = (c.tokens(w), c.i18n(), c.settings().clone());
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;
        let total = Mv::ACTIONS.len();
        let on_total = Mv::ACTIONS
            .iter()
            .filter(|&&k| Mv::is_enabled(&settings, k))
            .count();

        let rl = p.tr("恢复默认", "Reset defaults", "初期状態に戻す");
        let reset = Button::new("menus-reset-default")
            .ghost()
            .xsmall()
            .ic(Ic::RotateCcw, 12.5)
            .label(rl);
        let reset = reset.click(cx, |t, _, cx| {
            mutate_gs(&t.controller, cx, |g| {
                for &k in &Mv::ACTIONS {
                    g.organizer_menu_visibility.insert(k.to_string(), true);
                }
            });
        });
        let pill_lbl = format!("{} {on_total} / {total}", p.tr("已启用", "Enabled", "有効"));
        let summary = status_pill(
            t,
            pick(on_total == total, Spv::Accent, Spv::Neutral),
            pill_lbl,
        );
        let hdr_l = div().grow().child(p.header(
            "OrganizerMenuSettingsTitle",
            "自定义右键菜单中显示的操作项，按使用习惯保留精简菜单",
            "Choose which actions appear in context menus to keep daily workflows focused",
            "右クリックメニューに表示する操作を選び、よく使う項目だけをすっきり整理します",
        ));
        let hdr_r = row(8.0)
            .pt(px(4.0))
            .flex_shrink_0()
            .when(on_total < total, |d| d.child(reset))
            .child(summary);
        let header = div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .ch2(hdr_l, hdr_r);

        let hbg = t.control_bg_hover;
        let sections: Vec<AnyEl> = MENU_GROUPS
            .iter()
            .map(|&(ic, zh, en, ja, actions)| {
                let g_on = actions
                    .iter()
                    .filter(|&&k| Mv::is_enabled(&settings, k))
                    .count();
                let all_on = g_on == actions.len();
                let (b_fg, b_bg) = (
                    pick(all_on, t.accent, t.ink_secondary),
                    pick(all_on, t.active_pill, t.hover_bg),
                );
                let badge = any(txt_m(11.0, b_fg, format!("{g_on} / {}", actions.len()))
                    .pill(8.0, 1.5, b_bg)
                    .tab_nums());
                let rows: Vec<AnyEl> = actions
                    .iter()
                    .map(|&key| {
                        let ctrl = self.controller.clone();
                        let left =
                            row(8.0)
                                .flex_wrap()
                                .grow()
                                .child(txt_m(13.0, t.ink_primary, p.s(key)));
                        let left = left.when_some(action_scope_label(key, p.lang), |d, sc| {
                            let chip = card_row(5.0, t.sidebar, t.border_subtle, 0.0).pad(6.0, 1.5);
                            d.child(chip.child(txt_m(10.5, t.ink_muted, sc)))
                        });
                        let sw = Switch::new(Sh::from(format!("menu-vis-{key}")))
                            .checked(Mv::is_enabled(&settings, key));
                        let sw = sw.on_change(move |v, _, cx| {
                            let n = *v;
                            mutate_gs(&ctrl, cx, |g| {
                                g.organizer_menu_visibility.insert(key.to_string(), n);
                            });
                        });
                        let r = row_b(16.0)
                            .pad(8.0, 7.0)
                            .mx(px(-8.0))
                            .r(8.0)
                            .hover(move |s| s.bg(hbg));
                        any(r.ch2(left, sw))
                    })
                    .collect();
                any(p.card_w(ic, p.tr(zh, en, ja), Some(badge), 2.0, rows))
            })
            .collect();

        page_scroll_shell("console-menus-scroll", 16.0, header, sections)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn menu_groups_cover_all_nineteen_visibility_actions_without_duplicates() {
        let grouped: Vec<&'static str> = MENU_GROUPS
            .iter()
            .flat_map(|g| g.4.iter().copied())
            .collect();
        assert_eq!(grouped.len(), Mv::ACTIONS.len());
        assert_eq!(grouped.len(), 19);
        assert_eq!(
            grouped.into_iter().collect::<HashSet<_>>(),
            Mv::ACTIONS.iter().copied().collect::<HashSet<_>>()
        );
    }
}
