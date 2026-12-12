//! Isolated, opt-in interaction checks using the actual drawer view.
use super::*;

impl OrganizerWindowView {
    /// Move a synthetic grab point through the real desktop drag handlers.
    /// Never move the OS cursor or send input to the user's desktop.
    pub fn qa_drag_to_display(&mut self, point: PP, w: &mut W, cx: &mut Cx) -> Option<PR> {
        if !self.ctrl(cx).paths().is_test_mode {
            return None;
        }
        let grip = gpui_kit::point(px(20.), px(24.));
        self.start_win_drag(grip, false, true, w, cx);
        let d = self.aux.win_drag.as_mut()?;
        let scale = w.scale_factor();
        d.start_cur = PP::new(
            d.start_rect.left + (20. * scale).round() as i32,
            d.start_rect.top + (24. * scale).round() as i32,
        );
        self.advance_win_drag(point, None, w, cx);
        let held = live_rect(w);
        self.finish_win_drag(true, w, cx);
        held
    }

    pub fn qa_drag_target(&self) -> Option<(usize, usize)> {
        self.list_drag
            .as_ref()
            .filter(|d| d.active)
            .map(|d| (d.source_index, d.target()))
    }

    pub fn qa_renaming(&self) -> bool {
        self.renaming_title
    }

    /// Last phase sent to the renderer.
    pub fn qa_transition(&self) -> (f32, bool) {
        (self.tx.spring.value(), self.tx.is_in_morph())
    }

    /// Exercise the same input entity and scope switch as a click on the header.
    pub fn qa_search_input(&mut self, query: &str, all: bool, w: &mut W, cx: &mut Cx) -> bool {
        if !self.ctrl(cx).paths().is_test_mode {
            return false;
        }
        if self.search.is_none() {
            self.toggle_filter_bar(w, cx);
        }
        if self.search_all() != all {
            self.switch_search_scope(w, cx);
        }
        let Some(s) = &self.search else { return false };
        s.input
            .update(cx, |input, cx| input.set_value(query.to_string(), w, cx));
        s.input.focus_handle(cx).is_focused(w)
    }

    /// Inspect only the last materialized rows. Never trigger a search here.
    pub fn qa_search_results(&self, query: &str) -> Option<(usize, usize, String)> {
        self.search.as_ref()?.qa_results(query)
    }

    pub fn qa_panel(&mut self, panel: &str, w: &mut W, cx: &mut Cx) {
        if !self.ctrl(cx).paths().is_test_mode {
            return;
        }
        match panel {
            "current" => {
                if self.search.is_none() {
                    self.toggle_filter_bar(w, cx);
                }
                if let Some(s) = &self.search {
                    s.input
                        .update(cx, |input, cx| input.set_value("草图", w, cx));
                }
            }
            "all" => {
                self.switch_search_scope(w, cx);
                if let Some(s) = &self.search {
                    s.input
                        .update(cx, |input, cx| input.set_value("资料", w, cx));
                }
            }
            "appearance" => self.open_personalization(w, cx),
            "retry-open" => self.retry_launch(w, cx),
            "drag-row" | "drag-up" | "drag-back" | "release-row" | "cancel-row" => {
                let Some(org) = self.org(cx) else { return };
                let items = self.filtered_items(cx).0;
                if items.len() < 4 || !is_compact_list(&org) {
                    return;
                }
                let m = CompactListMetrics::compute(&org, items.len());
                let origin = self.list_motion.viewport_origin();
                let row = |i: usize| {
                    gpui_kit::point(
                        origin.x + px(42.),
                        origin.y + px((m.insets[2] + m.row_extent() * (i as f64 + 0.5)) as f32),
                    )
                };
                let button = MouseButton::Left;
                let modifiers = Default::default();
                if panel == "cancel-row" {
                    self.on_key_down(
                        &KeyDownEvent {
                            keystroke: gpui_kit::Keystroke::parse("escape").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        w,
                        cx,
                    );
                } else if panel == "release-row" {
                    let position = self
                        .list_drag
                        .as_ref()
                        .map_or(row(2), |d| d.current_window_pos);
                    self.on_global_up(
                        &MUp {
                            button,
                            position,
                            modifiers,
                            click_count: 1,
                        },
                        w,
                        cx,
                    );
                } else {
                    let (from, to) = match panel {
                        "drag-up" => (2, 0),
                        "drag-back" => (2, 1),
                        _ => (1, 2),
                    };
                    self.on_list_row_down(
                        from,
                        &MDown {
                            button,
                            position: row(from),
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        },
                        w,
                        cx,
                    );
                    let mut position = row(to);
                    position.y += px(3.);
                    self.on_global_move(
                        &MMove {
                            position,
                            pressed_button: Some(button),
                            modifiers,
                        },
                        w,
                        cx,
                    );
                }
            }
            _ => {
                self.close_filter_bar(w, cx);
                self.close_personalization(w, cx);
            }
        }
    }
    pub fn set_qa_header_hover(&mut self, hov: bool, cx: &mut Cx) {
        (self.panel_hovered, self.header_hovered) = (hov, hov);
        cx.notify();
    }

    /// Exercise the normal recognizer with an individual press/release. The
    /// sandbox passes a link to its own --smoke-check, never a user's item.
    pub fn qa_press_link(&mut self, path: &Path, second: bool, w: &mut W, cx: &mut Cx) -> bool {
        let Some(org) = self.org(cx) else {
            return false;
        };
        if !self.ctrl(cx).paths().is_test_mode || path.extension().is_none_or(|x| x != "lnk") {
            return false;
        }
        let items = self.filtered_items(cx).0;
        let Some(idx) = items.iter().position(|it| Path::new(&it.full_path) == path) else {
            return false;
        };
        let list = is_compact_list(&org);
        let mut position = if list {
            let m = CompactListMetrics::compute(&org, items.len());
            let o = self.list_motion.viewport_origin();
            gpui_kit::point(
                o.x + px(42.),
                o.y + px((m.insets[2] + m.row_extent() * (idx as f64 + 0.5)) as f32),
            )
        } else {
            let slots = IconGridState::resolve_slots(
                &items,
                &org,
                self.ctrl(cx).settings().free_grid_placement_enabled,
                false,
            );
            let m = IconGridMetrics::compute(&org, &slots, true);
            let c = m.slot_origin(slots.get(idx).copied().unwrap_or(idx as i32));
            let o = self.grid_state.viewport_origin();
            gpui_kit::point(
                o.x + px((c.x + m.cell_width * 0.5) as f32),
                o.y + px((c.y + m.cell_height * 0.5) as f32),
            )
        };
        // Simulate DPI rounding past the system's smaller double-click box.
        if second {
            position.x += px(5.);
        }
        let button = MouseButton::Left;
        let modifiers = Default::default();
        let click_count = 1;
        let press = MDown {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        };
        if list {
            self.on_list_row_down(idx, &press, w, cx);
        } else {
            self.on_grid_item_down(idx, &press, w, cx);
        }
        self.on_global_up(
            &MUp {
                button,
                position,
                modifiers,
                click_count,
            },
            w,
            cx,
        );
        self.grid_state
            .selection
            .contains(&items[idx].relative_name)
    }
}
