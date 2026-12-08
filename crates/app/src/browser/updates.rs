//! Update notice: one background check per launch, never from a private
//! window. Nothing is downloaded or installed; the notice only links to the
//! release page. See `crate::update` for the decisions and `docs/v0.1.4-spec.md`.

use std::{
    cell::{Cell, RefCell},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use manul_storage::UpdateNotice;
use manul_ui::AppWindow;
use serde_json::{Value, json};
use slint::{Timer, TimerMode};

use super::{Action, Browser};
use crate::update;

const POLL: Duration = Duration::from_millis(500);

/// Shared by all windows.
pub(super) struct UpdateShared {
    notice: RefCell<UpdateNotice>,
    /// The check for this launch was started (by whichever window came first).
    started: Cell<bool>,
}

impl UpdateShared {
    pub(super) fn new(notice: UpdateNotice) -> Self {
        Self {
            notice: RefCell::new(notice),
            started: Cell::new(false),
        }
    }
}

/// The window that started the check polls its result.
#[derive(Default)]
pub(super) struct UpdateCheck {
    rx: Option<Receiver<Option<UpdateNotice>>>,
    timer: Timer,
}

impl Browser {
    pub(super) fn start_update_check(&mut self) {
        if self.updates.started.replace(true) {
            return;
        }
        let enabled = self.settings.borrow().update_check;
        let notice = self.updates.notice.borrow().clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("manul-update-check".into())
            .spawn(move || {
                let result = update::run_check(
                    enabled,
                    &notice,
                    update::unix_now(),
                    env!("CARGO_PKG_VERSION"),
                    update::fetch_latest_tag,
                );
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            return;
        }
        self.update_check.rx = Some(rx);
        let dispatch = self.dispatch.clone();
        self.update_check
            .timer
            .start(TimerMode::Repeated, POLL, move || {
                dispatch.send(Action::UpdatePoll);
            });
    }

    pub(super) fn poll_update_check(&mut self, _window: &AppWindow) {
        let Some(rx) = &self.update_check.rx else {
            self.update_check.timer.stop();
            return;
        };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Some(notice)) => {
                if let Err(error) = self.store.set_update_notice(&notice) {
                    eprintln!("Manul update notice: {error}");
                }
                *self.updates.notice.borrow_mut() = notice;
                self.broadcast_pages(super::pages::PageData::Settings);
            }
            // Not due, switched off, offline or an unusable answer: silent.
            Ok(None) | Err(TryRecvError::Disconnected) => {}
        }
        self.update_check.rx = None;
        self.update_check.timer.stop();
    }

    /// The newer release to announce, or `None` when checks are off or the
    /// stored tag is not newer than this build (for example after updating).
    pub(super) fn update_available(&self) -> Option<String> {
        if !self.settings.borrow().update_check {
            return None;
        }
        self.updates
            .notice
            .borrow()
            .available
            .clone()
            .filter(|tag| update::is_newer(tag, env!("CARGO_PKG_VERSION")))
    }

    pub(super) fn update_json(&self) -> Value {
        let available = self.update_available();
        json!({
            "enabled": self.settings.borrow().update_check,
            "available": available,
            "lastCheck": self.updates.notice.borrow().last_check,
        })
    }

    /// Open the release page of the announced version in a new tab.
    pub(super) fn open_release_page(&self) {
        if let Some(tag) = self.update_available() {
            self.dispatch
                .send(Action::OpenUrl(update::release_url(&tag)));
        }
    }
}
