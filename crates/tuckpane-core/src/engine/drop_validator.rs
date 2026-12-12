//! Drop validation, Desktop Move-vs-Copy intent resolution, executable shortcut policy,
//! and organizer folder overlap checks.

use crate::engine::search::extract_extension;
use crate::engine::update_match::{eq_ci, is_strict_ancestor, normalize_match_path};
use crate::i18n::I18n;
use crate::models::WidgetItemKind;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
bitflags_u8!(DropOperation { NONE = 0, COPY = 1 << 0, MOVE = 1 << 1, LINK = 1 << 2 });
impl DropOperation {
    getters! {
        pub const fn is_none(self) -> bool = self.is_empty();
        pub const fn has(self, flag: Self) -> bool = self.contains(flag);
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropValidationResult {
    pub is_valid: bool,
    pub errors: Vec<String>,
}
pub struct DropValidator;
impl DropValidator {
    pub(super) const INSTALLER_EXTENSIONS: &'static str =
        ".exe, .msi, .msix, .msixbundle, .appx, .appxbundle, .appinstaller, .msp";
    pub fn validate_batch<P: AsRef<str>>(
        source_paths: &[P],
        items_root: &Path,
        i18n: &I18n,
    ) -> DropValidationResult {
        Self::validate_batch_with_reparse_policy(source_paths, items_root, i18n, |_| false)
    }
    pub fn validate_batch_with_reparse_policy<P: AsRef<str>, F: Fn(&Path) -> bool>(
        source_paths: &[P],
        items_root: &Path,
        i18n: &I18n,
        is_safe_file_reparse: F,
    ) -> DropValidationResult {
        let norm_root = normalize_match_path(&items_root.to_string_lossy());
        let mut seen = HashSet::new();
        let mut paths: Vec<(&str, String)> = Vec::new();
        for p in source_paths {
            let s = p.as_ref();
            if s.trim().is_empty() {
                continue;
            }
            let full_str = if s.contains('\0') {
                String::new()
            } else {
                normalize_match_path(s)
            };
            let dedup_key = if full_str.is_empty() {
                s.to_lowercase()
            } else {
                full_str.to_lowercase()
            };
            if seen.insert(dedup_key) {
                paths.push((s, full_str));
            }
        }
        let mut errors = Vec::new();
        if paths.is_empty() {
            errors.push(i18n.get("NoImportableItems").into());
        }
        for (src, full_str) in paths {
            if full_str.is_empty() {
                errors.push(i18n.format("InvalidPathFormat", &[src]));
                continue;
            }
            let (full, name) = (PathBuf::from(&full_str), disp_name(Path::new(&full_str)));
            let meta = match fs::symlink_metadata(&full) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    errors.push(i18n.format("MissingItemFormat", &[&name]));
                    continue;
                }
                Err(e) => {
                    errors.push(i18n.format("CannotReadFormat", &[&name, &e.to_string()]));
                    continue;
                }
            };
            let rep = is_reparse(&meta);
            let dir = meta.is_dir() || (rep && full.is_dir());
            if rep && (dir || !is_safe_file_reparse(&full)) {
                errors.push(i18n.format("UnsupportedReparseFormat", &[&name]));
                continue;
            }
            if dir && let Err(e) = validate_tree(&full, i18n, &is_safe_file_reparse) {
                errors.push(e);
                continue;
            }
            let (s, r) = (
                full_str.trim_end_matches(['\\', '/']),
                norm_root.trim_end_matches(['\\', '/']),
            );
            if !s.is_empty()
                && !r.is_empty()
                && (eq_ci(s, r) || is_strict_ancestor(s, r) || is_strict_ancestor(r, s))
            {
                errors.push(i18n.format("RecursiveImportFormat", &[&name]));
            }
        }
        DropValidationResult {
            is_valid: errors.is_empty(),
            errors,
        }
    }
    pub fn try_get_kind(path: &Path) -> Option<WidgetItemKind> {
        if path.is_dir() {
            return Some(WidgetItemKind::Folder);
        }
        let s = path.to_string_lossy();
        let ext = extract_extension(&s);
        if ext.eq_ignore_ascii_case(".lnk") {
            Some(WidgetItemKind::Shortcut)
        } else if ext.eq_ignore_ascii_case(".url") {
            Some(WidgetItemKind::InternetShortcut)
        } else if ext.eq_ignore_ascii_case(".tucknote") && path.is_file() {
            Some(WidgetItemKind::PortableNote)
        } else if ext.eq_ignore_ascii_case(".tucktodo") && path.is_file() {
            Some(WidgetItemKind::PortableTodo)
        } else if path.is_file() {
            Some(WidgetItemKind::File)
        } else {
            None
        }
    }
    pub fn is_executable_extension(path: &Path) -> bool {
        let s = path.to_string_lossy();
        let ext = extract_extension(&s);
        Self::INSTALLER_EXTENSIONS
            .split(", ")
            .chain([".com", ".scr"])
            .any(|e| ext.eq_ignore_ascii_case(e))
    }
    pub fn is_from_desktop(path: &Path, user_d: Option<&Path>, pub_d: Option<&Path>) -> bool {
        let norm = normalize_match_path(&path.to_string_lossy());
        let Some((parent, _)) = norm.rsplit_once('\\') else {
            return false;
        };
        [user_d, pub_d].into_iter().flatten().any(|d| {
            let nd = normalize_match_path(&d.to_string_lossy());
            !nd.is_empty() && eq_ci(parent, &nd)
        })
    }
}
fn validate_tree<F: Fn(&Path) -> bool>(root: &Path, i18n: &I18n, safe: &F) -> Result<(), String> {
    let err = |e: std::io::Error| {
        i18n.format(
            "DirectoryReadErrorFormat",
            &[&disp_name(root), &e.to_string()],
        )
    };
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(err)? {
            let p = entry.map_err(err)?.path();
            let m = fs::symlink_metadata(&p).map_err(err)?;
            let rep = is_reparse(&m);
            let is_dir = m.is_dir() || (rep && p.is_dir());
            if rep && (is_dir || !safe(&p)) {
                return Err(i18n.format("DirectoryReparseFormat", &[&disp_name(&p)]));
            }
            if is_dir {
                pending.push(p);
            }
        }
    }
    Ok(())
}
fn is_reparse(m: &fs::Metadata) -> bool {
    if m.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (m.file_attributes() & 0x0400) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}
fn disp_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}
