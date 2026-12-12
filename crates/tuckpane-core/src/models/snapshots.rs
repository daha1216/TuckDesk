//! Topology-aware layout snapshot models & atomic store (`layout-snapshots.json`).

use crate::layout::{DisplayInfo, LayoutSnapshotMath};
use crate::models::state::deserialize_null_default;
use crate::models::store::atomic_write;
use crate::models::{
    OrganizerDefinition, OrganizerDockEdge, OrganizerPlacementMode, WidgetPosition,
};
use chrono::{DateTime, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;
thiserror_enum! {
    pub enum SnapshotStoreError {
        "layout snapshot file not found: {0}" => NotFound(PathBuf),
        "layout snapshot file exceeds 5 MiB limit" => FileTooLarge,
        "JSON error: {0}" => Json(#[from] serde_json::Error),
        "I/O error: {0}" => Io(#[from] std::io::Error),
    }
}
pascal_struct! {
    pub struct LayoutSnapshotStoreData {
        version: i32 = 1,
        #[serde(deserialize_with = "deserialize_null_default")] snapshots: Vec<LayoutSnapshot> = Vec::new(),
    }
}
pascal_struct! {
    pub struct LayoutSnapshot {
        id: Uuid = Uuid::new_v4(),
        #[serde(deserialize_with = "deserialize_null_default")] name: String = String::new(),
        #[serde(deserialize_with = "deserialize_null_default")] topology_key: String = String::new(),
        #[serde(deserialize_with = "deserialize_null_default")] topology_summary: String = String::new(),
        is_auto_topology: bool = false,
        saved_at_utc: DateTime<Utc> = Utc::now(),
        #[serde(deserialize_with = "deserialize_null_default")] entries: Vec<OrganizerLayoutEntry> = Vec::new(),
    }
}
pascal_struct! {
    pub struct OrganizerLayoutEntry {
        organizer_id: Uuid = Uuid::nil(),
        placement_mode: OrganizerPlacementMode = OrganizerPlacementMode::Floating,
        dock_edge: OrganizerDockEdge = OrganizerDockEdge::Right,
        position: Option<WidgetPosition> = None,
        expanded_position: Option<WidgetPosition> = None,
        dock_center: Option<WidgetPosition> = None,
    }
}
#[derive(Debug, Clone)]
pub struct LayoutSnapshotStore {
    store_path: PathBuf,
}
impl LayoutSnapshotStore {
    pub const MAXIMUM_IMPORT_FILE_BYTES: u64 = 5 * 1024 * 1024;
    pub fn new(store_path: impl Into<PathBuf>) -> Self {
        Self {
            store_path: store_path.into(),
        }
    }
    getters! { pub fn path(&self) -> &Path = &self.store_path; }
    pub fn load(&self) -> LayoutSnapshotStoreData {
        fs::read_to_string(&self.store_path)
            .ok()
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }
    pub fn save_snapshot(
        &self,
        name: &str,
        is_auto: bool,
        displays: &[DisplayInfo],
        orgs: &[OrganizerDefinition],
    ) -> Result<LayoutSnapshot, SnapshotStoreError> {
        let mut data = self.load();
        let snap = LayoutSnapshotMath::capture(name, is_auto, displays, orgs);
        LayoutSnapshotMath::upsert_snapshot(&mut data, snap.clone());
        self.write_atomic(&self.store_path, &data)?;
        Ok(snap)
    }
    pub fn delete_snapshot(&self, id: Uuid) -> Result<bool, SnapshotStoreError> {
        let mut data = self.load();
        let before = data.snapshots.len();
        data.snapshots.retain(|s| s.id != id);
        if data.snapshots.len() == before {
            return Ok(false);
        }
        self.write_atomic(&self.store_path, &data)?;
        Ok(true)
    }
    pub fn find_auto_snapshot(&self, displays: &[DisplayInfo]) -> Option<LayoutSnapshot> {
        let (key, _) = LayoutSnapshotMath::build_topology_fingerprint(displays);
        LayoutSnapshotMath::find_auto_snapshot(&self.load(), &key).cloned()
    }
    pub fn export_to_file(&self, dst: &Path) -> Result<(), SnapshotStoreError> {
        self.write_atomic(dst, &self.load())
    }
    pub fn import_from_file(&self, src: &Path) -> Result<usize, SnapshotStoreError> {
        if !src.exists() {
            return Err(SnapshotStoreError::NotFound(src.to_path_buf()));
        }
        if fs::metadata(src)?.len() > Self::MAXIMUM_IMPORT_FILE_BYTES {
            return Err(SnapshotStoreError::FileTooLarge);
        }
        let imported: LayoutSnapshotStoreData = serde_json::from_str(&fs::read_to_string(src)?)?;
        let (mut current, mut count) = (self.load(), 0);
        for mut snap in imported
            .snapshots
            .into_iter()
            .filter(|s| !s.entries.is_empty())
        {
            if snap.id.is_nil() {
                snap.id = Uuid::new_v4();
            }
            LayoutSnapshotMath::upsert_snapshot(&mut current, snap);
            count += 1;
        }
        if count > 0 {
            self.write_atomic(&self.store_path, &current)?;
        }
        Ok(count)
    }
    fn write_atomic(
        &self,
        dst: &Path,
        data: &LayoutSnapshotStoreData,
    ) -> Result<(), SnapshotStoreError> {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        Ok(atomic_write(dst, &serde_json::to_vec_pretty(data)?)?)
    }
}
