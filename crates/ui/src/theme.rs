//! v0.1.7: copy `manul_theme` tokens into each root component's `Theme`
//! global. Slint globals are per component instance, so every window and
//! popup registers here once (`themed`) and follows later `set_theme` calls.

use std::cell::{Cell, RefCell};

use manul_theme::{Rgba, ThemeId};
use slint::{Color, ComponentHandle, Global};

use crate::generated::Theme;

type Live = Box<dyn Fn(ThemeId) -> bool>;

thread_local! {
    static CURRENT: Cell<ThemeId> = const { Cell::new(ThemeId::Manul) };
    static LIVE: RefCell<Vec<Live>> = const { RefCell::new(Vec::new()) };
}

pub fn current_theme() -> ThemeId {
    CURRENT.with(Cell::get)
}

/// Switch every registered window and popup (UI thread only).
pub fn set_theme(id: ThemeId) {
    CURRENT.with(|current| current.set(id));
    // Take the list so a property change can never re-enter the registry.
    let live = LIVE.with(|live| std::mem::take(&mut *live.borrow_mut()));
    let kept: Vec<Live> = live.into_iter().filter(|apply| apply(id)).collect();
    LIVE.with(|live| {
        let mut live = live.borrow_mut();
        let added = std::mem::replace(&mut *live, kept);
        live.extend(added);
    });
}

/// Apply the current theme to `component` and keep it in sync until it drops.
pub fn themed<C>(component: &C)
where
    C: ComponentHandle + 'static,
    for<'a> Theme<'a>: Global<'a, C>,
{
    apply(component, current_theme());
    let weak = component.as_weak();
    LIVE.with(|live| {
        live.borrow_mut()
            .push(Box::new(move |id| match weak.upgrade() {
                Some(component) => {
                    apply(&component, id);
                    true
                }
                None => false,
            }));
    });
}

fn color(c: Rgba) -> Color {
    Color::from_argb_u8(c.a(), c.r(), c.g(), c.b())
}

/// Write one theme into one component's `Theme` global.
pub fn apply<C>(component: &C, id: ThemeId)
where
    C: ComponentHandle,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let t = id.tokens();
    let g = component.global::<Theme>();
    g.set_dark(t.scheme == manul_theme::Scheme::Dark);
    g.set_frame(t.frame as i32);
    g.set_round(t.round);
    g.set_r_tab(t.r_tab);
    g.set_r_field(t.r_field);
    g.set_r_popup(t.r_popup);
    g.set_r_card(t.r_card);
    g.set_accent_border(t.accent_border);
    g.set_font_ui(t.font_ui.into());
    g.set_font_mono(t.font_mono.into());
    g.set_url_mono(t.url_mono);
    let mark = ThemeId::ALL
        .iter()
        .position(|other| *other == id)
        .unwrap_or(0);
    g.set_mark(mark as i32);
    g.set_logo_pixelated(t.mark_pixelated);

    g.set_bg_page(color(t.bg_page));
    g.set_bg_window(color(t.bg_window));
    g.set_bg_chrome(color(t.bg_chrome));
    g.set_bg_toolbar(color(t.bg_toolbar));
    g.set_bg_surface(color(t.bg_surface));
    g.set_bg_surface_focus(color(t.bg_surface_focus));
    g.set_bg_hover(color(t.bg_hover));
    g.set_bg_panel(color(t.bg_panel));
    g.set_bg_panel_hover(color(t.bg_panel_hover));
    g.set_bg_sunken(color(t.bg_sunken));
    g.set_popup_top(color(t.popup_top));
    g.set_popup_bottom(color(t.popup_bottom));
    g.set_row_selected(color(t.row_selected));
    g.set_row_highlight(color(t.row_highlight));
    g.set_control(color(t.control));
    g.set_control_hover(color(t.control_hover));
    g.set_key_bg(color(t.key_bg));
    g.set_shields_bg(color(t.shields_bg));
    g.set_tab_idle(color(t.tab_idle));
    g.set_tab_hover(color(t.tab_hover));
    g.set_tab_active(color(t.tab_active));
    g.set_pinned_bg(color(t.pinned_bg));
    g.set_toggle_off(color(t.toggle_off));
    g.set_strip_warn(color(t.strip_warn));
    g.set_strip_info(color(t.strip_info));
    g.set_strip_danger(color(t.strip_danger));

    g.set_border_subtle(color(t.border_subtle));
    g.set_border_mid(color(t.border_mid));
    g.set_border_strong(color(t.border_strong));
    g.set_popup_border(color(t.popup_border));
    g.set_key_border(color(t.key_border));
    g.set_window_border(color(t.window_border));

    g.set_ink_display(color(t.ink_display));
    g.set_ink_primary(color(t.ink_primary));
    g.set_ink_secondary(color(t.ink_secondary));
    g.set_ink_muted(color(t.ink_muted));
    g.set_ink_hint(color(t.ink_hint));
    g.set_ink_icon(color(t.ink_icon));
    g.set_ink_icon_dim(color(t.ink_icon_dim));
    g.set_chrome_icon(color(t.chrome_icon));
    g.set_ink_faint(color(t.ink_faint));
    g.set_ink_disabled(color(t.ink_disabled));
    g.set_ink_dim(color(t.ink_dim));
    g.set_shields_ink(color(t.shields_ink));
    g.set_on_row_selected(color(t.on_row_selected));

    g.set_accent(color(t.accent));
    g.set_accent_2(color(t.accent_2));
    g.set_accent_private(color(t.accent_private));
    g.set_on_accent(color(t.on_accent));
    g.set_selection(color(t.selection));
    g.set_on_selection(color(t.on_selection));
    g.set_selection_ink(color(t.selection_ink));
    g.set_danger(color(t.danger));
    g.set_danger_soft(color(t.danger_soft));
    g.set_warning(color(t.warning));
    g.set_close_hover(color(t.close_hover));
    g.set_hover_overlay(color(t.hover_overlay));
    g.set_shadow(color(t.shadow));

    g.set_bevel_hi(color(t.bevel_hi));
    g.set_bevel_lo(color(t.bevel_lo));
    g.set_bevel_dark(color(t.bevel_dark));
    g.set_caption_from(color(t.caption_from));
    g.set_caption_to(color(t.caption_to));
    g.set_backdrop_0(color(t.backdrop[0]));
    g.set_backdrop_1(color(t.backdrop[1]));
    g.set_backdrop_2(color(t.backdrop[2]));
    g.set_backdrop_3(color(t.backdrop[3]));
}
