//! A station owns references and explicitly pasted snippets, never the referenced files.
use super::{AppPaths, AppStateV2, LocalExtensions, OrganizerPlacementMode};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StationEntry {
    pub id: Uuid,
    pub content: StationContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StationContent {
    Reference(PathBuf),
    Text(String),
    Screenshot,
}

/// Remap a moved file or a descendant of a moved directory, never a sibling
/// whose name merely begins with the source basename.
pub fn remapped_path(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    if old == new || !old.is_absolute() || !new.is_absolute() {
        return None;
    }
    let mut tail = path.components();
    old.components()
        .all(|c| {
            tail.next()
                .is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(c.as_os_str()))
        })
        .then(|| {
            let rest = tail.as_path();
            if rest.as_os_str().is_empty() {
                new.to_owned()
            } else {
                new.join(rest)
            }
        })
}

impl AppPaths {
    pub fn station_screenshot_path(&self, id: Uuid) -> PathBuf {
        self.local_root
            .join("station-images")
            .join(format!("{id}.png"))
    }
}

impl LocalExtensions {
    pub(super) fn screenshot_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.station_entries.values().flatten().filter_map(|item| {
            matches!(item.content, StationContent::Screenshot).then_some(item.id)
        })
    }
}

impl StationContent {
    /// Only open single HTTP(S) URLs. Pasted commands, file URLs and multiline
    /// snippets are always treated as plain text.
    pub fn web_link(&self) -> Option<&str> {
        let Self::Text(text) = self else { return None };
        let url = text.trim();
        let (scheme, rest) = url.split_once("://")?;
        let host = rest.split(['/', '?', '#']).next()?;
        ((scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !host.is_empty()
            && !url.chars().any(|c| c.is_whitespace() || c.is_control()))
        .then_some(url)
    }
}

impl AppStateV2 {
    pub fn station_items(&self, station: Uuid) -> &[StationEntry] {
        self.extensions
            .station_entries
            .get(&station)
            .map_or(&[], Vec::as_slice)
    }

    pub fn stage_content(&mut self, station: Uuid, items: Vec<StationEntry>) -> usize {
        if !self
            .organizers
            .iter()
            .any(|o| o.id == station && o.placement_mode == OrganizerPlacementMode::Station)
        {
            return 0;
        }
        let list = self.extensions.station_entries.entry(station).or_default();
        let mut added = 0;
        for entry in items.into_iter().rev() {
            let valid = match &entry.content {
                StationContent::Text(t) => !t.trim().is_empty(),
                StationContent::Reference(p) => p.is_absolute() && p.to_str().is_some(),
                StationContent::Screenshot => true,
            };
            if !valid || entry.id.is_nil() || list.iter().any(|item| item.id == entry.id) {
                continue;
            }
            if entry.content != StationContent::Screenshot {
                list.retain(|item| item.content != entry.content);
            }
            list.insert(0, entry);
            added += 1;
        }
        added
    }

    /// Track only operations which have already succeeded on disk. A directory
    /// rename also moves staged descendants. Never rewrite text or screenshots.
    pub fn remap_references(&mut self, old: &std::path::Path, new: &std::path::Path) -> bool {
        if old == new || !old.is_absolute() || !new.is_absolute() {
            return false;
        }
        let mut changed = false;
        for entry in self.extensions.station_entries.values_mut().flatten() {
            let StationContent::Reference(path) = &mut entry.content else {
                continue;
            };
            if let Some(next) = remapped_path(path, old, new) {
                *path = next;
                changed = true;
            }
        }
        changed
    }

    /// Clearing or removing a reference never touches any directory or clipboard.
    pub fn remove_staged(&mut self, station: Uuid, entry: Option<Uuid>) {
        let items = &mut self.extensions.station_entries;
        if let Some(list) = items.get_mut(&station) {
            list.retain(|item| entry.is_some_and(|id| id != item.id));
            if list.is_empty() {
                items.remove(&station);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staged_items_track_renames_moves_and_undo_with_component_boundaries() {
        let old = std::path::absolute("stage-a").unwrap();
        let new = std::path::absolute("stage-b").unwrap();
        let unrelated = old.with_file_name("stage-a2");
        let mut state = AppStateV2::default();
        let key = Uuid::new_v4();
        let original = vec![
            StationContent::Reference(old.clone()),
            StationContent::Reference(old.join("子目录/文件.txt")),
            StationContent::Reference(unrelated.clone()),
            StationContent::Text(old.display().to_string()),
            StationContent::Screenshot,
        ]
        .into_iter()
        .map(|content| StationEntry {
            id: Uuid::new_v4(),
            content,
        })
        .collect::<Vec<_>>();
        state
            .extensions
            .station_entries
            .insert(key, original.clone());
        assert!(state.remap_references(&old, &new));
        let staged = state.station_items(key);
        assert_eq!(staged[0].content, StationContent::Reference(new.clone()));
        assert_eq!(
            staged[1].content,
            StationContent::Reference(new.join("子目录/文件.txt"))
        );
        assert_eq!(staged[2..], original[2..]);
        assert!(!state.remap_references(&old, &new));
        assert!(state.remap_references(&new, &old));
        assert_eq!(state.station_items(key), original);
    }
}
