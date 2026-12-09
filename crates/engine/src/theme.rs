//! Process-wide active theme for WebView2 (v0.1.7): the `manul://` stylesheet,
//! the `data-theme` stamp, the preferred color scheme and the page background.

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

use manul_theme::{Scheme, ThemeId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
};

static ACTIVE: AtomicU8 = AtomicU8::new(0);
static MOTION: AtomicBool = AtomicBool::new(true);

/// v0.1.8 Animated new tab: stamped as `data-motion` on `manul://` pages.
pub fn set_motion(on: bool) {
    MOTION.store(on, Ordering::Relaxed);
}

pub fn motion() -> bool {
    MOTION.load(Ordering::Relaxed)
}

/// Sets the theme used by new tabs and `manul://` responses. Live tabs follow
/// through [`crate::TabView::apply_theme`].
pub fn set(id: ThemeId) {
    let index = ThemeId::ALL.iter().position(|t| *t == id).unwrap_or(0);
    ACTIVE.store(index as u8, Ordering::Relaxed);
}

pub fn active() -> ThemeId {
    ThemeId::ALL
        .get(usize::from(ACTIVE.load(Ordering::Relaxed)))
        .copied()
        .unwrap_or_default()
}

/// `/theme.css`: every theme's tokens, selected by `data-theme`.
pub(crate) fn stylesheet() -> &'static str {
    static CSS: OnceLock<String> = OnceLock::new();
    CSS.get_or_init(manul_theme::css)
}

pub(crate) fn color_scheme() -> COREWEBVIEW2_PREFERRED_COLOR_SCHEME {
    match active().tokens().scheme {
        Scheme::Light => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
        Scheme::Dark => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    }
}

/// Opaque page background shown before first paint.
pub(crate) fn background() -> (u8, u8, u8, u8) {
    let c = active().tokens().bg_window;
    (c.r(), c.g(), c.b(), 0xff)
}
