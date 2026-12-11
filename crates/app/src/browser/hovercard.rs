//! Tab hover card with on-demand renderer memory.

use std::{rc::Rc, time::Duration};

use manul_ui::{AppWindow, TabHoverCard};
use slint::{ComponentHandle, PhysicalPosition, Timer, winit_030::WinitWindowAccessor};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE,
};

use super::{Action, AppResult, Browser, Residency, container_meta, web_host, window_hwnd};

#[derive(Default)]
pub(super) struct HoverCardState {
    popup: Option<TabHoverCard>,
    target: Option<i32>,
    visible: bool,
    epoch: u64,
    measurement: u64,
}

pub(super) enum HoverAction {
    /// Tab id, tab x, tab y, entered.
    Hover(i32, f32, f32, bool),
    Open(i32, f32, f32, u64),
    Close(u64),
    Pointer(bool),
    Sleep,
    Measured(u64, String, String),
    /// Any press in the main window, or another popup opening.
    Dismiss,
}

impl Browser {
    pub(super) fn connect_hovercard(&self, window: &AppWindow) {
        let dispatcher = self.dispatch.clone();
        window.on_tab_hover(move |id, x, y, entered| {
            dispatcher.send(Action::HoverCard(HoverAction::Hover(id, x, y, entered)));
        });
    }

    fn close_hovercard_later(&mut self) {
        self.hovercard.epoch = self.hovercard.epoch.wrapping_add(1);
        let epoch = self.hovercard.epoch;
        let dispatch = Rc::downgrade(&self.dispatch);
        Timer::single_shot(Duration::from_millis(160), move || {
            if let Some(dispatch) = dispatch.upgrade() {
                dispatch.send(Action::HoverCard(HoverAction::Close(epoch)));
            }
        });
    }

    pub(super) fn hover_action(&mut self, window: &AppWindow, action: HoverAction) -> AppResult {
        match action {
            HoverAction::Hover(id, x, y, true) => {
                if self.hovercard.target == Some(id) && self.hovercard.visible {
                    self.hovercard.epoch = self.hovercard.epoch.wrapping_add(1);
                    return Ok(());
                }
                self.hovercard.target = Some(id);
                self.hovercard.epoch = self.hovercard.epoch.wrapping_add(1);
                let epoch = self.hovercard.epoch;
                if self.hovercard.visible {
                    self.show_hovercard(window, id, x, y)?;
                } else {
                    let dispatch = Rc::downgrade(&self.dispatch);
                    Timer::single_shot(Duration::from_millis(500), move || {
                        if let Some(dispatch) = dispatch.upgrade() {
                            dispatch.send(Action::HoverCard(HoverAction::Open(id, x, y, epoch)));
                        }
                    });
                }
            }
            HoverAction::Hover(id, _, _, false) if self.hovercard.target == Some(id) => {
                self.close_hovercard_later()
            }
            HoverAction::Open(id, x, y, epoch) if epoch == self.hovercard.epoch => {
                self.show_hovercard(window, id, x, y)?
            }
            HoverAction::Close(epoch) if epoch == self.hovercard.epoch => self.hide_hovercard()?,
            HoverAction::Pointer(true) => {
                self.hovercard.epoch = self.hovercard.epoch.wrapping_add(1)
            }
            HoverAction::Pointer(false) => self.close_hovercard_later(),
            HoverAction::Dismiss if self.hovercard.visible || self.hovercard.target.is_some() => {
                self.hovercard.epoch = self.hovercard.epoch.wrapping_add(1);
                self.hide_hovercard()?
            }
            HoverAction::Sleep => {
                if let Some(id) = self.hovercard.target {
                    self.sleep_tab(id)?;
                }
                self.hide_hovercard()?;
            }
            HoverAction::Measured(epoch, memory, note)
                if self.hovercard.visible && epoch == self.hovercard.measurement =>
            {
                if let Some(popup) = &self.hovercard.popup {
                    popup.set_memory(memory.into());
                    popup.set_memory_note(note.into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn hide_hovercard(&mut self) -> AppResult {
        self.hovercard.target = None;
        self.hovercard.visible = false;
        if let Some(popup) = &self.hovercard.popup {
            popup.set_open(false);
            popup.hide()?;
        }
        Ok(())
    }

    fn show_hovercard(&mut self, window: &AppWindow, id: i32, x: f32, y: f32) -> AppResult {
        let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id) else {
            return self.hide_hovercard();
        };
        let Some((origin, scale, width, height)) = window
            .window()
            .with_winit_window(|native| {
                Some((
                    native.inner_position().ok()?,
                    native.scale_factor(),
                    native.inner_size().width,
                    native.inner_size().height,
                ))
            })
            .flatten()
        else {
            return Ok(());
        };
        if self.hovercard.popup.is_none() {
            let popup = TabHoverCard::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            popup.window().on_winit_window_event(move |_, event| {
                use slint::winit_030::{EventResult, winit::event::WindowEvent};
                if matches!(
                    event,
                    WindowEvent::CursorEntered { .. } | WindowEvent::CursorLeft { .. }
                ) {
                    dispatch.send(Action::HoverCard(HoverAction::Pointer(matches!(
                        event,
                        WindowEvent::CursorEntered { .. }
                    ))));
                }
                EventResult::Propagate
            });
            let dispatch = self.dispatch.clone();
            popup.on_sleep_clicked(move || dispatch.send(Action::HoverCard(HoverAction::Sleep)));
            self.hovercard.popup = Some(popup);
        }
        let popup = self.hovercard.popup.as_ref().expect("hover card created");
        popup.set_private_window(self.kind.is_private());
        popup.set_tab_title(tab.record.title.as_str().into());
        popup.set_site(
            web_host(&tab.record.url)
                .as_deref()
                .unwrap_or("Manul")
                .into(),
        );
        // The chip names a real container only; Default needs no label.
        popup.set_container(
            container_meta(&self.containers, tab.record.container)
                .map_or(
                    if self.kind.is_private() {
                        "Private"
                    } else {
                        ""
                    },
                    |(name, _)| name,
                )
                .into(),
        );
        let active = id == self.tabs.active().id;
        let sleeping = tab.residency == Residency::Discarded;
        let suspended = tab.residency == Residency::Suspended;
        // Manual sleep is allowed for audio tabs; only automatic sleep skips them.
        popup.set_can_sleep(!active && !sleeping && !self.downloads.has_active(id));
        popup.set_state(
            if active {
                "Active tab · can't sleep while you're on it"
            } else if sleeping {
                "Sleeping"
            } else if suspended {
                "Suspended"
            } else if tab.audio_playing && tab.muted {
                "Muted"
            } else if tab.audio_playing {
                "Playing audio"
            } else {
                "Live"
            }
            .into(),
        );
        if sleeping {
            popup.set_memory("Released".into());
            popup.set_memory_note("The page reloads when you open the tab.".into());
        } else {
            popup.set_memory("Measuring…".into());
            popup.set_memory_note("".into());
        }
        let max_x = (f64::from(width) - 272.0 * scale).max(0.0);
        // Horizontal: under the tab. Vertical: right of the sidebar, aligned
        // with the tab row (clamped so the card stays on screen).
        let (card_x, card_y) = if self.settings.borrow().vertical_tabs {
            let sidebar = f64::from(window.get_sidebar_width());
            let max_y = (f64::from(height) - 180.0 * scale).max(0.0);
            (
                ((sidebar + 8.0) * scale).clamp(0.0, max_x),
                (f64::from(y) * scale).clamp(0.0, max_y),
            )
        } else {
            ((f64::from(x) * scale).clamp(0.0, max_x), 46.0 * scale)
        };
        popup.window().set_position(PhysicalPosition::new(
            origin.x + card_x.round() as i32,
            origin.y + card_y.round() as i32,
        ));
        popup.show()?;
        if let (Some(owner), Some(card)) =
            (window_hwnd(window.window()), window_hwnd(popup.window()))
        {
            unsafe {
                SetWindowLongPtrW(card, GWLP_HWNDPARENT, owner.0 as isize);
                let style = GetWindowLongPtrW(card, GWL_EXSTYLE);
                SetWindowLongPtrW(card, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            }
        }
        popup.window().with_winit_window(|native| {
            use slint::winit_030::winit::platform::windows::WindowExtWindows;
            native.set_skip_taskbar(true);
        });
        popup.set_open(true);
        self.hovercard.visible = true;
        // A new card invalidates any measurement still in flight for the previous one.
        self.hovercard.measurement = self.hovercard.measurement.wrapping_add(1);
        if sleeping {
            // No process to measure; keep "Released".
            return Ok(());
        }
        let frame = self
            .views
            .get(&id)
            .and_then(|view| view.view.main_frame_id());
        let all_tabs = self.memory_tabs();
        let epoch = self.hovercard.measurement;
        let dispatch = Rc::downgrade(&self.dispatch);
        self.engine.page_memory(Box::new(move |result| {
            let mut bytes = 0;
            let mut pids = std::collections::HashSet::new();
            let mut shared = 0;
            if let (Some(frame), Ok(processes)) = (frame, result) {
                for process in processes {
                    if process.main_frame_ids.contains(&frame) && pids.insert(process.pid) {
                        bytes += process.private_bytes;
                        shared = all_tabs
                            .iter()
                            .filter(|tab| {
                                tab.frame
                                    .is_some_and(|id| process.main_frame_ids.contains(&id))
                            })
                            .count()
                            .saturating_sub(1)
                            .max(shared);
                    }
                }
            }
            let memory = if pids.is_empty() {
                "Unavailable".into()
            } else {
                format!("{:.0} MB", bytes as f64 / 1048576.0)
            };
            let note = match shared {
                _ if pids.is_empty() => String::new(),
                0 => "Page process and its frames.".to_owned(),
                1 => {
                    "Process shared with 1 other tab. Its memory frees once both sleep.".to_owned()
                }
                n => format!(
                    "Process shared with {n} other tabs. Its memory frees once all of them sleep."
                ),
            };
            if let Some(dispatch) = dispatch.upgrade() {
                dispatch.send(Action::HoverCard(HoverAction::Measured(
                    epoch, memory, note,
                )));
            }
        }));
        Ok(())
    }
}
