//! Search lives only for the duration of an explicit drawer search session.

use super::{Cx, Or, OrganizerWindowView, PM, WI, WK};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AppContext as _, Entity, Focusable, Subscription, Task, Window};
use std::sync::Arc;
use tuckpane_core::engine::{OrganizerSearchEntry, SearchIndex};
use uuid::Uuid;

/// Immutable input shared with the file watcher, so a large directory never has
/// to be duplicated on the foreground thread to start building its index.
#[derive(Clone)]
struct Source {
    id: Uuid,
    name: String,
    items: Arc<[WI]>,
}
impl Source {
    fn same_as(&self, other: &Self) -> bool {
        self.id == other.id && self.name == other.name && Arc::ptr_eq(&self.items, &other.items)
    }
}

fn in_scope(o: &Or, id: Uuid, all: bool) -> bool {
    if all {
        matches!(o.placement_mode, PM::Floating | PM::Positioned)
    } else {
        o.id == id
    }
}

/// An index entry refers back to an item, including its original path, note
/// and child drawer identifiers. Never reconstruct a target from a display name.
struct Catalog {
    sources: Vec<Source>,
    index: SearchIndex,
    locations: Vec<(usize, usize)>,
    query: Option<String>,
    hits: Vec<(usize, i32)>,
    rows: Arc<[WI]>,
}
impl Catalog {
    fn build(sources: Vec<Source>, all: bool) -> Self {
        let count = sources.iter().map(|s| s.items.len()).sum();
        let mut entries = Vec::with_capacity(count);
        let mut locations = Vec::with_capacity(count);
        for (folder, source) in sources.iter().enumerate() {
            let scope = if all { source.name.as_str() } else { "" };
            for (row, item) in source.items.iter().enumerate() {
                if all && item.kind == WK::Organizer {
                    continue;
                }
                entries.push(OrganizerSearchEntry::new(
                    source.id,
                    scope,
                    &item.name,
                    &item.relative_name,
                    "",
                    item.kind,
                ));
                locations.push((folder, row));
            }
        }
        Self {
            sources,
            index: SearchIndex::build(entries),
            locations,
            query: None,
            hits: Vec::new(),
            rows: Arc::from([]),
        }
    }
    fn results(&mut self, query: &str) -> (Arc<[WI]>, usize) {
        let query = query.trim();
        let total = self.index.len();
        if self.query.as_deref() != Some(query) {
            self.index.search_into(Some(query), total, &mut self.hits);
            self.rows = self
                .hits
                .iter()
                .map(|&(idx, _)| {
                    let (folder, row) = self.locations[idx];
                    self.sources[folder].items[row].clone()
                })
                .collect();
            self.query = Some(query.into());
        }
        (self.rows.clone(), total)
    }
    fn source(&self, row: usize) -> Option<&str> {
        self.hits
            .get(row)
            .map(|&(idx, _)| self.sources[self.locations[idx].0].name.as_str())
    }
}

pub(super) struct DrawerSearch {
    pub(super) input: Entity<InputState>,
    pub(super) all: bool,
    sources: Vec<Source>,
    catalog: Option<Catalog>,
    build: Option<Task<()>>,
    pending_enter: Option<String>,
    scroll_before: f64,
    _subscription: Subscription,
}
impl DrawerSearch {
    pub(super) fn qa_results(&self, query: &str) -> Option<(usize, usize, String)> {
        let c = self.catalog.as_ref()?;
        if c.query.as_deref()? != query {
            return None;
        }
        Some((
            c.index.len(),
            c.rows.len(),
            c.rows.first()?.relative_name.clone(),
        ))
    }
    pub(super) fn results(&mut self, raw: Arc<[WI]>, cx: &Cx) -> (Arc<[WI]>, usize) {
        let query = self.input.read(cx).value();
        if !self.all && query.trim().is_empty() {
            let n = raw.len();
            return (raw, n);
        }
        match &mut self.catalog {
            Some(c) => c.results(&query),
            None => (
                Arc::default(),
                self.sources.iter().map(|s| s.items.len()).sum(),
            ),
        }
    }
}

impl OrganizerWindowView {
    pub(super) fn search_loading(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.catalog.is_none())
    }
    fn launch_first_match(&mut self, w: &Window, cx: &mut Cx) {
        let Some(s) = &mut self.search else { return };
        let query = s.input.read(cx).value();
        if query.trim().is_empty() {
            return;
        }
        if s.catalog.is_none() {
            s.pending_enter = Some(query.to_string());
            return;
        }
        if let Some(item) = self.filtered_items(cx).0.first() {
            self.launch_with_pulse(item, w, cx);
        }
    }
    /// All callbacks are owned by the open search. A changed scope, a newer
    /// snapshot or closing the bar drops its task before it can deliver stale rows.
    pub(super) fn refresh_search(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(s) = &mut self.search else {
            return;
        };
        let all = s.all;
        let id = self.organizer_id;
        let ctrl = self.controller.read(cx);
        let sources: Vec<_> = ctrl
            .active_organizers()
            .filter(|o| in_scope(o, id, all))
            .filter_map(|o| {
                Some(Source {
                    id: o.id,
                    name: o.name.clone(),
                    items: ctrl.folder_snapshot(o.id)?.items.clone(),
                })
            })
            .collect();
        if (s.catalog.is_some() || s.build.is_some())
            && sources.len() == s.sources.len()
            && s.sources
                .iter()
                .zip(&sources)
                .all(|(old, new)| old.same_as(new))
        {
            return;
        }
        s.catalog = None;
        s.build = None;
        s.pending_enter = None;
        s.sources.clone_from(&sources);
        if sources.iter().map(|a| a.items.len()).sum::<usize>() <= 128 {
            s.catalog = Some(Catalog::build(sources, all));
        } else {
            let input = s.input.clone();
            s.build = Some(cx.spawn_in(w, async move |this, cx| {
                let next = cx
                    .background_executor()
                    .spawn(async move { Catalog::build(sources, all) })
                    .await;
                let _ = this.update_in(cx, |view, w, cx| {
                    let Some(s) = &mut view.search else {
                        return;
                    };
                    if s.input != input
                        || s.all != all
                        || s.sources.len() != next.sources.len()
                        || !s
                            .sources
                            .iter()
                            .zip(&next.sources)
                            .all(|(cur, built)| cur.same_as(built))
                    {
                        return;
                    }
                    s.catalog = Some(next);
                    if s.pending_enter.take().as_deref() == Some(input.read(cx).value().as_ref())
                        && input.focus_handle(cx).is_focused(w)
                    {
                        view.launch_first_match(w, cx);
                    }
                    cx.notify();
                });
            }));
        }
        self.reset_results(cx);
    }
    pub(super) fn search_all(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.all)
    }

    pub(super) fn result_source(&self, row: usize) -> Option<&str> {
        self.search
            .as_ref()
            .filter(|s| s.all)?
            .catalog
            .as_ref()?
            .source(row)
    }

    /// Identically named files from different drawers must never share selection or activation.
    pub(super) fn list_key<'a>(&self, item: &'a WI) -> &'a str {
        if self.search_all() {
            &item.full_path
        } else {
            &item.relative_name
        }
    }

    pub(super) fn reset_results(&mut self, cx: &mut Cx) {
        self.cancel_item_drag(cx);
        self.grid_state.selection.clear();
        self.grid_state.focused_index = None;
        self.grid_state.launch_pulses.clear();
        self.list_motion.reset();
        self.reset_scroll();
        cx.notify();
    }

    pub(super) fn switch_search_scope(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(search) = &mut self.search {
            search.all = !search.all;
            search.build = None;
            search.catalog = None;
            w.focus(&search.input.focus_handle(cx), cx);
            self.refresh_search(w, cx);
        }
    }

    pub(super) fn close_filter_bar(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(search) = self.search.take() {
            self.reset_results(cx);
            self.snap_scroll(search.scroll_before);
            self.sync_busy(cx);
            w.focus(&self.focus_handle, cx);
        }
    }

    pub(super) fn toggle_filter_bar(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.search.is_some() {
            self.close_filter_bar(w, cx);
            return;
        }
        let placeholder = self
            .ctrl(cx)
            .i18n()
            .get("OrganizerFilterPlaceholder")
            .to_string();
        let input = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&input, w, |view, _, event, w, cx| match event {
            InputEvent::Change => {
                if let Some(s) = &mut view.search {
                    s.pending_enter = None;
                }
                view.reset_results(cx);
            }
            InputEvent::PressEnter { .. } => view.launch_first_match(w, cx),
            _ => {}
        });
        w.focus(&input.focus_handle(cx), cx);
        self.search = Some(DrawerSearch {
            input,
            all: false,
            sources: Vec::new(),
            catalog: None,
            build: None,
            pending_enter: None,
            scroll_before: self.scroll_state.current_offset,
            _subscription: subscription,
        });
        self.refresh_search(w, cx);
        self.sync_busy(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_snapshot_cannot_satisfy_a_new_search_after_rename_or_rescan() {
        let a = Source {
            id: Uuid::from_u128(11),
            name: "胶片".into(),
            items: Arc::from([
                sample("图册.jpg"),
                sample("ＡＢＣ 東京.txt"),
                sample("拍摄.jpg"),
            ]),
        };
        let mut b = a.clone();
        assert!(a.same_as(&b));
        b.name = "归档".into();
        assert!(!a.same_as(&b));
        b.name.clone_from(&a.name);
        Arc::make_mut(&mut b.items)[1] = sample("notes.md");
        assert!(!a.same_as(&b));
        let mut first = Catalog::build(vec![a], false);
        let hits = first.results("abc txt").0;
        assert_eq!(hits.len(), 1);
        assert!(Arc::ptr_eq(&hits, &first.results(" abc txt ").0));
        let mut next = Catalog::build(vec![b], false);
        assert!(next.results("abc txt").0.is_empty());
        assert_eq!(next.results("notes").0.len(), 1);
    }
    fn sample(name: &str) -> WI {
        WI {
            name: name.into(),
            relative_name: name.into(),
            full_path: format!("C:/Docs/{name}"),
            kind: WK::File,
            note_id: None,
            organizer_id: None,
        }
    }

    #[test]
    fn current_scope_keeps_the_child_drawer_target_and_excludes_its_parent_label() {
        let item = WI {
            kind: WK::Organizer,
            organizer_id: Some(Uuid::from_u128(15)),
            ..sample("Photos")
        };
        let src = Source {
            id: Uuid::from_u128(1),
            name: "Private".into(),
            items: Arc::from([item.clone()]),
        };
        let mut local = Catalog::build(vec![src.clone()], false);
        assert_eq!(local.results("photos").0[0].organizer_id, item.organizer_id);
        assert!(local.results("private").0.is_empty());
        let mut global = Catalog::build(vec![src], true);
        assert!(global.results("photos").0.is_empty());
    }

    #[test]
    fn drawer_search_isolates_duplicate_names_and_ignores_dock_and_station() {
        let mut sources = Vec::new();
        for (i, mode) in [PM::Floating, PM::Positioned, PM::Station, PM::Dock]
            .into_iter()
            .enumerate()
        {
            let id = Uuid::from_u128(i as u128 + 1);
            let name = format!("项目{i}");
            let o = Or {
                id,
                placement_mode: mode,
                ..Or::default()
            };
            if in_scope(&o, Uuid::nil(), true) {
                sources.push(Source {
                    id,
                    items: Arc::from([WI {
                        full_path: format!("C:/{name}/计划.txt"),
                        ..sample("计划.txt")
                    }]),
                    name,
                });
            }
        }
        let mut all = Catalog::build(sources, true);
        let (hits, total) = all.results("计划");
        assert_eq!((hits.len(), total), (2, 2));
        assert_ne!(hits[0].full_path, hits[1].full_path);
        assert!(Arc::ptr_eq(&hits, &all.results(" 计划 ").0));
        let subset = all.results("项目1 计划").0;
        assert_eq!(subset.len(), 1);
        assert_eq!(all.source(0), Some("项目1"));
        assert_eq!(subset[0].full_path, "C:/项目1/计划.txt");
    }
}
