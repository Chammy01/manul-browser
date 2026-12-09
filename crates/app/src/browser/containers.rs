//! Owned new-tab menu and container tab actions.

use manul_ui::{AppWindow, ContainerMenuRow, NewTabMenu};
use slint::{
    CloseRequestResponse, ComponentHandle, PhysicalPosition, VecModel,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};

use super::{
    Action, AppResult, Browser, blank_url, focus_chrome, group_color,
    site::{own_popup, popup_geometry},
};

#[derive(Default)]
pub(super) struct ContainersState {
    popup: Option<NewTabMenu>,
    open: bool,
    ids: Vec<u32>,
}

pub(super) enum ContainersAction {
    Show(f32),
    Dismiss(bool),
    Choose(ActionChoice),
    Open(u32),
}

pub(super) enum ActionChoice {
    Tab,
    PrivateWindow,
    Container(i32),
    Manage,
}

impl Browser {
    pub(super) fn connect_containers(&self, window: &AppWindow) {
        let dispatch = self.dispatch.clone();
        window.on_new_private_window(move || dispatch.send(Action::NewPrivateWindow));
        let dispatch = self.dispatch.clone();
        window
            .on_new_tab_menu(move |x| dispatch.send(Action::Containers(ContainersAction::Show(x))));
    }

    pub(super) fn containers_action(
        &mut self,
        window: &AppWindow,
        action: ContainersAction,
    ) -> AppResult {
        match action {
            ContainersAction::Show(x) => self.show_containers(window, x)?,
            ContainersAction::Dismiss(refocus) => self.hide_containers(window, refocus)?,
            ContainersAction::Choose(choice) if self.containers_ui.open => {
                let action = match choice {
                    ActionChoice::Tab => Some(Action::NewTab),
                    ActionChoice::PrivateWindow => Some(Action::NewPrivateWindow),
                    ActionChoice::Manage => Some(Action::OpenInternal("privacy")),
                    ActionChoice::Container(index) => usize::try_from(index)
                        .ok()
                        .and_then(|index| self.containers_ui.ids.get(index))
                        .map(|&id| Action::Containers(ContainersAction::Open(id))),
                };
                self.hide_containers(window, true)?;
                if let Some(action) = action {
                    self.dispatch.send(action);
                }
            }
            ContainersAction::Open(id)
                if !self.kind.is_private()
                    && self.containers.iter().any(|container| container.id == id) =>
            {
                self.open_tab_in(window, blank_url(self.kind), Some(id))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn show_containers(&mut self, window: &AppWindow, x: f32) -> AppResult {
        self.hide_panel()?;
        let state = &mut self.containers_ui;
        if state.popup.is_none() {
            let popup = NewTabMenu::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            let choose =
                move |choice| dispatch.send(Action::Containers(ContainersAction::Choose(choice)));
            let choose_tab = choose.clone();
            popup.on_new_tab(move || choose_tab(ActionChoice::Tab));
            let choose_private = choose.clone();
            popup.on_new_private_window(move || choose_private(ActionChoice::PrivateWindow));
            let choose_container = choose.clone();
            popup.on_new_container_tab(move |index| {
                choose_container(ActionChoice::Container(index))
            });
            popup.on_manage_containers(move || choose(ActionChoice::Manage));

            let dispatch = self.dispatch.clone();
            let dismiss = move |refocus| {
                dispatch.send(Action::Containers(ContainersAction::Dismiss(refocus)))
            };
            let escape = dismiss.clone();
            popup.on_dismiss(move || escape(true));
            let close = dismiss.clone();
            popup.window().on_close_requested(move || {
                close(true);
                CloseRequestResponse::KeepWindowShown
            });
            popup.window().on_winit_window_event(move |_, event| {
                if matches!(event, WindowEvent::Focused(false)) {
                    dismiss(false);
                }
                EventResult::Propagate
            });
            state.popup = Some(popup);
        }

        let popup = state.popup.as_ref().expect("new-tab menu initialized");
        popup.set_private_window(self.kind.is_private());
        state.ids.clear();
        let mut rows = Vec::new();
        if !self.kind.is_private() {
            for container in &self.containers {
                state.ids.push(container.id);
                rows.push(ContainerMenuRow {
                    name: container.name.as_str().into(),
                    color: group_color(container.color),
                });
            }
        }
        popup.set_containers(VecModel::from_slice(&rows));
        if let Some((origin, width, scale)) = popup_geometry(window) {
            let px = |length: f32| (f64::from(length) * scale).round() as i32;
            let menu_y = 44.0;
            let available = window.window().size().height as f64 / scale;
            popup.set_list_limit((available as f32 - menu_y - 158.0).clamp(32.0, 340.0));
            popup.window().set_position(PhysicalPosition::new(
                origin.x + px(x).clamp(0, (width as i32 - px(popup.get_menu_width())).max(0)),
                origin.y + px(menu_y),
            ));
        }
        popup.show()?;
        state.open = true;
        own_popup(window, popup.window());
        popup.invoke_focus_menu();
        Ok(())
    }

    fn hide_containers(&mut self, window: &AppWindow, refocus: bool) -> AppResult {
        let state = &mut self.containers_ui;
        if state.open
            && let Some(popup) = &state.popup
        {
            popup.hide()?;
            state.open = false;
            state.ids.clear();
            if refocus {
                focus_chrome(window.window());
            }
        }
        Ok(())
    }
}
