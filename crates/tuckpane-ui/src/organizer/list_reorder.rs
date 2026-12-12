//! Compact-list dragging. A destination is a final row, not a gap before removal.
use super::shared::{Pt, set_sp, step_sp};
use crate::motion::{LiquidSpring1D, SNAPPY_PILL_SPRING};
use std::collections::HashMap;

#[derive(Debug)]
struct RowOrder {
    rows: usize,
    source: usize,
    picked: Vec<usize>,
    start: Option<usize>,
}
impl RowOrder {
    fn new(rows: usize, source: usize, picked: Vec<usize>) -> Self {
        Self {
            rows,
            source,
            picked,
            start: None,
        }
    }
    fn project(&mut self, dy: f32, extent: f32) -> bool {
        let before = self.picked.partition_point(|&row| row < self.source);
        let steps = (dy / extent.max(1.)).round() as isize;
        let start = (steps != 0).then(|| {
            (self.source - before)
                .saturating_add_signed(steps)
                .min(self.rows - self.picked.len())
        });
        let changed = self.start != start;
        self.start = start;
        changed
    }

    fn destination(&self, row: usize) -> usize {
        let Some(start) = self.start else { return row };
        match self.picked.binary_search(&row) {
            Ok(rank) => start + rank,
            Err(preceding) => {
                let without_selection = row - preceding;
                if without_selection >= start {
                    without_selection + self.picked.len()
                } else {
                    without_selection
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct CompactListDragState {
    pub source_index: usize,
    pub current_window_pos: Pt,
    pub active: bool,
    pub delta: f32,
    start_window_pos: Pt,
    initial_scroll: f32,
    order: RowOrder,
}

impl CompactListDragState {
    pub fn new(source: usize, position: Pt, scroll: f64, rows: usize, picked: Vec<usize>) -> Self {
        debug_assert!(source < rows && picked.binary_search(&source).is_ok());
        Self {
            source_index: source,
            current_window_pos: position,
            active: false,
            delta: 0.,
            start_window_pos: position,
            initial_scroll: scroll as f32,
            order: RowOrder::new(rows, source, picked),
        }
    }
    pub fn advance(&mut self, point: Pt, scroll: f64, extent: f32) -> bool {
        self.current_window_pos = point;
        let dy = f32::from(point.y - self.start_window_pos.y);
        self.delta = dy + scroll as f32 - self.initial_scroll;
        let dx = f32::from(point.x - self.start_window_pos.x);
        let lifted = !self.active && dy.hypot(dx) >= 5.;
        self.active |= lifted;
        self.active && (self.order.project(self.delta, extent) || lifted)
    }
    pub fn target(&self) -> usize {
        self.order.destination(self.source_index)
    }
    pub fn row_count(&self) -> usize {
        self.order.rows
    }
    pub fn reordered(&self, names: Vec<String>) -> Option<Vec<String>> {
        if !self.active || self.order.start.is_none() || names.len() != self.row_count() {
            return None;
        }
        let mut out = vec![String::new(); names.len()];
        let mut changed = false;
        for (i, name) in names.into_iter().enumerate() {
            let dest = self.order.destination(i);
            changed |= i != dest;
            out[dest] = name;
        }
        changed.then_some(out)
    }
}

/// Neighbours animate only on crossing a row boundary. The grabbed row follows
/// the pointer directly. On release, rebase the same springs to the new order.
#[derive(Default)]
pub(super) struct RowSlides(HashMap<usize, LiquidSpring1D>);
impl RowSlides {
    pub fn offset(&self, row: usize) -> f32 {
        self.0.get(&row).map_or(0., LiquidSpring1D::value)
    }
    pub fn project(&mut self, d: &CompactListDragState, extent: f32, reduced: bool) {
        self.0.remove(&d.source_index);
        for i in 0..d.row_count() {
            if i == d.source_index {
                continue;
            }
            let shift = (d.order.destination(i) as f32 - i as f32) * extent;
            if shift == 0. && !self.0.contains_key(&i) {
                continue;
            }
            let sp = self
                .0
                .entry(i)
                .or_insert_with(|| LiquidSpring1D::new(0., SNAPPY_PILL_SPRING));
            set_sp(sp, shift, None, reduced);
        }
    }
    pub fn finish(&mut self, d: &CompactListDragState, extent: f32, commit: bool, reduced: bool) {
        let old = std::mem::take(&mut self.0);
        if reduced {
            return;
        }
        for row in 0..d.row_count() {
            let dest = if commit {
                d.order.destination(row)
            } else {
                row
            };
            let (offset, velocity) = if row == d.source_index {
                (d.delta, 0.)
            } else {
                let Some(sp) = old.get(&row) else { continue };
                (sp.value(), sp.velocity())
            };
            let value = offset + (row as f32 - dest as f32) * extent;
            if value.abs() < 0.02 && velocity.abs() < 0.1 {
                continue;
            }
            let mut sp = LiquidSpring1D::new(value, SNAPPY_PILL_SPRING);
            sp.impulse(velocity);
            sp.set_target(0.);
            self.0.insert(dest, sp);
        }
    }
    pub fn active(&self) -> bool {
        self.0.values().any(|sp| !sp.is_settled())
    }
    pub fn step(&mut self, dt: f32, reduced: bool) -> bool {
        let mut moving = false;
        self.0.retain(|_, sp| {
            moving |= step_sp(sp, dt, reduced);
            !sp.is_settled() || sp.target() != 0.
        });
        moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn projection(order: &RowOrder) -> Vec<usize> {
        let mut result = vec![usize::MAX; order.rows];
        for row in 0..order.rows {
            result[order.destination(row)] = row;
        }
        result
    }
    #[test]
    fn a_single_row_can_move_one_step_in_either_direction() {
        let mut order = RowOrder::new(4, 1, vec![1]);
        order.project(37., 36.);
        assert_eq!(projection(&order), [0, 2, 1, 3]);
        order.project(-37., 36.);
        assert_eq!(projection(&order), [1, 0, 2, 3]);
        order.project(0., 36.);
        assert_eq!(projection(&order), [0, 1, 2, 3]);
    }
    #[test]
    fn horizontal_drag_can_export_without_reordering_and_scroll_keeps_the_pointer_anchor() {
        let start = gpui_kit::point(gpui_kit::px(42.), gpui_kit::px(88.));
        let mut d = CompactListDragState::new(1, start, 20., 30, vec![1]);
        let point = gpui_kit::point(gpui_kit::px(96.), start.y);
        assert!(d.advance(point, 20., 44.));
        assert!(d.active);
        assert_eq!(d.target(), 1);
        assert!(d.advance(point, 152., 44.));
        assert_eq!(d.target(), 4);
        assert_eq!(d.delta, 132.);
    }
    #[test]
    fn landing_rebases_in_flight_rows_and_cancellation_never_permutates() {
        let mut d = CompactListDragState::new(1, Pt::default(), 0., 4, vec![1]);
        let pos = Pt {
            y: gpui_kit::px(41.),
            ..Default::default()
        };
        assert!(d.advance(pos, 0., 36.));
        for commit in [true, false] {
            let mut slides = RowSlides::default();
            slides.project(&d, 36., false);
            slides.step(0.016, false);
            let next = 72. + slides.offset(2);
            slides.finish(&d, 36., commit, false);
            let (a, b) = if commit { (2, 1) } else { (1, 2) };
            assert!((slides.offset(a) + a as f32 * 36. - 77.).abs() < 0.001);
            assert!((slides.offset(b) + b as f32 * 36. - next).abs() < 0.001);
            for _ in 0..70 {
                slides.step(0.016, false);
            }
            assert!(slides.0.is_empty());
        }
    }

    #[test]
    fn separated_selections_stay_in_original_order_and_can_be_cancelled() {
        let mut order = RowOrder::new(7, 4, vec![1, 2, 4]);
        order.project(1000., 36.);
        assert_eq!(projection(&order), [0, 3, 5, 6, 1, 2, 4]);
        order.project(-1000., 36.);
        assert_eq!(projection(&order), [1, 2, 4, 0, 3, 5, 6]);
        order.project(2., 36.);
        assert_eq!(projection(&order), [0, 1, 2, 3, 4, 5, 6]);
    }
}
