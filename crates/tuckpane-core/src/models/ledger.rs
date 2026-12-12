//! Bounded desktop origin ledger (`desktop-origins.json`).

use crate::engine::update_match::normalize_match_path;
use crate::models::store::atomic_write;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub struct DesktopOriginRecord {
        pub original_desktop_path: String, pub organizer_id: Uuid, pub relative_name: String,
        pub is_directory: bool, pub normalized_target_path: Option<String>, pub tracked_at_utc: DateTime<Utc>,
    }
    #[derive(Debug)]
    pub struct DesktopOriginLedger { file_path: PathBuf, records: Vec<DesktopOriginRecord>, loaded: bool }
}
impl DesktopOriginLedger {
    pub const MAX_RECORDS: usize = 500;
    pub fn new(file_path: impl Into<PathBuf>) -> Self {
        Self {
            file_path: file_path.into(),
            records: Vec::new(),
            loaded: false,
        }
    }
    pub fn snapshot(&mut self) -> Vec<DesktopOriginRecord> {
        self.ensure_loaded();
        self.records.clone()
    }
    pub fn record_moved_from_desktop(
        &mut self,
        origin_path: &str,
        org_id: Uuid,
        rel_name: &str,
        is_dir: bool,
        target_path: Option<&str>,
        now: DateTime<Utc>,
    ) {
        if origin_path.trim().is_empty() || rel_name.trim().is_empty() {
            return;
        }
        let origin = normalize_match_path(origin_path);
        self.ensure_loaded();
        self.records.retain(|r| {
            !normalize_match_path(&r.original_desktop_path).eq_ignore_ascii_case(&origin)
                && !(r.organizer_id == org_id && r.relative_name.eq_ignore_ascii_case(rel_name))
        });
        let target = target_path
            .map(normalize_match_path)
            .filter(|s| !s.is_empty());
        self.records.push(DesktopOriginRecord {
            original_desktop_path: origin,
            organizer_id: org_id,
            relative_name: rel_name.into(),
            is_directory: is_dir,
            normalized_target_path: target,
            tracked_at_utc: now,
        });
        self.trim();
        let _ = self.save();
    }
    pub fn record_removed_from_organizer(&mut self, org_id: Uuid, rel_name: &str) {
        if rel_name.trim().is_empty() {
            return;
        }
        self.ensure_loaded();
        let before = self.records.len();
        self.records.retain(|r| {
            !(r.organizer_id == org_id && r.relative_name.eq_ignore_ascii_case(rel_name))
        });
        if self.records.len() != before {
            let _ = self.save();
        }
    }
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(p) = fs::read_to_string(&self.file_path)
            .ok()
            .and_then(|j| serde_json::from_str::<Vec<DesktopOriginRecord>>(&j).ok())
        {
            self.records = p;
            self.trim();
        }
    }
    fn trim(&mut self) {
        if self.records.len() > Self::MAX_RECORDS {
            self.records
                .sort_by_key(|a| std::cmp::Reverse(a.tracked_at_utc));
            self.records.truncate(Self::MAX_RECORDS);
        }
    }
    fn save(&self) -> std::io::Result<()> {
        if let Some(p) = self.file_path.parent() {
            fs::create_dir_all(p)?;
        }
        let bytes = serde_json::to_vec_pretty(&self.records)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(&self.file_path, &bytes)
    }
}
