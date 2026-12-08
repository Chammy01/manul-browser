//! M5 W2: picture-in-picture button and media state.
//!
//! CONTRACT (Lead): MediaChanged updates the per-tab flags. The action
//! handler is called from the button, accelerator or command palette.

use std::{cell::RefCell, collections::HashMap};

use manul_engine::TabEvent;
use manul_ui::AppWindow;

use super::{Action, AppResult, Browser};

#[derive(Default)]
pub(super) struct MediaState {
    tabs: RefCell<HashMap<i32, (u64, bool, bool)>>,
}

impl Browser {
    pub(super) fn connect_media(&self, window: &AppWindow) {
        let dispatcher = self.dispatch.clone();
        window.on_pip_clicked(move || dispatcher.send(Action::Pip));
    }

    pub(super) fn media_event(
        &mut self,
        window: &AppWindow,
        id: i32,
        event: TabEvent,
    ) -> AppResult {
        if let TabEvent::MediaChanged { has_video, in_pip } = event
            && let Some(view) = self.views.get(&id)
        {
            let mut tabs = self.media.tabs.borrow_mut();
            if has_video || in_pip {
                tabs.insert(id, (view.generation, has_video, in_pip));
            } else {
                tabs.remove(&id);
            }
        }
        if self.tabs.active().id == id {
            self.publish_media(window);
        }
        Ok(())
    }

    pub(super) fn toggle_pip(&mut self, _window: &AppWindow) -> AppResult {
        if let Some(view) = self.views.get(&self.tabs.active().id) {
            view.view.toggle_pip()?;
        }
        Ok(())
    }

    pub(super) fn publish_media(&self, window: &AppWindow) {
        let mut tabs = self.media.tabs.borrow_mut();
        tabs.retain(|id, (generation, ..)| {
            self.views
                .get(id)
                .is_some_and(|view| view.generation == *generation)
        });
        let (_, has_video, in_pip) = tabs
            .get(&self.tabs.active().id)
            .copied()
            .unwrap_or_default();
        window.set_pip_visible(has_video);
        window.set_pip_active(in_pip);
    }
}
