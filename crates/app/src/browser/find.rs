//! Find in page and navigation milestones.

use manul_engine::LoadStage;
use manul_ui::{AppWindow, ChromeStrip, FindState};
use slint::ComponentHandle;

use super::{Action, AppResult, Browser, focus_chrome, load_progress};

pub(super) enum FindAction {
    Open,
    Changed(String, bool),
    Next,
    Previous,
    Close,
}

impl Browser {
    pub(super) fn connect_find(&self, window: &AppWindow) {
        let dispatcher = self.dispatch.clone();
        window.on_find_open(move || dispatcher.send(Action::Find(FindAction::Open)));
        let dispatcher = self.dispatch.clone();
        window.on_zapper_key(move || {
            dispatcher.send(Action::Zapper(super::zapper::ZapperAction::Toggle))
        });
        let dispatcher = self.dispatch.clone();
        window.on_find_changed(move |text, match_case| {
            dispatcher.send(Action::Find(FindAction::Changed(text.into(), match_case)));
        });
        let dispatcher = self.dispatch.clone();
        window.on_find_next(move || dispatcher.send(Action::Find(FindAction::Next)));
        let dispatcher = self.dispatch.clone();
        window.on_find_previous(move || dispatcher.send(Action::Find(FindAction::Previous)));
        let dispatcher = self.dispatch.clone();
        window.on_find_close(move || dispatcher.send(Action::Find(FindAction::Close)));
    }

    pub(super) fn start_zapper(
        &mut self,
        window: &AppWindow,
        action: super::zapper::ZapperAction,
    ) -> AppResult {
        if self.strip_kind == 1 {
            self.find_action(window, FindAction::Close)?;
        }
        self.zapper_action(window, action)
    }

    pub(super) fn find_action(&mut self, window: &AppWindow, action: FindAction) -> AppResult {
        let id = self.tabs.active().id;
        let view = self.views.get(&id).map(|live| &live.view);
        let state = &mut self.tabs.find_mut(id).expect("active tab exists").find;
        match action {
            FindAction::Open => {
                let was_open = state.open;
                state.open = true;
                if !was_open && let Some(view) = view {
                    view.find_start(&state.text, state.match_case)?;
                }
                self.publish_strip(window)?;
                if self.strip_kind == 1 {
                    focus_chrome(window.window());
                    window.invoke_focus_find();
                }
            }
            FindAction::Changed(text, match_case) if state.open => {
                state.result = None;
                state.text = text;
                state.match_case = match_case;
                if let Some(view) = view {
                    view.find_start(&state.text, match_case)?;
                }
                self.publish_find_result(window);
            }
            FindAction::Next | FindAction::Previous if state.open => {
                if let Some(view) = view {
                    if matches!(action, FindAction::Next) {
                        view.find_next()?;
                    } else {
                        view.find_previous()?;
                    }
                }
            }
            FindAction::Next | FindAction::Previous => {
                self.find_action(window, FindAction::Open)?;
            }
            FindAction::Close if state.open => {
                state.open = false;
                state.result = None;
                if let Some(view) = view {
                    view.find_stop()?;
                    view.focus()?;
                }
                self.publish_strip(window)?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn find_event(
        &mut self,
        window: &AppWindow,
        id: i32,
        active: i32,
        count: i32,
    ) -> AppResult {
        let state = &mut self.tabs.find_mut(id).expect("event tab exists").find;
        if state.open && !state.text.is_empty() {
            state.result = Some((active, count));
            if self.tabs.active().id == id {
                self.publish_find_result(window);
            }
        }
        Ok(())
    }

    pub(super) fn sync_find_escape(&self) {
        let active = self.tabs.active().id;
        for (&id, live) in &self.views {
            live.view
                .set_find_escape_enabled(id == active && self.strip_kind == 1);
        }
    }

    pub(super) fn publish_find(&self, window: &AppWindow) {
        let state = &self.tabs.active().find;
        window.set_find_text(state.text.as_str().into());
        self.publish_find_result(window);
    }

    fn publish_find_result(&self, window: &AppWindow) {
        let state = &self.tabs.active().find;
        let (active, count) = state.result.unwrap_or((-1, -1));
        window.set_find_state(FindState {
            active,
            count,
            match_case: state.match_case,
        });
    }

    pub(super) fn find_strip(&self) -> Option<ChromeStrip> {
        self.tabs.active().find.open.then(|| ChromeStrip {
            kind: 1,
            ..ChromeStrip::default()
        })
    }

    pub(super) fn page_load_stage(
        &mut self,
        window: &AppWindow,
        id: i32,
        stage: LoadStage,
    ) -> AppResult {
        let tab = self.tabs.find_mut(id).expect("event tab exists");
        tab.load_progress = load_progress(stage);
        if stage == LoadStage::Started {
            super::recovery::forget_renderer(&self.dispatch, id);
            tab.find.result = None;
        }
        if self.tabs.active().id == id {
            window.set_load_progress(load_progress(stage));
            self.publish_find_result(window);
        }
        if matches!(stage, LoadStage::Started | LoadStage::DomReady) {
            self.clear_hang(window, id)?;
        }
        let tab = self.tabs.find_mut(id).expect("event tab exists");
        if stage == LoadStage::DomReady
            && tab.find.open
            && let Some(view) = self.views.get(&id)
        {
            view.view.find_start(&tab.find.text, tab.find.match_case)?;
        }
        Ok(())
    }
}
