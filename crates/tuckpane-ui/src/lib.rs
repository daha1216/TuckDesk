//! TuckPane GPUI UI Layer — **A+B Adaptive Dual Theme** (`Spatial Frost` Light +
//! `Obsidian Precision` Dark), reactive `AppController`, shared bento widgets & modals,
//! and modular views (`console`, `organizer`, `productivity`).

pub mod console;
pub mod controller;
pub mod dialogs;
pub mod motion;
pub mod organizer;
pub mod productivity;
pub mod theme;
pub mod widgets;

pub use console::{ConsoleTab, ConsoleWindowView};
pub use controller::{
    AppController, AppEvent, CachedMonitorBackdrop, ContentHashedIconCache, CreateOrganizerSpec,
    DEFAULT_MAX_UNIQUE_ICONS, DesktopUpdateScanState, OrganizerFolderSnapshot, TuckPaneAppState,
    UpdateCheckState, WindowRouteRequest, WindowRouterCallback, collect_core_displays,
    hash_icon_rgba, pick_monitor_backdrop_for_rect, render_image_from_straight_bgra,
    render_image_from_straight_rgba,
};
pub use organizer::{DrawerAppearanceView, OrganizerWindowView, expanded_window_size_dip};
pub use productivity::{NoteWindowView, TodoWindowView};
pub use theme::{
    AppearancePreference, ResolvedNotePalette, ResolvedSurfaceColors, TuckPaneThemeTokens,
    WINDOWS_11_INITIAL_BUILD, apply_locale_typography, argb_to_hsla, composite_over_opaque,
    hex_rgb, hsla_to_argb, locale_font_fallbacks, locale_font_family, locale_font_family_for_build,
    mix_premultiplied_srgb, parse_hex_color, resolve_note_palette, resolve_organizer_surface,
    rgba_u8, sync_gpui_theme, tabular_numerals,
};
