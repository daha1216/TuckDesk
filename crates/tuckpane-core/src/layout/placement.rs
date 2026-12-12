//! Window placement, edge-stack tidy alignment, desktop grid snap, and topology snapshot math.

use crate::fin_min;
use crate::layout::{PointPx, RectPx};
use crate::models::{
    LayoutSnapshot, LayoutSnapshotStoreData, OrganizerDefinition, OrganizerDockEdge,
    OrganizerLayoutEntry, WidgetPosition,
};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use uuid::Uuid;
pub_structs! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct WindowAlignmentInsets { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EdgeStackCandidate { pub organizer_id: Uuid, pub window_bounds: RectPx, pub insets: WindowAlignmentInsets }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EdgeStackPlacement { pub organizer_id: Uuid, pub new_window_bounds: RectPx }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DesktopGridSnapTarget { pub organizer_id: Uuid, pub current_bounds: RectPx, pub insets: WindowAlignmentInsets }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DesktopGridSnapResult { pub organizer_id: Uuid, pub snapped_bounds: RectPx, pub column: i32, pub row: i32 }
    #[derive(Debug, Clone, PartialEq)]
    pub struct DisplayInfo { pub device: String, pub monitor: RectPx, pub work: RectPx, pub scale: f64, pub is_primary: bool }
}
impl WindowAlignmentInsets {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub const fn is_valid_for(self, w: RectPx) -> bool {
        self.left >= 0
            && self.top >= 0
            && self.right >= 0
            && self.bottom >= 0
            && w.width() > 0
            && w.height() > 0
            && (self.left as i64 + self.right as i64) < w.width() as i64
            && (self.top as i64 + self.bottom as i64) < w.height() as i64
    }
    getters! {
        pub const fn to_frame(self, w: RectPx) -> RectPx = RectPx::new(w.left + self.left, w.top + self.top, w.right - self.right, w.bottom - self.bottom);
        pub const fn to_window(self, f: RectPx) -> RectPx = RectPx::new(f.left - self.left, f.top - self.top, f.right + self.right, f.bottom + self.bottom);
    }
}
pub struct CompactPlacementMath;
impl CompactPlacementMath {
    pub const EDGE_SNAP_TOLERANCE_DIP: f64 = 4.0;
    pub fn resolve_restored_origin_px(
        saved: &WidgetPosition,
        display: &DisplayInfo,
        width_px: i32,
        height_px: i32,
        insets: Option<WindowAlignmentInsets>,
    ) -> (i32, i32) {
        let sc = display.scale.max(1.0);
        let (cw, ch) = (
            f64::from(display.work.width()) / sc,
            f64::from(display.work.height()) / sc,
        );
        let (il, ir, it, ib) =
            match insets.filter(|i| i.is_valid_for(RectPx::new(0, 0, width_px, height_px))) {
                Some(i) => (
                    f64::from(i.left) / sc,
                    f64::from(i.right) / sc,
                    f64::from(i.top) / sc,
                    f64::from(i.bottom) / sc,
                ),
                None => (0.0, 0.0, 0.0, 0.0),
            };
        let adj = |pos: f64, win: f64, i_lo: f64, i_hi: f64, sw: f64, cw: f64| -> f64 {
            let tol = Self::EDGE_SNAP_TOLERANCE_DIP;
            if sw > 0.0 && (sw - cw).abs() > 1.0 {
                let d_hi = sw - (pos + win - i_hi);
                if d_hi.abs() <= tol && (pos + i_lo).abs() > tol {
                    return cw - d_hi - win + i_hi;
                }
            }
            pos
        };
        let x = adj(
            saved.x_dip,
            f64::from(width_px) / sc,
            il,
            ir,
            saved.saved_work_area_width_dip,
            cw,
        );
        let y = adj(
            saved.y_dip,
            f64::from(height_px) / sc,
            it,
            ib,
            saved.saved_work_area_height_dip,
            ch,
        );
        (
            display.work.left + (x * sc).round() as i32,
            display.work.top + (y * sc).round() as i32,
        )
    }
}
pub struct EdgeStackAlignMath;
impl EdgeStackAlignMath {
    pub const EDGE_CORRIDOR_DIP: f64 = 120.0;
    pub const DEFAULT_GAP_DIP: f64 = 14.0;
    pub const EDGE_MARGIN_DIP: f64 = 12.0;
    pub fn compute_tidy_stack(
        candidates: &[EdgeStackCandidate],
        edge: OrganizerDockEdge,
        work: RectPx,
        display_scale: f64,
        required_anchor_id: Option<Uuid>,
    ) -> Vec<EdgeStackPlacement> {
        if candidates.is_empty() {
            return Vec::new();
        }
        let s = fin_min(display_scale, 1.0, 1.0).min(16.0);
        let corridor = ((Self::EDGE_CORRIDOR_DIP * s).round() as i32).max(1);
        let gap_px = ((Self::DEFAULT_GAP_DIP * s).round() as i32).max(2);
        let margin = ((Self::EDGE_MARGIN_DIP * s).round() as i32).max(0);
        let to_frame = |c: EdgeStackCandidate| {
            if c.insets.is_valid_for(c.window_bounds) {
                c.insets.to_frame(c.window_bounds)
            } else {
                c.window_bounds
            }
        };
        let mut sel: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|&c| {
                let f = to_frame(c);
                let d = match edge {
                    OrganizerDockEdge::Left => (f.left - work.left).abs(),
                    OrganizerDockEdge::Right => (work.right - f.right).abs(),
                    OrganizerDockEdge::Top => (f.top - work.top).abs(),
                    OrganizerDockEdge::Bottom => (work.bottom - f.bottom).abs(),
                };
                required_anchor_id == Some(c.organizer_id) || d <= corridor
            })
            .collect();
        if sel.is_empty() {
            return Vec::new();
        }
        let vert = matches!(edge, OrganizerDockEdge::Left | OrganizerDockEdge::Right);
        sel.sort_by_key(|c| {
            (
                if vert {
                    c.window_bounds.top
                } else {
                    c.window_bounds.left
                },
                c.organizer_id,
            )
        });
        let span = if vert { work.height() } else { work.width() };
        let avail = span.saturating_sub(margin.saturating_mul(2)).max(1);
        let total_ext: i32 = sel
            .iter()
            .map(|&c| {
                let f = to_frame(c);
                (if vert { f.height() } else { f.width() }).max(1)
            })
            .fold(0i32, i32::saturating_add);
        let n = sel.len() as i32;
        let gap = if n <= 1 {
            0
        } else if total_ext.saturating_add(gap_px.saturating_mul(n - 1)) <= avail {
            gap_px
        } else {
            (avail.saturating_sub(total_ext) / (n - 1)).clamp(2, gap_px)
        };
        let stack_ext = total_ext.saturating_add(gap.saturating_mul((n - 1).max(0)));
        let base = if vert { work.top } else { work.left };
        let mut cursor = base.saturating_add((span.saturating_sub(stack_ext) / 2).max(margin));
        sel.into_iter()
            .map(|c| {
                let valid = c.insets.is_valid_for(c.window_bounds);
                let f = if valid {
                    c.insets.to_frame(c.window_bounds)
                } else {
                    c.window_bounds
                };
                let (fw, fh) = (f.width().max(1), f.height().max(1));
                let (fl, ft) = if vert {
                    let top = cursor.clamp(work.top, (work.bottom - fh).max(work.top));
                    cursor = top.saturating_add(fh).saturating_add(gap);
                    (
                        if edge == OrganizerDockEdge::Left {
                            work.left
                        } else {
                            work.right - fw
                        },
                        top,
                    )
                } else {
                    let left = cursor.clamp(work.left, (work.right - fw).max(work.left));
                    cursor = left.saturating_add(fw).saturating_add(gap);
                    (
                        left,
                        if edge == OrganizerDockEdge::Top {
                            work.top
                        } else {
                            work.bottom - fh
                        },
                    )
                };
                let tf = RectPx::from_xywh(fl, ft, fw, fh);
                EdgeStackPlacement {
                    organizer_id: c.organizer_id,
                    new_window_bounds: if valid { c.insets.to_window(tf) } else { tf },
                }
            })
            .collect()
    }
}
pub struct DesktopGridSnapMath;
impl DesktopGridSnapMath {
    pub fn snap_group_to_grid(
        targets: &[DesktopGridSnapTarget],
        work: RectPx,
        cell_width_px: i32,
        cell_height_px: i32,
        desktop_icon_centers: Option<&[PointPx]>,
        static_occupied_frames: Option<&[RectPx]>,
    ) -> Vec<DesktopGridSnapResult> {
        if targets.is_empty() {
            return Vec::new();
        }
        let (cw, ch) = (cell_width_px.max(48), cell_height_px.max(48));
        let (ox, oy) = resolve_grid_origin(work, cw, ch, desktop_icon_centers);
        let mut occupied = static_occupied_frames.unwrap_or(&[]).to_vec();
        let mut ordered = targets.to_vec();
        ordered.sort_by_key(|t| (t.current_bounds.top, t.current_bounds.left, t.organizer_id));
        ordered
            .into_iter()
            .map(|t| {
                let win = snap_single_bounds(
                    t.current_bounds,
                    t.insets,
                    work,
                    cw,
                    ch,
                    ox,
                    oy,
                    desktop_icon_centers,
                    &occupied,
                );
                let frame = if t.insets.is_valid_for(win) {
                    t.insets.to_frame(win)
                } else {
                    win
                };
                occupied.push(frame);
                DesktopGridSnapResult {
                    organizer_id: t.organizer_id,
                    snapped_bounds: win,
                    column: slot_coord(frame.left + frame.width() / 2, ox, cw).max(0),
                    row: slot_coord(frame.top + frame.height() / 2, oy, ch).max(0),
                }
            })
            .collect()
    }
}
#[allow(clippy::too_many_arguments)]
fn snap_single_bounds(
    current: RectPx,
    insets: WindowAlignmentInsets,
    work: RectPx,
    cw: i32,
    ch: i32,
    ox: i32,
    oy: i32,
    icons: Option<&[PointPx]>,
    siblings: &[RectPx],
) -> RectPx {
    let (cols, rows) = ((work.width() / cw).max(1), (work.height() / ch).max(1));
    let valid = insets.is_valid_for(current);
    let vis = if valid {
        insets.to_frame(current)
    } else {
        current
    };
    let (cx, cy) = (vis.left + vis.width() / 2, vis.top + vis.height() / 2);
    let mut best = (
        slot_coord(cx, ox, cw).clamp(0, cols - 1),
        slot_coord(cy, oy, ch).clamp(0, rows - 1),
    );
    let (mut best_d2, mut found, hw, hh) = (i64::MAX, false, (cw / 2).max(16), (ch / 2).max(16));
    for col in 0..cols {
        for row in 0..rows {
            let sc = PointPx::new(ox + col * cw + cw / 2, oy + row * ch + ch / 2);
            if icons.is_some_and(|cs| {
                cs.iter()
                    .any(|p| (p.x - sc.x).abs() < hw && (p.y - sc.y).abs() < hh)
            }) {
                continue;
            }
            let cand = center_in_work(vis.width(), vis.height(), sc, work);
            if siblings.iter().any(|s| {
                cand.left < s.right
                    && cand.right > s.left
                    && cand.top < s.bottom
                    && cand.bottom > s.top
            }) {
                continue;
            }
            let (dx, dy) = (i64::from(sc.x - cx), i64::from(sc.y - cy));
            let d2 = dx * dx + dy * dy;
            if !found || d2 < best_d2 {
                (found, best_d2, best) = (true, d2, (col, row));
            }
        }
    }
    let chosen = PointPx::new(ox + best.0 * cw + cw / 2, oy + best.1 * ch + ch / 2);
    let snapped = center_in_work(vis.width(), vis.height(), chosen, work);
    if valid {
        insets.to_window(snapped)
    } else {
        snapped
    }
}
fn resolve_grid_origin(work: RectPx, cw: i32, ch: i32, icons: Option<&[PointPx]>) -> (i32, i32) {
    let Some(centers) = icons.filter(|c| !c.is_empty()) else {
        return (work.left, work.top);
    };
    let (mut rx, mut ry): (Option<i32>, Option<i32>) = (None, None);
    for &pt in centers.iter().filter(|&&p| work.contains_point(p)) {
        let (x, y) = (
            (pt.x - work.left - cw / 2).rem_euclid(cw),
            (pt.y - work.top - ch / 2).rem_euclid(ch),
        );
        rx = Some(rx.map_or(x, |c| c.min(x)));
        ry = Some(ry.map_or(y, |c| c.min(y)));
    }
    (
        work.left + rx.filter(|&v| v <= cw / 2).unwrap_or(0),
        work.top + ry.filter(|&v| v <= ch / 2).unwrap_or(0),
    )
}
fn slot_coord(c: i32, origin: i32, cell: i32) -> i32 {
    ((f64::from(c - origin) - f64::from(cell) * 0.5) / f64::from(cell)).round() as i32
}
fn center_in_work(width: i32, height: i32, center: PointPx, work: RectPx) -> RectPx {
    let (w, h) = (width.max(1), height.max(1));
    let x = (center.x - w / 2).clamp(work.left, (work.right - w).max(work.left));
    let y = (center.y - h / 2).clamp(work.top, (work.bottom - h).max(work.top));
    RectPx::from_xywh(x, y, w, h)
}
impl DisplayInfo {
    pub fn new(
        device: impl Into<String>,
        monitor: RectPx,
        work: RectPx,
        scale: f64,
        is_primary: bool,
    ) -> Self {
        Self {
            device: device.into(),
            monitor,
            work,
            scale,
            is_primary,
        }
    }
}
pub struct LayoutSnapshotMath;
impl LayoutSnapshotMath {
    pub const MAXIMUM_AUTO_SNAPSHOTS: usize = 16;
    pub const MAXIMUM_NAMED_SNAPSHOTS: usize = 32;
    pub fn build_topology_fingerprint(displays: &[DisplayInfo]) -> (String, String) {
        if displays.is_empty() {
            return ("empty".into(), "0 displays".into());
        }
        let mut norm: Vec<_> = displays
            .iter()
            .map(|d| {
                let s = d.scale.max(1.0);
                (
                    d.device.trim().to_ascii_uppercase(),
                    (f64::from(d.work.width()) / s).round() as i32,
                    (f64::from(d.work.height()) / s).round() as i32,
                    (s * 100.0).round() as i32,
                    d.monitor.left,
                    d.monitor.top,
                )
            })
            .collect();
        norm.sort_by(|a, b| a.0.cmp(&b.0).then(a.4.cmp(&b.4)).then(a.5.cmp(&b.5)));
        let canonical = norm
            .iter()
            .map(|d| format!("{}:{}x{}@{}", d.0, d.1, d.2, d.3))
            .collect::<Vec<_>>()
            .join("|");
        let hash = hex::encode(Sha256::digest(canonical.as_bytes()))[..16].to_string();
        let summary = norm
            .iter()
            .map(|d| format!("{}×{} ({}%)", d.1, d.2, d.3))
            .collect::<Vec<_>>()
            .join(" + ");
        (hash, summary)
    }
    pub fn capture(
        name: &str,
        is_auto_topology: bool,
        displays: &[DisplayInfo],
        organizers: &[OrganizerDefinition],
    ) -> LayoutSnapshot {
        let (topology_key, topology_summary) = Self::build_topology_fingerprint(displays);
        let name = if name.trim().is_empty() {
            topology_summary.clone()
        } else {
            name.trim().to_string()
        };
        let entries = organizers
            .iter()
            .map(|o| OrganizerLayoutEntry {
                organizer_id: o.id,
                placement_mode: o.placement_mode,
                dock_edge: o.dock_edge,
                position: o.position.clone(),
                expanded_position: o.expanded_position.clone(),
                dock_center: o.dock_center.clone(),
            })
            .collect();
        LayoutSnapshot {
            id: Uuid::new_v4(),
            name,
            topology_key,
            topology_summary,
            is_auto_topology,
            saved_at_utc: Utc::now(),
            entries,
        }
    }
    pub fn apply_snapshot(
        snapshot: &LayoutSnapshot,
        organizers: &mut [OrganizerDefinition],
    ) -> usize {
        let by_id: HashMap<Uuid, &OrganizerLayoutEntry> = snapshot
            .entries
            .iter()
            .map(|e| (e.organizer_id, e))
            .collect();
        let mut restored = 0;
        for o in organizers {
            let Some(e) = by_id.get(&o.id) else { continue };
            for (dst, src) in [
                (&mut o.position, &e.position),
                (&mut o.expanded_position, &e.expanded_position),
                (&mut o.dock_center, &e.dock_center),
            ] {
                if src.is_some() {
                    *dst = src.clone();
                }
            }
            restored += 1;
        }
        restored
    }
    pub fn find_auto_snapshot<'a>(
        store: &'a LayoutSnapshotStoreData,
        key: &str,
    ) -> Option<&'a LayoutSnapshot> {
        store
            .snapshots
            .iter()
            .filter(|s| s.is_auto_topology && s.topology_key.eq_ignore_ascii_case(key))
            .max_by_key(|s| s.saved_at_utc)
    }
    pub fn upsert_snapshot(store: &mut LayoutSnapshotStoreData, snapshot: LayoutSnapshot) {
        if snapshot.is_auto_topology {
            store.snapshots.retain(|s| {
                !(s.is_auto_topology && s.topology_key.eq_ignore_ascii_case(&snapshot.topology_key))
            });
        } else {
            store.snapshots.retain(|s| s.id != snapshot.id);
        }
        store.snapshots.insert(0, snapshot);
        let (mut auto, mut named): (Vec<_>, Vec<_>) =
            store.snapshots.drain(..).partition(|s| s.is_auto_topology);
        for (list, cap) in [
            (&mut auto, Self::MAXIMUM_AUTO_SNAPSHOTS),
            (&mut named, Self::MAXIMUM_NAMED_SNAPSHOTS),
        ] {
            list.sort_by_key(|a| std::cmp::Reverse(a.saved_at_utc));
            list.truncate(cap);
        }
        named.extend(auto);
        named.sort_by_key(|a| std::cmp::Reverse(a.saved_at_utc));
        store.snapshots = named;
    }
}
