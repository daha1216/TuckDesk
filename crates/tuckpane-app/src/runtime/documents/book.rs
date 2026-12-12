//! Local window layout and interrupted-session recovery, separate from portable files.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::sync::Mutex;
use tuckpane_win32::organized_file::FileIdentity;

const FILE: &str = "tuckdesk.windows.json";
const MAX_SIZE: u64 = 1024 * 1024;
const CLOSED_LIMIT: usize = 128;
const REOPEN_LIMIT: usize = 32;

fn local_kind(path: &Path) -> Option<usize> {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    if !matches!(components.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        || !matches!(components.next(), Some(Component::RootDir))
        || !components
            .all(|p| matches!(p,Component::Normal(n) if !n.to_string_lossy().contains(':')))
    {
        return None;
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "tucknote" => Some(0),
        "tucktodo" => Some(1),
        _ => None,
    }
}
pub(super) fn key(path: &Path) -> String {
    format!("{:x}", Sha256::digest(norm_key(path).as_bytes()))
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub key: String,
    // A closed window needs only its key and layout. Never copy a note body.
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<PathBuf>,
    stamp: FileIdentity,
    pub placement: PortableNotePlacement,
    pub pin: Option<bool>,
    pub locked: bool,
    pub folded: bool,
}
impl Entry {
    pub fn new(
        path: &Path,
        stamp: FileIdentity,
        placement: PortableNotePlacement,
        pin: Option<bool>,
        locked: bool,
        folded: bool,
    ) -> Self {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        Self {
            key: key(&path),
            active: local_kind(&path).map(|_| path),
            stamp,
            placement,
            pin,
            locked,
            folded,
        }
    }
    fn valid(&self) -> bool {
        let p = &self.placement;
        self.key.len() == 64
            && self.key.bytes().all(|b| b.is_ascii_hexdigit())
            && p.monitor_device.len() <= 512
            && [p.x_dip, p.y_dip].into_iter().all(|v| v.abs() <= 100_000.)
            && [p.width_dip, p.height_dip]
                .into_iter()
                .all(|v| (1.0..=100_000.).contains(&v))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutFile {
    version: u32,
    entries: Vec<Entry>,
}
pub(in crate::runtime) struct WindowBook {
    path: PathBuf,
    entries: Vec<Entry>,
    revision: u64,
    committed: Arc<Mutex<u64>>,
    writable: bool,
    dirty: bool,
}
pub(super) struct Update {
    path: PathBuf,
    contents: LayoutFile,
    revision: u64,
    committed: Arc<Mutex<u64>>,
}
impl Update {
    pub(super) fn write(&self) -> io::Result<()> {
        let bytes = serde_json::to_vec(&self.contents)?;
        if bytes.len() as u64 > MAX_SIZE {
            return Err(io::Error::other("document layout is too large"));
        }
        let mut last = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        if self.revision <= *last {
            return Ok(());
        }
        tuckpane_core::models::store::atomic_write(&self.path, &bytes)?;
        *last = self.revision;
        Ok(())
    }
}
impl WindowBook {
    pub(in crate::runtime) fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let loaded = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
            Ok(md) if md.is_file() && md.len() <= MAX_SIZE => std::fs::read(&path)
                .ok()
                .and_then(|data| serde_json::from_slice::<LayoutFile>(&data).ok())
                .filter(|doc| doc.version == 1 && doc.entries.iter().all(Entry::valid))
                .map(|doc| doc.entries),
            _ => None,
        };
        let writable = loaded.is_some();
        if !writable {
            warn!("Window preferences are unreadable or newer. Keeping the original file");
        }
        Self {
            path,
            entries: loaded.unwrap_or_default(),
            revision: 0,
            committed: Default::default(),
            writable,
            dirty: false,
        }
    }

    // Consume interruption records once. Confirm the exact file identity on a
    // worker before parsing it. Never reopen a replacement based on name alone.
    pub(super) fn take_interrupted(&mut self) -> Vec<(usize, PathBuf, FileIdentity)> {
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for e in &mut self.entries {
            if let Some(path) = e.active.take() {
                self.dirty = true;
                if result.len() < REOPEN_LIMIT
                    && let Some(slot) = local_kind(&path)
                    && e.key == key(&path)
                    && seen.insert(e.key.clone())
                {
                    result.push((slot, path, e.stamp))
                }
            }
        }
        result
    }
    pub(super) fn preferences(&self, path: &Path, stamp: Option<FileIdentity>) -> Option<&Entry> {
        let stamp = stamp?;
        let k = key(path);
        self.entries.iter().find(|e| e.key == k && e.stamp == stamp)
    }
    pub(super) fn remember(&mut self, entry: Entry) {
        if !self.writable || !entry.valid() || self.entries.contains(&entry) {
            return;
        }
        self.entries.retain(|e| e.key != entry.key);
        self.entries.insert(0, entry);
        self.dirty = true;
    }
    pub(super) fn close_missing(&mut self, live: &HashSet<String>) {
        for e in &mut self.entries {
            if !live.contains(&e.key) {
                self.dirty |= e.active.take().is_some();
            }
        }
    }
    pub(super) fn close_all(&mut self) {
        // Supersede any pending background write before exiting.
        self.dirty |= self.revision > 0;
        for e in &mut self.entries {
            self.dirty |= e.active.take().is_some();
        }
    }
    pub(super) fn pending(&mut self) -> Option<Update> {
        if !self.writable || !std::mem::take(&mut self.dirty) {
            return None;
        }
        self.revision += 1;
        let mut closed = 0;
        self.entries.retain(|e| {
            if e.active.is_some() {
                return true;
            }
            closed += 1;
            closed <= CLOSED_LIMIT
        });
        Some(Update {
            path: self.path.clone(),
            contents: LayoutFile {
                version: 1,
                entries: self.entries.clone(),
            },
            revision: self.revision,
            committed: self.committed.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn recover_only_the_same_local_file_and_forget_the_path_on_close() {
        let dir = std::env::temp_dir().join(format!("td-window-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let doc = dir.join("草稿.tucknote");
        fs::write(&doc, "original").unwrap();
        let stamp = FileIdentity::read(&doc).unwrap();
        let mut b = WindowBook::open(&dir);
        let entry = Entry::new(
            &doc,
            stamp,
            PortableNotePlacement::default(),
            Some(true),
            true,
            true,
        );
        b.remember(entry.clone());
        let first = b.pending().unwrap();
        first.write().unwrap();
        let mut restarted = WindowBook::open(&dir);
        assert_eq!(restarted.take_interrupted(), vec![(0, doc.clone(), stamp)]);
        assert!(restarted.take_interrupted().is_empty());
        assert_eq!(
            restarted.preferences(&doc, Some(stamp)).unwrap().pin,
            Some(true)
        );
        assert!(restarted.preferences(&doc, None).is_none());
        assert_eq!(restarted.entries[0].key, entry.key);
        assert!(restarted.entries[0].folded && restarted.entries[0].locked);
        b.close_missing(&HashSet::new());
        b.pending().unwrap().write().unwrap();
        first.write().unwrap(); // an older task completing late must not revive the window
        let mut closed = WindowBook::open(&dir);
        assert!(closed.take_interrupted().is_empty());
        assert!(closed.preferences(&doc, Some(stamp)).is_some());
        assert!(!fs::read_to_string(dir.join(FILE)).unwrap().contains("草稿"));
        fs::write(&doc, "replacement document").unwrap();
        assert!(
            closed
                .preferences(&doc, FileIdentity::read(&doc).ok())
                .is_none()
        );
        fs::remove_file(&doc).unwrap();
        fs::remove_file(dir.join(FILE)).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
    #[test]
    fn unreadable_or_newer_window_data_stays_untouched() {
        let dir = std::env::temp_dir().join(format!("td-window-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        for data in ["oops", r#"{"version":2,"entries":[]}"#] {
            fs::write(dir.join(FILE), data).unwrap();
            let mut b = WindowBook::open(&dir);
            assert!(b.take_interrupted().is_empty());
            assert!(b.pending().is_none());
            assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), data);
        }
        fs::remove_file(dir.join(FILE)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn recovery_does_not_follow_unc_paths_other_types_or_parent_components() {
        for path in [
            r"file.tucknote",
            r"\\host\share\doc.tucktodo",
            r"C:\x\..\a.tucknote",
            r"C:\x\a.cmd",
            r"C:\a.txt:q.tucknote",
        ] {
            assert!(local_kind(Path::new(path)).is_none(), "{path}");
        }
        assert_eq!(local_kind(Path::new(r"D:\目录\A.TUCKTODO")), Some(1));
    }
}
