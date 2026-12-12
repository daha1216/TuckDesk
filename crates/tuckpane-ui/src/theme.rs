//! A+B Adaptive Dual Theme (`Spatial Frost` Light + `Obsidian Precision` Dark),
//! GPUI `Theme` synchronization, organizer surface resolvers, and 7 `NoteTheme` palettes.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    App, FontFallbacks, FontFeatures, Hsla, Rgba, SharedString, Styled, Window, WindowAppearance,
    px, rgb, rgba,
};
use tuckpane_core::models::{
    AppLanguage, GlobalSettings, NoteTheme, OrganizerTextColor, ThemeBackgroundMode, ThemeTarget,
    ThemeValues,
};

use crate::widgets::pick;

pub const WINDOWS_11_INITIAL_BUILD: u32 = 22000;

/// The local sidecar stores a solid/frost pair for each window family.
pub fn material_radius_index(target: ThemeTarget, solid: bool) -> usize {
    2 * usize::from(target == ThemeTarget::Station) + usize::from(!solid)
}

macro_rules! theme_fns {
    ($($item:item)*) => { $($item)* };
}
theme_fns! {
    pub fn locale_font_family(lang: AppLanguage)
        -> &'static str { locale_font_family_for_build(lang, tuckpane_win32::window::windows_build_number()) }
    pub const fn locale_font_family_for_build(lang: AppLanguage, windows_build: u32) -> &'static str {
        match lang {
            AppLanguage::ChineseSimplified => "Microsoft YaHei UI",
            AppLanguage::Japanese => "Yu Gothic UI",
            AppLanguage::English if windows_build >= WINDOWS_11_INITIAL_BUILD => "Segoe UI Variable Text",
            AppLanguage::English => "Segoe UI",
        }
    }
    pub fn locale_font_fallbacks(lang: AppLanguage) -> FontFallbacks {
        let list: &[&str] = match lang {
            AppLanguage::ChineseSimplified => &["Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI Variable Text", "Segoe UI", "Yu Gothic UI"],
            AppLanguage::Japanese => &["Yu Gothic UI", "Yu Gothic", "Meiryo UI", "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI"],
            AppLanguage::English => &["Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", "Yu Gothic UI"],
        };
        FontFallbacks::from_fonts(list.iter().chain(["Segoe UI Emoji", "Segoe UI Symbol"].iter()).map(|s| (*s).to_string()).collect())
    }
    pub fn apply_locale_typography<E: Styled>(mut el: E, lang: AppLanguage) -> E {
        let text = el.text_style();
        text.font_family = Some(SharedString::from(locale_font_family(lang)));
        text.font_fallbacks = Some(locale_font_fallbacks(lang));
        el
    }
    pub fn tabular_numerals() -> FontFeatures {
        static TNUM: LazyLock<FontFeatures> = LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));
        TNUM.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum AppearancePreference {
    #[default]
    System,
    Light,
    Dark,
}
impl AppearancePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
    pub fn resolves_dark(self, system: WindowAppearance) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => matches!(
                system,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }
    pub const fn label(self, language: AppLanguage) -> &'static str {
        const T: [[&str; 3]; 3] = [
            ["跟随系统", "浅色", "深色"],
            ["System", "Light", "Dark"],
            ["システム", "ライト", "ダーク"],
        ];
        let li = match language {
            AppLanguage::ChineseSimplified => 0,
            AppLanguage::English => 1,
            AppLanguage::Japanese => 2,
        };
        T[li][self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TuckPaneThemeTokens {
    pub is_dark: bool,
    pub canvas: Hsla,
    pub sidebar: Hsla,
    pub card: Hsla,
    pub elevated: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub active_pill: Hsla,
    pub hover_bg: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub accent_secondary: Hsla,
    pub accent_foreground: Hsla,
    pub control_bg: Hsla,
    pub control_bg_hover: Hsla,
    pub control_bg_active: Hsla,
    pub control_bg_disabled: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_muted: Hsla,
    pub ink_disabled: Hsla,
    pub glass_rim: Hsla,
    pub danger: Hsla,
    pub danger_hover: Hsla,
    pub danger_active: Hsla,
    pub danger_bg: Hsla,
    pub warning: Hsla,
    pub warning_bg: Hsla,
    pub success: Hsla,
    pub success_bg: Hsla,
    pub shadow: Hsla,
}

impl TuckPaneThemeTokens {
    pub fn light() -> Self {
        Self::for_dark(false)
    }
    pub fn dark() -> Self {
        Self::for_dark(true)
    }
    pub fn resolve(pref: AppearancePreference, system: WindowAppearance) -> Self {
        Self::for_dark(pref.resolves_dark(system))
    }
    pub fn for_dark(d: bool) -> Self {
        let m = mix_premultiplied_srgb;
        let (canvas, sidebar, card, elevated) = (
            hex_rgb(pick(d, 0x272627, 0xFAFAFB)),
            hex_rgb(pick(d, 0x212021, 0xF1F2F5)),
            hex_rgb(pick(d, 0x302F30, 0xFFFFFF)),
            hex_rgb(pick(d, 0x383738, 0xFFFFFF)),
        );
        let (accent, accent_hover, ink, muted) = (
            hex_rgb(pick(d, 0x91BFF6, 0x2765C6)),
            hex_rgb(pick(d, 0xADCEFA, 0x2055AF)),
            hex_rgb(pick(d, 0xF6F5F5, 0x222328)),
            hex_rgb(pick(d, 0xA09DA3, 0x6A707A)),
        );
        let (danger, deep, border) = (
            hex_rgb(pick(d, 0xF87171, 0xDC2626)),
            hex_rgb(pick(d, 0x1C2026, 0x141C29)),
            pick(d, rgba_u8(255, 255, 255, 0.075), hex_rgb(0xE4E6EA)),
        );
        Self {
            is_dark: d,
            canvas,
            sidebar,
            card,
            elevated,
            border,
            border_subtle: pick(d, rgba_u8(255, 255, 255, 0.065), hex_rgb(0xEDEEF2)),
            active_pill: hex_rgb(pick(d, 0x334155, 0xE1EAFB)),
            hover_bg: pick(d, rgba_u8(255, 255, 255, 0.06), rgba_u8(17, 24, 39, 0.04)),
            accent,
            accent_hover,
            accent_active: pick(d, m(accent, deep, 0.22), m(accent_hover, deep, 0.18)),
            accent_secondary: pick(d, accent_hover, hex_rgb(0x3B82F6)),
            accent_foreground: pick(d, deep, card),
            control_bg: pick(d, m(elevated, card, 0.35), m(card, sidebar, 0.55)),
            control_bg_hover: m(elevated, ink, pick(d, 0.08, 0.06)),
            control_bg_active: m(elevated, ink, pick(d, 0.15, 0.13)),
            control_bg_disabled: pick(d, m(card, canvas, 0.45), m(canvas, border, 0.50)),
            ink_primary: ink,
            ink_secondary: hex_rgb(pick(d, 0xBFBDC0, 0x5E6269)),
            ink_muted: muted,
            ink_disabled: m(muted, card, pick(d, 0.38, 0.35)),
            glass_rim: rgba_u8(255, 255, 255, pick(d, 0.16, 0.75)),
            danger,
            danger_hover: m(danger, deep, 0.12),
            danger_active: m(danger, deep, 0.24),
            danger_bg: pick(d, rgba_u8(248, 113, 113, 0.14), rgba_u8(220, 38, 38, 0.08)),
            warning: hex_rgb(pick(d, 0xFBBF24, 0xD97706)),
            warning_bg: pick(d, rgba_u8(251, 191, 36, 0.14), rgba_u8(217, 119, 6, 0.10)),
            success: hex_rgb(pick(d, 0x4ADE80, 0x16A34A)),
            success_bg: pick(d, rgba_u8(74, 222, 128, 0.14), rgba_u8(22, 163, 74, 0.10)),
            shadow: pick(d, rgba_u8(0, 0, 0, 0.45), rgba_u8(15, 23, 42, 0.08)),
        }
    }
}

macro_rules! assign_fields {
    ($c:expr, $($field:ident = $val:expr;)*) => { $($c.$field = $val;)* };
}

pub fn sync_gpui_theme(
    pref: AppearancePreference,
    language: AppLanguage,
    window: Option<&Window>,
    cx: &mut App,
) -> TuckPaneThemeTokens {
    let sys = window
        .map(Window::appearance)
        .unwrap_or_else(|| cx.window_appearance());
    let t = TuckPaneThemeTokens::resolve(pref, sys);
    let font_family = SharedString::from(locale_font_family(language));
    Theme::change(pick(t.is_dark, ThemeMode::Dark, ThemeMode::Light), None, cx);
    Theme::update(cx, |theme| {
        let white = hex_rgb(0xFFFFFF);
        theme.tokens.slider_bar = t.accent.into();
        theme.tokens.slider_thumb = white.into();
        (theme.font_family, theme.radius, theme.radius_lg) = (font_family, px(10.0), px(14.0));
        assign_fields!(theme.colors,
            background = t.canvas; foreground = t.ink_primary;
            sidebar = t.sidebar; sidebar_border = t.border;
            sidebar_accent = t.active_pill; sidebar_accent_foreground = t.accent;
            popover = t.elevated; popover_foreground = t.ink_primary;
            muted = t.sidebar; muted_foreground = t.ink_secondary;
            accent = t.active_pill; accent_foreground = t.accent;
            border = t.border; input = t.border; ring = t.accent;
            primary = t.accent; primary_foreground = t.accent_foreground;
            primary_hover = t.accent_hover; primary_active = t.accent_active;
            button_primary = t.accent; button_primary_foreground = t.accent_foreground;
            button_primary_hover = t.accent_hover; button_primary_active = t.accent_active;
            secondary = t.control_bg; secondary_hover = t.control_bg_hover;
            secondary_active = t.control_bg_active; secondary_foreground = t.ink_primary;
            button = t.control_bg; button_hover = t.control_bg_hover;
            button_active = t.control_bg_active; button_foreground = t.ink_primary;
            button_secondary = t.control_bg; button_secondary_hover = t.control_bg_hover;
            button_secondary_active = t.control_bg_active; button_secondary_foreground = t.ink_primary;
            danger = t.danger; danger_hover = t.danger_hover;
            danger_active = t.danger_active; danger_foreground = white;
            button_danger = t.danger; button_danger_hover = t.danger_hover;
            button_danger_active = t.danger_active; button_danger_foreground = white;
        );
    });
    t
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSurfaceColors {
    pub background: Hsla,
    pub inner_plate: Hsla,
    pub border: Hsla,
    pub top_specular_rim: Hsla,
    pub edge_glow: Option<Hsla>,
    pub ink: Hsla,
    pub ink_muted: Hsla,
    pub text_shadow: Hsla,
    pub is_dark_surface: bool,
    pub mode: ThemeBackgroundMode,
    pub blur_strength: f32,
}

fn build_surface(
    bg: Hsla,
    dark: bool,
    (ia, border, top_specular_rim): (f32, Hsla, Hsla),
    glow: Option<Hsla>,
    mode: ThemeBackgroundMode,
    blur: f32,
) -> ResolvedSurfaceColors {
    ResolvedSurfaceColors {
        background: bg,
        inner_plate: pick(dark, rgba_u8(255, 255, 255, ia), rgba_u8(15, 23, 42, 0.06)),
        border,
        top_specular_rim,
        edge_glow: glow,
        ink: pick(dark, hex_rgb(0xF8FAFC), hex_rgb(0x111827)),
        ink_muted: pick(dark, hex_rgb(0xCBD5E1), hex_rgb(0x4B5563)),
        text_shadow: rgba_u8(0, 0, 0, 0.0),
        is_dark_surface: dark,
        mode,
        blur_strength: blur,
    }
}

pub fn apply_organizer_text_color(
    surface: &mut ResolvedSurfaceColors,
    text_color: OrganizerTextColor,
) {
    match text_color {
        OrganizerTextColor::Auto => {}
        OrganizerTextColor::White => {
            surface.ink = hex_rgb(0xF8FAFC);
            surface.ink_muted = hex_rgb(0xCBD5E1);
        }
        OrganizerTextColor::Black => {
            surface.ink = hex_rgb(0x111827);
            surface.ink_muted = hex_rgb(0x4B5563);
        }
    }
}

pub fn resolve_organizer_surface(
    values: ThemeValues,
    edge_glow_enabled: bool,
    is_dark_ui: bool,
) -> ResolvedSurfaceColors {
    let norm = values.normalize();
    let (mode, (r, g, b)) = (norm.background_mode(), unpack_argb_rgb(norm.color_argb));
    match mode {
        ThemeBackgroundMode::FullyTransparent => ResolvedSurfaceColors {
            background: rgba_u8(0, 0, 0, 0.0),
            inner_plate: rgba_u8(255, 255, 255, 0.08),
            border: rgba_u8(255, 255, 255, 0.0),
            top_specular_rim: rgba_u8(255, 255, 255, 0.0),
            edge_glow: None,
            ink: rgba_u8(255, 255, 255, 0.96),
            ink_muted: rgba_u8(255, 255, 255, 0.78),
            text_shadow: rgba_u8(0, 0, 0, 0.0),
            is_dark_surface: true,
            mode,
            blur_strength: 0.0,
        },
        ThemeBackgroundMode::Solid => {
            let (alpha, dark) = (
                norm.solid_opacity.clamp(0.0, 1.0) as f32,
                relative_luminance(r, g, b) < 0.56,
            );
            let glow = edge_glow_enabled.then_some(pick(
                dark,
                rgba_u8(56, 189, 248, 0.24),
                rgba_u8(255, 255, 255, 0.55),
            ));
            let (border, rim) = if dark && !edge_glow_enabled {
                (rgba_u8(0, 0, 0, 0.0), rgba_u8(0, 0, 0, 0.0))
            } else if dark {
                (rgba_u8(255, 255, 255, 0.12), rgba_u8(255, 255, 255, 0.16))
            } else {
                (rgba_u8(15, 23, 42, 0.10), rgba_u8(255, 255, 255, 0.72))
            };
            build_surface(
                rgba_u8(r, g, b, 1.0).alpha(alpha),
                dark,
                (0.08, border, rim),
                glow,
                mode,
                0.0,
            )
        }
        ThemeBackgroundMode::Glass => {
            let def = (norm.color_argb & 0x00FF_FFFF)
                == (GlobalSettings::DEFAULT_THEME_COLOR_ARGB & 0x00FF_FFFF);
            let alpha = norm.transparency.clamp(0.0, 1.0) as f32;
            let (tr, tg, tb) = if is_dark_ui && def {
                (22, 26, 36)
            } else {
                (r, g, b)
            };
            let tlum = relative_luminance(tr, tg, tb);
            let dark = (alpha * tlum + (1.0 - alpha) * pick(is_dark_ui, 0.12_f32, 0.88)) < 0.54
                || (tlum < 0.25 && alpha >= 0.30);
            let glow = edge_glow_enabled.then_some(pick(
                dark,
                rgba_u8(56, 189, 248, 0.20),
                rgba_u8(255, 255, 255, 0.52),
            ));
            let (border, rim) = if dark && !edge_glow_enabled {
                // Keep the frame inset for layout and icon flight, but don't paint a white outline.
                (rgba_u8(0, 0, 0, 0.0), rgba_u8(0, 0, 0, 0.0))
            } else if dark {
                (rgba_u8(255, 255, 255, 0.14), rgba_u8(255, 255, 255, 0.20))
            } else {
                (rgba_u8(15, 23, 42, 0.11), rgba_u8(255, 255, 255, 0.78))
            };
            build_surface(
                rgba_u8(tr, tg, tb, 1.0).alpha(alpha),
                dark,
                (0.10, border, rim),
                glow,
                mode,
                norm.blur_strength as f32,
            )
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedNotePalette {
    pub theme: NoteTheme,
    pub name_key: &'static str,
    pub surface: Hsla,
    pub editor: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub ruled_line: Hsla,
    pub is_dark: bool,
    pub is_glass: bool,
}

pub fn resolve_note_palette(theme: NoteTheme) -> ResolvedNotePalette {
    let raw = theme.palette();
    let is_glass = theme == NoteTheme::TransparentGlass;
    let is_dark = matches!(
        theme,
        NoteTheme::RainBlue
            | NoteTheme::Graphite
            | NoteTheme::InkBlack
            | NoteTheme::TransparentGlass
    );
    ResolvedNotePalette {
        theme,
        name_key: raw.name_key,
        surface: parse_hex_color(raw.surface).alpha(pick(is_glass, 0.76, 1.0)),
        editor: parse_hex_color(raw.editor).alpha(pick(is_glass, 0.68, 1.0)),
        accent: parse_hex_color(raw.accent),
        border: parse_hex_color(raw.border).alpha(pick(is_dark, 0.45, 0.55)),
        text: parse_hex_color(raw.text),
        muted: parse_hex_color(raw.muted),
        ruled_line: pick(
            is_dark,
            rgba_u8(255, 255, 255, 0.12),
            rgba_u8(0, 0, 0, 0.10),
        ),
        is_dark,
        is_glass,
    }
}

theme_fns! {
    pub fn mix_premultiplied_srgb(a: Hsla, b: Hsla, t: f32) -> Hsla {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        let (inv, (ca, cb)): (f32, (Rgba, Rgba)) = (1.0 - t, (a.into(), b.into()));
        let (aa, ba) = (ca.a.clamp(0.0, 1.0), cb.a.clamp(0.0, 1.0));
        let out_a = (aa * inv + ba * t).clamp(0.0, 1.0);
        if out_a <= 1e-6 { return rgba_u8(0, 0, 0, 0.0); }
        let ch = |x: f32, y: f32| ((x * aa * inv + y * ba * t) / out_a).clamp(0.0, 1.0);
        Rgba { r: ch(ca.r, cb.r), g: ch(ca.g, cb.g), b: ch(ca.b, cb.b), a: out_a }.into()
    }
    pub fn composite_over_opaque(fg: Hsla, bg: Hsla) -> Hsla {
        let (cf, cb): (Rgba, Rgba) = (fg.into(), bg.into());
        let a = cf.a.clamp(0.0, 1.0);
        let ch = |x: f32, y: f32| (x * a + y * (1.0 - a)).clamp(0.0, 1.0);
        Rgba { r: ch(cf.r, cb.r), g: ch(cf.g, cb.g), b: ch(cf.b, cb.b), a: 1.0 }.into()
    }
    pub fn hex_rgb(hex: u32) -> Hsla { rgb(hex).into() }
    pub fn rgba_u8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
        let a8 = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
        rgba(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a8).into()
    }
    pub fn argb_to_hsla(argb: u32) -> Hsla {
        let (r, g, b) = unpack_argb_rgb(argb);
        rgba_u8(r, g, b, ((argb >> 24) & 0xFF) as f32 / 255.0)
    }
    pub fn hsla_to_argb(color: Hsla) -> u32 {
        let c: Rgba = color.into();
        let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (ch(c.a) << 24) | (ch(c.r) << 16) | (ch(c.g) << 8) | ch(c.b)
    }
    pub fn parse_hex_color(hex: &str) -> Hsla {
        let cleaned = hex.trim().trim_start_matches('#');
        match (cleaned.len(), u32::from_str_radix(cleaned, 16)) {
            (6, Ok(v)) => hex_rgb(v), (8, Ok(v)) => argb_to_hsla(v), _ => hex_rgb(0x808080),
        }
    }
    pub const fn unpack_argb_rgb(argb: u32) -> (u8, u8, u8) { (((argb >> 16) & 0xFF) as u8, ((argb >> 8) & 0xFF) as u8, (argb & 0xFF) as u8) }
    fn relative_luminance(r: u8, g: u8, b: u8) -> f32 { (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_tokens_surfaces_fonts_and_premultiplied_invariants() {
        assert!(!AppearancePreference::Light.resolves_dark(WindowAppearance::Dark));
        assert!(AppearancePreference::Dark.resolves_dark(WindowAppearance::Light));
        assert!(AppearancePreference::System.resolves_dark(WindowAppearance::Dark));
        assert!(!TuckPaneThemeTokens::light().is_dark && TuckPaneThemeTokens::dark().is_dark);
        for &th in NoteTheme::all() {
            let p = resolve_note_palette(th);
            assert!(p.theme == th && p.is_glass == (th == NoteTheme::TransparentGlass));
        }
        let (r1, g1, b1) = unpack_argb_rgb(0xFF25_63EB);
        let (r2, g2, b2) = unpack_argb_rgb(hsla_to_argb(argb_to_hsla(0xFF25_63EB)));
        assert!(
            (r1 as i16 - r2 as i16).abs() <= 1
                && (g1 as i16 - g2 as i16).abs() <= 1
                && (b1 as i16 - b2 as i16).abs() <= 1
        );
        let def = ThemeValues::new_glass(
            GlobalSettings::DEFAULT_THEME_COLOR_ARGB,
            GlobalSettings::DEFAULT_THEME_TRANSPARENCY,
            GlobalSettings::DEFAULT_THEME_BLUR_STRENGTH,
        );
        assert!(
            !resolve_organizer_surface(def, true, false).is_dark_surface
                && resolve_organizer_surface(def, true, true).is_dark_surface
        );
        assert!(
            resolve_organizer_surface(ThemeValues::new_glass(0xFF2F_2D2D, 0.35, 1.0), true, false)
                .is_dark_surface
        );
        assert!(
            !resolve_organizer_surface(ThemeValues::new_glass(0xFFF5_F6F8, 0.95, 1.0), false, true)
                .is_dark_surface
        );
        assert_eq!(
            locale_font_family_for_build(AppLanguage::ChineseSimplified, 22621),
            "Microsoft YaHei UI"
        );
        assert_eq!(
            locale_font_family_for_build(AppLanguage::English, 22621),
            "Segoe UI Variable Text"
        );
        assert_eq!(
            locale_font_family_for_build(AppLanguage::English, 19045),
            "Segoe UI"
        );
        assert_eq!(
            tabular_numerals().tag_value_list(),
            &[("tnum".to_string(), 1)]
        );
        let mid: Rgba = mix_premultiplied_srgb(hex_rgb(0xFFFFFF), hex_rgb(0x000000), 0.5).into();
        let half: Rgba =
            mix_premultiplied_srgb(hex_rgb(0xFFFFFF), rgba_u8(0, 0, 0, 0.0), 0.5).into();
        assert!(
            (mid.r - 0.5).abs() < 0.02
                && (mid.a - 1.0).abs() < 1e-5
                && (half.r - 1.0).abs() < 0.02
                && (half.a - 0.5).abs() < 0.02
        );
        for t in [TuckPaneThemeTokens::light(), TuckPaneThemeTokens::dark()] {
            for s in [
                t.control_bg,
                t.control_bg_hover,
                t.control_bg_active,
                t.control_bg_disabled,
                t.ink_disabled,
                t.accent_active,
                t.danger_hover,
                t.danger_active,
            ] {
                assert!((s.a - 1.0).abs() < 1e-4);
            }
        }
        let dk_solid = ThemeValues {
            solid_color_mode: true,
            solid_opacity: 1.0,
            ..ThemeValues::new_glass(0xFF2F_2D2D, 0.35, 1.0)
        };
        let sf0 = resolve_organizer_surface(dk_solid, false, false);
        assert!(sf0.is_dark_surface && sf0.border.a == 0.0 && sf0.top_specular_rim.a == 0.0);
        assert!((sf0.background.a - 1.0).abs() < 1e-4);
        let sf1 = resolve_organizer_surface(dk_solid, true, false);
        assert!(sf1.border.a > 0.10 && sf1.border.a < 0.14);
        let lt_solid = ThemeValues {
            solid_color_mode: true,
            solid_opacity: 1.0,
            ..ThemeValues::new_glass(0xFFF5_F6F8, 0.35, 1.0)
        };
        assert!(resolve_organizer_surface(lt_solid, false, false).border.a > 0.08);
        let dk_glass = ThemeValues::new_glass(0xFF2F_2D2D, 0.97, 2.0);
        let dg0 = resolve_organizer_surface(dk_glass, false, false);
        let dg1 = resolve_organizer_surface(dk_glass, true, false);
        assert!(dg0.is_dark_surface && dg0.border.a == 0.0 && dg0.top_specular_rim.a == 0.0);
        assert!(dg1.border.a > 0.0 && dg1.edge_glow.is_some());
        assert_eq!(dg0.background, dg1.background);
    }

    #[test]
    fn organizer_text_color_and_opacity_curves_have_no_dead_zones() {
        let mut lt =
            resolve_organizer_surface(ThemeValues::new_glass(0xFFF5_F6F8, 0.5, 1.0), true, false);
        let auto_ink = (lt.ink, lt.ink_muted);
        apply_organizer_text_color(&mut lt, OrganizerTextColor::Auto);
        assert_eq!((lt.ink, lt.ink_muted), auto_ink);
        apply_organizer_text_color(&mut lt, OrganizerTextColor::White);
        assert_eq!(lt.ink, hex_rgb(0xF8FAFC));
        assert_eq!(lt.ink_muted, hex_rgb(0xCBD5E1));
        apply_organizer_text_color(&mut lt, OrganizerTextColor::Black);
        assert_eq!(lt.ink, hex_rgb(0x111827));
        assert_eq!(lt.ink_muted, hex_rgb(0x4B5563));

        let mut prev_solid_a = -1.0_f32;
        for step in [0.0, 0.05, 0.10, 0.14, 0.25, 0.60, 1.0] {
            let tv = ThemeValues {
                solid_color_mode: true,
                solid_opacity: step,
                ..ThemeValues::new_glass(0xFF2F_2D2D, 0.35, 1.0)
            };
            let sf = resolve_organizer_surface(tv, false, false);
            assert!(
                sf.background.a > prev_solid_a,
                "solid opacity {step} must strictly increase"
            );
            assert!(sf.border.a == 0.0 && sf.top_specular_rim.a == 0.0);
            prev_solid_a = sf.background.a;
        }
        assert!(
            resolve_organizer_surface(
                ThemeValues {
                    solid_color_mode: true,
                    solid_opacity: 0.0,
                    ..ThemeValues::new_glass(0xFF2F_2D2D, 0.35, 1.0)
                },
                false,
                false
            )
            .background
            .a
            .abs()
                < 1e-4
        );

        let mut prev_glass_a = -1.0_f32;
        for step in [0.0, 0.15, 0.35, 0.65, 1.0] {
            let sf = resolve_organizer_surface(
                ThemeValues::new_glass(0xFFBF_D7EA, step, 1.0),
                true,
                false,
            );
            assert!(
                sf.background.a > prev_glass_a,
                "glass opacity {step} must strictly increase"
            );
            prev_glass_a = sf.background.a;
        }
        let g0 =
            resolve_organizer_surface(ThemeValues::new_glass(0xFFBF_D7EA, 0.0, 1.0), true, false);
        let g1 =
            resolve_organizer_surface(ThemeValues::new_glass(0xFFBF_D7EA, 1.0, 1.0), true, false);
        assert!(g0.background.a <= 0.005 && (g1.background.a - 1.0).abs() < 0.01);
        let glass =
            resolve_organizer_surface(ThemeValues::new_glass(0xFF25_2429, 0.64, 1.0), true, false);
        assert!((glass.background.a - 0.64).abs() < 1e-5);
        assert_eq!(glass.blur_strength, 1.0);
    }
}
