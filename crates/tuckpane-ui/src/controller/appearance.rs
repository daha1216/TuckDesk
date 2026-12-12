//! Sparse appearance overrides. A tab group owns a separate copy of its host's
//! local settings so splitting restores each member's original appearance.
use super::*;
use crate::theme::material_radius_index;
use serde_json::Value;
use tuckpane_core::models::{NewUserDefaults, ThemeBackgroundMode, ThemeValues};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Property {
    Solid,
    Color(bool),
    Opacity(bool),
    Radius(bool),
    Blur,
}
use Property::*;
const FIELDS: [Property; 8] = [
    Solid,
    Color(true),
    Color(false),
    Opacity(true),
    Opacity(false),
    Radius(true),
    Radius(false),
    Blur,
];
impl Property {
    fn key(self, merged: bool) -> &'static str {
        macro_rules! key {
            ($name:literal) => {
                if merged {
                    concat!("Group.", $name)
                } else {
                    $name
                }
            };
        }
        match self {
            Solid => key!("Solid"),
            Color(true) => key!("SolidColor"),
            Color(false) => key!("GlassColor"),
            Opacity(true) => key!("SolidOpacity"),
            Opacity(false) => key!("GlassOpacity"),
            Radius(true) => key!("SolidRadius"),
            Radius(false) => key!("GlassRadius"),
            Blur => key!("Blur"),
        }
    }
}

fn owner(state: &AppStateV2, id: Uuid) -> (Uuid, bool) {
    state
        .extensions
        .tab_groups
        .iter()
        .find_map(|(&host, members)| members.contains(&id).then_some((host, true)))
        .unwrap_or((id, false))
}

/// On creation copy only explicit fields, leaving inherited fields live.
pub(super) fn start_group(state: &mut AppStateV2, host: Uuid) {
    if let Some(values) = state.extensions.appearance_overrides.get_mut(&host) {
        for property in FIELDS {
            values.remove(property.key(true));
            if let Some(value) = values.get(property.key(false)).cloned() {
                values.insert(property.key(true).into(), value);
            }
        }
    }
}

pub(super) fn move_group(state: &mut AppStateV2, old: Uuid, next: Option<Uuid>) {
    if next == Some(old) {
        return;
    }
    let map = &mut state.extensions.appearance_overrides;
    for property in FIELDS {
        let key = property.key(true);
        let value = map.get_mut(&old).and_then(|values| values.remove(key));
        if let Some(id) = next {
            if let Some(value) = value {
                map.entry(id).or_default().insert(key.into(), value);
            } else if let Some(values) = map.get_mut(&id) {
                values.remove(key);
            }
        }
    }
    if map.get(&old).is_some_and(BTreeMap::is_empty) {
        map.remove(&old);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawerAppearance {
    pub theme: ThemeValues,
    colors: [u32; 2],
    radii: [f64; 2],
}
impl DrawerAppearance {
    pub fn resolve(state: &AppStateV2, id: Uuid, target: ThemeTarget) -> Self {
        let s = &state.global_settings;
        let mut theme = s.get_theme(target).normalize();
        let (host, merged) = owner(state, id);
        let fields = state.extensions.appearance_overrides.get(&host);
        let read = |field: Property| fields?.get(field.key(merged));
        let number = |field, default, limit| {
            read(field)
                .and_then(Value::as_f64)
                .unwrap_or(default)
                .clamp(0.0, limit)
        };
        let colors = [true, false].map(|solid| {
            let default = if theme.solid_color_mode == solid {
                theme.color_argb
            } else {
                s.inactive_material_colors[usize::from(target == ThemeTarget::Station)].unwrap_or(
                    if solid {
                        NewUserDefaults::SOLID_COLOR_ARGB
                    } else {
                        NewUserDefaults::GLASS_COLOR_ARGB
                    },
                )
            };
            read(Color(solid))
                .and_then(Value::as_u64)
                .and_then(|x| u32::try_from(x).ok())
                .unwrap_or(default)
                | 0xFF00_0000
        });
        let radii = [true, false].map(|solid| {
            number(
                Radius(solid),
                s.material_radii[material_radius_index(target, solid)],
                36.0,
            )
        });
        if let Some(solid) = read(Solid).and_then(Value::as_bool) {
            theme.solid_color_mode = solid;
            theme.fully_transparent = false;
        }
        theme.color_argb = colors[usize::from(!theme.solid_color_mode)];
        theme.transparency = number(Opacity(false), theme.transparency, 1.0);
        theme.solid_opacity = number(Opacity(true), theme.solid_opacity, 1.0);
        theme.blur_strength = number(Blur, theme.blur_strength, 2.0);
        Self {
            theme,
            colors,
            radii,
        }
    }
    pub fn radius(self) -> f32 {
        self.radii[usize::from(!self.theme.solid_color_mode)] as f32
    }
    pub fn blur_px(self) -> u8 {
        if self.theme.background_mode() != ThemeBackgroundMode::Glass
            || self.theme.blur_strength <= 0.01
        {
            return 0;
        }
        (self.theme.blur_strength * NewUserDefaults::GLASS_BLUR_PX)
            .round()
            .max(1.0) as u8
    }
    fn value(self, p: Property) -> Value {
        match p {
            Solid => self.theme.solid_color_mode.into(),
            Color(s) => self.colors[usize::from(!s)].into(),
            Radius(s) => self.radii[usize::from(!s)].into(),
            Opacity(true) => self.theme.solid_opacity.into(),
            Opacity(false) => self.theme.transparency.into(),
            Blur => self.theme.blur_strength.into(),
        }
    }
}

fn edit(
    state: &mut AppStateV2,
    id: Uuid,
    changes: impl IntoIterator<Item = (Property, Option<Value>)>,
) {
    let (host, merged) = owner(state, id);
    let map = &mut state.extensions.appearance_overrides;
    let values = map.entry(host).or_default();
    for (field, value) in changes {
        let key = field.key(merged);
        if let Some(v) = value {
            values.insert(key.into(), v);
        } else {
            values.remove(key);
        }
    }
    if values.is_empty() {
        map.remove(&host);
    }
}

pub(crate) enum AppearanceChange {
    Field(Property, Option<Value>),
    Reset,
    Paste,
}

impl AppController {
    pub(crate) fn has_local_field(&self, id: Uuid, field: Property) -> bool {
        let (host, merged) = owner(&self.state, id);
        self.state
            .extensions
            .appearance_overrides
            .get(&host)
            .is_some_and(|m| m.contains_key(field.key(merged)))
    }
    pub(crate) fn copy_appearance(&mut self, id: Uuid, target: ThemeTarget) {
        self.rt.appearance_clipboard = Some(DrawerAppearance::resolve(&self.state, id, target));
    }
    pub(crate) fn can_paste_appearance(&self) -> bool {
        self.rt.appearance_clipboard.is_some()
    }
    pub(crate) fn update_appearance(
        &mut self,
        id: Uuid,
        change: AppearanceChange,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_writable()?;
        if self.organizer(id).is_none() {
            return Ok(());
        }
        let clip = self.rt.appearance_clipboard;
        if matches!(change, AppearanceChange::Paste) && clip.is_none() {
            return Ok(());
        }
        let s = &mut self.state;
        match change {
            AppearanceChange::Field(p, value) => edit(s, id, [(p, value)]),
            AppearanceChange::Reset => edit(s, id, FIELDS.map(|p| (p, None))),
            AppearanceChange::Paste => edit(s, id, FIELDS.map(|p| (p, clip.map(|a| a.value(p))))),
        }
        self.enqueue_state();
        cx.emit(super::AppEvent::DrawerAppearanceChanged(id));
        Ok(())
    }
    pub(crate) fn monitor_for_appearance(
        &self,
        target: ThemeTarget,
        appearance: DrawerAppearance,
        rect: PhysicalRect,
    ) -> Option<CachedMonitorBackdrop> {
        let desired = appearance.blur_px();
        if desired == 0 {
            return None;
        }
        let all = self.monitor_backdrops(target);
        // While a new blur is rendering, keep the closest available wallpaper
        // behind the glass. Dropping it would flash the unblurred desktop.
        let index = all.partition_point(|b| b.blur_px < desired);
        let amount = match (
            all.get(index),
            index.checked_sub(1).and_then(|i| all.get(i)),
        ) {
            (Some(b), Some(a)) if desired - a.blur_px < b.blur_px - desired => a.blur_px,
            (Some(b), _) => b.blur_px,
            (None, Some(a)) => a.blur_px,
            (None, None) => return None,
        };
        let from = all.partition_point(|b| b.blur_px < amount);
        let to = all.partition_point(|b| b.blur_px <= amount);
        pick_monitor_backdrop_for_rect(&all[from..to], rect).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paste_keeps_both_materials_and_reset_leaves_unrelated_fields_alone() {
        let mut state = AppStateV2::default();
        let (source, destination) = (Uuid::new_v4(), Uuid::new_v4());
        let look = |s: &AppStateV2, id| DrawerAppearance::resolve(s, id, ThemeTarget::Organizer);
        let defaults = look(&state, destination);
        edit(
            &mut state,
            source,
            [
                (Color(true), Some(0xff010203_u32.into())),
                (Color(false), Some(0xff102030_u32.into())),
                (Solid, Some(true.into())),
                (Radius(true), Some(0.into())),
                (Radius(false), Some(36.into())),
                (Opacity(false), Some(0.64.into())),
            ],
        );
        state
            .extensions
            .appearance_overrides
            .entry(destination)
            .or_default()
            .insert("Other".into(), 42.into());
        let copy = look(&state, source);
        edit(
            &mut state,
            destination,
            FIELDS.map(|p| (p, Some(copy.value(p)))),
        );
        assert_eq!(look(&state, destination), copy);
        edit(&mut state, destination, [(Solid, Some(false.into()))]);
        let frost = look(&state, destination);
        assert_eq!(frost.theme.color_argb, 0xff102030);
        assert_eq!(frost.radius(), 36.);
        assert_eq!(frost.theme.transparency, 0.64);
        assert_eq!(look(&state, source).radius(), 0.);
        edit(&mut state, destination, FIELDS.map(|p| (p, None)));
        assert_eq!(look(&state, destination), defaults);
        assert_eq!(
            state.extensions.appearance_overrides[&destination]["Other"],
            42
        );
    }

    #[test]
    fn individual_fields_track_global_defaults_and_survive_tab_group_changes() {
        let mut st = AppStateV2::default();
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let look = |s: &AppStateV2, id| DrawerAppearance::resolve(s, id, ThemeTarget::Organizer);
        edit(
            &mut st,
            a,
            [
                (Solid, Some(false.into())),
                (Radius(false), Some(25.into())),
            ],
        );
        edit(
            &mut st,
            b,
            [(Solid, Some(true.into())), (Radius(true), Some(8.into()))],
        );
        st.global_settings.theme_blur_strength = 0.5;
        assert_eq!((look(&st, a).radius(), look(&st, a).blur_px()), (25., 12));
        let originals = [a, b, c].map(|id| look(&st, id));
        start_group(&mut st, a);
        st.extensions.tab_groups.insert(a, vec![c, b, a]);
        assert_eq!(look(&st, b), originals[0]);
        edit(&mut st, b, [(Radius(false), None), (Blur, Some(2.into()))]);
        assert_eq!(look(&st, a).blur_px(), 48);
        assert_eq!(look(&st, c).radius(), 19.);
        st.extensions.tab_groups.clear();
        st.extensions.tab_groups.insert(c, vec![c, b]);
        move_group(&mut st, a, Some(c));
        assert_eq!(look(&st, b).blur_px(), 48);
        move_group(&mut st, c, None);
        st.extensions.tab_groups.clear();
        assert_eq!(originals, [a, b, c].map(|id| look(&st, id)));
    }
}
