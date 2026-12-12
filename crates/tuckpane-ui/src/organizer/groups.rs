//! Optional, one-level filters over the drawer snapshot. Group membership is
//! independent from tab groups, file locations and the user's grid coordinates.
use super::shared::{OrgUiExt as _, SurfaceContext, icon_el, on_lmb_safe, row_center};
use super::{CMT, Cx, OrganizerWindowView as View, PM, WI};
use crate::{console::tr, dialogs::open_text_input_dialog};
use gpui_kit::{Div, FontWeight, ParentElement as _, Styled as _, Window, div, px};
use gpui_kit::{assets::IconName as Ic, component::native_menu::NativeMenu};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tuckpane_core::models::AppLanguage;

type Assignments = BTreeMap<String, String>;
pub(super) type GroupMenu = (&'static str, NativeMenu);

#[derive(Clone, Debug, Default, PartialEq)]
enum Filter {
    #[default]
    All,
    Named(String),
    Ungrouped,
}

#[derive(Debug, Clone, PartialEq)]
enum Command {
    Choose(Filter),
    Assign(Option<String>),
    Create,
    Rename(String),
    Dissolve(String),
}

#[derive(Debug, Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = tuckpane_organizer_menu, no_json)]
pub(super) struct GroupCommand {
    cmd: Command,
}

fn action(cmd: Command) -> Box<GroupCommand> {
    Box::new(GroupCommand { cmd })
}

#[derive(Default)]
pub(super) struct Groups {
    filter: Filter,
    filtered: Option<Arc<[WI]>>,
}
impl Groups {
    pub(super) fn active(&self) -> bool {
        self.filter != Filter::All
    }
    pub(super) fn invalidate(&mut self, map: Option<&Assignments>) {
        self.filtered = None;
        if map.is_none_or(|m| {
            m.is_empty()
                || matches!(&self.filter,Filter::Named(name) if !m.values().any(|s|s==name))
        }) {
            self.filter = Filter::All;
        }
    }
    pub(super) fn filtered(&mut self, raw: &[WI], membership: &Assignments) -> Arc<[WI]> {
        self.filtered
            .get_or_insert_with(|| {
                raw.iter()
                    .filter(|item| {
                        let group = membership.get(&item.relative_name);
                        match &self.filter {
                            Filter::All => true,
                            Filter::Named(value) => group == Some(value),
                            Filter::Ungrouped => group.is_none(),
                        }
                    })
                    .cloned()
                    .collect()
            })
            .clone()
    }
}

enum Edit {
    Set(Vec<String>, Option<String>),
    Rename(String, String),
    Dissolve(String),
}
fn apply(map: &mut Assignments, edit: Edit) {
    match edit {
        Edit::Set(names, group) => {
            for key in names {
                if let Some(name) = &group {
                    map.insert(key, name.clone());
                } else {
                    map.remove(&key);
                }
            }
        }
        Edit::Rename(old, next) => {
            for group in map.values_mut() {
                if *group == old {
                    group.clone_from(&next);
                }
            }
        }
        Edit::Dissolve(name) => map.retain(|_, v| *v != name),
    }
}

fn group_names(entries: &Assignments) -> BTreeSet<&str> {
    entries.values().map(String::as_str).collect()
}

fn create_label(lang: AppLanguage) -> &'static str {
    tr(lang, "新建分组", "New group", "グループを作成")
}
fn rename_label(lang: AppLanguage) -> &'static str {
    tr(lang, "重命名分组", "Rename group", "グループ名を変更")
}

impl View {
    pub(super) fn group_menu(&self, cx: &Cx) -> Option<GroupMenu> {
        let c = self.ctrl(cx);
        if !matches!(
            c.organizer(self.organizer_id)?.placement_mode,
            PM::Floating | PM::Positioned
        ) {
            return None;
        }
        let lang = c.language();
        let mut sub =
            NativeMenu::new().menu_with_icon(create_label(lang), Ic::Plus, action(Command::Create));
        if let Some(map) = c.state().extensions.item_groups.get(&self.organizer_id) {
            for name in group_names(map) {
                sub = sub.menu(
                    name.to_string(),
                    action(Command::Assign(Some(name.to_string()))),
                );
            }
            sub = sub.separator().menu(
                tr(lang, "移出分组", "Remove from group", "グループから外す"),
                action(Command::Assign(None)),
            );
        }
        Some((tr(lang, "移到分组", "Move to group", "グループに移動"), sub))
    }

    fn choose_group(&mut self, filter: Filter, cx: &mut Cx) {
        self.groups = Groups {
            filter,
            filtered: None,
        };
        self.reset_results(cx);
    }
    pub(super) fn clear_group(&mut self, cx: &mut Cx) {
        self.choose_group(Filter::All, cx);
    }
    fn save_groups(&mut self, edit: Edit, cx: &mut Cx) {
        let id = self.organizer_id;
        if self.ctrl(cx).is_state_write_protected() {
            self.show_toast(
                self.ctrl(cx)
                    .state_write_protection_reason()
                    .unwrap_or("Read only")
                    .to_string(),
                cx,
            );
            return;
        }
        let active = match &edit {
            Edit::Rename(_, next) => Filter::Named(next.clone()),
            Edit::Dissolve(_) => Filter::All,
            Edit::Set(_, target) => target.clone().map_or(Filter::All, Filter::Named),
        };
        self.upd(cx, |c, cx| {
            c.mutate_state(cx, |state| {
                let groups = &mut state.extensions.item_groups;
                let entries = groups.entry(id).or_default();
                apply(entries, edit);
                if entries.is_empty() {
                    groups.remove(&id);
                }
            });
        });
        self.choose_group(active, cx);
    }
    pub(super) fn handle_group(&mut self, action: &GroupCommand, w: &mut Window, cx: &mut Cx) {
        let current = match &action.cmd {
            Command::Choose(filter) => return self.choose_group(filter.clone(), cx),
            Command::Dissolve(name) => return self.save_groups(Edit::Dissolve(name.clone()), cx),
            Command::Rename(name) => Some(name.clone()),
            _ => None,
        };
        let keys = match &self.aux.ctx_target {
            CMT::SingleItem(item) => vec![item.relative_name.clone()],
            CMT::BatchItems(items) => items
                .iter()
                .map(|item| item.relative_name.clone())
                .collect(),
            _ => Vec::new(),
        };
        if current.is_none() && (keys.is_empty() || self.search_all()) {
            return;
        }
        if let Command::Assign(target) = &action.cmd {
            return self.save_groups(Edit::Set(keys, target.clone()), cx);
        }
        let c = self.ctrl(cx);
        let (i, lang) = (c.i18n(), c.language());
        let title = if current.is_some() {
            rename_label(lang)
        } else {
            create_label(lang)
        };
        let placeholder = tr(lang, "分组名称", "Group name", "グループ名");
        let weak = cx.entity().downgrade();
        let init = current.clone().unwrap_or_default();
        open_text_input_dialog(
            w,
            cx,
            title,
            placeholder,
            &init,
            i.get("Save"),
            i.get("Cancel"),
            move |next, _, cx| {
                let next = next.trim().to_string();
                if next.is_empty() || current.as_ref() == Some(&next) {
                    return;
                }
                let _ = weak.update(cx, |v, cx| {
                    if current.is_some()
                        && v.ctrl(cx)
                            .state()
                            .extensions
                            .item_groups
                            .get(&v.organizer_id)
                            .is_some_and(|m| m.values().any(|s| s == &next))
                    {
                        v.show_toast(
                            tr(
                                lang,
                                "分组已存在",
                                "Group already exists",
                                "同名のグループがあります",
                            )
                            .to_string(),
                            cx,
                        );
                        return;
                    }
                    let edit = if let Some(name) = &current {
                        Edit::Rename(name.clone(), next)
                    } else {
                        Edit::Set(keys.clone(), Some(next))
                    };
                    v.save_groups(edit, cx);
                });
            },
        );
    }

    fn group_picker(&mut self, position: super::Pt, w: &mut Window, cx: &mut Cx) {
        let c = self.ctrl(cx);
        let Some(map) = c.state().extensions.item_groups.get(&self.organizer_id) else {
            return;
        };
        let lang = c.language();
        let mut menu = NativeMenu::new();
        let choices = std::iter::once((tr(lang, "全部", "All", "すべて"), Filter::All))
            .chain(
                group_names(map)
                    .into_iter()
                    .map(|name| (name, Filter::Named(name.to_string()))),
            )
            .chain(std::iter::once((
                tr(lang, "未分组", "Ungrouped", "未分類"),
                Filter::Ungrouped,
            )));
        for (name, filter) in choices {
            menu = menu.menu_with_check(
                name.to_string(),
                self.groups.filter == filter,
                action(Command::Choose(filter)),
            );
        }
        if let Filter::Named(name) = &self.groups.filter {
            menu = menu
                .separator()
                .menu(rename_label(lang), action(Command::Rename(name.clone())))
                .menu(
                    tr(
                        lang,
                        "解散分组（保留文件）",
                        "Dissolve group and keep files",
                        "グループ解除（ファイルを保持）",
                    ),
                    action(Command::Dissolve(name.clone())),
                );
        }
        self.mark_menu_open(cx);
        w.focus(&self.focus_handle, cx);
        menu.show(position, w, cx);
    }
    pub(super) fn group_bar(&self, sc: &SurfaceContext, cx: &mut Cx) -> Option<Div> {
        if self.search.is_some() {
            return None;
        }
        let c = self.ctrl(cx);
        let map = c.state().extensions.item_groups.get(&self.organizer_id)?;
        if map.is_empty() {
            return None;
        }
        let lang = c.language();
        let all = tr(lang, "全部", "All", "すべて");
        let label = match &self.groups.filter {
            Filter::All => tr(lang, "全部分组", "All groups", "すべてのグループ"),
            Filter::Named(name) => name.as_str(),
            Filter::Ungrouped => tr(lang, "未分组", "Ungrouped", "未分類"),
        };
        let s = &sc.surface;
        let chip = row_center()
            .min_w_0()
            .cursor_pointer()
            .pad_xy(8., 3.)
            .rounded_full()
            .bg(s.inner_plate)
            .txt(11., FontWeight::MEDIUM, s.ink)
            .g(5.)
            .child(div().min_w_0().nowrap_clip().child(label.to_string()))
            .child(icon_el(Ic::ChevronDown, 12., s.ink));
        let mut row = row_center()
            .w_full()
            .h(px(28.))
            .flex_shrink_0()
            .px(px(12.))
            .g(5.);
        if self.groups.active() {
            let clear = div()
                .flex_shrink_0()
                .pad_xy(6., 3.)
                .cursor_pointer()
                .txt(11., FontWeight::MEDIUM, s.ink_muted)
                .child(all);
            row = row.child(on_lmb_safe(clear, |v, _, _, cx| v.clear_group(cx), cx));
        }
        Some(row.child(on_lmb_safe(
            chip,
            |v, ev, w, cx| v.group_picker(ev.position, w, cx),
            cx,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_a_selection_between_groups_and_dissolving_preserves_order() {
        let mut groups = Assignments::default();
        apply(
            &mut groups,
            Edit::Set(vec!["a".into(), "b".into()], Some("Work".into())),
        );
        apply(
            &mut groups,
            Edit::Set(vec!["b".into()], Some("Else".into())),
        );
        apply(&mut groups, Edit::Rename("Work".into(), "Home".into()));
        assert_eq!(groups["a"], "Home");
        assert_eq!(groups["b"], "Else");
        let raw = ["c", "a", "b"].map(|name| WI {
            relative_name: name.into(),
            name: name.into(),
            full_path: name.into(),
            kind: tuckpane_core::models::WidgetItemKind::File,
            note_id: None,
            organizer_id: None,
        });
        let mut view = Groups {
            filter: Filter::Named("Home".into()),
            filtered: None,
        };
        assert_eq!(view.filtered(&raw, &groups)[0].relative_name, "a");
        apply(&mut groups, Edit::Dissolve("Home".into()));
        view.invalidate(Some(&groups));
        assert!(!view.active());
        view.filter = Filter::Ungrouped;
        let out = view.filtered(&raw, &groups);
        assert_eq!(
            out.iter()
                .map(|i| i.relative_name.as_str())
                .collect::<Vec<_>>(),
            ["c", "a"]
        );
        assert!(Arc::ptr_eq(&out, &view.filtered(&raw, &groups)));
    }
}
