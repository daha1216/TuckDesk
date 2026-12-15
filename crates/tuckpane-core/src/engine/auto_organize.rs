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
    pub struct AutoOrganizeTarget { pub organizer_id: Uuid, pub organizer_name: String, pub target_directory: String, pub rules: Vec<AutoOrganizeRule>,
        /// None preserves the legacy desktop-move / external-link defaults.
        pub move_originals: Option<bool>,
    }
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
#[derive(Default)]
pub struct AutoOrganizePlan {
    pub items: Vec<AutoOrganizePlannedMove>,
    pub conflicts: usize,
}

pub struct AutoOrganizeRules;
impl AutoOrganizeRules {
    pub fn parse_extensions(raw: Option<&str>) -> Vec<String> {
        let Some(text) = raw.filter(|t| !t.trim().is_empty()) else {
            return Vec::new();
        };
        let (mut seen, mut out) = (HashSet::new(), Vec::new());
        for tok in text
            .split([',', ';', ' ', '\t', '\r', '\n', '，', '；', '、'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let tok = if tok.starts_with("*.") {
                &tok[1..]
            } else {
                tok
            };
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
            .split([',', ';', '\r', '\n', '，', '；', '、'])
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
        Self::matches_filters(
            rule,
            c,
            now_utc,
            &Self::parse_extensions(Some(&rule.extensions)),
            &Self::parse_patterns(Some(&rule.name_patterns)),
        )
    }
    fn matches_filters(
        rule: &AutoOrganizeRule,
        c: &AutoOrganizeCandidate,
        now_utc: DateTime<Utc>,
        exts: &[String],
        patterns: &[String],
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
            || starts_with_ci(&c.file_name, ".tuckdesk-")
            || c.file_name.eq_ignore_ascii_case("thumbs.db")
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
        let ext_ok = exts.iter().any(|e| c.extension.eq_ignore_ascii_case(e));
        ext_ok
            || patterns
                .iter()
                .any(|p| Self::matches_wildcard(&c.file_name, p))
    }
    pub fn evaluate_plan(
        candidates: &[AutoOrganizeCandidate],
        targets: &[AutoOrganizeTarget],
        now_utc: DateTime<Utc>,
    ) -> Vec<AutoOrganizePlannedMove> {
        Self::evaluate_detailed(candidates, targets, now_utc).items
    }
    pub fn evaluate_detailed(
        candidates: &[AutoOrganizeCandidate],
        targets: &[AutoOrganizeTarget],
        now_utc: DateTime<Utc>,
    ) -> AutoOrganizePlan {
        // Parse each rule once per directory scan, not once per file.
        let filters: Vec<_> = targets
            .iter()
            .map(|t| {
                let rules: Vec<_> = t
                    .rules
                    .iter()
                    .filter(|r| r.enabled)
                    .map(|r| {
                        (
                            r,
                            Self::parse_extensions(Some(&r.extensions)),
                            Self::parse_patterns(Some(&r.name_patterns)),
                        )
                    })
                    .collect();
                (t, normalize_match_path(&t.target_directory), rules)
            })
            .collect();
        let (mut claimed, mut plan) = (HashSet::new(), AutoOrganizePlan::default());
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
            for (t, norm_t, rules) in &filters {
                let skip = norm_t.is_empty()
                    || src_dir.is_some_and(|d| d.eq_ignore_ascii_case(norm_t))
                    || (c.is_directory
                        && (full.eq_ignore_ascii_case(norm_t)
                            || is_strict_ancestor(&full, norm_t)));
                if !skip
                    && rules.iter().any(|(r, extensions, patterns)| {
                        Self::matches_filters(r, c, now_utc, extensions, patterns)
                    })
                {
                    if match_for_file.is_some() {
                        plan.conflicts += 1;
                        match_for_file = None;
                        break;
                    }
                    let move_originals = t
                        .move_originals
                        .unwrap_or(c.source == AutoOrganizeSource::Desktop);
                    let creates_shortcut =
                        !move_originals || DropValidator::is_executable_extension(Path::new(&full));
                    match_for_file = Some(AutoOrganizePlannedMove {
                        source_path: full.clone(),
                        target_organizer_id: t.organizer_id,
                        target_organizer_name: t.organizer_name.clone(),
                        target_directory: norm_t.clone(),
                        creates_shortcut,
                    });
                }
            }
            plan.items.extend(match_for_file);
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
            move_originals: None,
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
    fn action_is_per_target_and_installers_stay_in_place_for_every_source() {
        let now = Utc::now();
        for source in [AutoOrganizeSource::Desktop, AutoOrganizeSource::Downloads] {
            for policy in [None, Some(true), Some(false)] {
                let rule = AutoOrganizeRule {
                    source,
                    name_patterns: "*".into(),
                    ..Default::default()
                };
                let target = AutoOrganizeTarget {
                    organizer_id: Uuid::new_v4(),
                    organizer_name: "Work".into(),
                    target_directory: r"C:\Work".into(),
                    move_originals: policy,
                    rules: vec![rule],
                };
                let items: Vec<_> = [
                    "note.pdf",
                    "a.EXE",
                    "b.msi",
                    "c.msixbundle",
                    "d.appinstaller",
                ]
                .map(|name| AutoOrganizeCandidate {
                    full_path: format!(r"C:\Source\{name}"),
                    file_name: name.into(),
                    source,
                    last_write_utc: now,
                    ..Default::default()
                })
                .into();
                let plan = AutoOrganizeRules::evaluate_plan(&items, &[target], now);
                assert_eq!(plan.len(), items.len());
                assert_eq!(
                    plan[0].creates_shortcut,
                    !policy.unwrap_or(source == AutoOrganizeSource::Desktop)
                );
                assert!(plan[1..].iter().all(|p| p.creates_shortcut));
            }
        }
    }

    #[test]
    fn filters_accept_chinese_punctuation_and_observe_exact_age_cutoff() {
        let mut rule = AutoOrganizeRule {
            extensions: "*.PDF，pdf；.Docx、xlsx".into(),
            name_patterns: "发票??.png，Screenshot*；发票??.png".into(),
            min_age_days: 1,
            ..Default::default()
        };
        let now = Utc::now();
        let mut c = AutoOrganizeCandidate {
            file_name: "发票甲乙.png".into(),
            extension: ".png".into(),
            last_write_utc: now - chrono::Duration::days(1),
            ..Default::default()
        };
        assert_eq!(
            AutoOrganizeRules::parse_extensions(Some(&rule.extensions)),
            [".pdf", ".docx", ".xlsx"]
        );
        assert!(AutoOrganizeRules::matches_rule(&rule, &c, now));
        c.file_name = "发票甲.png".into();
        assert!(!AutoOrganizeRules::matches_rule(&rule, &c, now));
        c.extension = ".PDF".into();
        assert!(AutoOrganizeRules::matches_rule(&rule, &c, now));
        c.last_write_utc += chrono::Duration::milliseconds(1);
        assert!(!AutoOrganizeRules::matches_rule(&rule, &c, now));
        rule.min_age_days = 0;
        rule.enabled = false;
        assert!(!AutoOrganizeRules::matches_rule(&rule, &c, now));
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
            move_originals: None,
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
