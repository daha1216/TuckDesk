//! Canonical domain enums with exact C# `System.Text.Json` integer wire representations.

use crate::fin_clamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
macro_rules! csharp_int_enums {
    ($($name:ident($default:ident, $strict:expr) { $($v:ident = $val:expr),* $(,)? })*) => {$(
        #[repr(i32)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($v = $val,)* }
        impl Default for $name { fn default() -> Self { Self::$default } }
        impl $name {
            pub const fn as_i32(self) -> i32 { self as i32 }
            pub const fn from_i32(value: i32) -> Option<Self> { match value { $($val => Some(Self::$v),)* _ => None } }
            pub const fn all() -> &'static [Self] { &[$(Self::$v),*] }
            pub fn from_name(name: &str) -> Option<Self> { $(if name.eq_ignore_ascii_case(stringify!($v)) { return Some(Self::$v); })* None }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.serialize_i32(*self as i32) }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> de::Visitor<'de> for V {
                    type Value = $name;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", stringify!($name)) }
                    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                        if let Some(p) = i32::try_from(v).ok().and_then($name::from_i32) { return Ok(p); }
                        if $strict { Err(E::custom(format!("unknown {} value: {v}", stringify!($name)))) } else { Ok($name::$default) }
                    }
                    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                        i64::try_from(v).map_or_else(
                            |_| if $strict { Err(E::custom(format!("unknown {} value: {v}", stringify!($name)))) } else { Ok($name::$default) },
                            |iv| self.visit_i64(iv),
                        )
                    }
                    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                        if !$strict && let Some(p) = $name::from_name(v).or_else(|| v.parse::<i32>().ok().and_then($name::from_i32)) {
                            return Ok(p);
                        }
                        Err(E::custom(format!("invalid {} string: {v}", stringify!($name))))
                    }
                }
                d.deserialize_any(V)
            }
        }
    )*};
}
csharp_int_enums! {
    OrganizerTextColor(Auto, false) { White = 0, Black = 1, Auto = 2 }
    PerformanceProfile(Balanced, false) { PowerSaver = 0, Balanced = 1, HighPerformance = 2 }
    OrganizerLayoutMode(Grid, false) { Grid = 0, Row = 1, Column = 2 }
    OrganizerPlacementMode(Floating, false) { Floating = 0, Positioned = 1, Station = 2, Dock = 3 }
    DockOrientation(Horizontal, false) { Horizontal = 0, Vertical = 1 }
    OrganizerExpandedContentMode(Icon, false) { Icon = 0, CompactList = 1 }
    OrganizerExpansionMode(Collapsible, false) { Collapsible = 0, AlwaysExpanded = 1 }
    OrganizerDockEdge(Right, false) { Left = 0, Top = 1, Right = 2, Bottom = 3 }
    AppLanguage(ChineseSimplified, false) { ChineseSimplified = 0, English = 1, Japanese = 2 }
    NoteTheme(RainBlue, true) { RainBlue = 0, Graphite = 1, SunYellow = 2, InkBlack = 3, TransparentGlass = 4, CloudPaper = 5, WheatPaper = 6 }
    CompactVisualStyle(GlassTile, false) { GlassTile = 0, NativeDesktop = 1, FluentFolder = 2 }
    QuickHideHotkeyPreset(Off, false) { Off = 0, CtrlAltH = 1, CtrlAltSpace = 2, CtrlShiftSpace = 3, CtrlAltBackquote = 4 }
    SearchHotkeyPreset(Off, false) { Off = 0, CtrlAltF = 1, CtrlAltK = 2, CtrlAltSpace = 3 }
    PeekHotkeyPreset(Off, false) { Off = 0, CtrlAltP = 1, CtrlAltG = 2, CtrlAltShiftP = 3 }
    AutoOrganizeSource(Desktop, false) { Desktop = 0, Downloads = 1 }
    OrganizerSortCriterion(NameAscending, false) { NameAscending = 0, NameDescending = 1, TypeAscending = 2, DateModifiedDescending = 3, SizeDescending = 4 }
    WidgetItemKind(File, false) { Folder = 0, Shortcut = 1, InternetShortcut = 2, File = 3, PortableNote = 4, PortableTodo = 5, Note = 6, Organizer = 7 }
    OrganizerDeleteDisposition(KeepFilesInPlace, false) { MoveFolderToDesktop = 0, KeepFilesInPlace = 1 }
}
impl AppLanguage {
    pub const fn bcp47_tag(self) -> &'static str {
        match self {
            Self::ChineseSimplified => "zh-CN",
            Self::English => "en-US",
            Self::Japanese => "ja-JP",
        }
    }
}
pub fn deserialize_lenient_note_theme<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<NoteTheme, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .and_then(NoteTheme::from_i32),
        serde_json::Value::String(s) => NoteTheme::from_name(&s),
        _ => None,
    }
    .unwrap_or(NoteTheme::SunYellow))
}
impl CompactVisualStyle {
    pub const fn label_max_lines(self) -> u32 {
        match self {
            Self::NativeDesktop | Self::FluentFolder => 2,
            Self::GlassTile => 1,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeTarget {
    Settings,
    Organizer,
    Station,
    Dock,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeBackgroundMode {
    Glass,
    Solid,
    FullyTransparent,
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PerformanceTuning { pub pointer_poll_ms: u32, pub desktop_repair_ms: u32, pub desktop_visibility_ms: u32, pub custom_animations_enabled: bool }
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ThemeValues {
        pub color_argb: u32, pub transparency: f64, pub blur_strength: f64,
        pub solid_color_mode: bool, pub solid_opacity: f64, pub fully_transparent: bool,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct NoteThemeColors {
        pub theme: NoteTheme, pub name_key: &'static str, pub surface: &'static str,
        pub editor: &'static str, pub accent: &'static str, pub border: &'static str,
        pub text: &'static str, pub muted: &'static str,
    }
}
impl PerformanceProfile {
    pub const fn allows_custom_animations(self) -> bool {
        self.tuning().custom_animations_enabled
    }
    pub const fn tuning(self) -> PerformanceTuning {
        let (p, r, v, a) = match self {
            Self::PowerSaver => (100, 8000, 2000, false),
            Self::HighPerformance => (25, 2000, 500, true),
            Self::Balanced => (50, 4000, 1000, true),
        };
        PerformanceTuning {
            pointer_poll_ms: p,
            desktop_repair_ms: r,
            desktop_visibility_ms: v,
            custom_animations_enabled: a,
        }
    }
}
impl ThemeValues {
    pub const DEFAULT_TRANSPARENCY: f64 = 0.35;
    pub const DEFAULT_BLUR_STRENGTH: f64 = 1.0;
    pub const fn new_glass(color_argb: u32, transparency: f64, blur_strength: f64) -> Self {
        Self {
            color_argb,
            transparency,
            blur_strength,
            solid_color_mode: false,
            solid_opacity: 1.0,
            fully_transparent: false,
        }
    }
    pub const fn background_mode(&self) -> ThemeBackgroundMode {
        if self.fully_transparent {
            ThemeBackgroundMode::FullyTransparent
        } else if self.solid_color_mode {
            ThemeBackgroundMode::Solid
        } else {
            ThemeBackgroundMode::Glass
        }
    }
    pub fn normalize(self) -> Self {
        Self {
            color_argb: self.color_argb | 0xFF00_0000,
            transparency: fin_clamp(self.transparency, 0.0, 1.0, Self::DEFAULT_TRANSPARENCY),
            blur_strength: fin_clamp(self.blur_strength, 0.0, 2.0, Self::DEFAULT_BLUR_STRENGTH),
            solid_color_mode: self.solid_color_mode,
            solid_opacity: fin_clamp(self.solid_opacity, 0.0, 1.0, 1.0),
            fully_transparent: self.fully_transparent,
        }
    }
}
macro_rules! note_palettes {
    ($($t:ident, $k:expr, $s:expr, $e:expr, $a:expr, $b:expr, $tx:expr, $m:expr;)*) => {
        pub const NOTE_THEME_PALETTE: [NoteThemeColors; 7] = [$(
            NoteThemeColors { theme: NoteTheme::$t, name_key: $k, surface: $s, editor: $e, accent: $a, border: $b, text: $tx, muted: $m },
        )*];
    };
}
note_palettes! {
    RainBlue, "NoteThemeRainBlue", "#40505B", "#4B5D68", "#A8C2CF", "#A1B2BB", "#F3F6F7", "#D0D9DD";
    Graphite, "NoteThemeGraphite", "#35383B", "#42464A", "#C9AE7B", "#8D9296", "#F4F1EB", "#C2BDB4";
    SunYellow, "NoteThemeSunYellow", "#D2C79C", "#E9DFB7", "#765A22", "#897A4A", "#3A3222", "#6C6248";
    InkBlack, "NoteThemeInkBlack", "#161A1D", "#23282C", "#9EABB3", "#68747C", "#F2F4F5", "#ADB5BA";
    TransparentGlass, "NoteThemeTransparentGlass", "#3B4954", "#566A77", "#B3CAD5", "#B1C3CB", "#F7FAFB", "#E1E9ED";
    CloudPaper, "NoteThemeCloudPaper", "#D7DEE1", "#E8EDEF", "#587889", "#788A93", "#29353B", "#5A6970";
    WheatPaper, "NoteThemeWheatPaper", "#D5C5B1", "#E9DDCB", "#85664E", "#90775E", "#332A22", "#6A5B4F";
}
impl NoteTheme {
    pub const fn palette(self) -> &'static NoteThemeColors {
        &NOTE_THEME_PALETTE[self as usize]
    }
}
pub const THEME_PRESET_SWATCHES: [u32; 8] = [
    0xFFE2_E5E9,
    0xFFF5_F6F8,
    0xFF2F_2D2D,
    0xFFBF_D7EA,
    0xFFC9_DFC5,
    0xFFD3_C7E6,
    0xFFE8_D9A7,
    0xFFE7_C7CF,
];
pub struct OrganizerLimits;
impl OrganizerLimits {
    pub const MAXIMUM_STATIONS: usize = 4;
    pub const MINIMUM_COMPACT_SCALE: f64 = 1.2;
    pub const DEFAULT_COMPACT_SCALE: f64 = 1.56;
    pub const MAXIMUM_COMPACT_SCALE: f64 = 3.0;
    pub const MAXIMUM_POSITIONED_COMPACT_SCALE: f64 = 1.8;
    pub const MINIMUM_GRID_ROWS: i32 = 1;
    pub const MINIMUM_GRID_COLUMNS: i32 = 2;
    pub const MINIMUM_STATION_ROWS: i32 = 1;
    pub const MINIMUM_STATION_COLUMNS: i32 = 1;
    pub const MAXIMUM_LAYOUT_DIMENSION: i32 = 8;
    pub const MAXIMUM_STATION_ROWS: i32 = 9;
    pub const MAXIMUM_STATION_COLUMNS: i32 = 9;
    pub const DEFAULT_COMPACT_LIST_CANVAS_WIDTH_DIP: f64 = 280.0;
    pub const DEFAULT_COMPACT_LIST_CANVAS_HEIGHT_DIP: f64 = 360.0;
    pub const MINIMUM_COMPACT_LIST_CANVAS_WIDTH_DIP: f64 = 180.0;
    pub const MINIMUM_COMPACT_LIST_CANVAS_HEIGHT_DIP: f64 = 105.0;
    pub const MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP: f64 = 10_000.0;
}
pub struct OrganizerMenuVisibility;
impl OrganizerMenuVisibility {
    pub const ACTIONS: [&'static str; 19] = [
        "ContextAddItem",
        "ContextNewFolder",
        "ContextNewNote",
        "ContextNewTodo",
        "ContextPaste",
        "ContextDeleteWindow",
        "ContextOpenStorage",
        "ContextRename",
        "ContextManage",
        "ContextDuplicate",
        "ContextSwitchPlacement",
        "ContextSwitchContent",
        "ContextSwitchExpansion",
        "ContextHideName",
        "ContextSort",
        "ContextTidyEdgeStack",
        "ContextAlignToDesktopGrid",
        "ContextImportDesktopSelection",
        "ContextCompactGridGaps",
    ];
    pub fn is_enabled(s: &crate::models::GlobalSettings, key: &str) -> bool {
        s.organizer_menu_visibility
            .get(key)
            .copied()
            .unwrap_or(true)
    }
    pub fn is_visible(
        s: &crate::models::GlobalSettings,
        key: &str,
        mode: OrganizerPlacementMode,
    ) -> bool {
        use OrganizerPlacementMode as PM;
        if !Self::is_enabled(s, key) {
            return false;
        }
        match key {
            "ContextDuplicate" | "ContextRename" => mode != PM::Station,
            "ContextSwitchPlacement"
            | "ContextSwitchContent"
            | "ContextSwitchExpansion"
            | "ContextHideName"
            | "ContextCompactGridGaps" => matches!(mode, PM::Floating | PM::Positioned),
            "ContextTidyEdgeStack" | "ContextAlignToDesktopGrid" => mode == PM::Floating,
            _ => true,
        }
    }
    pub fn visible_actions(
        s: &crate::models::GlobalSettings,
        mode: OrganizerPlacementMode,
    ) -> Vec<&'static str> {
        Self::ACTIONS
            .iter()
            .copied()
            .filter(|k| Self::is_visible(s, k, mode))
            .collect()
    }
    pub fn show_separator(visible: &[&str]) -> bool {
        Self::ACTIONS[..8].iter().any(|k| visible.contains(k))
            && Self::ACTIONS[8..].iter().any(|k| visible.contains(k))
    }
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct HotkeyBinding { pub modifiers: u32, pub virtual_key: u32, pub label: &'static str }
}
impl HotkeyBinding {
    pub const fn same_key_combo(self, o: Self) -> bool {
        (self.modifiers & !GlobalHotkeyDefinitions::MOD_NO_REPEAT)
            == (o.modifiers & !GlobalHotkeyDefinitions::MOD_NO_REPEAT)
            && self.virtual_key == o.virtual_key
    }
}
macro_rules! hotkey_resolver {
    ($fn_name:ident, $enum_ty:ty, { $($v:ident => ($m:expr, $k:expr, $l:expr)),* $(,)? }) => {
        pub const fn $fn_name(preset: $enum_ty) -> Option<HotkeyBinding> {
            match preset {
                $(<$enum_ty>::$v => Some(HotkeyBinding { modifiers: $m, virtual_key: $k, label: $l }),)*
                <$enum_ty>::Off => None,
            }
        }
    };
}
pub struct GlobalHotkeyDefinitions;
impl GlobalHotkeyDefinitions {
    pub const MOD_ALT: u32 = 0x0001;
    pub const MOD_CONTROL: u32 = 0x0002;
    pub const MOD_SHIFT: u32 = 0x0004;
    pub const MOD_NO_REPEAT: u32 = 0x4000;
    const CA: u32 = Self::MOD_CONTROL | Self::MOD_ALT | Self::MOD_NO_REPEAT;
    const CS: u32 = Self::MOD_CONTROL | Self::MOD_SHIFT | Self::MOD_NO_REPEAT;
    hotkey_resolver!(resolve_quick_hide, QuickHideHotkeyPreset, {
        CtrlAltH => (Self::CA, 0x48, "Ctrl+Alt+H"),
        CtrlAltSpace => (Self::CA, 0x20, "Ctrl+Alt+Space"),
        CtrlShiftSpace => (Self::CS, 0x20, "Ctrl+Shift+Space"),
        CtrlAltBackquote => (Self::CA, 0xC0, "Ctrl+Alt+`"),
    });
    hotkey_resolver!(resolve_search, SearchHotkeyPreset, {
        CtrlAltF => (Self::CA, 0x46, "Ctrl+Alt+F"),
        CtrlAltK => (Self::CA, 0x4B, "Ctrl+Alt+K"),
        CtrlAltSpace => (Self::CA, 0x20, "Ctrl+Alt+Space"),
    });
    hotkey_resolver!(resolve_peek, PeekHotkeyPreset, {
        CtrlAltP => (Self::CA, 0x50, "Ctrl+Alt+P"),
        CtrlAltG => (Self::CA, 0x47, "Ctrl+Alt+G"),
        CtrlAltShiftP => (Self::CA | Self::MOD_SHIFT, 0x50, "Ctrl+Alt+Shift+P"),
    });
    pub fn conflicts_with_any(
        cand: Option<HotkeyBinding>,
        others: &[Option<HotkeyBinding>],
    ) -> bool {
        cand.is_some_and(|a| others.iter().flatten().any(|e| a.same_key_combo(*e)))
    }
}
