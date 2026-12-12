//! Deterministic 5-way organizer item sorting with a zero-allocation natural logical
//! comparator matching Windows `StrCmpLogicalW`.

use crate::models::{OrganizerSortCriterion, WidgetItemKind};
use chrono::{DateTime, Utc};
use std::cmp::Ordering;
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SortableItemMetadata {
        pub relative_name: String, pub display_name: String, pub kind: WidgetItemKind,
        pub extension: String, pub last_write_utc: DateTime<Utc>, pub size_bytes: i64,
    }
}
impl SortableItemMetadata {
    pub fn new(
        relative_name: impl Into<String>,
        display_name: impl Into<String>,
        kind: WidgetItemKind,
        extension: impl Into<String>,
        last_write_utc: DateTime<Utc>,
        size_bytes: i64,
    ) -> Self {
        Self {
            relative_name: relative_name.into(),
            display_name: display_name.into(),
            kind,
            extension: extension.into(),
            last_write_utc,
            size_bytes,
        }
    }
}
pub struct OrganizerSortOrder;
impl OrganizerSortOrder {
    pub fn sort(items: &[SortableItemMetadata], criterion: OrganizerSortCriterion) -> Vec<String> {
        Self::sort_with_comparator(items, criterion, natural_cmp_logical)
    }
    pub fn sort_with_comparator<F: FnMut(&str, &str) -> Ordering>(
        items: &[SortableItemMetadata],
        criterion: OrganizerSortCriterion,
        mut name_cmp: F,
    ) -> Vec<String> {
        use OrganizerSortCriterion as C;
        let mut indices: Vec<usize> = (0..items.len()).collect();
        indices.sort_by(|&ai, &bi| {
            let (a, b) = (&items[ai], &items[bi]);
            let (ca, cb) = (
                u8::from(!Self::is_container_kind(a.kind)),
                u8::from(!Self::is_container_kind(b.kind)),
            );
            let primary = match criterion {
                C::NameAscending => ca.cmp(&cb),
                C::NameDescending => ca
                    .cmp(&cb)
                    .then_with(|| name_cmp(&b.display_name, &a.display_name))
                    .then_with(|| cmp_ordinal_ignore_case(&b.relative_name, &a.relative_name)),
                C::TypeAscending => Self::kind_bucket(a.kind)
                    .cmp(&Self::kind_bucket(b.kind))
                    .then_with(|| cmp_ordinal_ignore_case(&a.extension, &b.extension)),
                C::DateModifiedDescending => b.last_write_utc.cmp(&a.last_write_utc),
                C::SizeDescending => cb.cmp(&ca).then_with(|| b.size_bytes.cmp(&a.size_bytes)),
            };
            if criterion == C::NameDescending {
                primary
            } else {
                primary
                    .then_with(|| name_cmp(&a.display_name, &b.display_name))
                    .then_with(|| cmp_ordinal_ignore_case(&a.relative_name, &b.relative_name))
            }
        });
        indices
            .into_iter()
            .map(|i| items[i].relative_name.clone())
            .collect()
    }
    pub fn is_container_kind(kind: WidgetItemKind) -> bool {
        matches!(kind, WidgetItemKind::Organizer | WidgetItemKind::Folder)
    }
    pub fn kind_bucket(kind: WidgetItemKind) -> u8 {
        match kind {
            WidgetItemKind::Organizer => 0,
            WidgetItemKind::Folder => 1,
            WidgetItemKind::PortableNote | WidgetItemKind::Note => 2,
            WidgetItemKind::PortableTodo => 3,
            WidgetItemKind::Shortcut => 4,
            WidgetItemKind::InternetShortcut => 5,
            WidgetItemKind::File => 6,
        }
    }
}
/// Zero-allocation natural logical string comparison matching Windows `StrCmpLogicalW`.
pub fn natural_cmp_logical(a: &str, b: &str) -> Ordering {
    let (ab, bb, mut ia, mut ib, mut tie) =
        (a.as_bytes(), b.as_bytes(), 0usize, 0usize, Ordering::Equal);
    while ia < ab.len() && ib < bb.len() {
        let (ba, bc) = (ab[ia], bb[ib]);
        if ba.is_ascii_digit() && bc.is_ascii_digit() {
            let (sa, sb) = (ia, ib);
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let (mut za, mut zb) = (sa, sb);
            while za < ia && ab[za] == b'0' {
                za += 1;
            }
            while zb < ib && bb[zb] == b'0' {
                zb += 1;
            }
            let ord = (ia - za)
                .cmp(&(ib - zb))
                .then_with(|| ab[za..ia].cmp(&bb[zb..ib]));
            if ord != Ordering::Equal {
                return ord;
            }
            if tie == Ordering::Equal && (ia - sa) != (ib - sb) {
                tie = (ib - sb).cmp(&(ia - sa));
            }
        } else if ba < 0x80 && bc < 0x80 {
            (ia, ib) = (ia + 1, ib + 1);
            let ord = ba.to_ascii_lowercase().cmp(&bc.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let (Some(ca), Some(cb)) = (a[ia..].chars().next(), b[ib..].chars().next()) else {
                break;
            };
            (ia, ib) = (ia + ca.len_utf8(), ib + cb.len_utf8());
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
    }
    match (ia < ab.len(), ib < bb.len()) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        _ => tie,
    }
}
fn cmp_ordinal_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (x, y) in a.bytes().zip(b.bytes()) {
            let ord = x.to_ascii_uppercase().cmp(&y.to_ascii_uppercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }
    a.chars()
        .flat_map(char::to_uppercase)
        .cmp(b.chars().flat_map(char::to_uppercase))
}
