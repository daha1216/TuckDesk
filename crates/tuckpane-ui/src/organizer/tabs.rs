//! Folder identity stays in the controller. A tab strip only selects a member.

use gpui_kit::assets::IconName;
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::{
    Div, FontWeight, InteractiveElement as _, ParentElement as _, ScrollDelta, ScrollEvent,
    Styled as _, div, px,
};
use uuid::Uuid;

use super::shared::{
    OrgUiExt as _, SurfaceContext, bg_states, center_box, icon_el, on_lmb_safe, row_center, uid,
};
use super::{AppC, Cx, Or, OrganizerWindowView, PM};
use crate::motion::{LiquidSpring1D, SpringParams};

#[derive(Debug, Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = tuckpane_organizer_menu, no_json)]
pub(super) struct MergeInto {
    pub host: Uuid,
}

#[derive(Debug, Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = tuckpane_organizer_menu, no_json)]
pub(super) struct SwitchTo {
    pub tab: Uuid,
}

pub(super) struct Grouping {
    pub targets: Vec<(Uuid, String)>,
    pub merged: bool,
}

impl Grouping {
    pub(super) fn for_menu(ctrl: &AppC, org: &Or) -> Option<Self> {
        let allowed = |o: &Or| {
            o.container_organizer_id.is_none()
                && matches!(o.placement_mode, PM::Positioned | PM::Floating)
        };
        if !allowed(org) {
            return None;
        }
        let members = ctrl.drawer_tabs(org.id);
        let targets = ctrl
            .root_organizers()
            .into_iter()
            .filter(|other| allowed(other) && !members.iter().any(|o| o.id == other.id))
            .map(|other| (other.id, other.name.clone()))
            .collect();
        Some(Self {
            targets,
            merged: members.len() > 1,
        })
    }
}

/// Conserve title space on narrow drawers. The active tab is always visible.
fn visible_range(active: usize, len: usize, width: f32) -> std::ops::Range<usize> {
    let slots = if width >= len as f32 * 66.0 {
        len
    } else {
        (((width - 26.0) / 66.0) as usize).max(1).min(len)
    };
    let first = active.saturating_sub(slots / 2).min(len - slots);
    first..first + slots
}

fn wheel_step(distance: &mut f32, delta: ScrollDelta) -> Option<isize> {
    let dy = match delta {
        ScrollDelta::Lines(p) => p.y * 32.0,
        ScrollDelta::Pixels(p) => f32::from(p.y),
    };
    if !dy.is_finite() || dy == 0.0 {
        return None;
    }
    if dy.signum() != distance.signum() {
        *distance = 0.0;
    }
    *distance += dy;
    if distance.abs() < 26.0 {
        return None;
    }
    *distance = 0.0;
    Some(if dy > 0.0 { -1 } else { 1 })
}

impl OrganizerWindowView {
    pub fn activate_tab_in_place(&mut self, target: Uuid, w: &mut gpui_kit::Window, cx: &mut Cx) {
        let old = self.organizer_id;
        let ctrl = self.ctrl(cx);
        let members = ctrl.drawer_tabs(target);
        let index = |id| members.iter().position(|o| o.id == id).unwrap_or(0) as f32;
        let (from, to) = (index(old), index(target));
        let expanded = ctrl.is_organizer_expanded(target);
        let reduce = self.reduce(w, cx);
        let mut marker = self
            .aux
            .tab_marker
            .take()
            .unwrap_or_else(|| LiquidSpring1D::new(from, SpringParams::new(36., 0.95)));
        marker.set_target(to);
        let hovered = self.panel_hovered;
        let wheel = self.aux.tab_scroll;
        self.reset_on_collapse(cx);
        self.organizer_id = target;
        self.grid_state = Default::default();
        self.list_motion = Default::default();
        self.overlays = Default::default();
        self.groups = Default::default();
        self.aux = Default::default();
        self.aux.tab_scroll = wheel;
        self.aux.tab_marker = (!reduce && expanded).then_some(marker);
        self.aux.rect_dirty = true;
        self.panel_hovered = hovered;
        self.tx = super::DrawerTransition::new(expanded);
        self.prefetch_icons(cx);
        cx.notify();
    }

    pub(super) fn switch_tab(&mut self, target: Uuid, cx: &mut Cx) {
        let host = self.organizer_id;
        if host != target {
            self.aux.dbl_click.reset();
            self.upd(cx, |controller, cx| {
                controller.select_drawer_tab(host, target, cx)
            });
        }
    }
}

pub(super) fn strip(
    view: &OrganizerWindowView,
    width: f32,
    sc: &SurfaceContext,
    cx: &mut Cx,
) -> Option<Div> {
    let ctrl = view.ctrl(cx);
    let current = view.organizer_id;
    let ids = ctrl
        .state()
        .extensions
        .tab_groups
        .values()
        .find(|ids| ids.contains(&current))?;
    // Use the same stable display order as drawer_tabs without cloning all the item slots each frame.
    let members: Vec<_> = ctrl
        .active_organizers()
        .filter(|o| ids.contains(&o.id))
        .map(|o| (o.id, o.name.clone()))
        .collect();
    let count = members.len();
    if count < 2 {
        return None;
    }
    let active = members.iter().position(|(id, _)| *id == current)?;
    let range = visible_range(active, count, width);
    let overflow = range.len() < count;
    // On the smallest drawer reserve the full picker instead of clipping it behind a label.
    let picker_only = overflow && width < 50.;
    let available = if overflow {
        (width - 26.0).max(0.)
    } else {
        width
    };
    let cell = (available / range.len() as f32).min(116.0);
    let (tokens, surface) = (&sc.tokens, &sc.surface);
    let mut row = row_center().relative().min_w_0().h(px(32.0));
    let marker = view
        .aux
        .tab_marker
        .as_ref()
        .map_or(active as f32, |spring| spring.value());
    let column = (marker - range.start as f32).clamp(0., (range.len() - 1) as f32);
    let marker_width = (cell * 0.48).clamp(12., 49.);
    let marker_x = cell * (column + 0.5) - marker_width * 0.5;
    let indicator = div()
        .absolute()
        .bottom_0()
        .left(px(marker_x))
        .w(px(marker_width))
        .h(px(2.))
        .rounded_full()
        .bg(tokens.accent);
    let labels = if picker_only {
        &[][..]
    } else {
        row = row.child(indicator);
        &members[range]
    };
    for (id, name) in labels {
        let target = *id;
        let selected = current == target;
        let item = center_box()
            .id(("drawer-tab", uid(target)))
            .cursor_pointer();
        let item = item
            .w(px((cell - 2.0).max(12.0)))
            .h(px(26.0))
            .mx(px(1.0))
            .r(8.0);
        let item = bg_states(item, tokens.control_bg_hover, tokens.control_bg_active);
        let ink = if selected {
            surface.ink
        } else {
            surface.ink_muted
        };
        let label = div().min_w_0().px(px(4.0)).txt(
            13.0,
            if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            },
            ink,
        );
        let label = label.nowrap_clip().text_ellipsis().child(name.clone());
        let button = on_lmb_safe(
            item.child(label),
            move |v, ev, w, cx| {
                if selected {
                    v.start_win_drag(ev.position, ev.click_count == 2, false, w, cx);
                } else {
                    v.switch_tab(target, cx);
                }
            },
            cx,
        );
        row = row.child(button);
    }
    if overflow {
        let picker = center_box()
            .id("drawer-tab-picker")
            .cursor_pointer()
            .sq(width.min(24.0))
            .r(7.0);
        let picker = bg_states(picker, tokens.control_bg_hover, tokens.control_bg_active);
        let picker = picker.child(icon_el(IconName::ChevronDown, 13.0, surface.ink));
        row = row.child(on_lmb_safe(
            picker,
            move |v, ev, w, cx| {
                let mut menu = NativeMenu::new();
                for member in v.ctrl(cx).drawer_tabs(current) {
                    let tab = member.id;
                    menu = menu.menu_with_check(
                        member.name,
                        tab == current,
                        Box::new(SwitchTo { tab }),
                    );
                }
                v.mark_menu_open(cx);
                w.focus(&v.focus_handle, cx);
                menu.show(ev.position, w, cx);
            },
            cx,
        ));
    }
    let on_scroll = cx.listener(move |v, event: &ScrollEvent, _, cx| {
        if event.modifiers.control {
            return;
        }
        cx.stop_propagation();
        if let Some(direction) = wheel_step(&mut v.aux.tab_scroll, event.delta) {
            let next = (active as isize + direction).rem_euclid(count as isize) as usize;
            v.switch_tab(members[next].0, cx);
        }
    });
    Some(row.on_scroll(on_scroll))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    #[test]
    fn tab_overflow_always_preserves_active_tab() {
        for count in 2..32 {
            for width in [48.0, 125.0, 315.0, 1200.0] {
                for active in 0..count {
                    let visible = visible_range(active, count, width);
                    assert!(visible.contains(&active) && visible.end <= count);
                }
            }
        }
    }

    #[test]
    fn tab_wheel_coalesces_small_trackpad_steps_and_honors_direction_change() {
        let mut distance = 0.0;
        let pixel = |y| ScrollDelta::Pixels(point(px(0.0), px(y)));
        assert_eq!(wheel_step(&mut distance, pixel(12.0)), None);
        assert_eq!(wheel_step(&mut distance, pixel(-14.0)), None);
        assert_eq!(wheel_step(&mut distance, pixel(-14.0)), Some(1));
        assert_eq!(
            wheel_step(&mut distance, ScrollDelta::Lines(point(0.0, 1.0))),
            Some(-1)
        );
    }
}
