//! TuckDesk-only preferences and runtime projections. Never part of Schema v16.

use super::{AppStateV2, OrganizerExpansionMode, OrganizerPlacementMode as Mode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default, deny_unknown_fields)]
pub struct LocalExtensions {
    /// Only explicitly staged content. Windows clipboard history is never stored.
    pub station_entries: BTreeMap<Uuid, Vec<super::StationEntry>>,
    /// No v16 rule opts into the background scheduler without explicit consent.
    pub scheduled_drawers: BTreeSet<Uuid>,
    pub custom_sources: BTreeMap<Uuid, std::path::PathBuf>,
    pub restored_dock_ids: BTreeSet<Uuid>,
    /// Most recent successful destinations, never the selected file paths.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_drawers: Vec<Uuid>,
    /// The key anchors the shared window and stays fixed across activations.
    /// The first member in the ordered list is the active tab.
    pub tab_groups: BTreeMap<Uuid, Vec<Uuid>>,
    /// Per-drawer relative item name -> flat group. Does not move files.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub item_groups: BTreeMap<Uuid, BTreeMap<String, String>>,
    pub appearance_overrides: BTreeMap<Uuid, BTreeMap<String, serde_json::Value>>,
}

/// Written last. Its checksum identifies the v16 file committed with these preferences.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct ExtensionRecord {
    schema_version: u32,
    state_sha256: String,
    reduce_motion: bool,
    #[serde(default)]
    inactive_material_colors: [Option<u32>; 2],
    #[serde(default = "default_radii")]
    material_radii: [f64; 4],
    extensions: LocalExtensions,
}

fn default_radii() -> [f64; 4] {
    [super::NewUserDefaults::CORNER_RADIUS_PX; 4]
}

#[cfg(test)]
#[test]
fn item_groups_survive_sidecar_roundtrip_without_changing_v16() {
    let mut state = AppStateV2::default();
    let host = Uuid::new_v4();
    state.organizers.push(super::OrganizerDefinition {
        id: host,
        ..Default::default()
    });
    let original = serde_json::to_vec(&state).unwrap();
    let group = BTreeMap::from([("报告.pdf".to_string(), "工作".to_string())]);
    state.extensions.item_groups.insert(host, group.clone());
    state
        .extensions
        .item_groups
        .insert(Uuid::new_v4(), group.clone());
    assert_eq!(original, serde_json::to_vec(&state).unwrap());
    let encoded = ExtensionRecord::encode(&state, &original).unwrap();
    let record: ExtensionRecord = serde_json::from_slice(&encoded).unwrap();
    let mut loaded: AppStateV2 = serde_json::from_slice(&original).unwrap();
    record.apply(&mut loaded);
    assert_eq!(
        loaded.extensions.item_groups,
        BTreeMap::from([(host, group)])
    );
}

fn normalize_radii(values: [f64; 4]) -> [f64; 4] {
    values.map(|r| crate::fin_clamp(r, 0.0, 36.0, super::NewUserDefaults::CORNER_RADIUS_PX))
}

impl ExtensionRecord {
    const VERSION: u32 = 1;
    pub(super) fn encode(state: &AppStateV2, bytes: &[u8]) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec_pretty(&Self {
            schema_version: Self::VERSION,
            state_sha256: hex::encode(Sha256::digest(bytes)),
            reduce_motion: state.global_settings.reduce_motion,
            inactive_material_colors: state.global_settings.inactive_material_colors,
            material_radii: normalize_radii(state.global_settings.material_radii),
            extensions: state.extensions.clone(),
        })
    }

    pub(super) fn read(path: &Path) -> Result<Option<Self>, String> {
        let bytes = match super::store::read_bytes_with_retry(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read TuckDesk extensions: {e}")),
        };
        let record: Self = serde_json::from_slice(&bytes)
            .map_err(|e| format!("unrecognized TuckDesk extensions: {e}"))?;
        if record.schema_version != Self::VERSION {
            return Err(format!(
                "unsupported extension version {}",
                record.schema_version
            ));
        }
        if record.state_sha256.len() != 64
            || !record.state_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("invalid TuckDesk state checksum".into());
        }
        Ok(Some(record))
    }

    pub(super) fn matches(&self, bytes: &[u8]) -> bool {
        self.state_sha256
            .eq_ignore_ascii_case(&hex::encode(Sha256::digest(bytes)))
    }
    pub(super) fn screenshot_ids(&self) -> Vec<Uuid> {
        self.extensions.screenshot_ids().collect()
    }

    /// A previous TuckPane version may have rewritten v16 since our last commit.
    /// Join by stable ID only, never by name, path, or array index.
    pub(super) fn apply(self, state: &mut AppStateV2) {
        state.global_settings.reduce_motion = self.reduce_motion;
        state.global_settings.inactive_material_colors = self.inactive_material_colors;
        state.global_settings.material_radii = normalize_radii(self.material_radii);
        let mut ext = self.extensions;
        for id in std::mem::take(&mut ext.restored_dock_ids) {
            state.restore_legacy_dock(id);
        }
        ext.restored_dock_ids = std::mem::take(&mut state.extensions.restored_dock_ids);
        ext.recent_drawers
            .retain(|id| state.is_active_organizer(*id));
        let mut grouped = BTreeSet::new();
        ext.tab_groups.retain(|_, ids| {
            ids.retain(|id| {
                state.organizers.iter().any(|o| {
                    o.id == *id
                        && o.container_organizer_id.is_none()
                        && matches!(o.placement_mode, Mode::Floating | Mode::Positioned)
                }) && grouped.insert(*id)
            });
            if ids.len() < 2 {
                if let Some(id) = ids.first() {
                    grouped.remove(id);
                }
                return false;
            }
            true
        });
        ext.item_groups.retain(|id, entries| {
            entries.retain(|key, name| !key.is_empty() && !name.trim().is_empty());
            !entries.is_empty() && state.organizers.iter().any(|org| org.id == *id)
        });
        ext.appearance_overrides
            .retain(|id, _| state.organizers.iter().any(|o| o.id == *id));
        ext.station_entries.retain(|id, items| {
            !items.is_empty()
                && state
                    .organizers
                    .iter()
                    .any(|o| o.id == *id && o.placement_mode == Mode::Station)
        });
        state.extensions = ext;
    }
}

impl AppStateV2 {
    pub(super) fn restore_v16_modes(&mut self) {
        for org in &mut self.organizers {
            if self.extensions.restored_dock_ids.contains(&org.id) {
                org.placement_mode = Mode::Dock;
            }
        }
    }

    /// A retired Dock and its entire subtree stay dormant until explicitly restored.
    pub fn is_active_organizer(&self, mut id: Uuid) -> bool {
        for _ in 0..self.organizers.len() {
            let Some(org) = self.organizers.iter().find(|o| o.id == id) else {
                return false;
            };
            if org.placement_mode == Mode::Dock {
                return false;
            }
            match org.container_organizer_id {
                None => return true,
                Some(parent) => id = parent,
            }
        }
        false // A cyclic chain has no visible root.
    }

    /// Reuse the same organizer, storage and children. No filesystem operation.
    pub fn restore_legacy_dock(&mut self, id: Uuid) -> bool {
        let Some(org) = self
            .organizers
            .iter_mut()
            .find(|o| o.id == id && o.placement_mode == Mode::Dock)
        else {
            return false;
        };
        self.extensions.restored_dock_ids.insert(id);
        org.placement_mode = Mode::Floating;
        org.expansion_mode = OrganizerExpansionMode::Collapsible;
        true
    }
}
