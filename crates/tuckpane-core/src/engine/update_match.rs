//! Pure 7-level desktop application update matching and registry path-rewriting rules.

use crate::engine::search::extract_extension;
use crate::models::DesktopOriginRecord;
use std::collections::HashSet;
use uuid::Uuid;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum DesktopUpdateMatchKind {
    ShortcutExactName = 0,
    ShortcutSameTarget = 1,
    ShortcutVersionedTarget = 2,
    ShortcutSameUrl = 3,
    DirectoryOverlap = 4,
    DirectoryLedgerTracked = 5,
    TrackedFileUpdate = 6,
}
pub_structs! {
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct DesktopItemSnapshot {
        pub full_path: String, pub name: String, pub extension: String, pub is_directory: bool,
        pub is_public_desktop: bool, pub is_hidden_or_system: bool, pub is_reparse_point: bool,
        pub normalized_target_path: Option<String>, pub normalized_arguments: Option<String>,
        pub url_target: Option<String>, pub child_entry_names: Vec<String>, pub contains_app_artifacts: bool,
    }
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct OrganizerItemSnapshot {
        pub organizer_id: Uuid, pub organizer_name: String, pub storage_directory: String,
        pub relative_name: String, pub full_path: String, pub extension: String, pub is_directory: bool,
        pub normalized_target_path: Option<String>, pub normalized_arguments: Option<String>,
        pub url_target: Option<String>, pub child_entry_names: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DesktopUpdateMatch {
        pub desktop_item: DesktopItemSnapshot, pub target_organizer_id: Uuid, pub target_organizer_name: String,
        pub target_storage_directory: String, pub target_relative_name: String, pub target_full_path: String,
        pub kind: DesktopUpdateMatchKind, pub confidence: i32, pub rename_target_to_desktop_name: bool,
    }
}
const IGNORED_EXACT: &[&str] = &["desktop.ini", "thumbs.db", "tuckpane.lnk"];
const IGNORED_EXTS: &[&str] = &[
    ".tmp",
    ".temp",
    ".crdownload",
    ".part",
    ".partial",
    ".download",
    ".opdownload",
    ".bak",
];
const SHELL_LAUNCHERS: &[&str] = &[
    "explorer.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    "rundll32.exe",
    "conhost.exe",
    "wt.exe",
    "msiexec.exe",
    "javaw.exe",
    "java.exe",
    "python.exe",
    "pythonw.exe",
    "node.exe",
    "dotnet.exe",
];
const EXEC_EXTS: &[&str] = &[
    ".exe", ".msi", ".msix", ".bat", ".cmd", ".ps1", ".com", ".dll",
];
const PROFILE_FLAGS: &[&str] = &[
    "--profile-directory",
    "--user-data-dir",
    "--app-id",
    "--app",
    "-p",
];
pub fn normalize_match_path(path: &str) -> String {
    let t = path.trim().trim_matches('"').trim();
    if t.is_empty() {
        return String::new();
    }
    let mut u = t.replace('/', "\\");
    if let Some(rest) = u.strip_prefix("\\\\?\\") {
        u = match rest.get(..4).filter(|p| p.eq_ignore_ascii_case("UNC\\")) {
            Some(_) => format!("\\\\{}", &rest[4..]),
            None => rest.to_string(),
        };
    }
    let has_abs_drv = u.len() >= 3
        && u.as_bytes()[0].is_ascii_alphabetic()
        && u.as_bytes()[1] == b':'
        && u.as_bytes()[2] == b'\\';
    let is_bare_drv =
        u.len() == 2 && u.as_bytes()[0].is_ascii_alphabetic() && u.as_bytes()[1] == b':';
    let (prefix, rest) = if u.starts_with("\\\\") {
        let s = u.trim_start_matches('\\');
        let mut p = s.splitn(3, '\\');
        match (p.next(), p.next()) {
            (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => {
                (format!("\\\\{a}\\{b}"), p.next().unwrap_or(""))
            }
            _ => ("\\\\".into(), s),
        }
    } else if has_abs_drv || is_bare_drv {
        (u[..2].into(), u[2..].trim_start_matches('\\'))
    } else {
        (String::new(), u.as_str())
    };
    let mut stack = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    let out = match (prefix.is_empty(), stack.is_empty()) {
        (false, true) => prefix,
        (false, false) => format!("{prefix}\\{}", stack.join("\\")),
        (true, _) => stack.join("\\"),
    };
    out.trim_end_matches(['\\', '/']).into()
}
pub struct DesktopUpdateMatchRules;
impl DesktopUpdateMatchRules {
    pub fn is_ignored_desktop_name(name: Option<&str>) -> bool {
        let Some(t) = name.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        IGNORED_EXACT.iter().any(|x| t.eq_ignore_ascii_case(x))
            || t.starts_with("~$")
            || starts_with_ci(t, ".glassfolder-staging-")
            || starts_with_ci(t, ".tuckpane-merge-staging-")
            || IGNORED_EXTS
                .iter()
                .any(|e| extract_extension(t).eq_ignore_ascii_case(e))
    }
    pub fn is_shortcut_extension(ext: Option<&str>) -> bool {
        matches!(ext, Some(e) if e.eq_ignore_ascii_case(".lnk") || e.eq_ignore_ascii_case(".url"))
    }
    pub fn is_generic_shell_launcher(path: Option<&str>) -> bool {
        let Some(t) = path
            .map(|s| s.trim().trim_end_matches(['\\', '/']))
            .filter(|s| !s.is_empty())
        else {
            return true;
        };
        let f = t.rsplit(['\\', '/']).next().unwrap_or("");
        f.is_empty() || SHELL_LAUNCHERS.iter().any(|l| f.eq_ignore_ascii_case(l))
    }
    pub fn normalize_path(path: Option<&str>) -> String {
        path.map(normalize_match_path).unwrap_or_default()
    }
    pub fn build_versioned_executable_key(path: Option<&str>) -> Option<String> {
        let target =
            path.filter(|t| !t.trim().is_empty() && !Self::is_generic_shell_launcher(Some(t)))?;
        let norm = normalize_match_path(target);
        let (dir, exe) = norm.rsplit_once('\\')?;
        if exe.len() < 4 || !exe.as_bytes()[exe.len() - 4..].eq_ignore_ascii_case(b".exe") {
            return None;
        }
        let mut parts: Vec<&str> = dir.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() < 2 {
            return None;
        }
        let mut hit = false;
        for p in parts.iter_mut().skip(1).filter(|p| is_version_segment(p)) {
            *p = "<ver>";
            hit = true;
        }
        hit.then(|| format!("{}|{}", parts.join("\\"), exe.to_lowercase()))
    }
    pub fn has_conflicting_profile_arguments(a: Option<&str>, b: Option<&str>) -> bool {
        let (sa, sb) = (extract_profile_signature(a), extract_profile_signature(b));
        !(sa.is_empty() && sb.is_empty()) && !eq_ci(&sa, &sb)
    }
    pub fn find_best_match(
        c: &DesktopItemSnapshot,
        items: &[OrganizerItemSnapshot],
        ledger: &[DesktopOriginRecord],
    ) -> Option<DesktopUpdateMatch> {
        use DesktopUpdateMatchKind as K;
        if c.is_hidden_or_system
            || c.is_reparse_point
            || Self::is_ignored_desktop_name(Some(&c.name))
            || items.is_empty()
        {
            return None;
        }
        let cnorm = normalize_match_path(&c.full_path);
        if items
            .iter()
            .any(|i| eq_ci(&cnorm, &normalize_match_path(&i.storage_directory)))
        {
            return None;
        }
        let mut best: Option<DesktopUpdateMatch> = None;
        let mut consider = |item: &OrganizerItemSnapshot, kind, confidence| {
            let cand = DesktopUpdateMatch {
                desktop_item: c.clone(),
                target_organizer_id: item.organizer_id,
                target_organizer_name: item.organizer_name.clone(),
                target_storage_directory: item.storage_directory.clone(),
                target_relative_name: item.relative_name.clone(),
                target_full_path: item.full_path.clone(),
                kind,
                confidence,
                rename_target_to_desktop_name: false,
            };
            let tr = |m: &DesktopUpdateMatch| {
                has_ledger(
                    &m.desktop_item.full_path,
                    m.target_organizer_id,
                    &m.target_relative_name,
                    m.desktop_item.is_directory,
                    ledger,
                )
            };
            let take = match &best {
                None => true,
                Some(cur) if cand.confidence != cur.confidence => cand.confidence > cur.confidence,
                Some(cur) => tr(&cand) && !tr(cur),
            };
            if take {
                best = Some(cand);
            }
        };
        if c.is_directory {
            if c.is_public_desktop || c.child_entry_names.is_empty() {
                return None;
            }
            let kids: HashSet<String> = c
                .child_entry_names
                .iter()
                .map(|s| s.to_lowercase())
                .collect();
            for item in items
                .iter()
                .filter(|i| i.is_directory && eq_ci(&i.relative_name, &c.name))
            {
                let ov = item
                    .child_entry_names
                    .iter()
                    .any(|k| kids.contains(&k.to_lowercase()));
                let ld = has_ledger(
                    &c.full_path,
                    item.organizer_id,
                    &item.relative_name,
                    true,
                    ledger,
                );
                if ov {
                    consider(item, K::DirectoryOverlap, if ld { 99 } else { 95 });
                } else if ld && c.contains_app_artifacts {
                    consider(item, K::DirectoryLedgerTracked, 92);
                }
            }
        } else if Self::is_shortcut_extension(Some(&c.extension)) {
            let (ct, cu) = (
                Self::normalize_path(c.normalized_target_path.as_deref()),
                c.url_target.as_deref().unwrap_or("").trim(),
            );
            let cv = Self::build_versioned_executable_key(Some(&ct));
            for item in items
                .iter()
                .filter(|i| !i.is_directory && i.extension.eq_ignore_ascii_case(&c.extension))
            {
                let clash = || {
                    Self::has_conflicting_profile_arguments(
                        c.normalized_arguments.as_deref(),
                        item.normalized_arguments.as_deref(),
                    )
                };
                if eq_ci(&item.relative_name, &c.name) {
                    if !clash() {
                        consider(item, K::ShortcutExactName, 100);
                    }
                } else if c.extension.eq_ignore_ascii_case(".url") {
                    let iu = item.url_target.as_deref().unwrap_or("").trim();
                    if !cu.is_empty() && !iu.is_empty() && eq_ci(cu, iu) {
                        consider(item, K::ShortcutSameUrl, 94);
                    }
                } else {
                    let it = Self::normalize_path(item.normalized_target_path.as_deref());
                    if ct.is_empty()
                        || it.is_empty()
                        || Self::is_generic_shell_launcher(Some(&ct))
                        || Self::is_generic_shell_launcher(Some(&it))
                        || clash()
                    {
                        continue;
                    }
                    if eq_ci(&ct, &it) {
                        consider(item, K::ShortcutSameTarget, 95);
                    } else if cv.as_deref().is_some_and(|v| {
                        Self::build_versioned_executable_key(Some(&it))
                            .is_some_and(|iv| eq_ci(v, &iv))
                    }) {
                        consider(item, K::ShortcutVersionedTarget, 90);
                    }
                }
            }
        } else if EXEC_EXTS
            .iter()
            .any(|e| c.extension.eq_ignore_ascii_case(e))
        {
            for item in items
                .iter()
                .filter(|i| !i.is_directory && eq_ci(&i.relative_name, &c.name))
            {
                if has_ledger(
                    &c.full_path,
                    item.organizer_id,
                    &item.relative_name,
                    false,
                    ledger,
                ) {
                    consider(item, K::TrackedFileUpdate, 88);
                }
            }
        }
        best
    }
}
fn has_ledger(dp: &str, oid: Uuid, rel: &str, dir: bool, ledger: &[DesktopOriginRecord]) -> bool {
    let n = normalize_match_path(dp);
    ledger.iter().any(|e| {
        e.organizer_id == oid
            && e.is_directory == dir
            && (eq_ci(&normalize_match_path(&e.original_desktop_path), &n)
                || eq_ci(&e.relative_name, rel))
    })
}
fn is_version_segment(seg: &str) -> bool {
    if !seg.is_ascii() {
        return false;
    }
    let b = seg.as_bytes();
    let mut i = if b.len() >= 3 && b[..3].eq_ignore_ascii_case(b"app") {
        3 + usize::from(matches!(b.get(3), Some(b'-' | b'_')))
    } else {
        usize::from(b.first().is_some_and(|c| c.eq_ignore_ascii_case(&b'v')))
    };
    let mut g = 0;
    loop {
        let st = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == st {
            return false;
        }
        g += 1;
        if g < 4 && b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            continue;
        }
        break;
    }
    let tail_ok = |s: &[u8]| {
        !s.is_empty()
            && s.iter()
                .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    };
    g >= 2 && (i == b.len() || (matches!(b[i], b'-' | b'_' | b'+') && tail_ok(&b[i + 1..])))
}
fn extract_profile_signature(args: Option<&str>) -> String {
    let Some(raw) = args.filter(|s| !s.trim().is_empty()) else {
        return String::new();
    };
    let (b, mut i, mut toks) = (raw.as_bytes(), 0usize, Vec::new());
    while i < b.len() {
        let flag_end = raw
            .is_char_boundary(i)
            .then(|| {
                PROFILE_FLAGS.iter().find_map(|f| {
                    raw.get(i..i + f.len())
                        .filter(|s| s.eq_ignore_ascii_case(f))
                        .map(|_| i + f.len())
                })
            })
            .flatten();
        let Some(mut j) = flag_end else {
            i += 1;
            continue;
        };
        let j0 = j;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut sep = j > j0;
        if b.get(j) == Some(&b'=') {
            (sep, j) = (true, j + 1);
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
        }
        if !sep || j >= b.len() {
            i += 1;
            continue;
        }
        let end = if b[j] == b'"' {
            ((j + 1)..b.len())
                .find(|&k| b[k] == b'"')
                .filter(|&k| k > j + 1)
                .map(|k| k + 1)
        } else {
            let k = (j..b.len())
                .find(|&k| b[k].is_ascii_whitespace())
                .unwrap_or(b.len());
            (k > j).then_some(k)
        };
        if let Some(e) = end {
            toks.push(raw[i..e].trim().to_string());
            i = e;
        } else {
            i += 1;
        }
    }
    toks.sort_by_key(|a| a.to_lowercase());
    toks.join("|")
}
pub(crate) fn eq_ci(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    }
}
pub(crate) fn starts_with_ci(hay: &str, prefix: &str) -> bool {
    hay.get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
}
pub(crate) fn is_strict_ancestor(anc: &str, child: &str) -> bool {
    let (a, c) = (
        anc.trim_end_matches(['\\', '/']),
        child.trim_end_matches(['\\', '/']),
    );
    if a.is_empty() || c.is_empty() {
        return false;
    }
    let a_unc = a.starts_with("\\\\") || a.starts_with("//");
    let c_unc = c.starts_with("\\\\") || c.starts_with("//");
    let a_root = a.starts_with(['\\', '/']);
    let c_root = c.starts_with(['\\', '/']);
    if a_unc != c_unc || a_root != c_root {
        return false;
    }
    if a.is_ascii() && c.is_ascii() {
        let a_norm = a.as_bytes();
        let c_norm = c.as_bytes();
        if c_norm.len() <= a_norm.len() || !matches!(c_norm[a_norm.len()], b'\\' | b'/') {
            return false;
        }
        return a_norm.iter().zip(c_norm.iter()).all(|(&x, &y)| {
            (matches!(x, b'\\' | b'/') && matches!(y, b'\\' | b'/')) || x.eq_ignore_ascii_case(&y)
        });
    }
    let mut ai = a.split(['\\', '/']).filter(|s| !s.is_empty());
    let mut ci = c.split(['\\', '/']).filter(|s| !s.is_empty());
    loop {
        match (ai.next(), ci.next()) {
            (Some(asg), Some(csg)) => {
                if !eq_ci(asg, csg) {
                    return false;
                }
            }
            (None, Some(_)) => return true,
            _ => return false,
        }
    }
}
