use crate::{Rgba, Scheme, ThemeId, Tokens, c};

#[test]
fn keys_round_trip_and_unknown_keys_are_rejected() {
    for id in ThemeId::ALL {
        assert_eq!(ThemeId::from_key(id.key()), Some(id));
    }
    assert_eq!(ThemeId::from_key("  SciFi \n"), Some(ThemeId::SciFi));
    for bad in ["", "dark", "macos", "bw", "glass2", "manul;"] {
        assert_eq!(ThemeId::from_key(bad), None, "{bad:?}");
    }
    assert_eq!(ThemeId::default(), ThemeId::Manul);
}

#[test]
fn every_table_is_filed_under_its_own_id() {
    for id in ThemeId::ALL {
        assert_eq!(id.tokens().id, id);
        let mark = std::str::from_utf8(id.tokens().mark).expect("mark is UTF-8");
        assert!(mark.trim_start().starts_with("<svg"), "{id:?} mark");
    }
}

#[test]
fn manul_dark_keeps_v016_values() {
    let t = ThemeId::Manul.tokens();
    assert_eq!(t.scheme, Scheme::Dark);
    assert_eq!(t.bg_page, c(0x080709));
    assert_eq!(t.bg_window, c(0x0d0c0e));
    assert_eq!(t.accent, c(0x34c7b6));
    assert_eq!(t.accent_2, c(0x7cb7ff));
    assert_eq!(t.accent_private, c(0xbda0ff));
    assert_eq!(t.selection, c(0x2d5b8a));
    assert_eq!(t.ink_display, c(0xf7f7f7));
    assert_eq!(t.ink_primary, c(0xdddddd));
    assert_eq!(t.round, 1.0);
    assert_eq!(t.font_ui, "Inter");
}

/// Every opaque color a translucent surface can land on: the painted backdrop
/// (each pool at full strength, the worst case) or the window itself.
fn underlays(t: &Tokens) -> Vec<Rgba> {
    let mut out = t.backdrop.to_vec();
    out.push(t.bg_window.over(t.backdrop[0]));
    out
}

/// `surface` as actually seen, for every underlay.
fn seen(t: &Tokens, surface: Rgba) -> Vec<Rgba> {
    if surface.a() == 0xff {
        vec![surface]
    } else {
        underlays(t).into_iter().map(|u| surface.over(u)).collect()
    }
}

fn worst(t: &Tokens, ink: Rgba, surfaces: &[(&str, Rgba)]) -> (f64, String) {
    let mut worst = (f64::MAX, String::new());
    for (name, surface) in surfaces {
        for bg in seen(t, *surface) {
            let ratio = ink.over(bg).contrast(bg);
            if ratio < worst.0 {
                worst = (ratio, format!("{name} {}", bg.css()));
            }
        }
    }
    worst
}

fn text_surfaces(t: &Tokens) -> Vec<(&'static str, Rgba)> {
    let mut out = vec![
        ("bg_page", t.bg_page),
        ("bg_window", t.bg_window),
        ("bg_surface", t.bg_surface),
        ("bg_hover", t.bg_hover),
        ("bg_panel", t.bg_panel),
        ("bg_panel_hover", t.bg_panel_hover),
        ("popup_top", t.popup_top),
        ("popup_bottom", t.popup_bottom),
        ("tab_active", t.tab_active),
    ];
    // Page decoration sits under text, so text must hold on the pattern too.
    for p in t.pattern {
        out.push(("pattern", p.over(t.bg_page.over(t.backdrop[0]))));
    }
    out
}

/// WCAG AA body text (4.5:1) for every theme's text inks on every surface
/// text is drawn on, with translucent layers composited over the backdrop.
#[test]
fn text_meets_aa_on_every_surface() {
    let mut fails = Vec::new();
    for id in ThemeId::ALL {
        let t = id.tokens();
        let surfaces = text_surfaces(t);
        for (name, ink) in [
            ("ink_display", t.ink_display),
            ("ink_primary", t.ink_primary),
            ("ink_secondary", t.ink_secondary),
            ("ink_muted", t.ink_muted),
            ("accent", t.accent),
            ("accent_private", t.accent_private),
            ("danger", t.danger),
            ("warning", t.warning),
        ] {
            let (ratio, on) = worst(t, ink, &surfaces);
            if ratio < 4.5 {
                fails.push(format!("{id:?} {name} {ratio:.2} on {on}"));
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Fixed foreground/background pairs (fills with their own ink).
#[test]
fn paired_fills_meet_aa() {
    let mut fails = Vec::new();
    for id in ThemeId::ALL {
        let t = id.tokens();
        let pairs = [
            ("on_accent/accent", t.on_accent, t.accent),
            (
                "on_row_selected/row_selected",
                t.on_row_selected,
                t.row_selected,
            ),
            ("shields_ink/shields_bg", t.shields_ink, t.shields_bg),
            // Chrome pairings the Slint UI draws (v0.1.7 chrome audit).
            (
                "on_row_selected/row_highlight",
                t.on_row_selected,
                t.row_highlight,
            ),
            ("on_accent/accent_private", t.on_accent, t.accent_private),
            ("ink_display/tab_active", t.ink_display, t.tab_active),
            ("ink_display/bg_toolbar", t.ink_display, t.bg_toolbar),
            ("ink_primary/control", t.ink_primary, t.control),
        ];
        for (name, ink, fill) in pairs {
            let (ratio, on) = worst(t, ink, &[(name, fill)]);
            if ratio < 4.5 {
                fails.push(format!("{id:?} {name} {ratio:.2} on {on}"));
            }
        }
        // Page text selection: the selection wash over the page.
        if id != ThemeId::Manul {
            let bg = t.selection.over(t.bg_page.over(t.backdrop[0]));
            let ratio = t.on_selection.contrast(bg);
            if ratio < 4.5 {
                fails.push(format!("{id:?} on_selection {ratio:.2}"));
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Icons straight on the chrome are non-text UI: 3:1.
#[test]
fn chrome_icons_meet_non_text_contrast() {
    for id in ThemeId::ALL {
        let t = id.tokens();
        let (ratio, on) = worst(t, t.chrome_icon, &[("bg_chrome", t.bg_chrome)]);
        assert!(ratio >= 3.0, "{id:?} chrome_icon {ratio:.2} on {on}");
    }
}

/// Decoration must stay quiet: patterns barely differ from the page.
#[test]
fn patterns_stay_decorative() {
    for id in ThemeId::ALL {
        let t = id.tokens();
        let page = t.bg_page.over(t.backdrop[0]);
        for p in t.pattern {
            let ratio = p.over(page).contrast(page);
            assert!(ratio < 1.4, "{id:?} pattern {} {ratio:.2}", p.css());
        }
    }
}

#[test]
fn stylesheet_has_one_block_per_theme_and_no_structural_rules() {
    let css = crate::css();
    for id in ThemeId::ALL {
        assert!(
            css.contains(&format!("[data-theme={}]", id.key())),
            "{id:?}"
        );
    }
    assert!(css.starts_with("/* Generated"));
    assert!(css.contains("--shadow-base: #000000;"));
    assert!(!crate::structural_css().contains("--bg-page:"));
}

#[test]
fn contrast_math_matches_wcag() {
    assert!((c(0x000000).contrast(c(0xffffff)) - 21.0).abs() < 1e-9);
    // #777 on white is the classic just-under-AA case (4.48:1).
    let ratio = c(0x777777).contrast(c(0xffffff));
    assert!(ratio > 4.47 && ratio < 4.49, "{ratio}");
    // Half-transparent black over white composites to #808080.
    assert_eq!(crate::ca(0x000000, 0x80).over(c(0xffffff)), c(0x7f7f7f));
}

/// Data-URI motifs in `structural.css` cannot read CSS variables; they must
/// repeat the theme's `pattern` colors so the contrast tests above cover them.
#[test]
fn structural_motifs_use_the_tested_pattern_colors() {
    let css = crate::structural_css().to_ascii_lowercase();
    for id in [ThemeId::Kawaii, ThemeId::SciFi, ThemeId::Cottage] {
        for p in id.tokens().pattern {
            let rgb = format!("{:06x}", p.0 >> 8);
            assert!(
                css.contains(&format!("%23{rgb}")) || css.contains(&format!("#{rgb}")),
                "{id:?} pattern {rgb} missing from structural.css"
            );
        }
    }
}

/// v0.1.8 new-tab contrast (spec section 7).
#[test]
fn newtab_text_meets_aa_on_its_planes() {
    let mut fails = Vec::new();
    let mut check = |name: String, ink: Rgba, bg: Rgba| {
        let ratio = ink.over(bg).contrast(bg);
        if ratio < 4.5 {
            fails.push(format!("{name} {ratio:.2}"));
        }
    };

    // Old-School: white desktop labels on the teal desktop, and the dotted
    // selection box (label text on the selected row color).
    let retro = ThemeId::Retro.tokens();
    check("retro white on #008080".into(), c(0xffffff), c(0x008080));
    check(
        "retro on_row_selected/row_selected".into(),
        retro.on_row_selected,
        retro.row_selected,
    );

    // Manul Dark gallery: floor text under the full-strength spotlight
    // (accent_2 at 13%, accent at 22%). `ink_muted` (#828286) is
    // only 3.45:1 there, so gallery text under the spotlight uses ink_secondary.
    let dark = ThemeId::Manul.tokens();
    for (spot_name, spot) in [
        ("accent_2@13%", with_alpha(dark.accent_2, 0x21)),
        ("accent@22%", with_alpha(dark.accent, 0x38)),
    ] {
        for (ink_name, ink) in [
            ("ink_display", dark.ink_display),
            ("ink_secondary", dark.ink_secondary),
        ] {
            check(
                format!("manul {ink_name} over {spot_name}"),
                ink,
                spot.over(dark.bg_window),
            );
        }
    }

    // Cottage signboards: parchment surface and the sign cream.
    let cottage = ThemeId::Cottage.tokens();
    check(
        "cottage ink_display/bg_surface".into(),
        cottage.ink_display,
        cottage.bg_surface,
    );
    check(
        "cottage ink_display/#fbf6e9".into(),
        cottage.ink_display,
        c(0xfbf6e9),
    );

    // Kawaii charm labels over each drifting motif color.
    let kawaii = ThemeId::Kawaii.tokens();
    for p in kawaii.pattern {
        check(
            format!("kawaii ink_display over pattern {}", p.css()),
            kawaii.ink_display,
            p.over(kawaii.bg_page.over(kawaii.backdrop[0])),
        );
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// The frameless-window edge is a subtle neutral grey in every theme:
/// fully grey (r == g == b), non-transparent, ~25-35% alpha.
#[test]
fn window_border_is_a_subtle_neutral_grey_for_every_theme() {
    for id in ThemeId::ALL {
        let t = id.tokens().window_border;
        assert_eq!(t.r(), t.g(), "{id:?} window_border not neutral grey");
        assert_eq!(t.g(), t.b(), "{id:?} window_border not neutral grey");
        assert!(
            (0x40..=0x59).contains(&t.a()),
            "{id:?} window_border alpha {:#04x} outside ~25-35%",
            t.a()
        );
    }
}

/// `color` with its alpha replaced.
fn with_alpha(color: Rgba, alpha: u8) -> Rgba {
    Rgba((color.0 & 0xffff_ff00) | u32::from(alpha))
}
