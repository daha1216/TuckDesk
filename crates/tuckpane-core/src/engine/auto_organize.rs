//! Pure rule-matching and dry-run planning engine for Auto-Organize Rules.

use crate::engine::drop_validator::DropValidator;
use crate::engine::update_match::{is_strict_ancestor, normalize_match_path, starts_with_ci};
use crate::models::{AutoOrganizeRule, AutoOrganizeSource};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;
pub_structs! {
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct AutoOrganizeCandidate {
        pub full_path: String, pub file_name: String, pub extension: String, pub source: AutoOrganizeSource,
        pub last_write_utc: DateTime<Utc>, pub is_directory: bool, pub is_reparse_point: bool, pub is_hidden_or_system: bool,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AutoOrganizeTarget { pub organizer_id: Uuid, pub organizer_name: String, pub target_directory: String, pub rules: Vec<AutoOrganizeRule> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AutoOrganizePlannedMove {
        pub source_path: String, pub target_organizer_id: Uuid, pub target_organizer_name: String,
        pub target_directory: String, pub creates_shortcut: bool,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AutoOrganizeUndoEntry { pub original_path: String, pub moved_path: String, pub created_shortcut_only: bool }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct AutoOrganizeUndoBatch { pub executed_at_utc: DateTime<Utc>, pub entries: Vec<AutoOrganizeUndoEntry> }
}
pub struct AutoOrganizeRules;
impl AutoOrganizeRules {
    pub fn parse_extensions(raw: Option<&str>) -> Vec<String> {
        let Some(text) = raw.filter(|t| !t.trim().is_empty()) else {
            return Vec::new();
        };
        let (mut seen, mut out) = (HashSet::new(), Vec::new());
        for tok in text
            .split([',', ';', ' ', '\t', '\r', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = if tok.starts_with('.') {
                tok.to_lowercase()
            } else {
                format!(".{}", tok.to_lowercase())
            };
            if norm.len() > 1 && !norm.contains(['*', '?']) && seen.insert(norm.clone()) {
                out.push(norm);
            }
        }
        out
    }
    pub fn parse_patterns(raw: Option<&str>) -> Vec<String> {
        let Some(text) = raw.filter(|t| !t.trim().is_empty()) else {
            return Vec::new();
        };
        let (mut seen, mut out) = (HashSet::new(), Vec::new());
        for tok in text
            .split([',', ';', '\r', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if seen.insert(tok.to_lowercase()) {
                out.push(tok.to_string());
            }
        }
        out
    }
    pub fn matches_wildcard(file_name: &str, pattern: &str) -> bool {
        if pattern.trim().is_empty() {
            return false;
        }
        let s: Vec<char> = file_name.chars().flat_map(char::to_lowercase).collect();
        let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
        let (mut si, mut pi, mut sp, mut ss) = (0, 0, None, 0);
        while si < s.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
                (si, pi) = (si + 1, pi + 1);
            } else if pi < p.len() && p[pi] == '*' {
                (sp, ss, pi) = (Some(pi), si, pi + 1);
            } else if let Some(star) = sp {
                (ss, pi) = (ss + 1, star + 1);
                si = ss;
            } else {
                return false;
            }
        }
        p[pi..].iter().all(|&c| c == '*')
    }
    pub fn matches_rule(
        rule: &AutoOrganizeRule,
        c: &AutoOrganizeCandidate,
        now_utc: DateTime<Utc>,
    ) -> bool {
        if !rule.enabled
            || c.is_directory
            || c.source != rule.source
            || c.is_reparse_point
            || c.is_hidden_or_system
            || c.file_name.starts_with("~$")
            || matches!(
                c.extension.to_ascii_lowercase().as_str(),
                ".tmp"
                    | ".crdownload"
                    | ".download"
                    | ".partial"
                    | ".part"
                    | ".opdownload"
                    | ".temp"
            )
            || c.file_name.eq_ignore_ascii_case("desktop.ini")
            || starts_with_ci(&c.file_name, ".glassfolder-staging-")
        {
            return false;
        }
        let min_days = rule.min_age_days.max(0);
        if min_days > 0
            && ((now_utc - c.last_write_utc).num_milliseconds() as f64 / 86_400_000.0)
                < min_days as f64
        {
            return false;
        }
        let ext_ok = Self::parse_extensions(Some(&rule.extensions))
            .iter()
            .any(|e| c.extension.eq_ignore_ascii_case(e));
        ext_ok
            || Self::parse_patterns(Some(&rule.name_patterns))
                .iter()
                .any(|p| Self::matches_wildcard(&c.file_name, p))
    }
    pub fn evaluate_plan(
        candidates: &[AutoOrganizeCandidate],
        targets: &[AutoOrganizeTarget],
        now_utc: DateTime<Utc>,
    ) -> Vec<AutoOrganizePlannedMove> {
        let (mut claimed, mut plan) = (HashSet::new(), Vec::new());
        for c in candidates {
            let full = normalize_match_path(&c.full_path);
            if full.is_empty() || !claimed.insert(full.to_lowercase()) {
                continue;
            }
            let src_dir = full
                .trim_end_matches(['\\', '/'])
                .rfind(['\\', '/'])
                .filter(|&i| i > 0)
                .map(|i| full[..i].trim_end_matches(['\\', '/']));
            let mut match_for_file = None;
            for t in targets {
                let norm_t = normalize_match_path(&t.target_directory);
                let skip = norm_t.is_empty()
                    || src_dir.is_some_and(|d| d.eq_ignore_ascii_case(&norm_t))
                    || (c.is_directory
                        && (full.eq_ignore_ascii_case(&norm_t)
                            || is_strict_ancestor(&full, &norm_t)));
                if !skip && t.rules.iter().any(|r| Self::matches_rule(r, c, now_utc)) {
                    if match_for_file.is_some() {
                        match_for_file = None;
                        break;
                    }
                    let creates_shortcut = c.source != AutoOrganizeSource::Desktop
                        || (!c.is_directory
                            && DropValidator::is_executable_extension(Path::new(&full)));
                    match_for_file = Some(AutoOrganizePlannedMove {
                        source_path: full.clone(),
                        target_organizer_id: t.organizer_id,
                        target_organizer_name: t.organizer_name.clone(),
                        target_directory: norm_t,
                        creates_shortcut,
                    });
                }
            }
            plan.extend(match_for_file);
        }
        plan
    }
    pub fn create_preset(preset_key: &str, source: AutoOrganizeSource) -> AutoOrganizeRule {
        let extensions = match preset_key {
            "documents" => ".pdf, .doc, .docx, .xls, .xlsx, .ppt, .pptx, .txt, .md",
            "images" => ".png, .jpg, .jpeg, .webp, .gif, .bmp, .svg",
            "media" => ".mp3, .wav, .flac, .m4a, .mp4, .mov, .mkv, .avi, .webm",
            "archives" => ".zip, .7z, .rar, .tar, .gz",
            "shortcuts" => ".lnk, .url",
            "installers" => DropValidator::INSTALLER_EXTENSIONS,
            _ => ".txt, .md",
        };
        AutoOrganizeRule {
            id: Uuid::new_v4(),
            enabled: true,
            source,
            extensions: extensions.into(),
            name_patterns: String::new(),
            min_age_days: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_installers_are_always_references() {
        let now = Utc::now();
        let target = AutoOrganizeTarget {
            organizer_id: Uuid::new_v4(),
            organizer_name: "Apps".into(),
            target_directory: r"C:\Apps".into(),
            rules: vec![AutoOrganizeRules::create_preset(
                "installers",
                AutoOrganizeSource::Desktop,
            )],
        };
        for ext in [
            ".exe",
            ".msi",
            ".MSIX",
            ".msixbundle",
            ".appx",
            ".appxbundle",
            ".msp",
        ] {
            let item = AutoOrganizeCandidate {
                full_path: format!(r"C:\Desktop\setup{ext}"),
                file_name: format!("setup{ext}"),
                extension: ext.into(),
                source: AutoOrganizeSource::Desktop,
                last_write_utc: now,
                ..Default::default()
            };
            let plan =
                AutoOrganizeRules::evaluate_plan(&[item], std::slice::from_ref(&target), now);
            assert!(
                matches!(plan.as_slice(), [x] if x.creates_shortcut),
                "{ext}"
            );
        }
    }

    #[test]
    fn wildcard_auto_rules_never_move_directories() {
        let mut rule = AutoOrganizeRules::create_preset("documents", AutoOrganizeSource::Desktop);
        rule.name_patterns = "*".into();
        let folder = AutoOrganizeCandidate {
            full_path: r"C:\desk\Family".into(),
            file_name: "Family".into(),
            source: rule.source,
            is_directory: true,
            ..Default::default()
        };
        assert!(!AutoOrganizeRules::matches_rule(&rule, &folder, Utc::now()));
    }

    #[test]
    fn ambiguous_matches_and_partial_downloads_stay_put() {
        let now = Utc::now();
        let candidate = AutoOrganizeCandidate {
            full_path: r"C:\desk\draft.pdf".into(),
            file_name: "draft.pdf".into(),
            extension: ".pdf".into(),
            source: AutoOrganizeSource::Desktop,
            last_write_utc: now,
            ..Default::default()
        };
        let target = |name: &str| AutoOrganizeTarget {
            organizer_id: Uuid::new_v4(),
            organizer_name: name.to_string(),
            target_directory: format!("C:\\targets\\{name}"),
            rules: vec![AutoOrganizeRules::create_preset(
                "documents",
                candidate.source,
            )],
        };
        let mut a = target("a");
        let b = target("b");
        assert!(
            AutoOrganizeRules::evaluate_plan(
                std::slice::from_ref(&candidate),
                &[a.clone(), b],
                now
            )
            .is_empty()
        );
        a.rules[0].source = AutoOrganizeSource::Downloads;
        let mut file = candidate;
        file.source = AutoOrganizeSource::Downloads;
        assert!(
            AutoOrganizeRules::evaluate_plan(
                std::slice::from_ref(&file),
                std::slice::from_ref(&a),
                now
            )[0]
            .creates_shortcut
        );
        a.rules[0].extensions = ".crdownload".into();
        file.extension = ".crdownload".into();
        file.file_name = "draft.pdf.crdownload".into();
        assert!(AutoOrganizeRules::evaluate_plan(&[file], &[a], now).is_empty());
    }
}
