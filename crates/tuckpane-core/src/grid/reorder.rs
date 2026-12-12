//! iOS SpringBoard-inspired free-grid reorder engine accelerated by `SlotBitboard`.

use crate::grid::slot_map::{FreeGridSlotMap, SlotBitboard};
use crate::layout::{PointDip, Vec2};
use std::collections::{HashMap, HashSet};
const FAST_CAP: usize = 16_384;
const EMPTY: u32 = u32::MAX;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderTargetKind {
    Original,
    EmptySlot,
    PushAside,
    DirectSwap,
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ReorderPreviewSnapshot { pub target_slot: i32, pub kind: ReorderTargetKind, pub visual_slots: Vec<i32> }
    #[derive(Debug, Clone)]
    pub struct FreeGridReorderEngine {
        initial_slots: Vec<i32>, source_item_index: usize, free_grid_enabled: bool,
        max_slot_count: i32, dragged_stack_indices: Vec<usize>, committed_target_slot: i32,
        committed_kind: ReorderTargetKind, visual_slots: Vec<i32>, revision: u64,
        pending_slot: Option<i32>, pending_ms: f64, last_swap: bool, last_ptr: Option<PointDip>, approach_dx: f64,
    }
}
enum SlotIndex {
    Dense { bb: SlotBitboard, occ: Vec<u32> },
    Sparse(HashMap<i32, usize>),
}
impl SlotIndex {
    fn build(slots: &[i32], skip: usize, hint: i32) -> Self {
        let max_s = slots.iter().copied().fold(hint.max(0), i32::max);
        if slots.iter().all(|&s| s >= 0) && (max_s as usize) < FAST_CAP {
            let cap = max_s as usize + 1;
            let (mut bb, mut occ) = (SlotBitboard::with_capacity(cap), vec![EMPTY; cap]);
            for (i, &s) in slots.iter().enumerate().filter(|&(i, _)| i != skip) {
                bb.set(s as usize);
                occ[s as usize] = i as u32;
            }
            Self::Dense { bb, occ }
        } else {
            Self::Sparse(
                slots
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != skip)
                    .map(|(i, &s)| (s, i))
                    .collect(),
            )
        }
    }
    #[inline]
    fn get(&self, slot: i32) -> Option<usize> {
        match self {
            Self::Dense { occ, .. } => (slot >= 0)
                .then(|| {
                    occ.get(slot as usize)
                        .copied()
                        .filter(|&v| v != EMPTY)
                        .map(|v| v as usize)
                })
                .flatten(),
            Self::Sparse(m) => m.get(&slot).copied(),
        }
    }
    fn contiguous(&self, target: i32, source: i32) -> bool {
        if let Self::Dense { bb, .. } = self
            && target >= 0
            && source >= 0
        {
            let (lo, hi) = if target < source {
                (target, source)
            } else {
                (source + 1, target + 1)
            };
            return bb.all_set_range(lo as usize, hi as usize);
        }
        let (step, mut s) = (if target < source { 1 } else { -1 }, target);
        while s != source {
            if self.get(s).is_none() {
                return false;
            }
            s += step;
        }
        true
    }
    fn free_after(&self, slot: i32, limit: i32) -> Option<i32> {
        if let Self::Dense { bb, .. } = self
            && slot + 1 >= 0
            && limit > 0
        {
            return bb
                .first_free_from((slot + 1) as usize, limit as usize)
                .map(|v| v as i32);
        }
        ((slot + 1)..limit).find(|&g| self.get(g).is_none())
    }
    fn free_before(&self, slot: i32) -> Option<i32> {
        if let Self::Dense { bb, .. } = self
            && slot > 0
        {
            return bb.last_free_before(slot as usize).map(|v| v as i32);
        }
        (0..slot).rev().find(|&g| self.get(g).is_none())
    }
}
impl FreeGridReorderEngine {
    pub const HYSTERESIS_RATIO: f64 = 0.18;
    pub const OCCUPIED_TRANSIT_DWELL_MS: f64 = 80.0;
    pub fn new(
        initial_slots: Vec<i32>,
        source_item_index: usize,
        free_grid_enabled: bool,
        max_slot_count: i32,
        dragged_stack_indices: Option<&[usize]>,
    ) -> Self {
        assert!(
            source_item_index < initial_slots.len(),
            "source_item_index out of bounds"
        );
        let source_slot = initial_slots[source_item_index];
        let mut stack = vec![source_item_index];
        if let Some(idxs) = dragged_stack_indices.filter(|i| i.len() > 1) {
            for &i in idxs {
                if i < initial_slots.len() && !stack.contains(&i) {
                    stack.push(i);
                }
            }
        }
        let visual_slots = initial_slots.clone();
        Self {
            max_slot_count: max_slot_count.max(initial_slots.len() as i32),
            initial_slots,
            source_item_index,
            free_grid_enabled,
            dragged_stack_indices: stack,
            committed_target_slot: source_slot,
            committed_kind: ReorderTargetKind::Original,
            visual_slots,
            revision: 0,
            pending_slot: None,
            pending_ms: 0.0,
            last_swap: false,
            last_ptr: None,
            approach_dx: 0.0,
        }
    }
    getters! {
        pub const fn target_slot(&self) -> i32 = self.committed_target_slot;
        pub const fn current_kind(&self) -> ReorderTargetKind = self.committed_kind;
        pub fn dragged_stack_indices(&self) -> &[usize] = &self.dragged_stack_indices;
        pub fn snapshot_visual_slots(&self) -> Vec<i32> = self.visual_slots.clone();
    }
    pub fn get_slot_translation(&self, idx: usize, cols: i32, cw: f64, ch: f64, gap: f64) -> Vec2 {
        let (o, v) = (self.initial_slots[idx], self.visual_slots[idx]);
        if o == v {
            return Vec2::ZERO;
        }
        let a = FreeGridSlotMap::slot_origin(o, cols, cw, ch, gap);
        let b = FreeGridSlotMap::slot_origin(v, cols, cw, ch, gap);
        Vec2::new((b.x - a.x) as f32, (b.y - a.y) as f32)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn update_from_pointer(
        &mut self,
        center: PointDip,
        cw: f64,
        ch: f64,
        gap: f64,
        cols: i32,
        rows: i32,
        delta_ms: f64,
        prefer_swap: bool,
    ) -> bool {
        if let Some(p) = self.last_ptr {
            let dx = center.x - p.x;
            if dx.abs() > 0.5 {
                self.approach_dx = self.approach_dx * 0.65 + dx * 0.35;
            }
        }
        self.last_ptr = Some(center);
        let (c, r) = (cols.max(1), rows.max(1));
        let lim = if self.free_grid_enabled {
            self.max_slot_count.max(c.saturating_mul(r))
        } else {
            self.initial_slots.len() as i32
        };
        let raw =
            FreeGridSlotMap::point_to_slot(center, cw, ch, gap, c, r).clamp(0, (lim - 1).max(0));
        if raw != self.committed_target_slot {
            let cur_c = FreeGridSlotMap::slot_center(self.committed_target_slot, c, cw, ch, gap);
            let cand_c = FreeGridSlotMap::slot_center(raw, c, cw, ch, gap);
            if center.distance(cand_c) + (cw.min(ch) * Self::HYSTERESIS_RATIO).max(6.0)
                > center.distance(cur_c)
            {
                (self.pending_slot, self.pending_ms) = (None, 0.0);
                return false;
            }
        }
        if raw == self.committed_target_slot && prefer_swap == self.last_swap {
            (self.pending_slot, self.pending_ms) = (None, 0.0);
            return false;
        }
        let occ = self
            .initial_slots
            .iter()
            .enumerate()
            .any(|(i, &s)| s == raw && !self.dragged_stack_indices.contains(&i));
        if self.free_grid_enabled && occ && raw != self.committed_target_slot && delta_ms > 0.0 {
            if self.pending_slot != Some(raw) {
                (self.pending_slot, self.pending_ms) = (Some(raw), delta_ms);
                return false;
            }
            self.pending_ms += delta_ms;
            if self.pending_ms < Self::OCCUPIED_TRANSIT_DWELL_MS {
                return false;
            }
        }
        (self.pending_slot, self.pending_ms) = (None, 0.0);
        let clamped = raw.clamp(0, (lim - 1).max(0));
        let next = if self.dragged_stack_indices.len() > 1 {
            Self::compute_stack_layout(
                &self.initial_slots,
                &self.dragged_stack_indices,
                clamped,
                self.free_grid_enabled,
                lim,
            )
        } else {
            Self::compute_layout(
                &self.initial_slots,
                self.source_item_index,
                clamped,
                self.free_grid_enabled,
                prefer_swap,
                lim,
                self.approach_dx,
            )
        };
        self.last_swap = prefer_swap;
        if next.target_slot == self.committed_target_slot
            && next.kind == self.committed_kind
            && next.visual_slots == self.visual_slots
        {
            return false;
        }
        (
            self.committed_target_slot,
            self.committed_kind,
            self.visual_slots,
        ) = (next.target_slot, next.kind, next.visual_slots);
        self.revision += 1;
        true
    }
    pub fn compute_layout(
        initial: &[i32],
        src_idx: usize,
        target: i32,
        free_grid: bool,
        prefer_swap: bool,
        slot_limit: i32,
        approach_dx: f64,
    ) -> ReorderPreviewSnapshot {
        use ReorderTargetKind as K;
        let (mut res, src_slot) = (initial.to_vec(), initial[src_idx]);
        let snap = |kind, visual_slots| ReorderPreviewSnapshot {
            target_slot: target,
            kind,
            visual_slots,
        };
        if target == src_slot {
            return snap(K::Original, res);
        }
        let idx = SlotIndex::build(initial, src_idx, slot_limit);
        if free_grid && idx.get(target).is_none() {
            res[src_idx] = target;
            return snap(K::EmptySlot, res);
        }
        if prefer_swap && let Some(peer) = idx.get(target) {
            (res[src_idx], res[peer]) = (target, src_slot);
            return snap(K::DirectSwap, res);
        }
        if !free_grid {
            let (lo, hi, d) = if target < src_slot {
                (target, src_slot - 1, 1)
            } else {
                (src_slot + 1, target, -1)
            };
            for (i, &s) in initial.iter().enumerate() {
                if i != src_idx && s >= lo && s <= hi {
                    res[i] = s + d;
                }
            }
            res[src_idx] = target;
            return snap(K::PushAside, res);
        }
        if idx.contiguous(target, src_slot) {
            let (step, mut cur) = (if target < src_slot { 1 } else { -1 }, target);
            while cur != src_slot {
                if let Some(it) = idx.get(cur) {
                    res[it] = cur + step;
                }
                cur += step;
            }
            res[src_idx] = target;
            return snap(K::PushAside, res);
        }
        let (fwd, bwd) = (idx.free_after(target, slot_limit), idx.free_before(target));
        if fwd.is_some() || bwd.is_some() {
            let (fd, bd) = (
                fwd.map_or(i32::MAX, |f| f - target),
                bwd.map_or(i32::MAX, |b| target - b),
            );
            let use_bwd =
                bwd.is_some() && (fwd.is_none() || bd < fd || (bd == fd && approach_dx < 0.0));
            if let Some(bg) = bwd.filter(|_| use_bwd) {
                for s in (bg + 1)..=target {
                    if let Some(it) = idx.get(s) {
                        res[it] = s - 1;
                    }
                }
            } else if let Some(fg) = fwd {
                for s in (target..fg).rev() {
                    if let Some(it) = idx.get(s) {
                        res[it] = s + 1;
                    }
                }
            }
            res[src_idx] = target;
            return snap(K::PushAside, res);
        }
        if let Some(peer) = idx.get(target) {
            (res[src_idx], res[peer]) = (target, src_slot);
            return snap(K::DirectSwap, res);
        }
        res[src_idx] = target;
        snap(K::EmptySlot, res)
    }
    pub fn compute_stack_layout(
        initial: &[i32],
        dragged: &[usize],
        anchor: i32,
        free_grid: bool,
        slot_limit: i32,
    ) -> ReorderPreviewSnapshot {
        use ReorderTargetKind as K;
        let (n, mut res) = (initial.len(), initial.to_vec());
        let mut is_drag = vec![false; n];
        let mut clean_drag = Vec::with_capacity(dragged.len().min(n));
        for &i in dragged {
            if i < n && !is_drag[i] {
                is_drag[i] = true;
                clean_drag.push(i);
            }
        }
        if clean_drag.is_empty() || anchor == initial[clean_drag[0]] {
            return ReorderPreviewSnapshot {
                target_slot: anchor,
                kind: K::Original,
                visual_slots: res,
            };
        }
        let lim = slot_limit.max(n.saturating_add(clean_drag.len()).min(i32::MAX as usize) as i32);
        if !free_grid {
            let mut rem: Vec<usize> = (0..n).filter(|&i| !is_drag[i]).collect();
            rem.sort_by_key(|&i| initial[i]);
            let pos = (anchor.max(0) as usize).min(rem.len());
            rem.splice(pos..pos, clean_drag.iter().copied());
            for (slot, it) in rem.into_iter().enumerate() {
                res[it] = slot as i32;
            }
            return ReorderPreviewSnapshot {
                target_slot: pos as i32,
                kind: K::PushAside,
                visual_slots: res,
            };
        }
        let drag_len = clean_drag.len() as i32;
        let start = anchor.clamp(0, lim.saturating_sub(drag_len).max(0));
        let end = start.saturating_add(drag_len);
        let exp = lim.max(
            initial
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
                .max(end)
                .saturating_add(n.min(i32::MAX as usize) as i32)
                .saturating_add(8),
        );
        enum Occ {
            Bb(SlotBitboard),
            Set(HashSet<i32>),
        }
        let mut occ = if initial.iter().all(|&s| s >= 0) && (exp as usize) < FAST_CAP {
            Occ::Bb(SlotBitboard::with_capacity(exp as usize))
        } else {
            Occ::Set(HashSet::with_capacity(n))
        };
        let mark = |o: &mut Occ, s: i32| match o {
            Occ::Bb(b) => b.set(s as usize),
            Occ::Set(h) => {
                h.insert(s);
            }
        };
        for (k, &i) in clean_drag.iter().enumerate() {
            res[i] = start.saturating_add(k as i32);
            mark(&mut occ, res[i]);
        }
        let mut disp = Vec::new();
        for (i, &s) in initial.iter().enumerate().filter(|&(i, _)| !is_drag[i]) {
            if s >= start && s < end {
                disp.push(i);
            } else {
                mark(&mut occ, s);
            }
        }
        let any = !disp.is_empty();
        disp.sort_by_key(|&i| initial[i]);
        for it in disp {
            let s = match &mut occ {
                Occ::Bb(b) => b.find_nearest_free(end as usize, exp as usize) as i32,
                Occ::Set(h) => FreeGridSlotMap::find_nearest_free_slot(end, h, exp),
            };
            mark(&mut occ, s);
            res[it] = s;
        }
        ReorderPreviewSnapshot {
            target_slot: start,
            kind: if any { K::PushAside } else { K::EmptySlot },
            visual_slots: res,
        }
    }
}
