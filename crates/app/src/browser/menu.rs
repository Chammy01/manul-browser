//! M6: the toolbar Menu popup (`manul_ui::MainMenu`), positioned under the
//! Menu button like the Shields panel.

use std::time::{Duration, Instant};

use manul_ui::{AppWindow, MainMenu};
use slint::{
    CloseRequestResponse, ComponentHandle, PhysicalPosition,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{event::WindowEvent, platform::windows::WindowExtWindows},
    },
};
use windows::Win32::{
    Foundation::POINT,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        WindowsAndMessaging::{GWLP_HWNDPARENT, GetCursorPos, SetWindowLongPtrW},
    },
};

use super::site::SiteAction;
use super::{Action, AppResult, Browser, shields_button_bounds, window_hwnd};

/// The toolbar's right padding and the Menu button's width, in logical px
/// (app-window.slint: the Menu button is the toolbar's last item).
const TOOLBAR_PADDING: f64 = 12.0;
const MENU_BUTTON_WIDTH: f64 = 32.0;
/// A click on the Menu button while the popup is open first blurs the popup
/// (closing it); the click's release must then not reopen it.
const BUTTON_CLICK_WINDOW: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub(super) struct MenuState {
    popup: Option<MainMenu>,
    open: bool,
    /// The popup was just closed by a press on the Menu button.
    dismissed_by_button: Option<Instant>,
}

pub(super) enum MenuAction {
    /// Menu button clicked: open the popup, or close it if open.
    Toggle,
    Hide,
    /// The popup lost keyboard focus; the flag says the Menu button was being
    /// pressed at that moment (sampled when the event arrived).
    Blur(bool),
    Activate(String),
    /// Re-read the active tab's zoom into the open popup.
    RefreshZoom,
}

/// Screen rectangle (x, y, width, height, scale) of the Menu button.
fn menu_button_bounds(window: &AppWindow) -> Option<(i32, i32, i32, i32, f64)> {
    let (_, y, _, height, scale) = shields_button_bounds(window)?;
    let (origin_x, width) = window.window().with_winit_window(|native| {
        native
            .inner_position()
            .ok()
            .map(|origin| (origin.x, native.inner_size().width as i32))
    })??;
    let button = (MENU_BUTTON_WIDTH * scale).round() as i32;
    let right = origin_x + width - (TOOLBAR_PADDING * scale).round() as i32;
    Some((right - button, y, button, height, scale))
}

fn cursor_over_menu_button(window: &AppWindow) -> bool {
    if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
        return false;
    }
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return false;
    }
    menu_button_bounds(window).is_some_and(|(x, y, width, height, _)| {
        (x..x + width).contains(&cursor.x) && (y..y + height).contains(&cursor.y)
    })
}

/// The internal page behind a menu id.
fn internal_page(id: &str) -> Option<&'static str> {
    Some(match id {
        "history" => "history",
        "bookmarks" => "bookmarks",
        "downloads" => "downloads",
        "passwords" => "passwords",
        "scripts" => "scripts",
        "dashboard" => "dashboard",
        "privacy" => "privacy",
        "settings" => "settings",
        _ => return None,
    })
}

impl Browser {
    pub(super) fn menu_action(&mut self, window: &AppWindow, action: MenuAction) -> AppResult {
        match action {
            MenuAction::Toggle => {
                if self.menu.open {
                    self.hide_menu()
                } else if self
                    .menu
                    .dismissed_by_button
                    .take()
                    .is_some_and(|at| at.elapsed() < BUTTON_CLICK_WINDOW)
                {
                    Ok(())
                } else {
                    self.show_menu(window)
                }
            }
            MenuAction::Hide => self.hide_menu(),
            MenuAction::Blur(over_button) => {
                if self.menu.open {
                    if over_button {
                        self.menu.dismissed_by_button = Some(Instant::now());
                    }
                    self.hide_menu()?;
                }
                Ok(())
            }
            MenuAction::RefreshZoom => {
                self.publish_menu_zoom();
                Ok(())
            }
            MenuAction::Activate(id) => {
                if id == "exit" {
                    self.hide_menu()?;
                    // Saves the session, closes this window and its WebViews;
                    // then the event loop ends (private windows with it).
                    self.handle(Action::CloseWindow)?;
                    slint::quit_event_loop()?;
                    return Ok(());
                }
                self.hide_menu()?;
                match id.as_str() {
                    "zapper" => self.zapper_action(window, super::zapper::ZapperAction::Toggle),
                    "reader" => self.handle(Action::Reader(super::reader::ReaderAction::Enter)),
                    "new-tab" => self.handle(Action::NewTab),
                    "new-private-window" => self.handle(Action::NewPrivateWindow),
                    "update" => self.update_menu_activated(),
                    other => match internal_page(other) {
                        Some(page) => self.handle(Action::OpenInternal(page)),
                        None => Ok(()),
                    },
                }
            }
        }
    }

    fn show_menu(&mut self, window: &AppWindow) -> AppResult {
        let Some((x, y, _, height, scale)) = menu_button_bounds(window) else {
            return Ok(());
        };
        if self.menu.popup.is_none() {
            let popup = MainMenu::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            popup.on_activated(move |id| {
                dispatch.send(Action::Menu(MenuAction::Activate(id.to_string())));
            });
            // The popup stays open while zooming; republish the percentage after
            // the zoom action (the dispatcher runs actions in order).
            let dispatch = self.dispatch.clone();
            popup.on_zoom_in(move || {
                dispatch.send(Action::Site(SiteAction::ZoomIn));
                dispatch.send(Action::Menu(MenuAction::RefreshZoom));
            });
            let dispatch = self.dispatch.clone();
            popup.on_zoom_out(move || {
                dispatch.send(Action::Site(SiteAction::ZoomOut));
                dispatch.send(Action::Menu(MenuAction::RefreshZoom));
            });
            let dispatch = self.dispatch.clone();
            popup.on_zoom_reset(move || {
                dispatch.send(Action::Site(SiteAction::ZoomReset));
                dispatch.send(Action::Menu(MenuAction::RefreshZoom));
            });
            let dispatch = self.dispatch.clone();
            popup.on_dismiss(move || dispatch.send(Action::Menu(MenuAction::Hide)));
            let dispatch = self.dispatch.clone();
            popup.window().on_close_requested(move || {
                dispatch.send(Action::Menu(MenuAction::Hide));
                CloseRequestResponse::KeepWindowShown
            });
            let dispatch = self.dispatch.clone();
            let main = window.as_weak();
            popup.window().on_winit_window_event(move |_, event| {
                if matches!(event, WindowEvent::Focused(false)) {
                    // Sample the button state now, not when the action runs.
                    let over_button = main
                        .upgrade()
                        .is_some_and(|window| cursor_over_menu_button(&window));
                    dispatch.send(Action::Menu(MenuAction::Blur(over_button)));
                }
                EventResult::Propagate
            });
            self.menu.popup = Some(popup);
        }

        self.menu.open = true;
        let popup = self.menu.popup.as_ref().expect("menu popup created");
        popup.set_private_window(self.kind.is_private());
        popup.set_reader_enabled(manul_engine::can_use_reader(&self.tabs.active().record.url));
        popup.set_update_label(self.update_menu_label().into());
        self.publish_menu_zoom();
        // Right-aligned to the Menu button, under the toolbar.
        let width = (f64::from(popup.get_menu_width()) * scale).round() as i32;
        popup.window().set_position(PhysicalPosition::new(
            (x + (MENU_BUTTON_WIDTH * scale).round() as i32 - width).max(0),
            y + height + (8.0 * scale).round() as i32,
        ));
        if let Err(error) = popup.show() {
            self.menu.open = false;
            return Err(error.into());
        }
        if let (Some(owner), Some(popup_hwnd)) =
            (window_hwnd(window.window()), window_hwnd(popup.window()))
        {
            // A Win32 owned window stays above its owner and follows minimization.
            unsafe { SetWindowLongPtrW(popup_hwnd, GWLP_HWNDPARENT, owner.0 as isize) };
        }
        popup.window().with_winit_window(|native| {
            native.set_skip_taskbar(true);
            native.focus_window();
        });
        popup.invoke_focus_menu();
        Ok(())
    }

    fn hide_menu(&mut self) -> AppResult {
        if self.menu.open
            && let Some(popup) = &self.menu.popup
        {
            self.menu.open = false;
            popup.hide()?;
        }
        Ok(())
    }

    fn publish_menu_zoom(&self) {
        if !self.menu.open {
            return;
        }
        let Some(popup) = &self.menu.popup else {
            return;
        };
        let zoom = self
            .views
            .get(&self.tabs.active().id)
            .map_or(1.0, |view| view.view.zoom());
        popup.set_zoom_percent((zoom * 100.0).round() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_internal_pages() {
        for page in [
            "history",
            "bookmarks",
            "downloads",
            "passwords",
            "scripts",
            "dashboard",
            "privacy",
            "settings",
        ] {
            assert_eq!(internal_page(page), Some(page));
        }
        for other in ["new-tab", "new-private-window", "exit", "", "x"] {
            assert_eq!(internal_page(other), None);
        }
    }
}
