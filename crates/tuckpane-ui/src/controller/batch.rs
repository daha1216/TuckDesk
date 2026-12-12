//! Apply a single display preference across the drawers in the management list.
use super::*;
use tuckpane_core::engine::can_enable_permanent;
use tuckpane_core::models::OrganizerLimits as Lim;

#[derive(Clone, Copy)]
pub(crate) enum DrawerEdit {
    Rows(i32),
    Columns(i32),
    Canvas(f64),
    Content(f64),
    Expansion(Em),
    View(Cm),
}

fn percent(raw: f64, min: f64, max: f64) -> f64 {
    if raw.is_finite() {
        (raw.clamp(min, max) * 100.).round() / 100.
    } else {
        1.
    }
}

fn assign<T: PartialEq>(field: &mut T, value: T) -> bool {
    if *field == value {
        return false;
    }
    *field = value;
    true
}

// The settings slider controls the product of the item and resize scales.
// Fold it into the current view's item scale, leaving the other view alone.
fn set_item_scale(org: &mut OrgDef, raw: f64) -> (f64, bool) {
    let scale = percent(raw, 0.5, 1.65);
    let (item, resize) = if OrganizerKinds::is_regular(org.placement_mode)
        && org.expanded_content_mode == Cm::CompactList
    {
        (
            &mut org.compact_list_item_scale,
            &mut org.compact_list_content_scale,
        )
    } else {
        (&mut org.item_scale, &mut org.icon_content_scale)
    };
    let changed = (*item, *resize) != (scale, 1.0);
    (*item, *resize) = (scale, 1.0);
    (scale, changed)
}

pub(crate) fn apply_drawer_item_scale(org: &mut OrgDef, raw: f64) -> f64 {
    set_item_scale(org, raw).0
}

impl DrawerEdit {
    fn apply(self, org: &mut OrgDef) -> bool {
        match self {
            Self::Rows(n) if org.expanded_content_mode == Cm::Icon => assign(
                &mut org.layout.rows,
                n.clamp(Lim::MINIMUM_GRID_ROWS, Lim::MAXIMUM_LAYOUT_DIMENSION),
            ),
            Self::Columns(n) if org.expanded_content_mode == Cm::Icon => assign(
                &mut org.layout.columns,
                n.clamp(Lim::MINIMUM_GRID_COLUMNS, Lim::MAXIMUM_LAYOUT_DIMENSION),
            ),
            Self::Canvas(raw) => assign(&mut org.canvas_scale, percent(raw, 0.1, 1.2)),
            Self::Content(raw) => set_item_scale(org, raw).1,
            Self::Expansion(mode) if can_enable_permanent(org) => {
                assign(&mut org.expansion_mode, mode)
            }
            Self::View(mode) => assign(&mut org.expanded_content_mode, mode),
            _ => false,
        }
    }
}

fn edit_drawers(
    state: &mut AppStateV2,
    mut edit: impl FnMut(&mut OrgDef, &GlobalSettings) -> bool,
) -> Vec<Uuid> {
    let mut changed = Vec::new();
    for index in 0..state.organizers.len() {
        let org = &state.organizers[index];
        if OrganizerKinds::is_regular(org.placement_mode)
            && state.is_active_organizer(org.id)
            && edit(&mut state.organizers[index], &state.global_settings)
        {
            changed.push(state.organizers[index].id);
        }
    }
    changed
}

fn set_compact_scale(state: &mut AppStateV2, raw: f64) -> Vec<Uuid> {
    let mut floating = None;
    let mut positioned = None;
    // Defer the two shared values so every drawer compares against its old size.
    let changed = edit_drawers(state, |org, gs| {
        let mode = org.placement_mode;
        let scale = (GlobalSettings::normalize_compact_scale(mode, raw) * 100.).round() / 100.;
        if gs.resolve_compact_scale(mode, org.compact_scale) == scale {
            return false;
        }
        if !gs.uses_uniform_compact_scale(mode) {
            org.compact_scale = scale;
        } else if mode == Pm::Floating {
            floating = Some(scale);
        } else {
            positioned = Some(scale);
        }
        true
    });
    if let Some(scale) = floating {
        state.global_settings.uniform_floating_compact_scale = scale;
    }
    if let Some(scale) = positioned {
        state.global_settings.uniform_positioned_compact_scale = scale;
    }
    changed
}

impl AppController {
    pub(crate) fn update_all_drawers(
        &mut self,
        edit: DrawerEdit,
        cx: &mut Context<Self>,
    ) -> Res<usize> {
        self.ensure_writable()?;
        let changed = edit_drawers(&mut self.state, |org, _| edit.apply(org));
        Ok(self.commit_drawer_edits(&changed, cx))
    }

    pub(crate) fn set_all_drawer_compact_scale(
        &mut self,
        raw: f64,
        cx: &mut Context<Self>,
    ) -> Res<usize> {
        self.ensure_writable()?;
        let changed = set_compact_scale(&mut self.state, raw);
        Ok(self.commit_drawer_edits(&changed, cx))
    }

    fn commit_drawer_edits(&mut self, changed: &[Uuid], cx: &mut Context<Self>) -> usize {
        if changed.is_empty() {
            return 0;
        }
        self.enqueue_state();
        cx.emit(Ev::StateChanged);
        cx.notify();
        for &id in changed {
            if self
                .organizer(id)
                .is_some_and(|o| o.expansion_mode == Em::AlwaysExpanded)
            {
                self.prefetch_organizer_icons(id, false, cx);
            }
        }
        self.route(Req::SyncOrganizerWindows);
        changed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawer(mode: Pm) -> OrgDef {
        OrgDef {
            placement_mode: mode,
            ..Default::default()
        }
    }

    #[test]
    fn grid_changes_reach_merged_tabs_without_overwriting_individual_layouts() {
        let mut host = drawer(Pm::Floating);
        let mut guest = drawer(Pm::Positioned);
        host.layout.columns = 7;
        guest.layout.columns = 4;
        guest.position = Some(WidgetPosition::default());
        guest.manual_canvas_base_width_dip = Some(350.);
        guest.manual_canvas_base_height_dip = Some(480.);
        guest.item_slots.insert("entry".into(), 17);
        let mut list = drawer(Pm::Positioned);
        list.expanded_content_mode = Cm::CompactList;
        let dock = drawer(Pm::Dock);
        let mut dormant = drawer(Pm::Floating);
        dormant.container_organizer_id = Some(dock.id);
        let ids = vec![host.id, guest.id];
        let mut state = AppStateV2 {
            organizers: vec![host, guest, list, drawer(Pm::Station), dock, dormant],
            ..Default::default()
        };
        state.extensions.tab_groups.insert(ids[0], ids.clone());
        let mut expected = state.organizers.clone();
        for org in &mut expected[..2] {
            org.layout.rows = 6;
        }
        let rows = |o: &mut OrgDef, _: &GlobalSettings| DrawerEdit::Rows(6).apply(o);
        assert_eq!(edit_drawers(&mut state, rows), ids);
        assert_eq!(state.organizers, expected);
        assert!(edit_drawers(&mut state, rows).is_empty());
    }

    #[test]
    fn permanent_expansion_excludes_nested_drawers() {
        let host = drawer(Pm::Floating);
        let id = host.id;
        let mut child = drawer(Pm::Positioned);
        child.container_organizer_id = Some(id);
        let mut state = AppStateV2 {
            organizers: vec![host, child],
            ..Default::default()
        };
        let changed = edit_drawers(&mut state, |o, _| {
            DrawerEdit::Expansion(Em::AlwaysExpanded).apply(o)
        });
        assert_eq!(changed, [id]);
        assert_eq!(state.organizers[1].expansion_mode, Em::Collapsible);
    }

    #[test]
    fn content_scales_the_current_view_without_changing_the_other_one() {
        let mut org = OrgDef {
            item_scale: 1.2,
            icon_content_scale: 1.1,
            compact_list_item_scale: 0.7,
            compact_list_content_scale: 1.3,
            ..Default::default()
        };
        assert!(DrawerEdit::Content(0.91999996).apply(&mut org));
        assert_eq!((org.item_scale, org.icon_content_scale), (0.92, 1.0));
        assert_eq!(
            (org.compact_list_item_scale, org.compact_list_content_scale),
            (0.7, 1.3)
        );
        assert!(DrawerEdit::View(Cm::CompactList).apply(&mut org));
        assert!(DrawerEdit::Content(1.4).apply(&mut org));
        assert_eq!((org.item_scale, org.icon_content_scale), (0.92, 1.0));
        assert_eq!(
            (org.compact_list_item_scale, org.compact_list_content_scale),
            (1.4, 1.0)
        );
        assert!(!DrawerEdit::Content(1.4).apply(&mut org));
        assert!(!DrawerEdit::Columns(8).apply(&mut org));
    }

    #[test]
    fn compact_scale_respects_existing_locks_and_absent_groups() {
        let mut positioned = drawer(Pm::Positioned);
        positioned.compact_scale = 1.2;
        let a = drawer(Pm::Floating);
        let b = drawer(Pm::Floating);
        let mut state = AppStateV2 {
            global_settings: GlobalSettings {
                use_uniform_floating_compact_scale: true,
                use_uniform_positioned_compact_scale: false,
                uniform_floating_compact_scale: 2.0,
                uniform_positioned_compact_scale: 1.4,
                ..Default::default()
            },
            organizers: vec![a, b, drawer(Pm::Station), positioned],
            ..Default::default()
        };
        let mut expected = state.organizers.clone();
        expected[3].compact_scale = 1.6;
        assert_eq!(set_compact_scale(&mut state, 1.6).len(), 3);
        assert_eq!(state.organizers, expected);
        assert_eq!(state.global_settings.uniform_floating_compact_scale, 1.6);
        assert_eq!(state.global_settings.uniform_positioned_compact_scale, 1.4);
        assert!(set_compact_scale(&mut state, 1.6).is_empty());
        state.organizers.truncate(3);
        state.global_settings.use_uniform_positioned_compact_scale = true;
        assert_eq!(set_compact_scale(&mut state, 1.8).len(), 2);
        assert_eq!(state.global_settings.uniform_positioned_compact_scale, 1.4);
        state.organizers.clear();
        assert!(set_compact_scale(&mut state, 1.5).is_empty());
        assert_eq!(state.global_settings.uniform_floating_compact_scale, 1.8);
    }
}
