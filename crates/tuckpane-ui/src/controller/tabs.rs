//! Merging is a view preference. All member folders and their watchers remain independent.
use super::*;

fn anchor(state: &AppStateV2, id: Uuid) -> Uuid {
    state
        .extensions
        .tab_groups
        .iter()
        .find_map(|(&host, ids)| ids.contains(&id).then_some(host))
        .unwrap_or(id)
}

/// Only the window uses the anchor position. A guest keeps both of its own
/// saved positions while merged, including across restarts and tab switches.
fn window_definition(state: &AppStateV2, id: Uuid) -> Option<OrgDef> {
    let mut view = state.organizers.iter().find(|o| o.id == id)?.clone();
    let host = anchor(state, id);
    if host != id
        && let Some(root) = state.organizers.iter().find(|o| o.id == host)
    {
        view.position.clone_from(&root.position);
        view.expanded_position.clone_from(&root.expanded_position);
    }
    Some(view)
}

pub(super) fn edit_member(state: &mut AppStateV2, id: Uuid, edit: impl FnOnce(&mut OrgDef)) {
    let host = anchor(state, id);
    let Some(index) = state.organizers.iter().position(|o| o.id == id) else {
        return;
    };
    if host != id
        && let Some(root) = state.organizers.iter().position(|o| o.id == host)
        && let Ok([member, window]) = state.organizers.get_disjoint_mut([index, root])
    {
        // Project the shared coordinates for the duration of this edit. Layout
        // and content changes stay with the active drawer.
        let own = std::mem::replace(&mut member.position, window.position.take());
        let expanded = std::mem::replace(
            &mut member.expanded_position,
            window.expanded_position.take(),
        );
        edit(member);
        window.position = std::mem::replace(&mut member.position, own);
        window.expanded_position = std::mem::replace(&mut member.expanded_position, expanded);
    } else {
        edit(&mut state.organizers[index]);
    }
}

fn members(state: &AppStateV2, id: Uuid) -> Option<&Vec<Uuid>> {
    state
        .extensions
        .tab_groups
        .values()
        .find(|ids| ids.contains(&id))
}

pub(super) fn detach(state: &mut AppStateV2, id: Uuid) {
    let groups = &mut state.extensions.tab_groups;
    let Some(key) = groups
        .iter()
        .find_map(|(k, v)| v.contains(&id).then_some(*k))
    else {
        return;
    };
    let mut ids = groups.remove(&key).unwrap_or_default();
    ids.retain(|&x| x != id);
    let next = (ids.len() > 1).then(|| if key == id { ids[0] } else { key });
    if let Some(host) = next {
        groups.insert(host, ids);
    }
    appearance::move_group(state, key, next);
}

fn merge(state: &mut AppStateV2, host: Uuid, guest: Uuid) {
    if host == guest || members(state, host).is_some_and(|ids| ids.contains(&guest)) {
        return;
    }
    detach(state, guest);
    if members(state, host).is_none() {
        appearance::start_group(state, host);
    }
    let groups = &mut state.extensions.tab_groups;
    let key = groups
        .iter()
        .find_map(|(k, v)| v.contains(&host).then_some(*k))
        .unwrap_or(host);
    groups.entry(key).or_insert_with(|| vec![host]).push(guest);
}

impl AppController {
    pub fn organizer_for_window(&self, id: Uuid) -> Option<OrgDef> {
        window_definition(&self.state, id)
    }

    pub(super) fn visible_roots(&self) -> Vec<&OrgDef> {
        let mut roots: Vec<_> = self
            .active_organizers()
            .filter(|o| o.container_organizer_id.is_none() && self.is_current_tab(o.id))
            .collect();
        if !self.state.extensions.tab_groups.is_empty() {
            // With no explicit position, the runtime uses the window ordinal.
            let order: HashMap<_, _> = self
                .state
                .organizers
                .iter()
                .enumerate()
                .map(|(index, o)| (o.id, index))
                .collect();
            roots.sort_by_cached_key(|o| order.get(&anchor(&self.state, o.id)).copied());
        }
        roots
    }
    pub fn active_organizers(&self) -> impl Iterator<Item = &OrgDef> {
        self.state
            .organizers
            .iter()
            .filter(|o| self.state.is_active_organizer(o.id))
    }

    pub(super) fn is_current_tab(&self, id: Uuid) -> bool {
        members(&self.state, id).is_none_or(|ids| ids.first() == Some(&id))
    }

    pub fn drawer_tabs(&self, id: Uuid) -> Vec<OrgDef> {
        let Some(ids) = members(&self.state, id) else {
            return self.organizer(id).cloned().into_iter().collect();
        };
        // Use organizer order so selecting a tab never moves it under the pointer.
        self.active_organizers()
            .filter(|o| ids.contains(&o.id))
            .cloned()
            .collect()
    }

    pub fn select_drawer_tab(&mut self, host: Uuid, tab: Uuid, cx: &mut Context<Self>) {
        if host != tab
            && self.is_current_tab(host)
            && members(&self.state, host).is_some_and(|v| v.contains(&tab))
        {
            self.activate_tab(tab, cx);
        }
    }

    pub fn activate_tab(&mut self, tab: Uuid, cx: &mut Context<Self>) {
        if self.is_current_tab(tab) || self.is_state_write_protected() {
            return;
        }
        let Some(host) = members(&self.state, tab).and_then(|v| v.first()).copied() else {
            return;
        };
        if self.organizer(host).is_none() || self.organizer(tab).is_none() {
            return;
        }
        let Some(ids) = self
            .state
            .extensions
            .tab_groups
            .values_mut()
            .find(|ids| ids.contains(&tab))
        else {
            return;
        };
        let Some(index) = ids.iter().position(|&id| id == tab) else {
            return;
        };
        ids.rotate_left(index);
        self.expanded_organizers.remove(&host);
        self.expanded_organizers.insert(tab);
        self.icon_expansion(host, false, cx);
        self.icon_expansion(tab, true, cx);
        // Watchers, global preferences, other windows and storage do not change.
        self.enqueue_state();
        self.route(Req::SwitchDrawerTab {
            from: host,
            to: tab,
        });
        cx.notify();
    }

    pub fn active_tab_for(&self, id: Uuid) -> Option<Uuid> {
        members(&self.state, id).and_then(|ids| ids.first().copied())
    }

    pub fn release_tab_window(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.remove_organizer_window_rect(id);
        self.rt.active_transition_plans.remove(&id);
        self.rt.active_transition_epochs.remove(&id);
        self.set_organizer_drop_hovered(id, false, cx);
    }

    pub fn merge_drawers(&mut self, host: Uuid, guest: Uuid, cx: &mut Context<Self>) {
        if host == guest
            || self.is_state_write_protected()
            || ![host, guest].into_iter().all(|id| {
                self.organizer(id).is_some_and(|o| {
                    o.container_organizer_id.is_none()
                        && matches!(o.placement_mode, Pm::Positioned | Pm::Floating)
                })
            })
        {
            return;
        }
        self.mutate_state(cx, |s| merge(s, host, guest));
        self.expanded_organizers.remove(&guest);
        self.icon_expansion(guest, false, cx);
        self.sync_windows_and_watchers();
        self.focus_and_expand_organizer(host);
    }

    pub fn split_drawer(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if members(&self.state, id).is_none() || self.is_state_write_protected() {
            return;
        }
        self.mutate_state(cx, |s| detach(s, id));
        self.sync_windows_and_watchers();
        self.focus_and_expand_organizer(id);
    }

    pub fn restore_legacy_dock(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.is_state_write_protected() {
            return;
        }
        self.mutate_state(cx, |s| {
            s.restore_legacy_dock(id);
        });
        self.refresh_organizer_items(id, cx);
        self.sync_windows_and_watchers();
        self.focus_and_expand_organizer(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_busy_tab_releases_only_its_own_interaction() {
        let dir = std::env::temp_dir().join(format!("tuckdesk-tab-{}", Uuid::new_v4()));
        let mut ctrl = AppController::new(AppPaths::from_test_root(&dir), None);
        let [first, other] = std::array::from_fn(|_| Uuid::new_v4());
        ctrl.set_interaction_busy(first, true);
        ctrl.set_interaction_busy(other, true);
        ctrl.remove_organizer_window_rect(first);
        assert!(ctrl.is_interaction_busy());
        ctrl.set_interaction_busy(other, false);
        assert!(!ctrl.is_interaction_busy());
        drop(ctrl);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn guest_edits_move_the_shared_window_without_losing_either_saved_position() {
        let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
        let pos = |x| {
            Some(WidgetPosition {
                x_dip: x,
                ..Default::default()
            })
        };
        let mut s = AppStateV2 {
            organizers: vec![
                OrgDef {
                    id: a,
                    position: pos(80.),
                    expanded_position: pos(100.),
                    ..Default::default()
                },
                OrgDef {
                    id: b,
                    position: pos(420.),
                    expanded_position: pos(520.),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        merge(&mut s, a, b);
        s.extensions.tab_groups.get_mut(&a).unwrap().rotate_left(1);
        let active = window_definition(&s, b).unwrap();
        assert_eq!(
            (active.position, active.expanded_position),
            (pos(80.), pos(100.))
        );
        edit_member(&mut s, b, |o| {
            o.name = "guest".into();
            o.position = pos(170.);
            o.expanded_position = pos(190.);
        });
        detach(&mut s, b);
        let host = window_definition(&s, a).unwrap();
        let guest = window_definition(&s, b).unwrap();
        assert_eq!(
            (host.position, host.expanded_position),
            (pos(170.), pos(190.))
        );
        assert_eq!(
            (guest.position, guest.expanded_position),
            (pos(420.), pos(520.))
        );
        assert_eq!(guest.name, "guest");
    }

    #[test]
    fn regrouping_rekeys_the_old_group_and_drops_singletons() {
        let [a, b, c, d] = std::array::from_fn(|_| Uuid::new_v4());
        let mut s = AppStateV2::default();
        merge(&mut s, a, b);
        merge(&mut s, a, c);
        merge(&mut s, d, a);
        merge(&mut s, a, d);
        assert_eq!(s.extensions.tab_groups[&b], [b, c]);
        assert_eq!(s.extensions.tab_groups[&d], [d, a]);
        detach(&mut s, d);
        assert!(members(&s, a).is_none());
        assert_eq!(s.extensions.tab_groups.len(), 1);
    }
}
