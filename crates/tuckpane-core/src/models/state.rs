//! SchemaVersion 16 `AppStateV2` and nested domain models with exact PascalCase JSON compatibility.

use crate::fin_clamp;
use crate::models::{
    AppLanguage, AutoOrganizeSource, CompactVisualStyle, DockOrientation, NoteTheme,
    OrganizerDockEdge, OrganizerExpandedContentMode, OrganizerExpansionMode, OrganizerLayoutMode,
    OrganizerLimits, OrganizerPlacementMode, OrganizerTextColor, PeekHotkeyPreset,
    PerformanceProfile, QuickHideHotkeyPreset, SearchHotkeyPreset, ThemeTarget, ThemeValues,
    WidgetItemKind, deserialize_lenient_note_theme,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;
pub(crate) fn deserialize_null_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
fn clamp_step(v: i32, lo: i32, hi: i32, step: i32) -> i32 {
    ((v.clamp(lo, hi) as f64 / step as f64).round() as i32) * step
}
macro_rules! opt_bool {
    () => {
        false
    };
    ($e:expr) => {
        $e
    };
}
macro_rules! theme_accessors {
    ($( $var:ident => ($c:ident, $t:ident, $b:ident, $s:ident, $o:ident $(, $full:ident)?) );* $(;)?) => {
        pub fn get_theme(&self, target: ThemeTarget) -> ThemeValues {
            match target {
                $( ThemeTarget::$var => ThemeValues {
                    color_argb: self.$c, transparency: self.$t, blur_strength: self.$b,
                    solid_color_mode: self.$s, solid_opacity: self.$o,
                    fully_transparent: opt_bool!($(self.$full)?),
                }, )*
            }
        }
        pub fn set_theme(&mut self, target: ThemeTarget, theme: ThemeValues) {
            let mut v = theme.normalize();
            let current = self.get_theme(target);
            // v16 stores both opacity settings but only the active color. Swap
            // the other color through the local sidecar on a material toggle.
            if current.solid_color_mode != v.solid_color_mode
                && matches!(target, ThemeTarget::Organizer | ThemeTarget::Station)
            {
                let slot = usize::from(target == ThemeTarget::Station);
                let next = self.inactive_material_colors[slot].replace(current.color_argb);
                if current.color_argb == v.color_argb {
                    // An upgraded v16 profile has no second color yet. Retain
                    // its current color and seed the new material independently.
                    v.color_argb = next.unwrap_or_else(||NewUserDefaults::material_color(v.solid_color_mode)) | 0xFF00_0000;
                }
            }
            match target {
                $( ThemeTarget::$var => {
                    self.$c = v.color_argb; self.$t = v.transparency; self.$b = v.blur_strength;
                    self.$s = v.solid_color_mode; self.$o = v.solid_opacity;
                    $( self.$full = v.fully_transparent; )?
                } )*
            }
        }
    };
}
macro_rules! norm_fns {
    ($( f $fn_f:ident($lo_f:expr, $hi_f:expr, $def_f:expr); )* $( i $fn_i:ident($lo_i:expr, $hi_i:expr, $st:expr); )*) => {
        $( pub fn $fn_f(v: f64) -> f64 { fin_clamp(v, $lo_f, $hi_f, $def_f) } )*
        $( pub fn $fn_i(v: i32) -> i32 { clamp_step(v, $lo_i, $hi_i, $st) } )*
    };
}
pascal_struct! {
    pub struct AppStateV2 {
        #[serde(skip)] extensions: super::LocalExtensions = super::LocalExtensions::default(),
        schema_version: i32 = Self::CURRENT_SCHEMA_VERSION,
        #[serde(deserialize_with = "deserialize_null_default")] global_settings: GlobalSettings = GlobalSettings::default(),
        console_placement: Option<ConsolePlacement> = None,
        #[serde(deserialize_with = "deserialize_null_default")] organizers: Vec<OrganizerDefinition> = Vec::new(),
    }
}
impl AppStateV2 {
    pub const CURRENT_SCHEMA_VERSION: i32 = 16;
}
pascal_struct! {
    pub struct GlobalSettings {
        #[serde(skip)] reduce_motion: bool = false,
        #[serde(skip)] material_radii: [f64; 4] = [NewUserDefaults::CORNER_RADIUS_PX; 4],
        #[serde(skip)] inactive_material_colors: [Option<u32>; 2] = [None; 2],
        compact_hover_magnification_enabled: bool = true,
        dock_hover_magnification_enabled: bool = true,
        compact_hover_magnification_scale: f64 = 1.25,
        dock_hover_magnification_scale: f64 = 1.25,
        #[serde(deserialize_with = "deserialize_null_default")] organizer_menu_visibility: BTreeMap<String, bool> = BTreeMap::new(),
        theme_color_argb: u32 = Self::DEFAULT_THEME_COLOR_ARGB,
        theme_transparency: f64 = Self::DEFAULT_THEME_TRANSPARENCY,
        solid_theme_opacity: f64 = 1.0,
        theme_blur_strength: f64 = Self::DEFAULT_THEME_BLUR_STRENGTH,
        solid_color_mode: bool = false,
        edge_glow_enabled: bool = true,
        settings_theme_color_argb: u32 = Self::DEFAULT_THEME_COLOR_ARGB,
        settings_theme_transparency: f64 = Self::DEFAULT_THEME_TRANSPARENCY,
        settings_solid_theme_opacity: f64 = 1.0,
        settings_theme_blur_strength: f64 = Self::DEFAULT_THEME_BLUR_STRENGTH,
        settings_solid_color_mode: bool = false,
        station_theme_color_argb: u32 = Self::DEFAULT_THEME_COLOR_ARGB,
        station_theme_transparency: f64 = Self::DEFAULT_THEME_TRANSPARENCY,
        station_solid_theme_opacity: f64 = 1.0,
        station_theme_blur_strength: f64 = Self::DEFAULT_THEME_BLUR_STRENGTH,
        station_solid_color_mode: bool = false,
        dock_theme_color_argb: u32 = Self::DEFAULT_THEME_COLOR_ARGB,
        dock_theme_transparency: f64 = Self::DEFAULT_THEME_TRANSPARENCY,
        dock_solid_theme_opacity: f64 = 1.0,
        dock_theme_blur_strength: f64 = Self::DEFAULT_THEME_BLUR_STRENGTH,
        dock_solid_color_mode: bool = false,
        dock_fully_transparent: bool = false,
        organizer_text_color: OrganizerTextColor = OrganizerTextColor::Auto,
        #[serde(deserialize_with = "deserialize_lenient_note_theme")] note_theme: NoteTheme = NoteTheme::RainBlue,
        start_with_windows: bool = false,
        language: AppLanguage = AppLanguage::ChineseSimplified,
        default_storage_directory: Option<String> = None,
        performance_profile: PerformanceProfile = PerformanceProfile::Balanced,
        exclusive_expansion: bool = true,
        collapse_on_outside_click: bool = false,
        hide_collapse_indicator: bool = false,
        note_always_on_top: bool = false,
        todo_show_separators: bool = false,
        expand_on_hover: bool = false,
        collapse_on_pointer_leave: bool = false,
        window_alignment_enabled: bool = false,
        remember_expanded_organizer_position: bool = false,
        use_uniform_floating_compact_scale: bool = false,
        uniform_floating_compact_scale: f64 = OrganizerLimits::DEFAULT_COMPACT_SCALE,
        use_uniform_positioned_compact_scale: bool = false,
        uniform_positioned_compact_scale: f64 = OrganizerLimits::DEFAULT_COMPACT_SCALE,
        use_uniform_floating_compact_name_scale: bool = false,
        uniform_floating_compact_name_scale: f64 = Self::MAXIMUM_COMPACT_NAME_SCALE,
        use_uniform_positioned_compact_name_scale: bool = false,
        uniform_positioned_compact_name_scale: f64 = Self::MAXIMUM_COMPACT_NAME_SCALE,
        expanded_name_scale: f64 = Self::MAXIMUM_COMPACT_NAME_SCALE,
        hover_expand_delay_ms: i32 = 350,
        pointer_leave_collapse_delay_ms: i32 = 400,
        station_pointer_leave_collapse_delay_ms: i32 = 400,
        station_activation_distance_dip: i32 = Self::DEFAULT_STATION_ACTIVATION_DISTANCE_DIP,
        station_hover_expand_delay_ms: i32 = Self::DEFAULT_STATION_HOVER_EXPAND_DELAY_MS,
        quick_hide_hotkey: QuickHideHotkeyPreset = QuickHideHotkeyPreset::Off,
        search_hotkey: SearchHotkeyPreset = SearchHotkeyPreset::Off,
        peek_hotkey: PeekHotkeyPreset = PeekHotkeyPreset::Off,
        auto_apply_topology_snapshots: bool = true,
        compact_visual_style: CompactVisualStyle = CompactVisualStyle::GlassTile,
        snap_floating_to_desktop_grid: bool = false,
        desktop_marquee_selection_enabled: bool = true,
        free_grid_placement_enabled: bool = true,
        free_grid_prefer_direct_swap: bool = false,
        auto_sync_desktop_updates_enabled: bool = true,
    }
}
impl GlobalSettings {
    pub const DEFAULT_THEME_COLOR_ARGB: u32 = 0xFFE2_E5E9;
    pub const DEFAULT_THEME_TRANSPARENCY: f64 = 0.35;
    pub const MAXIMUM_THEME_TRANSPARENCY: f64 = 1.0;
    pub const MINIMUM_THEME_BLUR_STRENGTH: f64 = 0.0;
    pub const DEFAULT_THEME_BLUR_STRENGTH: f64 = 1.0;
    pub const MAXIMUM_THEME_BLUR_STRENGTH: f64 = 2.0;
    pub const MINIMUM_HOVER_DELAY_MS: i32 = 100;
    pub const MAXIMUM_HOVER_DELAY_MS: i32 = 2000;
    pub const HOVER_DELAY_STEP_MS: i32 = 50;
    pub const DEFAULT_STATION_ACTIVATION_DISTANCE_DIP: i32 = 16;
    pub const MINIMUM_STATION_ACTIVATION_DISTANCE_DIP: i32 = 4;
    pub const MAXIMUM_STATION_ACTIVATION_DISTANCE_DIP: i32 = 48;
    pub const STATION_ACTIVATION_DISTANCE_STEP_DIP: i32 = 4;
    pub const DEFAULT_STATION_HOVER_EXPAND_DELAY_MS: i32 = 120;
    pub const MINIMUM_STATION_HOVER_EXPAND_DELAY_MS: i32 = 0;
    pub const MAXIMUM_STATION_HOVER_EXPAND_DELAY_MS: i32 = 500;
    pub const STATION_HOVER_EXPAND_DELAY_STEP_MS: i32 = 20;
    pub const MINIMUM_COMPACT_NAME_SCALE: f64 = 0.6;
    pub const MAXIMUM_COMPACT_NAME_SCALE: f64 = 1.0;
    norm_fns! {
        f normalize_compact_name_scale(Self::MINIMUM_COMPACT_NAME_SCALE, Self::MAXIMUM_COMPACT_NAME_SCALE, Self::MAXIMUM_COMPACT_NAME_SCALE);
        f normalize_theme_transparency(0.0, Self::MAXIMUM_THEME_TRANSPARENCY, Self::DEFAULT_THEME_TRANSPARENCY);
        f normalize_solid_theme_opacity(0.0, 1.0, 1.0);
        f normalize_theme_blur_strength(Self::MINIMUM_THEME_BLUR_STRENGTH, Self::MAXIMUM_THEME_BLUR_STRENGTH, Self::DEFAULT_THEME_BLUR_STRENGTH);
        i normalize_hover_delay_ms(Self::MINIMUM_HOVER_DELAY_MS, Self::MAXIMUM_HOVER_DELAY_MS, Self::HOVER_DELAY_STEP_MS);
        i normalize_station_activation_distance_dip(
            Self::MINIMUM_STATION_ACTIVATION_DISTANCE_DIP,
            Self::MAXIMUM_STATION_ACTIVATION_DISTANCE_DIP,
            Self::STATION_ACTIVATION_DISTANCE_STEP_DIP
        );
        i normalize_station_hover_expand_delay_ms(
            Self::MINIMUM_STATION_HOVER_EXPAND_DELAY_MS,
            Self::MAXIMUM_STATION_HOVER_EXPAND_DELAY_MS,
            Self::STATION_HOVER_EXPAND_DELAY_STEP_MS
        );
    }
    pub fn normalize_hover_magnification_scale(v: f64) -> f64 {
        if v.is_finite() {
            (v.clamp(1.0, 1.25) * 100.0).round() / 100.0
        } else {
            1.25
        }
    }
    pub const fn uses_uniform_compact_scale(&self, mode: OrganizerPlacementMode) -> bool {
        match mode {
            OrganizerPlacementMode::Floating => self.use_uniform_floating_compact_scale,
            OrganizerPlacementMode::Positioned => self.use_uniform_positioned_compact_scale,
            _ => false,
        }
    }
    pub fn resolve_compact_scale(&self, mode: OrganizerPlacementMode, req: f64) -> f64 {
        let s = match mode {
            OrganizerPlacementMode::Floating if self.use_uniform_floating_compact_scale => {
                self.uniform_floating_compact_scale
            }
            OrganizerPlacementMode::Positioned if self.use_uniform_positioned_compact_scale => {
                self.uniform_positioned_compact_scale
            }
            _ => req,
        };
        Self::normalize_compact_scale(mode, s)
    }
    pub fn normalize_compact_scale(mode: OrganizerPlacementMode, scale: f64) -> f64 {
        let hi = if mode == OrganizerPlacementMode::Positioned {
            OrganizerLimits::MAXIMUM_POSITIONED_COMPACT_SCALE
        } else {
            OrganizerLimits::MAXIMUM_COMPACT_SCALE
        };
        fin_clamp(
            scale,
            OrganizerLimits::MINIMUM_COMPACT_SCALE,
            hi,
            OrganizerLimits::DEFAULT_COMPACT_SCALE,
        )
    }
    fn resolve_name_scale(mode: OrganizerPlacementMode, v: f64) -> f64 {
        if matches!(
            mode,
            OrganizerPlacementMode::Floating | OrganizerPlacementMode::Positioned
        ) {
            Self::normalize_compact_name_scale(v)
        } else {
            Self::MAXIMUM_COMPACT_NAME_SCALE
        }
    }
    pub fn resolve_compact_name_scale(&self, mode: OrganizerPlacementMode) -> f64 {
        Self::resolve_name_scale(mode, self.uniform_floating_compact_name_scale)
    }
    pub fn resolve_expanded_name_scale(&self, mode: OrganizerPlacementMode) -> f64 {
        Self::resolve_name_scale(mode, self.expanded_name_scale)
    }
    theme_accessors! {
        Station => (station_theme_color_argb, station_theme_transparency, station_theme_blur_strength, station_solid_color_mode, station_solid_theme_opacity);
        Dock => (
            dock_theme_color_argb, dock_theme_transparency, dock_theme_blur_strength,
            dock_solid_color_mode, dock_solid_theme_opacity, dock_fully_transparent
        );
        Settings => (
            settings_theme_color_argb, settings_theme_transparency, settings_theme_blur_strength,
            settings_solid_color_mode, settings_solid_theme_opacity
        );
        Organizer => (theme_color_argb, theme_transparency, theme_blur_strength, solid_color_mode, solid_theme_opacity);
    }
}
pub struct NewUserDefaults;
impl NewUserDefaults {
    pub const SOLID_COLOR_ARGB: u32 = 0xFF2F_2D2D;
    pub const GLASS_COLOR_ARGB: u32 = 0xFF25_2429;
    pub const CORNER_RADIUS_PX: f64 = 19.0;
    pub const GLASS_BLUR_PX: f64 = 24.0;
    pub const GLASS_OPACITY: f64 = 0.64;

    pub fn material_color(solid: bool) -> u32 {
        if solid {
            Self::SOLID_COLOR_ARGB
        } else {
            Self::GLASS_COLOR_ARGB
        }
    }

    pub fn create_state() -> AppStateV2 {
        let mut g = GlobalSettings::default();
        for target in [ThemeTarget::Organizer, ThemeTarget::Station] {
            g.set_theme(
                target,
                ThemeValues {
                    color_argb: Self::SOLID_COLOR_ARGB,
                    solid_color_mode: true,
                    solid_opacity: 1.0,
                    transparency: Self::GLASS_OPACITY,
                    blur_strength: GlobalSettings::DEFAULT_THEME_BLUR_STRENGTH,
                    fully_transparent: false,
                },
            );
        }
        g.inactive_material_colors = [Some(Self::GLASS_COLOR_ARGB); 2];
        g.edge_glow_enabled = false;
        g.snap_floating_to_desktop_grid = true;
        (
            g.settings_theme_color_argb,
            g.settings_theme_transparency,
            g.settings_theme_blur_strength,
        ) = (0xFFF5_F6F8, 0.93, 1.9);
        (
            g.note_theme,
            g.performance_profile,
            g.exclusive_expansion,
            g.note_always_on_top,
        ) = (
            NoteTheme::SunYellow,
            PerformanceProfile::HighPerformance,
            false,
            true,
        );
        (
            g.collapse_on_pointer_leave,
            g.window_alignment_enabled,
            g.remember_expanded_organizer_position,
        ) = (true, true, true);
        (
            g.use_uniform_floating_compact_scale,
            g.uniform_floating_compact_scale,
        ) = (true, 1.97);
        (
            g.use_uniform_positioned_compact_scale,
            g.uniform_positioned_compact_scale,
        ) = (true, 1.55);
        (g.uniform_floating_compact_name_scale, g.expanded_name_scale) = (0.8, 0.6);
        (
            g.pointer_leave_collapse_delay_ms,
            g.station_pointer_leave_collapse_delay_ms,
            g.station_activation_distance_dip,
        ) = (550, 650, 4);
        AppStateV2 {
            global_settings: g,
            ..AppStateV2::default()
        }
    }
}
pascal_struct! {
    pub struct ConsolePlacement {
        #[serde(rename = "XDip")] x_dip: f64 = 0.0,
        #[serde(rename = "YDip")] y_dip: f64 = 0.0,
        width_dip: f64 = 960.0,
        height_dip: f64 = 680.0,
        #[serde(deserialize_with = "deserialize_null_default")] monitor_device: String = String::new(),
    }
}
pascal_struct! {
    #[derive(Eq)]
    pub struct AutoOrganizeRule {
        id: Uuid = Uuid::new_v4(),
        enabled: bool = true,
        source: AutoOrganizeSource = AutoOrganizeSource::Desktop,
        #[serde(deserialize_with = "deserialize_null_default")] extensions: String = String::new(),
        #[serde(deserialize_with = "deserialize_null_default")] name_patterns: String = String::new(),
        min_age_days: i32 = 0,
    }
}
pascal_struct! {
    pub struct OrganizerDefinition {
        id: Uuid = Uuid::new_v4(),
        #[serde(deserialize_with = "deserialize_null_default")] name: String = "收纳窗".into(),
        hide_name: bool = false,
        created_at_utc: DateTime<Utc> = Utc::now(),
        placement_mode: OrganizerPlacementMode = OrganizerPlacementMode::Floating,
        expansion_mode: OrganizerExpansionMode = OrganizerExpansionMode::Collapsible,
        dock_edge: OrganizerDockEdge = OrganizerDockEdge::Right,
        dock_orientation: DockOrientation = DockOrientation::Horizontal,
        dock_icon_size_dip: f64 = 64.0,
        dock_spacing_factor: f64 = 0.75,
        dock_center: Option<WidgetPosition> = None,
        #[serde(deserialize_with = "deserialize_null_default")] layout: OrganizerLayout = OrganizerLayout::default(),
        compact_scale: f64 = OrganizerLimits::DEFAULT_COMPACT_SCALE,
        canvas_scale: f64 = 1.0,
        item_scale: f64 = 1.0,
        name_scale: f64 = 1.0,
        compact_list_item_scale: f64 = 1.0,
        icon_content_scale: f64 = 1.0,
        compact_list_content_scale: f64 = 1.0,
        expanded_content_mode: OrganizerExpandedContentMode = OrganizerExpandedContentMode::Icon,
        compact_list_canvas_width_dip: f64 = OrganizerLimits::DEFAULT_COMPACT_LIST_CANVAS_WIDTH_DIP,
        compact_list_canvas_height_dip: f64 = OrganizerLimits::DEFAULT_COMPACT_LIST_CANVAS_HEIGHT_DIP,
        manual_canvas_base_width_dip: Option<f64> = None,
        manual_canvas_base_height_dip: Option<f64> = None,
        position: Option<WidgetPosition> = None,
        expanded_position: Option<WidgetPosition> = None,
        #[serde(rename = "ContainerStationId")] container_organizer_id: Option<Uuid> = None,
        #[serde(deserialize_with = "deserialize_null_default")] storage_relative_path: String = String::new(),
        storage_absolute_path: Option<String> = None,
        storage_owned_by_app: bool = false,
        #[serde(deserialize_with = "deserialize_null_default")] item_order: Vec<String> = Vec::new(),
        #[serde(deserialize_with = "deserialize_null_default")] item_slots: BTreeMap<String, i32> = BTreeMap::new(),
        #[serde(deserialize_with = "deserialize_null_default")] notes: Vec<NoteDefinition> = Vec::new(),
        #[serde(deserialize_with = "deserialize_null_default")] auto_organize_rules: Vec<AutoOrganizeRule> = Vec::new(),
    }
}
pascal_struct! {
    pub struct NoteDefinition {
        id: Uuid = Uuid::new_v4(),
        #[serde(deserialize_with = "deserialize_null_default")] name: String = String::new(),
        #[serde(deserialize_with = "deserialize_lenient_note_theme")] theme: NoteTheme = NoteTheme::RainBlue,
        font_size: f64 = 14.0,
        show_ruled_lines: bool = false,
        placement: Option<NoteWindowPlacement> = None,
    }
}
pascal_struct! {
    pub struct NoteWindowPlacement {
        #[serde(deserialize_with = "deserialize_null_default")] monitor_device: String = String::new(),
        #[serde(rename = "XDip")] x_dip: f64 = 0.0,
        #[serde(rename = "YDip")] y_dip: f64 = 0.0,
        width_dip: f64 = 360.0,
        height_dip: f64 = 300.0,
    }
}
pascal_struct! {
    #[derive(Eq)]
    pub struct OrganizerLayout {
        mode: OrganizerLayoutMode = OrganizerLayoutMode::Grid,
        rows: i32 = 3,
        columns: i32 = 3,
    }
}
pascal_struct! {
    pub struct AppStateV1 {
        schema_version: i32 = 1,
        #[serde(deserialize_with = "deserialize_null_default")] widget_name: String = "文件夹".into(),
        start_with_windows: bool = false,
        position: Option<WidgetPosition> = None,
        #[serde(deserialize_with = "deserialize_null_default")] item_order: Vec<String> = Vec::new(),
    }
}
pascal_struct! {
    pub struct WidgetPosition {
        #[serde(deserialize_with = "deserialize_null_default")] monitor_device: String = String::new(),
        #[serde(rename = "XDip")] x_dip: f64 = 0.0,
        #[serde(rename = "YDip")] y_dip: f64 = 0.0,
        saved_work_area_width_dip: f64 = 0.0,
        saved_work_area_height_dip: f64 = 0.0,
    }
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct WidgetItem { pub name: String, pub full_path: String, pub relative_name: String, pub kind: WidgetItemKind, pub note_id: Option<Uuid>, pub organizer_id: Option<Uuid> }
}
