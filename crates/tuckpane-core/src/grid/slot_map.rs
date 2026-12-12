//! Sparse free-placement grid slot mapping backed by a 64-bit hardware-scanned `SlotBitboard`.

use crate::layout::PointDip;
use std::collections::{BTreeMap, HashMap, HashSet};
/// Compact `Vec<u64>` bitboard (64 slots/word) with `O(1)` hardware `trailing_zeros`/`leading_zeros`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotBitboard {
    words: Vec<u64>,
}
impl SlotBitboard {
    pub fn with_capacity(max_slot_exclusive: usize) -> Self {
        Self {
            words: vec![0u64; max_slot_exclusive.div_ceil(64)],
        }
    }
    pub fn from_slots(slots: &[i32]) -> Self {
        let cap = slots.iter().copied().filter(|&s| s >= 0).max().unwrap_or(0) as usize + 1;
        let mut bb = Self::with_capacity(cap);
        for &s in slots.iter().filter(|&&s| s >= 0) {
            bb.set(s as usize);
        }
        bb
    }
    #[inline]
    pub fn set(&mut self, slot: usize) {
        let w = slot >> 6;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1u64 << (slot & 63);
    }
    #[inline]
    pub fn clear(&mut self, slot: usize) {
        if let Some(w) = self.words.get_mut(slot >> 6) {
            *w &= !(1u64 << (slot & 63));
        }
    }
    #[inline]
    pub fn contains(&self, slot: usize) -> bool {
        self.words
            .get(slot >> 6)
            .is_some_and(|w| (w & (1u64 << (slot & 63))) != 0)
    }
    #[inline]
    pub fn insert(&mut self, slot: usize) -> bool {
        let w = slot >> 6;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        let bit = 1u64 << (slot & 63);
        let free = (self.words[w] & bit) == 0;
        self.words[w] |= bit;
        free
    }
    pub fn first_free_from(&self, start: usize, limit: usize) -> Option<usize> {
        if start >= limit {
            return None;
        }
        let (mut w, end_w, mut mask) = (start >> 6, limit.div_ceil(64), u64::MAX << (start & 63));
        while w < end_w {
            let free = (!self.words.get(w).copied().unwrap_or(0)) & mask;
            if free != 0 {
                let c = (w << 6) + free.trailing_zeros() as usize;
                return (c < limit).then_some(c);
            }
            (w, mask) = (w + 1, u64::MAX);
        }
        None
    }
    pub fn last_free_before(&self, before_exclusive: usize) -> Option<usize> {
        if before_exclusive == 0 {
            return None;
        }
        let last = before_exclusive - 1;
        let (mut w, top) = (last >> 6, last & 63);
        let mut mask = if top == 63 {
            u64::MAX
        } else {
            (1u64 << (top + 1)) - 1
        };
        loop {
            let free = (!self.words.get(w).copied().unwrap_or(0)) & mask;
            if free != 0 {
                return Some((w << 6) + (63 - free.leading_zeros() as usize));
            }
            if w == 0 {
                return None;
            }
            (w, mask) = (w - 1, u64::MAX);
        }
    }
    pub fn find_nearest_free(&self, preferred: usize, limit: usize) -> usize {
        let lim = limit.max(1);
        let c = preferred.min(lim - 1);
        if !self.contains(c) {
            return c;
        }
        match (self.first_free_from(c + 1, lim), self.last_free_before(c)) {
            (Some(f), Some(b)) => {
                if f - c <= c - b {
                    f
                } else {
                    b
                }
            }
            (Some(f), None) => f,
            (None, Some(b)) => b,
            (None, None) => self.first_free_from(lim, usize::MAX).unwrap_or(lim),
        }
    }
    pub fn all_set_range(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return true;
        }
        let (fw, lw) = (start >> 6, (end - 1) >> 6);
        if lw >= self.words.len() {
            return false;
        }
        let lo = u64::MAX << (start & 63);
        let hi = if (end & 63) == 0 {
            u64::MAX
        } else {
            (1u64 << (end & 63)) - 1
        };
        if fw == lw {
            return (self.words[fw] & lo & hi) == (lo & hi);
        }
        (self.words[fw] & lo) == lo
            && self.words[fw + 1..lw].iter().all(|&w| w == u64::MAX)
            && (self.words[lw] & hi) == hi
    }
}
pub struct FreeGridSlotMap;
impl FreeGridSlotMap {
    pub fn resolve_slots(names: &[String], saved: Option<&BTreeMap<String, i32>>) -> Vec<i32> {
        let n = names.len();
        if n == 0 {
            return Vec::new();
        }
        let (mut resolved, mut used, mut overflow) = (
            vec![-1i32; n],
            SlotBitboard::with_capacity(n),
            None::<HashSet<i32>>,
        );
        if let Some(sv) = saved.filter(|s| !s.is_empty()) {
            let lower: HashMap<String, i32> = sv
                .iter()
                .map(|(k, &v)| (k.to_ascii_lowercase(), v))
                .collect();
            for (i, name) in names.iter().enumerate() {
                if let Some(&slot) = lower.get(&name.to_ascii_lowercase())
                    && slot >= 0
                    && if slot <= 65_536 {
                        used.insert(slot as usize)
                    } else {
                        overflow.get_or_insert_with(HashSet::new).insert(slot)
                    }
                {
                    resolved[i] = slot;
                }
            }
        }
        let mut next = 0usize;
        for out in resolved.iter_mut().filter(|s| **s < 0) {
            let free = used.first_free_from(next, usize::MAX).unwrap_or(next);
            used.set(free);
            *out = free as i32;
            next = free + 1;
        }
        resolved
    }
    pub fn build_dictionary(names: &[String], slots: &[i32]) -> BTreeMap<String, i32> {
        names
            .iter()
            .zip(slots)
            .filter(|(_, s)| **s >= 0)
            .map(|(n, &s)| (n.clone(), s))
            .collect()
    }
    pub fn build_reading_order(names: &[String], slots: &[i32]) -> Vec<String> {
        let mut idx: Vec<usize> = (0..names.len().min(slots.len())).collect();
        idx.sort_by_key(|&i| (slots[i], i));
        idx.into_iter().map(|i| names[i].clone()).collect()
    }
    pub fn compact_slots_fast(slots: &[i32]) -> Vec<i32> {
        let mut ord: Vec<usize> = (0..slots.len()).collect();
        ord.sort_by_key(|&i| (slots[i], i));
        let mut out = vec![0i32; slots.len()];
        for (dense, i) in ord.into_iter().enumerate() {
            out[i] = dense as i32;
        }
        out
    }
    pub fn compact_to_dense(names: &[String]) -> BTreeMap<String, i32> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i as i32))
            .collect()
    }
    pub fn compact_gaps(names: &[String], slots: &[i32]) -> BTreeMap<String, i32> {
        Self::compact_to_dense(&Self::build_reading_order(names, slots))
    }
    pub fn total_row_count(slots: &[i32], cols: i32, min_rows: i32, drag_buf: bool) -> i32 {
        let c = cols.max(1);
        slots
            .iter()
            .copied()
            .filter(|&s| s >= 0)
            .fold(min_rows.max(1) - 1, |m, s| m.max(s / c))
            + 1
            + i32::from(drag_buf)
    }
    pub fn point_to_slot(pt: PointDip, cw: f64, ch: f64, gap: f64, cols: i32, rows: i32) -> i32 {
        let (c, r) = (cols.max(1), rows.max(1));
        ((pt.y / (ch + gap).max(1.0)).floor() as i32).clamp(0, r - 1) * c
            + ((pt.x / (cw + gap).max(1.0)).floor() as i32).clamp(0, c - 1)
    }
    pub fn slot_origin(slot: i32, cols: i32, cw: f64, ch: f64, gap: f64) -> PointDip {
        let c = cols.max(1);
        PointDip::new(
            (slot % c) as f64 * (cw + gap).max(1.0),
            (slot / c) as f64 * (ch + gap).max(1.0),
        )
    }
    pub fn slot_center(slot: i32, cols: i32, cw: f64, ch: f64, gap: f64) -> PointDip {
        let o = Self::slot_origin(slot, cols, cw, ch, gap);
        PointDip::new(o.x + cw * 0.5, o.y + ch * 0.5)
    }
    pub fn find_nearest_free_slot_bitboard(pref: i32, occ: &SlotBitboard, max_excl: i32) -> i32 {
        let lim = max_excl.max(1) as usize;
        occ.find_nearest_free(pref.clamp(0, (lim - 1) as i32) as usize, lim) as i32
    }
    pub fn find_nearest_free_slot(pref: i32, occ: &HashSet<i32>, max_excl: i32) -> i32 {
        let lim = max_excl.max(1);
        let c = pref.clamp(0, lim - 1);
        if !occ.contains(&c) {
            return c;
        }
        if lim <= 65_536 {
            let mut bb = SlotBitboard::with_capacity(lim as usize);
            for &s in occ
                .iter()
                .filter(|&&s| s >= 0 && (s as usize) < lim as usize + occ.len())
            {
                bb.set(s as usize);
            }
            return bb.find_nearest_free(c as usize, lim as usize) as i32;
        }
        for d in 1..lim {
            if let Some(f) = c.checked_add(d).filter(|&x| x < lim && !occ.contains(&x)) {
                return f;
            }
            if let Some(b) = c.checked_sub(d).filter(|&x| x >= 0 && !occ.contains(&x)) {
                return b;
            }
        }
        let mut s = lim;
        while occ.contains(&s) && s < i32::MAX {
            s += 1;
        }
        s
    }
}
