//! A transient companion window for editing a drawer while it remains visible.
use super::*;

fn panel_bounds(drawer: Phys, work: Phys, scale: f64) -> Phys {
    let dip = |n: f64| (n * scale).round() as i32;
    let (w, h, gap) = (dip(300.), dip(388.), dip(10.));
    let edges = [
        (drawer.right + gap, drawer.top),
        (drawer.left - w - gap, drawer.top),
        (drawer.left, drawer.bottom + gap),
        (drawer.left, drawer.top - h - gap),
    ];
    // Small monitors can have less than a panel's width on either side.
    // Minimize overlap after clamping. In a tie prefer the right side.
    edges
        .into_iter()
        .map(|(x, y)| clamp_rect_to_work(Phys::from_xywh(x, y, w, h), to_rect_px(work)))
        .min_by_key(|p| {
            let x = (drawer.right.min(p.right + gap) - drawer.left.max(p.left - gap)).max(0);
            let y = (drawer.bottom.min(p.bottom + gap) - drawer.top.max(p.top - gap)).max(0);
            i64::from(x) * i64::from(y)
        })
        .unwrap()
}

impl AppRuntime {
    pub(super) fn close_editor(&mut self, generation: u64, cx: &mut Cx<'_>) {
        if generation != 0 && generation != self.w.editor_generation {
            return;
        }
        self.w.editor_generation = self.w.editor_generation.wrapping_add(1).max(1);
        self.upd(cx, |ctrl, _| ctrl.set_appearance_editor(None));
        if let Some(view) = self.w.editor.take() {
            let _ = view.0.update(cx, |_, w, _| w.remove_window());
        }
    }

    pub(super) fn open_editor(&mut self, id: Uuid, cx: &mut Cx<'_>) {
        let Some((org, _, settings)) = self.org_snap(id, cx) else {
            return;
        };
        if !self.w.orgs.contains_key(&id) || self.c.read(cx).is_quick_hide_active() {
            return;
        }
        self.close_editor(0, cx);
        let generation = self.w.editor_generation;
        let (anchor, sc) = org_phys_rect(&org, true, &settings, 0, &collect_core_displays());
        let center = Pt::new(
            anchor.left + anchor.width() / 2,
            anchor.top + anchor.height() / 2,
        );
        let Ok(display) = display_from_point(center) else {
            return;
        };
        let rect = panel_bounds(anchor, display.work_area, sc);
        let mut opts = win_opts(
            dip_bounds(rect, sc, 24., 24.),
            WindowKind::PopUp,
            ORG_MAT.0,
            true,
            false,
        );
        select_display(&mut opts, &display);
        opts.is_movable = false;
        let auto_close = self.shot_dir.is_none();
        let station = org.placement_mode == PlaceMode::Station;
        self.upd(cx, |c, _| c.set_appearance_editor(Some(id)));
        self.open_win_opt(
            true,
            opts,
            cx,
            move |w, ctx, cx| {
                if let Some(h) = ctx.hwnd {
                    let _ = (
                        apply_tool_window_style(h, false),
                        set_transitions_disabled(h, true),
                        set_window_bounds(h, rect),
                    );
                    apply_material(h, ORG_MAT.1, ORG_MAT.2, ctx.dark);
                }
                on_close(w, ctx.weak, cx, move |rt, _, cx| {
                    if rt.w.editor_generation == generation {
                        rt.w.editor = None;
                        rt.close_editor(generation, cx);
                    }
                    true
                });
                cx.new(|cx| {
                    DrawerAppearanceView::new(ctx.ctrl, id, generation, station, auto_close, w, cx)
                })
            },
            move |rt, outcome, cx| {
                let Some((view, _)) = outcome else {
                    rt.close_editor(generation, cx);
                    return;
                };
                if rt.w.editor_generation != generation || !rt.w.orgs.contains_key(&id) {
                    let _ = view.0.update(cx, |_, w, _| w.remove_window());
                    rt.close_editor(generation, cx);
                    return;
                }
                let _ = view.0.update(cx, |_, w, cx| {
                    w.bounds_changed(cx);
                    w.activate_window();
                });
                rt.w.editor = Some(view);
            },
        );
    }

    pub(super) fn dismiss_editor_for(&mut self, id: Uuid, cx: &mut Cx<'_>) {
        if self.c.read(cx).appearance_editor() == Some(id) {
            self.close_editor(0, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appearance_panel_fits_on_its_monitor_and_keeps_the_drawer_clear() {
        let work = Phys::from_xywh(-3840, -600, 3840, 2048);
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for drawer in [
                Phys::from_xywh(-3840, -600, 600, 500),
                Phys::from_xywh(-600, 980, 600, 460),
                Phys::from_xywh(-3700, -590, 3600, 640),
                Phys::from_xywh(-3700, 780, 3600, 640),
            ] {
                let panel = panel_bounds(drawer, work, scale);
                assert!(panel.left >= work.left && panel.right <= work.right);
                assert!(panel.top >= work.top && panel.bottom <= work.bottom);
                assert!(
                    panel.left > drawer.right
                        || panel.right < drawer.left
                        || panel.top > drawer.bottom
                        || panel.bottom < drawer.top
                );
            }
        }
        let small = Phys::from_xywh(10, 10, 500, 400);
        let panel = panel_bounds(small, small, 2.);
        assert!(panel.width() <= small.width() && panel.height() <= small.height());
    }
}
