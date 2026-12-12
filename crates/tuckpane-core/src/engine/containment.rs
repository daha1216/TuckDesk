//! Nested organizer containment rules.

use crate::models::{OrganizerDefinition, OrganizerExpansionMode, OrganizerPlacementMode};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;
pub const ITEM_PREFIX: &str = "organizer:";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizerContainmentFailure {
    None,
    MissingOrganizer,
    SameOrganizer,
    StationCannotBeContained,
    DockCannotBeContained,
    PermanentWindowCannotBeContained,
    TargetIsDescendant,
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct OrganizerContainmentMoveResult { pub succeeded: bool, pub failure: OrganizerContainmentFailure, pub previous_container_id: Option<Uuid> }
    #[derive(Debug, Clone)]
    pub struct OrganizerContainmentSnapshot { containers: HashMap<Uuid, Option<Uuid>>, orders: HashMap<Uuid, Vec<String>> }
}
impl OrganizerContainmentMoveResult {
    fn fail(failure: OrganizerContainmentFailure, previous_container_id: Option<Uuid>) -> Self {
        Self {
            succeeded: false,
            failure,
            previous_container_id,
        }
    }
}
impl OrganizerContainmentSnapshot {
    pub fn capture(orgs: &[OrganizerDefinition]) -> Self {
        Self {
            containers: orgs
                .iter()
                .map(|o| (o.id, o.container_organizer_id))
                .collect(),
            orders: orgs.iter().map(|o| (o.id, o.item_order.clone())).collect(),
        }
    }
    pub fn restore(&self, orgs: &mut [OrganizerDefinition]) {
        for o in orgs {
            if let Some(cid) = self.containers.get(&o.id) {
                o.container_organizer_id = *cid;
            }
            if let Some(ord) = self.orders.get(&o.id) {
                o.item_order = ord.clone();
            }
        }
    }
}
pub fn item_key(organizer_id: Uuid) -> String {
    format!("{ITEM_PREFIX}{}", organizer_id.simple())
}
pub fn try_parse_item_key(value: &str) -> Option<Uuid> {
    if !value
        .get(..ITEM_PREFIX.len())?
        .eq_ignore_ascii_case(ITEM_PREFIX)
    {
        return None;
    }
    let rest = value.get(ITEM_PREFIX.len()..)?;
    (rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Uuid::parse_str(rest).ok())
        .flatten()
}
pub struct OrganizerContainment;
impl OrganizerContainment {
    pub fn capture(organizers: &[OrganizerDefinition]) -> OrganizerContainmentSnapshot {
        OrganizerContainmentSnapshot::capture(organizers)
    }
    pub fn get_direct_children<'a>(
        orgs: &'a [OrganizerDefinition],
        container_id: Uuid,
    ) -> Vec<&'a OrganizerDefinition> {
        let Some(cont) = orgs.iter().find(|c| c.id == container_id) else {
            return Vec::new();
        };
        let mut by_key: HashMap<String, &'a OrganizerDefinition> = orgs
            .iter()
            .filter(|c| c.container_organizer_id == Some(container_id))
            .map(|c| (item_key(c.id).to_ascii_lowercase(), c))
            .collect();
        let mut ordered = Vec::with_capacity(by_key.len());
        for key in &cont.item_order {
            if let Some(ch) = by_key.remove(&key.to_ascii_lowercase()) {
                ordered.push(ch);
            }
        }
        for c in orgs
            .iter()
            .filter(|c| c.container_organizer_id == Some(container_id))
        {
            if by_key.contains_key(&item_key(c.id).to_ascii_lowercase()) {
                ordered.push(c);
            }
        }
        ordered
    }
    pub fn try_move(
        orgs: &mut [OrganizerDefinition],
        organizer_id: Uuid,
        container_id: Uuid,
        mut insertion_index: usize,
    ) -> OrganizerContainmentMoveResult {
        use OrganizerContainmentFailure as F;
        let Some(oi) = orgs.iter().position(|c| c.id == organizer_id) else {
            return OrganizerContainmentMoveResult::fail(F::MissingOrganizer, None);
        };
        let Some(ci) = orgs.iter().position(|c| c.id == container_id) else {
            return OrganizerContainmentMoveResult::fail(F::MissingOrganizer, None);
        };
        let prev = orgs[oi].container_organizer_id;
        let fail = if organizer_id == container_id {
            Some(F::SameOrganizer)
        } else if orgs[oi].placement_mode == OrganizerPlacementMode::Dock {
            Some(F::DockCannotBeContained)
        } else if orgs[oi].placement_mode == OrganizerPlacementMode::Station {
            Some(F::StationCannotBeContained)
        } else if is_permanent(&orgs[oi]) {
            Some(F::PermanentWindowCannotBeContained)
        } else if Self::is_ancestor(orgs, organizer_id, container_id) {
            Some(F::TargetIsDescendant)
        } else {
            None
        };
        if let Some(f) = fail {
            return OrganizerContainmentMoveResult::fail(f, prev);
        }
        let key = item_key(organizer_id);
        let prev_idx = (prev == Some(container_id))
            .then(|| {
                orgs[ci]
                    .item_order
                    .iter()
                    .position(|i| i.eq_ignore_ascii_case(&key))
            })
            .flatten();
        for c in orgs.iter_mut() {
            c.item_order.retain(|i| !i.eq_ignore_ascii_case(&key));
        }
        if prev_idx.is_some_and(|p| insertion_index > p) {
            insertion_index -= 1;
        }
        orgs[oi].container_organizer_id = Some(container_id);
        let pos = insertion_index.min(orgs[ci].item_order.len());
        orgs[ci].item_order.insert(pos, key);
        OrganizerContainmentMoveResult {
            succeeded: true,
            failure: F::None,
            previous_container_id: prev,
        }
    }
    pub fn is_ancestor(
        orgs: &[OrganizerDefinition],
        ancestor_id: Uuid,
        descendant_id: Uuid,
    ) -> bool {
        ancestor_id == descendant_id
            || Self::get_ancestor_ids(orgs, descendant_id).contains(&ancestor_id)
    }
    pub fn get_ancestor_ids(orgs: &[OrganizerDefinition], organizer_id: Uuid) -> Vec<Uuid> {
        let (mut res, mut vis, mut cur) = (Vec::new(), HashSet::new(), Some(organizer_id));
        while let Some(id) = cur.filter(|&id| vis.insert(id)) {
            let Some(p) = orgs
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.container_organizer_id)
            else {
                break;
            };
            res.push(p);
            cur = Some(p);
        }
        res
    }
    pub fn detach(orgs: &mut [OrganizerDefinition], organizer_id: Uuid) -> Option<Uuid> {
        let idx = orgs.iter().position(|c| c.id == organizer_id)?;
        let prev = orgs[idx].container_organizer_id;
        let key = item_key(organizer_id);
        for c in orgs.iter_mut() {
            c.item_order.retain(|i| !i.eq_ignore_ascii_case(&key));
        }
        orgs[idx].container_organizer_id = None;
        prev
    }
    pub fn release_direct_children(
        orgs: &mut [OrganizerDefinition],
        container_id: Uuid,
    ) -> Vec<Uuid> {
        let ids: Vec<Uuid> = Self::get_direct_children(orgs, container_id)
            .into_iter()
            .map(|c| c.id)
            .collect();
        for &id in &ids {
            Self::detach(orgs, id);
        }
        ids
    }
}
getters! {
    pub fn can_enable_permanent(o: &OrganizerDefinition) -> bool = OrganizerKinds::is_regular(o.placement_mode) && o.container_organizer_id.is_none();
    pub fn is_permanent(o: &OrganizerDefinition) -> bool = o.expansion_mode == OrganizerExpansionMode::AlwaysExpanded && can_enable_permanent(o);
}
pub fn normalize_expansion_mode(o: &mut OrganizerDefinition) {
    if !can_enable_permanent(o) {
        o.expansion_mode = OrganizerExpansionMode::Collapsible;
    }
}
pub struct OrganizerKinds;
impl OrganizerKinds {
    pub fn is_regular(mode: OrganizerPlacementMode) -> bool {
        matches!(
            mode,
            OrganizerPlacementMode::Floating | OrganizerPlacementMode::Positioned
        )
    }
    pub fn can_change(src: OrganizerPlacementMode, dst: OrganizerPlacementMode) -> bool {
        src == dst || (Self::is_regular(src) && Self::is_regular(dst))
    }
    pub fn can_create(mode: OrganizerPlacementMode, orgs: &[OrganizerDefinition]) -> bool {
        let stations = orgs
            .iter()
            .filter(|i| i.placement_mode == OrganizerPlacementMode::Station)
            .count();
        mode == OrganizerPlacementMode::Dock
            || Self::is_regular(mode)
            || (mode == OrganizerPlacementMode::Station
                && stations < crate::models::OrganizerLimits::MAXIMUM_STATIONS)
    }
    pub fn theme_for(mode: OrganizerPlacementMode) -> crate::models::ThemeTarget {
        match mode {
            OrganizerPlacementMode::Station => crate::models::ThemeTarget::Station,
            OrganizerPlacementMode::Dock => crate::models::ThemeTarget::Dock,
            _ => crate::models::ThemeTarget::Organizer,
        }
    }
}
