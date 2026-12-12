//! A reorder becomes a Windows Shell drag once it leaves the drawer.
//! Releasing outside must never commit a proposed order or a single click.
use super::*;

impl OrganizerWindowView {
    pub(super) fn maybe_export(&mut self, ev: &MMove, w: &W, cx: &mut Cx) {
        if self.exporting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let paths = if let Some((start, path)) = &self.station.drag {
            if !moved_past(ev.position, *start, 6.) {
                return;
            }
            vec![path.clone()]
        } else {
            let Some(index) = self
                .grid_state
                .drag
                .as_ref()
                .filter(|d| d.active)
                .map(|d| d.source_index)
                .or_else(|| {
                    self.list_drag
                        .as_ref()
                        .filter(|d| d.active)
                        .map(|d| d.source_index)
                })
            else {
                return;
            };
            let vp = w.viewport_size();
            let slop = px(4.);
            let p = ev.position;
            if p.x >= -slop && p.y >= -slop && p.x <= vp.width + slop && p.y <= vp.height + slop {
                return;
            }
            let (items, _) = self.filtered_items(cx);
            let Some(item) = items.get(index) else {
                self.cancel_item_drag(cx);
                return;
            };
            if item.kind == WK::Organizer {
                return;
            }
            let selection = &self.grid_state.selection;
            let multi = selection.contains(&item.relative_name) && selection.count() > 1;
            items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    let selected = i == index || multi && selection.contains(&it.relative_name);
                    (selected && it.kind != WK::Organizer && !it.full_path.is_empty())
                        .then(|| PathBuf::from(&it.full_path))
                })
                .collect()
        };
        self.exporting = !paths.is_empty() && is_primary_mouse_button_down();
        self.cancel_item_drag(cx);
        if self.exporting {
            self.ctrl(cx).begin_file_drag(self.organizer_id, paths);
        }
        cx.notify();
    }

    pub fn file_drag_ended(&mut self, owner: Uuid, error: Option<String>, cx: &mut Cx) {
        if self.organizer_id != owner || !self.exporting {
            return;
        }
        self.exporting = false;
        self.sync_busy(cx);
        if let Some(message) = error {
            self.show_toast(message, cx);
        }
        cx.notify();
    }
}
