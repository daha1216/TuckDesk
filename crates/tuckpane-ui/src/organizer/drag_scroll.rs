//! Edge scrolling is driven by the active pointer, independent of display
//! refresh rate. Recompute the hit target as the content moves under it.
use super::*;

#[derive(Default)]
pub(super) struct DragScroll {
    pointer: Option<MMove>,
    clock: LazyFrameClock,
}
impl DragScroll {
    pub(super) fn clear(&mut self) {
        self.pointer = None;
        self.clock.reset();
    }
    pub(super) fn track(&mut self, ev: &MMove) {
        self.pointer = Some(ev.clone());
    }
}

fn velocity(y: f64, height: f64, extent: f64) -> f64 {
    if height <= 1. || !y.is_finite() {
        return 0.;
    }
    let zone = (height * 0.18).min(36.);
    let depth = 1. - y.min(height - y).clamp(0., zone) / zone;
    let speed = (extent * 9.).clamp(240., 900.);
    depth * depth * speed * if y < height / 2. { -1. } else { 1. }
}

impl OrganizerWindowView {
    pub(super) fn drag_scroll_active(&self) -> bool {
        self.grid_state.drag.as_ref().is_some_and(|d| d.active)
            || self.list_drag.as_ref().is_some_and(|d| d.active)
            || self.grid_state.marquee.as_ref().is_some_and(|d| d.active)
    }

    pub(super) fn tick_drag_scroll(
        &mut self,
        (list, vh, extent, ch): (bool, f64, f64, f64),
        old: f64,
        w: &mut W,
        cx: &mut Cx,
    ) -> bool {
        let Some(ev) = self.aux.drag_scroll.pointer.clone() else {
            return false;
        };
        let top = if list {
            self.list_motion.viewport_origin().y
        } else {
            self.grid_state.viewport_origin().y
        };
        let y = f64::from(f32::from(ev.position.y - top));
        let v = velocity(y, vh, extent);
        let limit = (ch - vh).max(0.);
        let cur = self.scroll_state.current_offset;
        let at_edge = v < 0. && cur > 0. || v > 0. && cur < limit;
        if at_edge && !self.aux.scroll_active {
            let dt = f64::from(self.aux.drag_scroll.clock.step_at(Instant::now())).min(0.05);
            self.snap_scroll((cur + dt * v).clamp(0., limit));
        } else {
            self.aux.drag_scroll.clock.reset();
        }
        let delta = self.scroll_state.current_offset - old;
        if delta.abs() > f64::EPSILON {
            if let Some(d) = &mut self.grid_state.drag {
                d.scroll_delta += delta as f32;
            }
            if list {
                self.on_list_ptr(&ev, false, w, cx);
            } else {
                self.advance_grid_drag(&ev, w, cx);
            }
        }
        at_edge
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn center_is_still_and_speed_ramps_symmetrically_at_edges() {
        assert_eq!(velocity(125., 250., 90.), 0.);
        assert_eq!(velocity(8., 250., 90.), -velocity(242., 250., 90.));
        assert!(velocity(248., 250., 90.) > velocity(233., 250., 90.));
        assert_eq!(velocity(-99., 250., 260.), -900.);
    }
}
