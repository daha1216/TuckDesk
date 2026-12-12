//! Local recovery points. Only a verified, renamed directory is a completed backup.
use super::{AppPaths, AppStateV2, extensions::ExtensionRecord};
use chrono::Local;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

const CONFIG: &[&str] = &[
    "state.json",
    "tuckdesk.extensions.json",
    "state.json.bak",
    "tuckdesk.extensions.json.bak",
    "console-window-state.json",
    "layout-snapshots.json",
    "desktop-origins.json",
];
const MANIFEST: &str = "tuckdesk-backup.json";
const REMINDERS: &str = "tuckdesk.reminders.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Settings,
    Full,
    Daily,
    BeforeUpdate,
    BeforeRestore,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    kind: Kind,
    files: BTreeMap<PathBuf, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    directories: BTreeSet<PathBuf>,
}

fn invalid(msg: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let m = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(invalid(format!("Reparse point: {}", path.display())));
        }
    }
    if m.is_symlink() {
        return Err(invalid("Unexpected symbolic link"));
    }
    Ok(m)
}

fn digest(path: &Path) -> io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut buf = [0u8; 65536];
    let mut hash = Sha256::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn copy_entry(src: &Path, root: &Path, rel: &Path, m: &mut Manifest) -> io::Result<()> {
    let md = plain(src)?;
    let dst = root.join(rel);
    if md.is_dir() {
        if fs::canonicalize(root)?.starts_with(fs::canonicalize(src)?) {
            return Err(invalid("Backup would include itself"));
        }
        fs::create_dir_all(&dst)?;
        m.directories.insert(rel.into());
        for entry in fs::read_dir(src)? {
            let e = entry?;
            if e.file_name().to_str().is_none() {
                return Err(invalid("Unsupported file name"));
            }
            copy_entry(&e.path(), root, &rel.join(e.file_name()), m)?;
        }
    } else if md.is_file() {
        if fs::copy(src, &dst)? != md.len() {
            return Err(invalid("File changed during backup"));
        }
        m.files.insert(rel.into(), digest(src)?);
    } else {
        return Err(invalid("Unsupported file type"));
    }
    Ok(())
}

fn manifest(dir: &Path) -> io::Result<Manifest> {
    if !plain(dir)?.is_dir() {
        return Err(invalid("Not a backup directory"));
    }
    let file = dir.join(MANIFEST);
    if plain(&file)?.len() > 32 * 1024 * 1024 {
        return Err(invalid("Manifest too large"));
    }
    let m: Manifest = serde_json::from_slice(&fs::read(file)?).map_err(invalid)?;
    if m.version != 1 || !m.files.contains_key(Path::new("state.json")) {
        return Err(invalid("Invalid backup"));
    }
    Ok(m)
}

fn checked_path(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    if rel.as_os_str().is_empty() {
        return Err(invalid("Empty path"));
    }
    for item in rel.components() {
        let Component::Normal(part) = item else {
            return Err(invalid("Invalid relative path"));
        };
        let part = part.to_str().ok_or_else(|| invalid("Invalid file name"))?;
        if part.ends_with([' ', '.']) || part.contains(':') {
            return Err(invalid("Invalid file name"));
        }
        path.push(part);
        plain(&path)?;
    }
    Ok(path)
}
fn verify_manifest(dir: &Path, m: &Manifest) -> io::Result<()> {
    for rel in &m.directories {
        if !checked_path(dir, rel)?.is_dir() {
            return Err(invalid("Missing backup directory"));
        }
    }
    for (rel, expected) in &m.files {
        let path = checked_path(dir, rel)?;
        if !plain(&path)?.is_file() || digest(&path)? != *expected {
            return Err(invalid(format!("Checksum mismatch: {}", rel.display())));
        }
    }
    Ok(())
}
pub fn verify(dir: &Path) -> io::Result<()> {
    verify_manifest(dir, &manifest(dir)?)
}

/// Read only the checked configuration. No file in a live folder is deleted or replaced.
pub fn preview(dir: &Path) -> io::Result<AppStateV2> {
    read_state(dir, &manifest(dir)?)
}
fn read_state(dir: &Path, m: &Manifest) -> io::Result<AppStateV2> {
    verify_manifest(dir, m)?;
    let bytes = fs::read(dir.join("state.json"))?;
    if hex::encode(Sha256::digest(&bytes)) != m.files[Path::new("state.json")] {
        return Err(invalid("Settings changed during preview"));
    }
    let mut state: AppStateV2 = serde_json::from_slice(&bytes).map_err(invalid)?;
    if state.schema_version != AppStateV2::CURRENT_SCHEMA_VERSION {
        return Err(invalid("Unsupported state version"));
    }
    let ext = Path::new("tuckdesk.extensions.json");
    if m.files.contains_key(ext) {
        let record = ExtensionRecord::read(&dir.join(ext))
            .map_err(invalid)?
            .ok_or_else(|| invalid("Missing settings"))?;
        if !record.matches(&bytes) {
            return Err(invalid("Mismatched settings"));
        }
        record.apply(&mut state);
    }
    Ok(state)
}

pub fn root(paths: &AppPaths) -> PathBuf {
    paths.local_root.join("backups")
}

#[derive(Debug)]
struct Destination {
    base: PathBuf,
    path: PathBuf,
}
impl Destination {
    // Walk one component at a time. Never create the external root, follow a
    // junction, or trust a relpath supplied by the backup outside its family.
    fn directory(&self, create: bool) -> io::Result<bool> {
        let mut at = self.base.clone();
        if !plain(&at)?.is_dir() {
            return Err(invalid(at.display()));
        }
        let rel = self.path.strip_prefix(&at).map_err(invalid)?;
        for part in rel.components() {
            let Component::Normal(name) = part else {
                return Err(invalid("Invalid restore target"));
            };
            at.push(name);
            match plain(&at) {
                Ok(m) if m.is_dir() => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(false);
                    }
                    match fs::create_dir(&at) {
                        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                        _ => {}
                    }
                    if !plain(&at)?.is_dir() {
                        return Err(invalid(at.display()));
                    }
                }
                Err(e) => return Err(e),
                _ => return Err(invalid(at.display())),
            }
        }
        Ok(true)
    }
    fn parent(&self) -> io::Result<Self> {
        Ok(Self {
            base: self.base.clone(),
            path: self
                .path
                .parent()
                .ok_or_else(|| invalid("No parent"))?
                .into(),
        })
    }
}

/// Copy only absent files explicitly listed in the preview. The temporary
/// sibling is verified before publication. Linking never replaces a race winner.
fn publish(dir: &Path, rel: &Path, target: &Destination, hash: &str) -> io::Result<bool> {
    let source = checked_path(dir, rel)?;
    let parent = target.parent()?;
    parent.directory(true)?;
    let tmp = parent
        .path
        .join(format!(".tuckdesk-{}.tmp", Uuid::new_v4()));
    let mut file = fs::File::create_new(&tmp)?;
    let staging = tmp.clone();
    let publish = move || -> io::Result<bool> {
        io::copy(&mut fs::File::open(source)?, &mut file)?;
        file.sync_all()?;
        drop(file);
        if digest(&staging)? != hash {
            return Err(invalid(format!("Changed backup file: {}", rel.display())));
        }
        match fs::hard_link(&staging, &target.path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        }
    };
    let result = publish();
    let _ = fs::remove_file(&tmp);
    result
}

pub struct RestorePlan {
    pub root: PathBuf,
    pub state: AppStateV2,
    pub full: bool,
    pub unavailable: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
    dirs: Vec<Destination>,
    files: Vec<(PathBuf, Destination, String)>,
    fingerprint: String,
    storage: BTreeMap<Uuid, (String, Option<String>, bool)>,
}
fn storage_keys(state: &AppStateV2) -> BTreeMap<Uuid, (String, Option<String>, bool)> {
    state
        .organizers
        .iter()
        .map(|o| {
            (
                o.id,
                (
                    o.storage_relative_path.clone(),
                    o.storage_absolute_path.clone(),
                    o.storage_owned_by_app,
                ),
            )
        })
        .collect()
}
impl RestorePlan {
    pub fn compatible(&self, current: &AppStateV2) -> bool {
        self.storage == storage_keys(current)
    }
    pub fn restore_missing(&self) -> io::Result<usize> {
        let m = manifest(&self.root)?;
        if self.fingerprint != digest(&self.root.join(MANIFEST))? {
            return Err(invalid("Backup changed. Preview again."));
        }
        verify_manifest(&self.root, &m)?;
        let mut count = 0;
        for dir in &self.dirs {
            dir.directory(true)?;
        }
        for (rel, dst, hash) in &self.files {
            if publish(&self.root, rel, dst, hash)? {
                count += 1
            }
        }
        Ok(count)
    }
    pub fn planned_files(&self) -> usize {
        self.files.len()
    }
}

/// Backups identify drawers by UUID. The live machine decides where file
/// content may be written. Unrecognized external paths are references only.
pub fn prepare_restore(
    paths: &AppPaths,
    current: &AppStateV2,
    dir: &Path,
) -> io::Result<RestorePlan> {
    let m = manifest(dir)?;
    let fingerprint = digest(&dir.join(MANIFEST))?;
    let mut state = read_state(dir, &m)?;
    let full = m.kind == Kind::Full;
    let mut unavailable = vec![];
    let mut drawer_roots = BTreeMap::new();
    let original = state.organizers.clone();
    let mut dirs = vec![];
    let mut missing = vec![];
    let mut conflicts = vec![];
    for org in &mut state.organizers {
        let local = current.organizers.iter().find(|o| o.id == org.id);
        if let Some(existing) = local
            && (existing.storage_absolute_path != org.storage_absolute_path
                || existing.storage_relative_path != org.storage_relative_path
                || existing.storage_owned_by_app != org.storage_owned_by_app)
        {
            conflicts.push(
                paths
                    .resolve_organizer_storage_path(existing)
                    .map_err(invalid)?,
            );
            org.storage_relative_path
                .clone_from(&existing.storage_relative_path);
            org.storage_absolute_path
                .clone_from(&existing.storage_absolute_path);
            org.storage_owned_by_app = existing.storage_owned_by_app;
            continue;
        }
        let folder = paths.resolve_organizer_storage_path(org).map_err(invalid)?;
        let internal =
            folder.starts_with(paths.windows_root()) || folder.starts_with(paths.items_root());
        // A new backup cannot turn any absolute directory into app-owned storage.
        if !internal && local.is_none() && org.storage_owned_by_app {
            org.storage_owned_by_app = false;
            conflicts.push(folder.clone());
        }
        if !org.storage_owned_by_app || !full || (!internal && !folder.is_dir()) {
            if !folder.is_dir() {
                unavailable.push(folder);
            }
            continue;
        }
        let shared = current.organizers.iter().chain(&original).any(|o| {
            o.id != org.id
                && paths
                    .resolve_organizer_storage_path(o)
                    .is_ok_and(|other| super::paths_overlap(&other, &folder))
        });
        if shared {
            conflicts.push(folder);
            continue;
        }
        let base = if internal {
            paths.user_root.clone()
        } else {
            folder.clone()
        };
        let dest = Destination {
            base: base.clone(),
            path: folder.clone(),
        };
        if !dest.directory(false)? {
            missing.push(folder.clone());
            dirs.push(dest);
        }
        if drawer_roots
            .insert(org.id.to_string(), (base, folder))
            .is_some()
        {
            return Err(invalid("Duplicate drawer ID"));
        }
    }
    let mut files = vec![];
    if full {
        let target = |rel: &Path| -> Option<Destination> {
            if let Ok(sub) = rel.strip_prefix("drawers") {
                let mut parts = sub.components();
                let key = parts.next()?.as_os_str().to_str()?;
                let (base, folder) = drawer_roots.get(key)?;
                return Some(Destination {
                    base: base.clone(),
                    path: folder.join(parts.as_path()),
                });
            }
            if rel.starts_with("notes")
                || rel.starts_with("station-images")
                || rel == Path::new(REMINDERS)
            {
                return Some(Destination {
                    base: paths.local_root.clone(),
                    path: paths.local_root.join(rel),
                });
            }
            None
        };
        for rel in &m.directories {
            if rel == Path::new(REMINDERS) {
                return Err(invalid("Invalid reminder path"));
            }
            if rel.starts_with("drawers") && rel.components().count() == 2 {
                continue;
            }
            if let Some(dst) = target(rel)
                && !dst.directory(false)?
            {
                missing.push(dst.path.clone());
                dirs.push(dst);
            }
        }
        for (rel, hash) in &m.files {
            let Some(dst) = target(rel) else { continue };
            dst.parent()?.directory(false)?;
            match plain(&dst.path) {
                Ok(meta) => {
                    if !meta.is_file() || digest(&dst.path)? != *hash {
                        conflicts.push(dst.path);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if rel == Path::new(REMINDERS) {
                        super::reminders::TodoReminders::open(dir)?;
                    }
                    missing.push(dst.path.clone());
                    files.push((rel.clone(), dst, hash.clone()));
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(RestorePlan {
        root: dir.into(),
        state,
        full,
        unavailable,
        conflicts,
        missing,
        dirs,
        files,
        fingerprint,
        storage: storage_keys(current),
    })
}

/// Local references and new drawer identities always win over a recovery point.
pub fn retain_current(previous: &mut AppStateV2, current: &AppStateV2) {
    for org in &current.organizers {
        if !previous.organizers.iter().any(|o| o.id == org.id) {
            previous.organizers.push(org.clone());
            if let Some(values) = current.extensions.appearance_overrides.get(&org.id) {
                previous
                    .extensions
                    .appearance_overrides
                    .insert(org.id, values.clone());
            }
            if let Some(values) = current.extensions.item_groups.get(&org.id) {
                previous
                    .extensions
                    .item_groups
                    .insert(org.id, values.clone());
            }
        }
    }
    for (&id, items) in &current.extensions.station_entries {
        if let Some(org) = previous.organizers.iter_mut().find(|o| o.id == id) {
            org.placement_mode = super::OrganizerPlacementMode::Station;
        }
        let dest = previous.extensions.station_entries.entry(id).or_default();
        dest.retain(|old| !items.iter().any(|live| live.id == old.id));
        dest.splice(..0, items.iter().cloned());
    }
}

fn daily_dirs(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut result = vec![];
    for entry in fs::read_dir(root)? {
        let e = entry?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("daily-")
            && name.len() == 30
            && name.as_bytes()[14] == b'-'
            && name.as_bytes()[21] == b'-'
            && name.as_bytes()[6..14].iter().all(u8::is_ascii_digit)
            && name.as_bytes()[15..21].iter().all(u8::is_ascii_digit)
            && name.as_bytes()[22..].iter().all(u8::is_ascii_hexdigit)
            && manifest(&e.path()).is_ok_and(|m| {
                m.kind == Kind::Daily
                    && m.directories.is_empty()
                    && m.files
                        .keys()
                        .all(|p| CONFIG.iter().any(|n| p == Path::new(n)))
            })
            && verify(&e.path()).is_ok()
        {
            result.push(e.path())
        }
    }
    result.sort_unstable();
    Ok(result)
}

fn rotate(dir: &Path) {
    // Never recurse into unknown files. Only prune intact, application-created settings copies.
    if verify(dir).is_err() {
        return;
    }
    let Ok(m) = manifest(dir) else { return };
    if m.kind != Kind::Daily
        || m.files
            .keys()
            .any(|p| !CONFIG.iter().any(|n| p == Path::new(n)))
    {
        return;
    }
    let Ok(list) = fs::read_dir(dir) else { return };
    if !list.into_iter().all(|e| {
        e.is_ok_and(|e| {
            e.file_name() == MANIFEST || m.files.contains_key(Path::new(&e.file_name()))
        })
    }) {
        return;
    }
    for name in m.files.keys() {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_file(dir.join(MANIFEST));
    let _ = fs::remove_dir(dir);
}

pub fn create(paths: &AppPaths, state: &AppStateV2, kind: Kind) -> io::Result<Option<PathBuf>> {
    let root = root(paths);
    fs::create_dir_all(&root)?;
    plain(&root)?;
    let date = Local::now();
    let prefix = if kind == Kind::Daily {
        let daily = daily_dirs(&root)?;
        if let Some(last) = daily.last() {
            let today = format!("daily-{}", date.format("%Y%m%d"));
            if last
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .starts_with(&today)
            {
                return Ok(None);
            }
            let before = manifest(last)?;
            let mut changed = false;
            for name in CONFIG.iter().filter(|name| !name.ends_with(".bak")) {
                let now = paths.local_root.join(name);
                let hash = if now.try_exists()? {
                    Some(digest(&now)?)
                } else {
                    None
                };
                changed |= hash.as_ref() != before.files.get(Path::new(name));
            }
            if !changed {
                return Ok(None);
            }
        }
        "daily".to_string()
    } else {
        format!("{kind:?}")
    };
    let id = Uuid::new_v4();
    let tmp = root.join(format!(".partial-{id}"));
    let dest = root.join(format!(
        "{}-{}-{}",
        prefix,
        date.format("%Y%m%d-%H%M%S"),
        &id.simple().to_string()[..8]
    ));
    fs::create_dir(&tmp)?;
    let write = || -> io::Result<()> {
        let mut m = Manifest {
            version: 1,
            kind,
            files: BTreeMap::new(),
            directories: BTreeSet::new(),
        };
        for name in CONFIG {
            let path = paths.local_root.join(name);
            if path.try_exists()? {
                if !plain(&path)?.is_file() {
                    return Err(invalid("Invalid configuration file"));
                }
                copy_entry(&path, &tmp, Path::new(name), &mut m)?;
            }
        }
        if matches!(kind, Kind::Full | Kind::BeforeRestore | Kind::BeforeUpdate) {
            let path = paths.local_root.join(REMINDERS);
            if path.try_exists()? {
                copy_entry(&path, &tmp, Path::new(REMINDERS), &mut m)?;
            }
        }
        if kind == Kind::Full {
            for name in ["notes", "station-images"] {
                let path = paths.local_root.join(name);
                if path.try_exists()? {
                    copy_entry(&path, &tmp, Path::new(name), &mut m)?;
                }
            }
            for org in state
                .organizers
                .iter()
                .filter(|org| org.storage_owned_by_app)
            {
                let src = paths.resolve_organizer_storage_path(org).map_err(invalid)?;
                let rel = Path::new("drawers").join(org.id.to_string());
                copy_entry(&src, &tmp, &rel, &mut m)?;
            }
        }
        let meta = serde_json::to_vec_pretty(&m).map_err(invalid)?;
        fs::write(tmp.join(MANIFEST), meta)?;
        let _ = preview(&tmp)?;
        // A scanner or indexer may briefly hold a descendant without FILE_SHARE_DELETE.
        // Retry only the final publish, never recopy files over a verified snapshot.
        super::store::move_with_retry(&tmp, &dest)
    };
    if let Err(e) = write() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if kind == Kind::Daily {
        let all = daily_dirs(&root)?;
        for old in all.iter().take(all.len().saturating_sub(10)) {
            rotate(old)
        }
    }
    Ok(Some(dest))
}
