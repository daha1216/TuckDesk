//! Multi-token, diacritic/fullwidth-normalized Spotlight & in-organizer search engine
//! with a zero-allocation pre-indexed `SearchIndex` (Bloom char-mask + contiguous arena).

use crate::models::WidgetItemKind;
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use uuid::Uuid;
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct OrganizerSearchEntry {
        pub organizer_id: Uuid, pub organizer_name: String, pub item_name: String,
        pub relative_name: String, pub full_path: String, pub kind: WidgetItemKind, pub note_id: Option<Uuid>,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct OrganizerSearchHit { pub entry: OrganizerSearchEntry, pub score: i32 }
    #[derive(Debug, Clone, Copy)]
    struct EntryMeta { off: [u32; 6], name_chars: u32 }
    /// Zero-allocation query engine backed by pre-folded UTF-8 arena and a 64-bit Bloom bitmask.
    #[derive(Debug, Clone)]
    pub struct SearchIndex { entries: Vec<OrganizerSearchEntry>, masks: Vec<u64>, meta: Vec<EntryMeta>, arena: String }
}
impl OrganizerSearchEntry {
    pub fn new(
        organizer_id: Uuid,
        organizer_name: impl Into<String>,
        item_name: impl Into<String>,
        relative_name: impl Into<String>,
        full_path: impl Into<String>,
        kind: WidgetItemKind,
    ) -> Self {
        Self {
            organizer_id,
            organizer_name: organizer_name.into(),
            item_name: item_name.into(),
            relative_name: relative_name.into(),
            full_path: full_path.into(),
            kind,
            note_id: None,
        }
    }
    pub fn with_note_id(mut self, note_id: Option<Uuid>) -> Self {
        self.note_id = note_id;
        self
    }
}
impl SearchIndex {
    pub fn build(entries: Vec<OrganizerSearchEntry>) -> Self {
        let cap: usize = entries
            .iter()
            .map(|e| e.item_name.len() + e.relative_name.len() + e.organizer_name.len() + 16)
            .sum();
        let (mut arena, mut masks, mut meta) = (
            String::with_capacity(cap),
            Vec::with_capacity(entries.len()),
            Vec::with_capacity(entries.len()),
        );
        for e in &entries {
            let off = push_folded_fields(
                &e.item_name,
                &e.relative_name,
                &e.organizer_name,
                &mut arena,
            );
            masks.push(str_mask(&arena[off[0] as usize..off[5] as usize]));
            meta.push(EntryMeta {
                off,
                name_chars: e.item_name.chars().count() as u32,
            });
        }
        Self {
            entries,
            masks,
            meta,
            arena,
        }
    }
    pub fn from_slice(entries: &[OrganizerSearchEntry]) -> Self {
        Self::build(entries.to_vec())
    }
    getters! {
        pub fn len(&self) -> usize = self.entries.len();
        pub fn is_empty(&self) -> bool = self.entries.is_empty();
        pub fn entries(&self) -> &[OrganizerSearchEntry] = &self.entries;
    }
    /// Zero-heap-allocation hot-path search when `out` has capacity (query <= 256 B / 16 tokens).
    pub fn search_into(
        &self,
        query: Option<&str>,
        max_results: usize,
        out: &mut Vec<(usize, i32)>,
    ) {
        out.clear();
        let limit = max_results.max(1);
        with_folded_tokens(query, |tokens, qmask| {
            if tokens.is_empty() {
                return sort_empty(&self.entries, limit, out);
            }
            let a = self.arena.as_str();
            for (idx, &mask) in self.masks.iter().enumerate() {
                if (mask & qmask) != qmask {
                    continue;
                }
                let s = score_tokens(tokens, slice_fields(a, self.meta[idx].off));
                if s > 0 {
                    out.push((idx, s));
                }
            }
            rank_and_truncate(&self.entries, Some(&self.meta), limit, out);
        });
    }
    pub fn search_indices(&self, query: Option<&str>, max_results: usize) -> Vec<(usize, i32)> {
        let mut out = Vec::with_capacity(max_results.clamp(1, 256));
        self.search_into(query, max_results, &mut out);
        out
    }
    pub fn search(&self, query: Option<&str>, max_results: usize) -> Vec<OrganizerSearchHit> {
        to_hits(&self.entries, self.search_indices(query, max_results))
    }
}
pub struct OrganizerSearch;
impl OrganizerSearch {
    pub const DEFAULT_MAX_RESULTS: usize = 50;
    pub fn search(
        entries: &[OrganizerSearchEntry],
        query: Option<&str>,
        max_results: usize,
    ) -> Vec<OrganizerSearchHit> {
        Self::filter_and_rank(entries, query, max_results)
    }
    pub fn filter_and_rank(
        entries: &[OrganizerSearchEntry],
        query: Option<&str>,
        max_results: usize,
    ) -> Vec<OrganizerSearchHit> {
        let (limit, mut ranked) = (max_results.max(1), Vec::new());
        with_folded_tokens(query, |tokens, qmask| {
            if tokens.is_empty() {
                return sort_empty(entries, limit, &mut ranked);
            }
            let mut scratch = String::with_capacity(128);
            for (idx, e) in entries.iter().enumerate() {
                let s = score_raw(
                    &e.item_name,
                    &e.relative_name,
                    &e.organizer_name,
                    tokens,
                    qmask,
                    &mut scratch,
                );
                if s > 0 {
                    ranked.push((idx, s));
                }
            }
            rank_and_truncate(entries, None, limit, &mut ranked);
        });
        to_hits(entries, ranked)
    }
    pub fn normalize_text(value: Option<&str>) -> String {
        let mut out = String::new();
        if let Some(raw) = value {
            out.reserve(raw.len());
            normalize_push(raw, &mut out);
        }
        out
    }
    pub fn tokenize(query: Option<&str>) -> Vec<String> {
        Self::normalize_text(query)
            .split_whitespace()
            .map(ToString::to_string)
            .collect()
    }
}
fn push_folded_fields(name: &str, rel: &str, org: &str, buf: &mut String) -> [u32; 6] {
    let o0 = buf.len() as u32;
    normalize_push(name, buf);
    let o1 = buf.len() as u32;
    normalize_push(rel, buf);
    let o2 = buf.len() as u32;
    normalize_push(extract_extension(rel), buf);
    let o3 = buf.len() as u32;
    normalize_push(org, buf);
    let o4 = buf.len() as u32;
    acronym_push(name, buf);
    [o0, o1, o2, o3, o4, buf.len() as u32]
}
#[inline]
fn slice_fields(buf: &str, o: [u32; 6]) -> [&str; 5] {
    let s = |a: u32, b: u32| &buf[a as usize..b as usize];
    [
        s(o[0], o[1]),
        s(o[1], o[2]),
        s(o[2], o[3]),
        s(o[3], o[4]),
        s(o[4], o[5]),
    ]
}
fn score_raw(
    name: &str,
    rel: &str,
    org: &str,
    tokens: &[&str],
    qmask: u64,
    scratch: &mut String,
) -> i32 {
    scratch.clear();
    let off = push_folded_fields(name, rel, org, scratch);
    if (str_mask(scratch) & qmask) != qmask {
        0
    } else {
        score_tokens(tokens, slice_fields(scratch, off))
    }
}
fn to_hits(entries: &[OrganizerSearchEntry], ranked: Vec<(usize, i32)>) -> Vec<OrganizerSearchHit> {
    ranked
        .into_iter()
        .map(|(i, score)| OrganizerSearchHit {
            entry: entries[i].clone(),
            score,
        })
        .collect()
}
fn sort_empty(entries: &[OrganizerSearchEntry], limit: usize, out: &mut Vec<(usize, i32)>) {
    out.extend((0..entries.len()).map(|i| (i, 0)));
    out.sort_by(|&(a, _), &(b, _)| {
        cmp_ci(&entries[a].organizer_name, &entries[b].organizer_name)
            .then_with(|| cmp_ci(&entries[a].item_name, &entries[b].item_name))
    });
    out.truncate(limit);
}
fn rank_and_truncate(
    entries: &[OrganizerSearchEntry],
    meta: Option<&[EntryMeta]>,
    limit: usize,
    out: &mut Vec<(usize, i32)>,
) {
    let nlen = |i: usize| {
        meta.map_or_else(
            || entries[i].item_name.chars().count(),
            |m| m[i].name_chars as usize,
        )
    };
    out.sort_by(|&(ai, asc), &(bi, bsc)| {
        bsc.cmp(&asc)
            .then_with(|| nlen(ai).cmp(&nlen(bi)))
            .then_with(|| cmp_ci(&entries[ai].item_name, &entries[bi].item_name))
            .then_with(|| cmp_ci(&entries[ai].organizer_name, &entries[bi].organizer_name))
    });
    out.truncate(limit);
}
fn with_folded_tokens<F: FnOnce(&[&str], u64)>(query: Option<&str>, f: F) {
    let Some(trimmed) = query.map(str::trim).filter(|s| !s.is_empty()) else {
        return f(&[], 0);
    };
    if trimmed.is_ascii() && trimmed.len() <= 256 {
        let mut buf = [0u8; 256];
        for (d, b) in buf.iter_mut().zip(trimmed.bytes()) {
            *d = b.to_ascii_lowercase();
        }
        if let Ok(folded) = std::str::from_utf8(&buf[..trimmed.len()]) {
            let (mut toks, mut n) = ([""; 16], 0usize);
            if folded.split_whitespace().all(|t| {
                if n < 16 {
                    toks[n] = t;
                    n += 1;
                    true
                } else {
                    false
                }
            }) {
                return f(&toks[..n], tokens_mask(&toks[..n]));
            }
        }
    }
    let mut folded = String::with_capacity(trimmed.len());
    normalize_push(trimmed, &mut folded);
    let toks: Vec<&str> = folded.split_whitespace().collect();
    f(&toks, tokens_mask(&toks));
}
#[inline]
fn char_bit(ch: char) -> u64 {
    let b = ch as u32;
    let bit = match b {
        97..=122 => b - 97,
        48..=57 => 26 + b - 48,
        0..=127 => 36 + (b % 14),
        _ => 50 + ((b.wrapping_mul(0x9E37_79B9) >> 28) % 14),
    };
    1u64 << bit
}
#[inline]
fn str_mask(s: &str) -> u64 {
    if s.is_ascii() {
        s.bytes().fold(0, |m, b| m | char_bit(b as char))
    } else {
        s.chars().fold(0, |m, c| m | char_bit(c))
    }
}
fn tokens_mask(toks: &[&str]) -> u64 {
    toks.iter()
        .flat_map(|t| t.chars())
        .filter(|&c| c != '.')
        .fold(0, |m, c| m | char_bit(c))
}
fn normalize_push(raw: &str, out: &mut String) {
    let t = raw.trim();
    if t.is_empty() {
        return;
    }
    if t.is_ascii() {
        return out.extend(t.bytes().map(|b| b.to_ascii_lowercase() as char));
    }
    let st = out.len();
    for ch in t.nfkd().filter(|&c| !is_combining_mark(c)) {
        out.extend(ch.to_lowercase());
    }
    out.truncate(st + out[st..].trim_end().len());
    let lead = out[st..].len() - out[st..].trim_start().len();
    if lead > 0 {
        out.drain(st..st + lead);
    }
}
fn acronym_push(raw: &str, out: &mut String) {
    if raw.trim().is_empty() {
        return;
    }
    let (mut sw, mut prev) = (true, '\0');
    let mut step = |ch: char| {
        if is_sep(ch) {
            sw = true;
        } else if sw || (ch.is_uppercase() && prev.is_lowercase()) {
            out.extend(ch.to_lowercase());
            sw = false;
        }
        prev = ch;
    };
    if raw.is_ascii() {
        raw.bytes().for_each(|b| step(b as char));
    } else {
        raw.nfkd().filter(|&c| !is_combining_mark(c)).for_each(step);
    }
}
fn score_tokens(tokens: &[&str], [name, rel, ext, org, acr]: [&str; 5]) -> i32 {
    let mut total = 0;
    for &tok in tokens {
        let bare = tok.trim_start_matches('.');
        let s = if name == tok || rel == tok {
            1000
        } else if name.starts_with(tok) || rel.starts_with(tok) {
            800
        } else if word_boundary_match(name, tok) {
            600
        } else if let Some(i) = name.find(tok) {
            (450 - char_idx(name, i)).max(350)
        } else if let Some(i) = rel.find(tok) {
            (400 - char_idx(rel, i)).max(300)
        } else if char_len(tok) >= 2 && acr.starts_with(tok) {
            280
        } else if char_len(tok) >= 2 && acr.contains(tok) {
            240
        } else if !ext.is_empty()
            && !bare.is_empty()
            && (ext == tok || ext.trim_start_matches('.') == bare)
        {
            200
        } else if !org.is_empty() && org == tok {
            160
        } else if !org.is_empty() && org.starts_with(tok) {
            130
        } else if !org.is_empty() && org.contains(tok) {
            100
        } else {
            return 0;
        };
        total += s;
    }
    total
}
#[inline]
fn char_idx(s: &str, bi: usize) -> i32 {
    if s.is_ascii() {
        bi as i32
    } else {
        s[..bi].chars().count() as i32
    }
}
#[inline]
fn char_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().count()
    }
}
fn word_boundary_match(text: &str, tok: &str) -> bool {
    if text.is_empty() || tok.is_empty() {
        return false;
    }
    let mut off = 0;
    while let Some(rel) = text[off..].find(tok) {
        let abs = off + rel;
        if abs == 0 || text[..abs].chars().next_back().is_some_and(is_sep) {
            return true;
        }
        match text[abs..].chars().next() {
            Some(ch) => off = abs + ch.len_utf8(),
            None => break,
        }
    }
    false
}
#[inline]
fn is_sep(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '-' | '_' | '.' | '/' | '\\' | '(' | ')' | '[' | ']' | '+' | ':'
        )
}
pub(crate) fn extract_extension(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match file.rfind('.') {
        Some(i) if i + 1 < file.len() => &file[i..],
        _ => "",
    }
}
pub(crate) fn cmp_ci(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (x, y) in a.bytes().zip(b.bytes()) {
            let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len()).then_with(|| a.cmp(b));
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
        .then_with(|| a.cmp(b))
}
