//! Windows native integration layer (`Win32`, `DWM`, `Shell`, `COM/OLE`, `Registry`, `Tray`, `Hotkeys`, `Hooks`, `Watcher`) for TuckPane.

macro_rules! pub_structs {
    ($( $(#[$m:meta])* $svis:vis struct $name:ident $(<$($g:ident),*>)? { $( $(#[$fm:meta])* $vis:vis $f:ident : $t:ty ),* $(,)? } )*) => {
        $( $(#[$m])* $svis struct $name $(<$($g),*>)? { $( $(#[$fm])* $vis $f: $t, )* } )*
    };
}
macro_rules! getters {
    () => {};
    ($v:vis const fn $n:ident(&$s:ident $(, $a:ident : $at:ty)*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n(&$s $(, $a: $at)*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis const fn $n:ident($($a:ident : $at:ty),*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n($($a: $at),*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis const fn $n:ident($s:ident $(, $a:ident : $at:ty)*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n($s $(, $a: $at)*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident(&$s:ident $(, $a:ident : $at:ty)*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n(&$s $(, $a: $at)*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident($($a:ident : $at:ty),*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n($($a: $at),*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident($s:ident $(, $a:ident : $at:ty)*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n($s $(, $a: $at)*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
}
pub mod clipboard_history;
pub mod clipboard_html;
pub mod desktop_grid;
pub mod desktop_layer;
pub mod display;
pub mod error;
pub mod hooks;
pub mod hotkeys;
pub mod ole_drag;
pub mod organized_file;
pub mod registry;
pub mod running_apps;
pub mod shell_events;
pub mod shell_icons;
pub mod shell_launch;
pub mod shell_ops;
pub mod shortcut;
pub mod single_instance;
pub mod tray;
pub mod updater;
pub mod wallpaper;
pub mod watcher;
pub mod window;
pub use error::{Result, Win32Error};
pub use ole_drag::{TransitionBridgeOverlay, is_access_denied_error};
pub use registry::is_client_area_animation_enabled;
pub use shell_events::{ShellBroadcastEvent, ShellBroadcastMonitor};
pub use wallpaper::{
    MonitorWallpaperBuffer, MonitorWallpaperSpec, WALLPAPER_BACKDROP_MAX_DIM, WallpaperPosition,
    blur_and_tint_bgra_fast, blur_and_tint_rgba_fast, capture_monitor_wallpapers,
    query_monitor_wallpapers, render_wallpaper_to_monitor_bgra,
};
pub use window::{
    SavedWindowPlacement, WINDOWS_11_22H2_BUILD, blur_bgra_acrylic_backdrop, capture_window_bgra,
    clamp_window_placement_to_displays, dwm_flush, get_window_placement, is_alt_modifier_down,
    is_primary_mouse_button_down, set_window_placement, supports_system_backdrop,
    trim_process_heap_safely, windows_build_number,
};
