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
    /// A newer installable release is ready, but auto-installing would
    /// close private windows or interrupt downloads; Settings shows the
    /// confirmation row instead.
    Ready,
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

/// Whether a manual check that found an installable update may go straight
/// into the download: only when quitting would lose nothing (no private
/// windows to close, no downloads to interrupt).
fn manual_should_auto_install(private_windows: usize, active_downloads: usize) -> bool {
    private_windows == 0 && active_downloads == 0
}

/// The release to announce for this session. The stored notice counts only
/// while automatic checks are on; a tag a manual check found counts either
/// way, so a manual install stays visible with the toggle off.
fn available_release(
    enabled: bool,
    stored: Option<&str>,
    manual_found: Option<&str>,
    current: &str,
) -> Option<String> {
    let pick = |tag: &str| update::is_newer(tag, current).then(|| tag.to_owned());
    if enabled {
        stored
            .and_then(pick)
            .or_else(|| manual_found.and_then(pick))
    } else {
        manual_found.and_then(pick)
    }
}

/// Index of the first window that is not closed, in a list of closed flags.
fn first_live_window(closed: &[bool]) -> Option<usize> {
    closed.iter().position(|closed| !closed)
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
    /// A release tag found by a manual check in this session. Kept apart
    /// from the toggle-gated stored notice so the manual flow (progress,
    /// Cancel, failure text) stays visible when automatic checks are off.
    manual_available: RefCell<Option<String>>,
    /// The version whose installer is being downloaded, so a failure can
    /// name it without re-deriving it from the (maybe absent) notice.
    install_version: RefCell<Option<update::Version>>,
    // Receivers live in the shared state, not on the window that started
    // the work, so a check/download survives that window closing: any
    // other live window can take over polling (see `handoff_update_polling`).
    auto_rx: RefCell<Option<Receiver<Option<UpdateNotice>>>>,
    manual_rx: RefCell<Option<Receiver<ManualCheckMsg>>>,
    download_rx: RefCell<Option<Receiver<DownloadMsg>>>,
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
            manual_available: RefCell::default(),
            install_version: RefCell::default(),
            auto_rx: RefCell::default(),
            manual_rx: RefCell::default(),
            download_rx: RefCell::default(),
        }
    }

    fn check_pending(&self) -> bool {
        self.auto_rx.borrow().is_some() || self.manual_rx.borrow().is_some()
    }
}

/// Per-window poll timers. The receivers they poll live in `UpdateShared`,
/// so whichever live window's timer fires can drain them.
#[derive(Default)]
pub(super) struct UpdateCheck {
    timer: Timer,
    download_timer: Timer,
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
        *self.updates.auto_rx.borrow_mut() = Some(rx);
        self.arm_check_timer();
    }

    /// Poll the shared check receivers; re-arms this window's timer while
    /// work is still pending, so polling continues on whichever window
    /// picked it up (including after the starting window closed).
    pub(super) fn poll_update_check(&mut self, _window: &AppWindow) {
        self.poll_auto_check();
        self.poll_manual_check();
        if self.updates.check_pending() {
            self.arm_check_timer();
        } else {
            self.update_check.timer.stop();
        }
    }

    fn arm_check_timer(&self) {
        let dispatch = self.dispatch.clone();
        self.update_check
            .timer
            .start(TimerMode::Repeated, POLL, move || {
                dispatch.send(Action::UpdatePoll);
            });
    }

    fn arm_download_timer(&self) {
        let dispatch = self.dispatch.clone();
        self.update_check
            .download_timer
            .start(TimerMode::Repeated, POLL, move || {
                dispatch.send(Action::UpdateDownloadPoll);
            });
    }

    /// A window is closing while a check or download is pending: hand the
    /// polling to the first other live window. Its poll re-arms its own
    /// timer, so the work finishes (and broadcasts) from there.
    pub(super) fn handoff_update_polling(&self) {
        let check_pending = self.updates.check_pending();
        let download_pending = self.updates.download_rx.borrow().is_some();
        if !check_pending && !download_pending {
            return;
        }
        let dispatches: Vec<_> = self
            .windows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        let closed: Vec<bool> = dispatches
            .iter()
            .map(|dispatch| match dispatch.browser.upgrade() {
                // This window is borrowed by the close action, so it reads
                // as closed here and is never picked.
                Some(browser) => browser.try_borrow().map_or(true, |other| other.closed),
                None => true,
            })
            .collect();
        let Some(index) = first_live_window(&closed) else {
            return;
        };
        if check_pending {
            dispatches[index].send(Action::UpdatePoll);
        }
        if download_pending {
            dispatches[index].send(Action::UpdateDownloadPoll);
        }
    }

    fn poll_auto_check(&mut self) {
        let received = {
            let rx = self.updates.auto_rx.borrow();
            let Some(rx) = rx.as_ref() else { return };
            match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(message) => message,
                Err(TryRecvError::Disconnected) => Option::None,
            }
        };
        self.updates.auto_rx.borrow_mut().take();
        if let Some(notice) = received {
            if let Err(error) = self.store.set_update_notice(&notice) {
                eprintln!("Manul update notice: {error}");
            }
            *self.updates.notice.borrow_mut() = notice;
            self.broadcast_pages(super::pages::PageData::Settings);
        }
        // Not due, switched off, offline or an unusable answer: silent.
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
        *self.updates.manual_rx.borrow_mut() = Some(rx);
        self.arm_check_timer();
        self.broadcast_pages(super::pages::PageData::Settings);
        Ok(())
    }

    fn poll_manual_check(&mut self) {
        let message = {
            let rx = self.updates.manual_rx.borrow();
            let Some(rx) = rx.as_ref() else { return };
            match rx.try_recv() {
                Ok(message) => message,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => ManualCheckMsg::Failed,
            }
        };
        self.updates.manual_rx.borrow_mut().take();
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
                let found = notice.available.clone();
                // Remember a manually found release for this session even
                // when automatic checks are off, so its install progress
                // (and Cancel/failure text) has a visible row to live in.
                *self.updates.manual_available.borrow_mut() = found.clone();
                *self.updates.notice.borrow_mut() = notice;
                let (private_windows, active_downloads) = self.quit_impact();
                match version {
                    // Auto-install only when quitting loses nothing; with
                    // private windows or running downloads, hold for the
                    // confirmation row instead of restarting straight away.
                    Some(version)
                        if manual_should_auto_install(private_windows, active_downloads) =>
                    {
                        *self.updates.manual.borrow_mut() = ManualCheck::Idle;
                        if let Err(error) = self.begin_update_install(version) {
                            eprintln!("Manul update: {error}");
                            *self.updates.manual.borrow_mut() = ManualCheck::Failed;
                        }
                    }
                    Some(_) => {
                        *self.updates.manual.borrow_mut() = ManualCheck::Ready;
                        self.updates.focus.set(true);
                    }
                    None => {
                        *self.updates.manual.borrow_mut() = if found.is_some() {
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

    /// The newer release to announce, or `None` when neither automatic
    /// checks (on) nor a manual check this session found one, or the tag
    /// is not newer than this build (for example after updating).
    pub(super) fn update_available(&self) -> Option<String> {
        let notice = self.updates.notice.borrow();
        let manual = self.updates.manual_available.borrow();
        available_release(
            self.settings.borrow().update_check,
            notice.available.as_deref(),
            manual.as_deref(),
            env!("CARGO_PKG_VERSION"),
        )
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
                    ManualCheck::Ready => "ready",
                    ManualCheck::Failed => "failed",
                },
                "available": (matches!(
                    *self.updates.manual.borrow(),
                    ManualCheck::Available | ManualCheck::Ready
                ))
                .then(|| {
                    self.updates
                        .notice
                        .borrow()
                        .available
                        .clone()
                        .or_else(|| self.updates.manual_available.borrow().clone())
                })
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
        *self.updates.install_version.borrow_mut() = Some(version);
        // A confirmed install supersedes the manual "ready to install" line,
        // so Settings shows download progress instead.
        if *self.updates.manual.borrow() == ManualCheck::Ready {
            *self.updates.manual.borrow_mut() = ManualCheck::Idle;
        }
        *self.updates.install.borrow_mut() = InstallState::Downloading {
            received: 0,
            total: None,
        };
        *self.updates.download_rx.borrow_mut() = Some(rx);
        self.arm_download_timer();
        self.broadcast_pages(super::pages::PageData::Settings);
        Ok(())
    }

    pub(super) fn cancel_update_install(&self) {
        if let Some(cancel) = self.updates.cancel.borrow().as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn poll_update_download(&mut self) {
        let drained = {
            let rx = self.updates.download_rx.borrow();
            let Some(rx) = rx.as_ref() else {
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
            (next, done)
        };
        let (next, done) = drained;
        let mut next = next;
        if let Some(result) = done {
            self.updates.download_rx.borrow_mut().take();
            self.update_check.download_timer.stop();
            self.updates.cancel.borrow_mut().take();
            next = Some(self.finish_update_download(result));
        } else if self.updates.download_rx.borrow().is_some() {
            // Still downloading on this (possibly newly handed-off) window:
            // keep polling from here.
            self.arm_download_timer();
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
                // Name the version actually being installed, recorded when
                // the download began, never re-derived from the notice.
                let name = self
                    .updates
                    .install_version
                    .borrow()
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

    #[test]
    fn a_manually_found_release_counts_even_with_automatic_checks_off() {
        // Toggle off: only the manual find counts.
        assert_eq!(
            available_release(false, Some("v0.2.0"), None, "0.1.11"),
            None
        );
        assert_eq!(
            available_release(false, None, Some("v0.2.0"), "0.1.11").as_deref(),
            Some("v0.2.0")
        );
        // Toggle on: the stored notice counts, manual is the fallback.
        assert_eq!(
            available_release(true, Some("v0.2.0"), None, "0.1.11").as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(
            available_release(true, None, Some("v0.2.0"), "0.1.11").as_deref(),
            Some("v0.2.0")
        );
        // Nothing newer than this build is ever announced.
        assert_eq!(
            available_release(true, Some("v0.1.11"), None, "0.1.11"),
            None
        );
        assert_eq!(
            available_release(false, None, Some("v0.1.10"), "0.1.11"),
            None
        );
    }

    #[test]
    fn a_manual_check_auto_installs_only_when_quitting_loses_nothing() {
        assert!(manual_should_auto_install(0, 0));
        assert!(!manual_should_auto_install(1, 0));
        assert!(!manual_should_auto_install(0, 1));
        assert!(!manual_should_auto_install(2, 3));
    }

    #[test]
    fn update_polling_hands_off_to_the_first_live_window() {
        assert_eq!(first_live_window(&[true, false, false]), Some(1));
        assert_eq!(first_live_window(&[false, true]), Some(0));
        assert_eq!(first_live_window(&[true, true]), None);
        assert_eq!(first_live_window(&[]), None);
    }
}
