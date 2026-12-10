//! Update notice and user-initiated update. One background check per launch,
//! never from a private window. Installed copies (per-user Inno install) can
//! download, verify and hand off to the new installer at exit; portable and
//! all-users copies only link to the release page. See `crate::update` for
//! the decisions and `docs/v0.1.4-spec.md`, `docs/v0.1.6-spec.md`. A manual
//! check from Settings ("Check for updates") ignores the daily throttle and
//! the automatic-check toggle, and proceeds straight into the verified
//! download + restart when a newer release is installable here.

use std::{
    cell::{Cell, RefCell},
    rc::Weak,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

use manul_storage::UpdateNotice;
use manul_ui::AppWindow;
use serde_json::{Value, json};
use slint::{Timer, TimerMode};

use super::{Action, AppResult, Browser};
use crate::{
    install_mode::InstallMode,
    update::{self, DownloadError},
};

const POLL: Duration = Duration::from_millis(500);

/// Where the user-initiated update stands (shared by all windows).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum InstallState {
    #[default]
    Idle,
    Downloading {
        received: u64,
        total: Option<u64>,
    },
    Failed(String),
    /// Verified; Manul is quitting so the installer can run.
    Restarting,
}

impl InstallState {
    fn percent(&self) -> Option<u64> {
        match self {
            Self::Downloading {
                received,
                total: Some(total),
            } if *total > 0 => Some((received * 100 / total).min(100)),
            _ => None,
        }
    }

    fn busy(&self) -> bool {
        matches!(self, Self::Downloading { .. } | Self::Restarting)
    }
}

enum DownloadMsg {
    Progress(u64, Option<u64>),
    Done(Result<update::Staged, DownloadError>),
}

/// Outcome of a manual "Check for updates" click, shown in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ManualCheck {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// A newer release exists but cannot auto-install here (portable copy
    /// or a private window); Settings points at the release page.
    Available,
    Failed,
}

enum ManualCheckMsg {
    Notice(UpdateNotice),
    Failed,
}

/// The notice a manual check stores for a fetched `latest` tag: the check
/// time is always recorded, and the tag is kept only when it is newer.
fn manual_notice(latest_tag: &str, now: u64, current: &str) -> Option<UpdateNotice> {
    let latest = update::parse_version(latest_tag)?;
    Some(UpdateNotice {
        last_check: Some(now),
        available: update::is_newer(&update::tag(latest), current).then(|| update::tag(latest)),
    })
}

/// Whether a manual check that found `available` goes straight into the
/// download on this window: an installed copy in a normal window only.
/// The automatic-check toggle does not gate a check the user just asked for.
fn manual_install_version(
    installed: bool,
    private: bool,
    available: Option<&str>,
    current: &str,
) -> Option<update::Version> {
    if !installed || private {
        return None;
    }
    let tag = available?;
    update::is_newer(tag, current).then(|| update::parse_version(tag))?
}

/// Shared by all windows.
pub(super) struct UpdateShared {
    notice: RefCell<UpdateNotice>,
    /// The check for this launch was started (by whichever window came first).
    started: Cell<bool>,
    mode: InstallMode,
    install: RefCell<InstallState>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    /// The menu asked Settings to bring the update row into view once.
    focus: Cell<bool>,
    /// The latest manual "Check for updates" outcome.
    manual: RefCell<ManualCheck>,
}

impl UpdateShared {
    pub(super) fn new(notice: UpdateNotice, mode: InstallMode) -> Self {
        Self {
            notice: RefCell::new(notice),
            started: Cell::new(false),
            mode,
            install: RefCell::default(),
            cancel: RefCell::default(),
            focus: Cell::new(false),
            manual: RefCell::default(),
        }
    }
}

/// The window that started the check (or the download) polls its result.
#[derive(Default)]
pub(super) struct UpdateCheck {
    rx: Option<Receiver<Option<UpdateNotice>>>,
    timer: Timer,
    download_rx: Option<Receiver<DownloadMsg>>,
    download_timer: Timer,
    manual_rx: Option<Receiver<ManualCheckMsg>>,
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
        self.poll_auto_check();
        self.poll_manual_check();
        if self.update_check.rx.is_none() && self.update_check.manual_rx.is_none() {
            self.update_check.timer.stop();
        }
    }

    fn poll_auto_check(&mut self) {
        let Some(rx) = &self.update_check.rx else {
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
    }

    /// "Check for updates" in Settings: force a check now (no daily
    /// throttle, no toggle gate), and when a newer release is installable
    /// here go straight into the verified download and restart.
    pub(super) fn start_manual_update_check(&mut self) -> AppResult {
        if *self.updates.manual.borrow() == ManualCheck::Checking
            || self.updates.install.borrow().busy()
        {
            return Ok(());
        }
        let current = env!("CARGO_PKG_VERSION").to_owned();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("manul-update-manual-check".into())
            .spawn(move || {
                let message = match update::fetch_latest_tag() {
                    Ok(tag) => match manual_notice(&tag, update::unix_now(), &current) {
                        Some(notice) => ManualCheckMsg::Notice(notice),
                        None => ManualCheckMsg::Failed,
                    },
                    Err(_) => ManualCheckMsg::Failed,
                };
                let _ = tx.send(message);
            });
        if spawned.is_err() {
            *self.updates.manual.borrow_mut() = ManualCheck::Failed;
            self.broadcast_pages(super::pages::PageData::Settings);
            return Ok(());
        }
        *self.updates.manual.borrow_mut() = ManualCheck::Checking;
        self.update_check.manual_rx = Some(rx);
        let dispatch = self.dispatch.clone();
        self.update_check
            .timer
            .start(TimerMode::Repeated, POLL, move || {
                dispatch.send(Action::UpdatePoll);
            });
        self.broadcast_pages(super::pages::PageData::Settings);
        Ok(())
    }

    fn poll_manual_check(&mut self) {
        let Some(rx) = &self.update_check.manual_rx else {
            return;
        };
        let message = match rx.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => ManualCheckMsg::Failed,
        };
        self.update_check.manual_rx = None;
        match message {
            ManualCheckMsg::Failed => {
                *self.updates.manual.borrow_mut() = ManualCheck::Failed;
            }
            ManualCheckMsg::Notice(notice) => {
                if let Err(error) = self.store.set_update_notice(&notice) {
                    eprintln!("Manul update notice: {error}");
                }
                let version = manual_install_version(
                    self.updates.mode == InstallMode::Installed,
                    self.kind.is_private(),
                    notice.available.as_deref(),
                    env!("CARGO_PKG_VERSION"),
                );
                let found = notice.available.is_some();
                *self.updates.notice.borrow_mut() = notice;
                match version {
                    Some(version) => {
                        *self.updates.manual.borrow_mut() = ManualCheck::Idle;
                        if let Err(error) = self.begin_update_install(version) {
                            eprintln!("Manul update: {error}");
                            *self.updates.manual.borrow_mut() = ManualCheck::Failed;
                        }
                    }
                    None => {
                        *self.updates.manual.borrow_mut() = if found {
                            ManualCheck::Available
                        } else {
                            ManualCheck::UpToDate
                        };
                    }
                }
            }
        }
        self.broadcast_pages(super::pages::PageData::Settings);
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

    /// This window may offer "Download & restart to update": an installed
    /// copy, a normal window, and a newer release known.
    pub(super) fn can_install_update(&self) -> bool {
        !self.kind.is_private()
            && self.updates.mode == InstallMode::Installed
            && self.update_available().is_some()
    }

    /// Main menu label for the update row; empty hides it.
    pub(super) fn update_menu_label(&self) -> String {
        let Some(tag) = self.update_available() else {
            return String::new();
        };
        if !self.can_install_update() {
            return format!("{tag} available");
        }
        let state = self.updates.install.borrow();
        match (&*state, state.percent()) {
            (InstallState::Downloading { .. }, Some(percent)) => {
                format!("Downloading update… {percent}%")
            }
            (InstallState::Downloading { .. }, None) => "Downloading update…".into(),
            _ => format!("Update to {tag}"),
        }
    }

    /// Menu click on the update row.
    pub(super) fn update_menu_activated(&mut self) -> AppResult {
        if self.can_install_update() {
            // The confirmation lives in Settings (D4); bring its row into view.
            self.updates.focus.set(true);
            self.handle(Action::OpenInternal("settings"))?;
            // An already open Settings tab re-reads and shows the confirmation.
            self.broadcast_pages(super::pages::PageData::Settings);
            Ok(())
        } else {
            self.open_release_page();
            Ok(())
        }
    }

    /// Private windows and running downloads that quitting would close or
    /// interrupt, across every open window.
    fn quit_impact(&self) -> (usize, usize) {
        let mut private = usize::from(self.kind.is_private());
        let mut downloads = self.downloads.active_count();
        for dispatch in self.windows.borrow().iter().filter_map(Weak::upgrade) {
            let Some(browser) = dispatch.browser.upgrade() else {
                continue;
            };
            // This window is borrowed while it runs; skip it either way.
            let Ok(other) = browser.try_borrow() else {
                continue;
            };
            if std::ptr::eq(&*other, self) || other.closed {
                continue;
            }
            private += usize::from(other.kind.is_private());
            downloads += other.downloads.active_count();
        }
        (private, downloads)
    }

    pub(super) fn update_json(&self) -> Value {
        let available = self.update_available();
        let can_install = self.can_install_update();
        let state = self.updates.install.borrow().clone();
        let (private, downloads) = if can_install {
            self.quit_impact()
        } else {
            (0, 0)
        };
        json!({
            "enabled": self.settings.borrow().update_check,
            "available": available,
            "lastCheck": self.updates.notice.borrow().last_check,
            "canInstall": can_install,
            "focus": can_install && self.updates.focus.replace(false),
            "install": {
                "state": match &state {
                    InstallState::Idle => "idle",
                    InstallState::Downloading { .. } => "downloading",
                    InstallState::Failed(_) => "failed",
                    InstallState::Restarting => "restarting",
                },
                "percent": state.percent(),
                "error": match &state {
                    InstallState::Failed(message) => Some(message.as_str()),
                    _ => None,
                },
            },
            "impact": { "privateWindows": private, "downloads": downloads },
            "manualCheck": {
                "state": match &*self.updates.manual.borrow() {
                    ManualCheck::Idle => "idle",
                    ManualCheck::Checking => "checking",
                    ManualCheck::UpToDate => "up-to-date",
                    ManualCheck::Available => "available",
                    ManualCheck::Failed => "failed",
                },
                "available": (*self.updates.manual.borrow() == ManualCheck::Available)
                    .then(|| self.updates.notice.borrow().available.clone())
                    .flatten(),
            },
        })
    }

    /// Open the release page of the announced version in a new tab.
    pub(super) fn open_release_page(&self) {
        if let Some(tag) = self.update_available() {
            self.dispatch
                .send(Action::OpenUrl(update::release_url(&tag)));
        }
    }

    /// The user confirmed "Download & restart to update": fetch and verify
    /// the installer on a background thread (one at a time).
    pub(super) fn start_update_install(&mut self) -> AppResult {
        if !self.can_install_update() || self.updates.install.borrow().busy() {
            return Ok(());
        }
        let Some(version) = self
            .update_available()
            .and_then(|tag| update::parse_version(&tag))
        else {
            return Ok(());
        };
        self.begin_update_install(version)
    }

    /// Fetch and verify the installer for `version` on a background thread
    /// (one at a time), then hand off to it at exit. Shared by the Settings
    /// confirmation button and the manual-check auto-install path.
    fn begin_update_install(&mut self, version: update::Version) -> AppResult {
        if self.updates.install.borrow().busy() {
            return Ok(());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let flag = cancel.clone();
        std::thread::Builder::new()
            .name("manul-update-download".into())
            .spawn(move || {
                let progress = |received, total| {
                    let _ = tx.send(DownloadMsg::Progress(received, total));
                };
                let result = update::download_installer(version, &flag, progress);
                let _ = tx.send(DownloadMsg::Done(result));
            })?;
        *self.updates.cancel.borrow_mut() = Some(cancel);
        *self.updates.install.borrow_mut() = InstallState::Downloading {
            received: 0,
            total: None,
        };
        self.update_check.download_rx = Some(rx);
        let dispatch = self.dispatch.clone();
        self.update_check
            .download_timer
            .start(TimerMode::Repeated, POLL, move || {
                dispatch.send(Action::UpdateDownloadPoll);
            });
        self.broadcast_pages(super::pages::PageData::Settings);
        Ok(())
    }

    pub(super) fn cancel_update_install(&self) {
        if let Some(cancel) = self.updates.cancel.borrow().as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn poll_update_download(&mut self) {
        let Some(rx) = &self.update_check.download_rx else {
            self.update_check.download_timer.stop();
            return;
        };
        let mut next = None;
        let mut done = None;
        loop {
            match rx.try_recv() {
                Ok(DownloadMsg::Progress(received, total)) => {
                    next = Some(InstallState::Downloading { received, total });
                }
                Ok(DownloadMsg::Done(result)) => {
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err(DownloadError::Io));
                    break;
                }
            }
        }
        if let Some(result) = done {
            self.update_check.download_rx = None;
            self.update_check.download_timer.stop();
            self.updates.cancel.borrow_mut().take();
            next = Some(self.finish_update_download(result));
        }
        let Some(next) = next else {
            return;
        };
        let changed = {
            let mut state = self.updates.install.borrow_mut();
            let changed = state.percent() != next.percent()
                || std::mem::discriminant(&*state) != std::mem::discriminant(&next);
            *state = next;
            changed
        };
        if changed {
            self.broadcast_pages(super::pages::PageData::Settings);
        }
    }

    fn finish_update_download(
        &mut self,
        result: Result<update::Staged, DownloadError>,
    ) -> InstallState {
        match result {
            Ok(staged) => {
                // Bring every window back after the update even when Startup
                // is "New tab" (D3); then hand off at exit.
                if let Err(error) = self.store.set_restore_once(true) {
                    eprintln!("Manul update: {error}");
                }
                update::set_pending_installer(staged);
                // `main` saves every window, closes the engine, then starts
                // the installer.
                if let Err(error) = slint::quit_event_loop() {
                    eprintln!("Manul update: {error}");
                }
                InstallState::Restarting
            }
            Err(DownloadError::Cancelled) => InstallState::Idle,
            Err(error) => {
                let tag = self.update_available().unwrap_or_default();
                let name = update::parse_version(&tag)
                    .map(update::installer_name)
                    .unwrap_or_default();
                InstallState::Failed(error.message(&name))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_needs_a_known_total() {
        let at = |received, total| InstallState::Downloading { received, total };
        assert_eq!(at(50, Some(200)).percent(), Some(25));
        assert_eq!(at(0, Some(0)).percent(), None);
        assert_eq!(at(10, None).percent(), None);
        assert_eq!(at(300, Some(200)).percent(), Some(100));
        assert_eq!(InstallState::Idle.percent(), None);
        assert!(at(0, None).busy() && InstallState::Restarting.busy());
        assert!(!InstallState::Failed("x".into()).busy() && !InstallState::Idle.busy());
    }

    #[test]
    fn a_manual_notice_records_the_check_and_only_newer_tags() {
        let notice = manual_notice("v0.2.0", 42, "0.1.11").unwrap();
        assert_eq!(notice.last_check, Some(42));
        assert_eq!(notice.available.as_deref(), Some("v0.2.0"));
        // Same or older: checked, but nothing available.
        for tag in ["v0.1.11", "v0.1.10", "0.1.11"] {
            let notice = manual_notice(tag, 42, "0.1.11").unwrap();
            assert_eq!(notice.last_check, Some(42));
            assert_eq!(notice.available, None, "{tag}");
        }
        // Junk from the API is a failed check, never a notice.
        assert_eq!(manual_notice("latest", 42, "0.1.11"), None);
        assert_eq!(manual_notice("v1.2.3-beta", 42, "0.1.11"), None);
    }

    #[test]
    fn a_manual_check_auto_installs_only_on_installed_normal_windows() {
        let newer = Some("v0.2.0");
        assert_eq!(
            manual_install_version(true, false, newer, "0.1.11"),
            Some((0, 2, 0))
        );
        // Portable copies and private windows never auto-install.
        assert_eq!(manual_install_version(false, false, newer, "0.1.11"), None);
        assert_eq!(manual_install_version(true, true, newer, "0.1.11"), None);
        // Nothing found, or found but not newer than this build.
        assert_eq!(manual_install_version(true, false, None, "0.1.11"), None);
        assert_eq!(
            manual_install_version(true, false, Some("v0.1.11"), "0.1.11"),
            None
        );
        assert_eq!(
            manual_install_version(true, false, Some("garbage"), "0.1.11"),
            None
        );
    }
}
