//! Path resolution, `TUCKPANE_TEST_ROOT` isolation, legacy `GlassFolder` detection, and validation.

use crate::models::{GlobalSettings, OrganizerDefinition};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;
thiserror_enum! {
    pub enum PathError {
        "storage path must be a fully qualified local path" => AbsolutePathRequired,
        "storage path is outside the application user root" => OutsideUserRoot,
        "storage path cannot be a protected system or profile directory" => ProtectedPath,
        "storage folder does not exist: {0}" => FolderMissing(PathBuf),
        "default storage path is already occupied or overlaps an existing organizer" => PathOccupied,
        "organizer ID cannot be nil" => EmptyOrganizerId,
        "I/O error: {0}" => Io(#[from] std::io::Error),
    }
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AppPaths {
        pub user_root: PathBuf, pub local_root: PathBuf, pub desktop_root: PathBuf,
        pub is_test_mode: bool, pub uses_legacy_roots: bool,
    }
}
macro_rules! path_getters {
    ($($fn_name:ident => $base:ident / $sub:expr),* $(,)?) => {
        $(pub fn $fn_name(&self) -> PathBuf { self.$base.join($sub) })*
    };
}
impl AppPaths {
    pub const DRAWER_FOLDER: &'static str = "TuckDesk 抽屉";
    pub const PRODUCT_DIR_NAME: &'static str = "TuckPane";
    pub const LEGACY_PRODUCT_DIR_NAME: &'static str = "GlassFolder";
    pub const TEST_ROOT_ENV: &'static str = "TUCKPANE_TEST_ROOT";
    path_getters! {
        items_root => user_root / "Items",
        windows_root => user_root / "Windows",
        icon_cache_root => local_root / "icon-cache",
        notes_root => local_root / "notes",
        note_staging_root => local_root / "note-staging",
        state_path => local_root / "state.json",
        backup_state_path => local_root / "state.json.bak",
        layout_snapshots_path => local_root / "layout-snapshots.json",
        desktop_origins_path => local_root / "desktop-origins.json",
        log_path => local_root / "TuckPane.log",
    }
    pub fn from_env() -> Self {
        if let Ok(r) = std::env::var(Self::TEST_ROOT_ENV)
            && !r.trim().is_empty()
        {
            return Self::from_test_root(PathBuf::from(r));
        }
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let local = dirs::data_local_dir().unwrap_or_else(|| home.clone());
        let desk = dirs::desktop_dir().unwrap_or_else(|| home.join("Desktop"));
        Self::select_roots(&home, &local, desk, false)
    }
    pub fn from_test_root(test_root: impl AsRef<Path>) -> Self {
        let r = normalize_path(test_root.as_ref());
        let (u, l, d) = (
            r.join("UserProfile"),
            r.join("LocalAppData"),
            r.join("Desktop"),
        );
        Self::select_roots(&u, &l, d, true)
    }
    pub fn select_roots(
        user: &Path,
        local: &Path,
        desktop_root: PathBuf,
        is_test_mode: bool,
    ) -> Self {
        let (u, l) = (
            user.join(Self::PRODUCT_DIR_NAME),
            local.join(Self::PRODUCT_DIR_NAME),
        );
        let (lu, ll) = (
            user.join(Self::LEGACY_PRODUCT_DIR_NAME),
            local.join(Self::LEGACY_PRODUCT_DIR_NAME),
        );
        // An empty TuckPane directory (e.g. created by a launcher) must not
        // conceal an older profile. Corrupt or inaccessible files still count
        // as data so the state store, not first-run setup, can handle recovery.
        let contains_profile = |root: &Path| {
            [
                "state.json",
                "state.json.bak",
                "state.json.tmp",
                "tuckdesk.extensions.json",
                "tuckdesk.extensions.json.bak",
                "tuckdesk.extensions.json.tmp",
            ]
            .iter()
            .any(|name| root.join(name).try_exists().unwrap_or(true))
        };
        let uses_legacy_roots = !contains_profile(&l)
            && (contains_profile(&ll)
                || (!u.exists() && !l.exists() && (lu.exists() || ll.exists())));
        let (user_root, local_root) = if uses_legacy_roots { (lu, ll) } else { (u, l) };
        Self {
            user_root,
            local_root,
            desktop_root,
            is_test_mode,
            uses_legacy_roots,
        }
    }
    pub fn ensure_created(&self) -> Result<(), PathError> {
        let dirs = [
            self.items_root(),
            self.windows_root(),
            self.local_root.clone(),
            self.icon_cache_root(),
            self.notes_root(),
            self.note_staging_root(),
        ];
        for d in dirs {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
    pub fn resolve_relative_storage_path(&self, rel: &str) -> Result<PathBuf, PathError> {
        let sub = if rel.trim().is_empty() {
            "Items"
        } else {
            rel.trim()
        };
        let joined = normalize_path(&self.user_root.join(sub));
        let (u, j) = (
            normalize_path_str(&self.user_root),
            normalize_path_str(&joined),
        );
        if !is_ancestor_str(&u, &j) {
            return Err(PathError::OutsideUserRoot);
        }
        Ok(joined)
    }
    pub fn resolve_organizer_storage_path(
        &self,
        def: &OrganizerDefinition,
    ) -> Result<PathBuf, PathError> {
        if let Some(abs) = def
            .storage_absolute_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return is_fully_qualified_local(abs)
                .then(|| normalize_path(Path::new(abs)))
                .ok_or(PathError::AbsolutePathRequired);
        }
        self.resolve_relative_storage_path(&def.storage_relative_path)
    }
    pub fn resolve_default_storage_directory(
        &self,
        s: &GlobalSettings,
    ) -> Result<PathBuf, PathError> {
        match s
            .default_storage_directory
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
        {
            Some(raw) if is_fully_qualified_local(raw) => Ok(normalize_path(Path::new(raw))),
            Some(_) => Err(PathError::AbsolutePathRequired),
            None => Ok(normalize_path(&self.windows_root())),
        }
    }
    pub fn create_storage_relative_path(name: &str, id: Uuid) -> String {
        format!("Windows\\{}", create_owned_container_name(name, id))
    }
    pub fn create_default_organizer_storage_path(
        dir: &Path,
        id: Uuid,
    ) -> Result<PathBuf, PathError> {
        if id.is_nil() {
            return Err(PathError::EmptyOrganizerId);
        }
        Ok(normalize_path(dir).join(format!("收纳窗-{}", &id.simple().to_string()[..8])))
    }
    pub fn validate_custom_storage_path(
        &self,
        cand: &Path,
        protected: &[PathBuf],
    ) -> Result<PathBuf, PathError> {
        let raw = cand.to_string_lossy();
        if raw.trim().is_empty() || !is_fully_qualified_local(raw.trim()) {
            return Err(PathError::AbsolutePathRequired);
        }
        let norm = normalize_path(cand);
        let ns = normalize_path_str(&norm);
        if ns.len() == 3 && ns.as_bytes()[0].is_ascii_alphabetic() && &ns[1..] == ":\\" {
            return Err(PathError::ProtectedPath);
        }
        if !norm.is_dir() {
            return Err(PathError::FolderMissing(norm));
        }
        let roots = [&self.user_root, &self.local_root, &self.desktop_root];
        for p in protected
            .iter()
            .chain(roots)
            .filter(|p| !p.as_os_str().is_empty())
        {
            let ps = normalize_path_str(&normalize_path(p));
            if same_path_str(&ns, &ps) || is_ancestor_str(&ns, &ps) {
                return Err(PathError::ProtectedPath);
            }
        }
        Ok(norm)
    }
}
pub fn create_owned_container_name(name: &str, id: Uuid) -> String {
    let base = if name.trim().is_empty() {
        "收纳窗"
    } else {
        name.trim()
    };
    let bad = |c: char| {
        (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    };
    let safe: String = base.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    let head: String = safe.trim().chars().take(36).collect();
    format!("{head}-{}", &id.simple().to_string()[..8])
}
pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let (l, r) = (
        normalize_path_str(&normalize_path(a)),
        normalize_path_str(&normalize_path(b)),
    );
    !l.is_empty()
        && !r.is_empty()
        && (same_path_str(&l, &r) || is_ancestor_str(&l, &r) || is_ancestor_str(&r, &l))
}
pub fn is_fully_qualified_local(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.starts_with(r"\\") || t.starts_with("//") {
        return false;
    }
    let b = t.as_bytes();
    let drv =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    #[cfg(not(windows))]
    {
        drv || t.starts_with('/')
    }
    #[cfg(windows)]
    {
        drv
    }
}
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if out
                    .components()
                    .next_back()
                    .is_some_and(|x| matches!(x, Component::Normal(_)))
                {
                    out.pop();
                } else if !out.has_root() {
                    out.push(c.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
pub fn normalize_path_str(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    let t = s.trim_end_matches('\\');
    if t.len() == 2 && t.as_bytes()[1] == b':' {
        format!("{t}\\")
    } else {
        t.to_string()
    }
}
pub fn same_path_str(a: &str, b: &str) -> bool {
    crate::engine::update_match::eq_ci(a, b)
}
pub fn is_ancestor_str(anc: &str, desc: &str) -> bool {
    crate::engine::update_match::is_strict_ancestor(anc, desc)
}
