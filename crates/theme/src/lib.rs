//! Manul themes (v0.1.7, `docs/v0.1.7-spec.md`): one const token table per theme.
//!
//! The same table feeds the Slint `Theme` global (app crate), the generated
//! `theme.css` served to every `manul://` page (engine crate), the WebView2
//! color scheme and page background, and the stored setting (storage crate).
//! Manul Dark keeps the exact v0.1.6 values.

mod css;
mod palettes;

pub use css::{css, structural_css};

/// A color as `0xRRGGBBAA`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba(pub u32);

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba(0);

    pub const fn r(self) -> u8 {
        (self.0 >> 24) as u8
    }
    pub const fn g(self) -> u8 {
        (self.0 >> 16) as u8
    }
    pub const fn b(self) -> u8 {
        (self.0 >> 8) as u8
    }
    pub const fn a(self) -> u8 {
        self.0 as u8
    }

    /// The color drawn over `under` (straight alpha), always opaque.
    pub fn over(self, under: Rgba) -> Rgba {
        let a = f64::from(self.a()) / 255.0;
        let mix = |top: u8, bottom: u8| -> u32 {
            (f64::from(top) * a + f64::from(bottom) * (1.0 - a)).round() as u32
        };
        Rgba(
            (mix(self.r(), under.r()) << 24)
                | (mix(self.g(), under.g()) << 16)
                | (mix(self.b(), under.b()) << 8)
                | 0xff,
        )
    }

    /// CSS form: `#rrggbb` or `#rrggbbaa`.
    pub fn css(self) -> String {
        if self.a() == 0xff {
            format!("#{:06x}", self.0 >> 8)
        } else {
            format!("#{:08x}", self.0)
        }
    }

    fn luminance(self) -> f64 {
        let channel = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(self.r()) + 0.7152 * channel(self.g()) + 0.0722 * channel(self.b())
    }

    /// WCAG 2 contrast ratio between two opaque colors.
    pub fn contrast(self, other: Rgba) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// Opaque `#rrggbb`.
pub(crate) const fn c(rgb: u32) -> Rgba {
    Rgba((rgb << 8) | 0xff)
}

/// `#rrggbb` with an alpha byte.
pub(crate) const fn ca(rgb: u32, alpha: u8) -> Rgba {
    Rgba((rgb << 8) | alpha as u32)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ThemeId {
    #[default]
    Manul,
    Glass,
    Kawaii,
    SciFi,
    Cottage,
    Retro,
}

impl ThemeId {
    pub const ALL: [ThemeId; 6] = [
        ThemeId::Manul,
        ThemeId::Glass,
        ThemeId::Kawaii,
        ThemeId::SciFi,
        ThemeId::Cottage,
        ThemeId::Retro,
    ];

    /// Stored key and `data-theme` value.
    pub const fn key(self) -> &'static str {
        match self {
            ThemeId::Manul => "manul",
            ThemeId::Glass => "glass",
            ThemeId::Kawaii => "kawaii",
            ThemeId::SciFi => "scifi",
            ThemeId::Cottage => "cottage",
            ThemeId::Retro => "retro",
        }
    }

    /// Exact key match after trimming and lowercasing; anything else is `None`.
    pub fn from_key(key: &str) -> Option<ThemeId> {
        let key = key.trim().to_ascii_lowercase();
        ThemeId::ALL.into_iter().find(|id| id.key() == key)
    }

    pub fn tokens(self) -> &'static Tokens {
        match self {
            ThemeId::Manul => &palettes::MANUL,
            ThemeId::Glass => &palettes::GLASS,
            ThemeId::Kawaii => &palettes::KAWAII,
            ThemeId::SciFi => &palettes::SCIFI,
            ThemeId::Cottage => &palettes::COTTAGE,
            ThemeId::Retro => &palettes::RETRO,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scheme {
    Light,
    Dark,
}

/// How framed surfaces are drawn (Slint `Theme.frame`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame {
    /// Flat fills and hairlines (Manul Dark, Sci-Fi chrome).
    Flat = 0,
    /// Translucent layers with a specular sheen and a bright rim.
    Glass = 1,
    /// Rounded, 2px playful borders on the active tab and fields.
    Soft = 2,
    /// 2px pixel-stepped borders with open corners and a hard offset shadow.
    Pixel = 3,
    /// Classic raised/sunken 3D bevels.
    Bevel = 4,
}

/// The full token set of one theme. Every field is required, so a theme that
/// forgets one does not compile.
#[derive(Debug)]
pub struct Tokens {
    pub id: ThemeId,
    pub name: &'static str,
    pub scheme: Scheme,
    pub frame: Frame,

    // Surfaces
    pub bg_page: Rgba,
    pub bg_window: Rgba,
    pub bg_chrome: Rgba,
    pub bg_toolbar: Rgba,
    pub bg_surface: Rgba,
    pub bg_surface_focus: Rgba,
    pub bg_hover: Rgba,
    pub bg_panel: Rgba,
    pub bg_panel_hover: Rgba,
    pub bg_sunken: Rgba,
    pub popup_top: Rgba,
    pub popup_bottom: Rgba,
    pub row_selected: Rgba,
    pub row_highlight: Rgba,
    pub control: Rgba,
    pub control_hover: Rgba,
    pub key_bg: Rgba,
    pub shields_bg: Rgba,
    pub tab_idle: Rgba,
    pub tab_hover: Rgba,
    pub tab_active: Rgba,
    pub pinned_bg: Rgba,
    pub toggle_off: Rgba,
    pub strip_warn: Rgba,
    pub strip_info: Rgba,
    pub strip_danger: Rgba,

    // Lines
    pub border_subtle: Rgba,
    pub border_mid: Rgba,
    pub border_strong: Rgba,
    pub popup_border: Rgba,
    pub key_border: Rgba,
    /// 1px outer window edge (frameless windows): neutral grey at ~32% alpha
    /// in every theme, so it reads against any desktop without clashing.
    pub window_border: Rgba,

    // Ink
    pub ink_display: Rgba,
    pub ink_primary: Rgba,
    pub ink_secondary: Rgba,
    pub ink_muted: Rgba,
    pub ink_hint: Rgba,
    pub ink_icon: Rgba,
    pub ink_icon_dim: Rgba,
    /// Icons drawn straight on `bg_chrome` (caption buttons, new-tab button).
    pub chrome_icon: Rgba,
    pub ink_faint: Rgba,
    pub ink_disabled: Rgba,
    /// Decoration only, never text a user needs.
    pub ink_dim: Rgba,
    pub shields_ink: Rgba,
    /// Text on `row_selected` (menus, palette).
    pub on_row_selected: Rgba,

    // Accent and status
    pub accent: Rgba,
    pub accent_2: Rgba,
    pub accent_private: Rgba,
    pub on_accent: Rgba,
    pub selection: Rgba,
    pub on_selection: Rgba,
    pub selection_ink: Rgba,
    pub danger: Rgba,
    pub danger_soft: Rgba,
    pub warning: Rgba,
    pub close_hover: Rgba,
    pub hover_overlay: Rgba,
    pub shadow: Rgba,

    // Pages only
    pub scrollbar_track: Rgba,
    pub scrollbar_thumb: Rgba,
    pub scrollbar_thumb_hover: Rgba,
    pub mem_other: Rgba,
    /// Decorative pattern colors drawn behind page text (motifs, grid, dither).
    pub pattern: &'static [Rgba],

    // Structure
    pub bevel_hi: Rgba,
    pub bevel_lo: Rgba,
    pub bevel_dark: Rgba,
    pub caption_from: Rgba,
    pub caption_to: Rgba,
    /// Painted backdrop: base plus three soft pools (Liquid Glass only; others repeat the window color).
    pub backdrop: [Rgba; 4],
    /// Multiplier for generic small radii (2-9px).
    pub round: f32,
    pub r_tab: f32,
    pub r_field: f32,
    pub r_popup: f32,
    pub r_card: f32,
    /// Border width of the active tab and focused fields.
    pub accent_border: f32,
    pub font_ui: &'static str,
    pub font_mono: &'static str,
    pub url_mono: bool,

    // Mark
    pub mark: &'static [u8],
    pub mark_pixelated: bool,
}

#[cfg(test)]
mod tests;
