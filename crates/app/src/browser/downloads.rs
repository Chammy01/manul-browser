//! Download persistence and toolbar progress.

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    fmt::Write,
    fs::File,
    io::Read,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
    time::{Duration, Instant},
};

use manul_engine::{DownloadEvent, DownloadOutcome, TabProfile};
use manul_storage::{DownloadRecord, DownloadState, NewDownload, SessionStore};
use manul_ui::{AppWindow, DownloadsPopover};
use slint::{
    ComponentHandle, PhysicalPosition, SharedString, Timer, TimerMode, VecModel,
    winit_030::WinitWindowAccessor,
};
use windows::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::{
            Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
            WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW},
        },
    },
    core::HSTRING,
};

use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData,
};

use super::{Action, AppResult, Browser, LiveView, pages::PageData, unix_now};
use crate::persist::Persist;

const RECENT_SECONDS: i64 = 24 * 60 * 60;
const WRITE_INTERVAL: Duration = Duration::from_secs(1);

struct ActiveDownload {
    id: i64,
    tab: i32,
    generation: u64,
    received: u64,
    total: Option<u64>,
    last_write: Instant,
    dirty: bool,
    terminal: Option<DownloadState>,
    terminal_saved: bool,
    paused: bool,
}

type DownloadSource = (i32, u64);

impl ActiveDownload {
    fn source(&self) -> DownloadSource {
        (self.tab, self.generation)
    }

    fn is_active_in(&self, source: DownloadSource) -> bool {
        self.source() == source && self.terminal.is_none()
    }

    fn persist_progress(&mut self, persist: &Persist) -> AppResult {
        persist.update_download_progress(
            self.id,
            sql_bytes(self.received),
            self.total.map(sql_bytes),
        )?;
        self.last_write = Instant::now();
        self.dirty = false;
        Ok(())
    }
}

pub(super) struct DownloadsState {
    active: HashMap<u64, ActiveDownload>,
    lingering: HashMap<DownloadSource, LiveView>,
    recent_until: i64,
    timer: Timer,
    hashes: HashMap<i64, HashJob>,
    recent: VecDeque<DownloadRecord>,
    retry_profiles: HashMap<i64, TabProfile>,
    popup: Option<DownloadsPopover>,
    open: bool,
    hash_id: Option<i64>,
    hash_value: Option<String>,
}

impl DownloadsState {
    /// Downloads still running (an update restart would interrupt them).
    pub(super) fn active_count(&self) -> usize {
        self.active.len()
    }

    pub(super) fn new(store: &SessionStore, persist: &Persist) -> AppResult<Self> {
        persist.interrupt_stale_downloads(unix_now())?;
        let recent_until = store
            .downloads(1)?
            .first()
            .map_or(0, |entry| entry.started_at.saturating_add(RECENT_SECONDS));
        Ok(Self {
            active: HashMap::new(),
            lingering: HashMap::new(),
            recent_until,
            timer: Timer::default(),
            hashes: HashMap::new(),
            recent: VecDeque::new(),
            retry_profiles: HashMap::new(),
            popup: None,
            open: false,
            hash_id: None,
            hash_value: None,
        })
    }

    /// Whether `tab` owns an unfinished download (WebView2 cancels it if the
    /// tab's WebView is destroyed, so tab sleeping must keep the tab live).
    pub(super) fn has_active(&self, tab: i32) -> bool {
        self.active
            .values()
            .any(|download| download.tab == tab && download.terminal.is_none())
    }
}

pub(super) enum DownloadsAction {
    Open(f32),
    Dismiss,
    All,
    Row(usize, String),
    Verify(String),
    HashProgress(i64),
    Refresh,
}

impl Browser {
    pub(super) fn connect_downloads(&self, window: &AppWindow) {
        let dispatch = self.dispatch.clone();
        let anchor = Rc::new(Cell::new(0.0));
        let x = anchor.clone();
        window.on_downloads_anchor(move |value| x.set(value));
        window.on_downloads_clicked(move || {
            dispatch.send(Action::Downloads(DownloadsAction::Open(anchor.get())))
        });
        self.publish_downloads(window);
        self.schedule_download_refresh();
    }

    pub(super) fn downloads_action(
        &mut self,
        window: &AppWindow,
        action: DownloadsAction,
    ) -> AppResult {
        match action {
            DownloadsAction::Open(x) => {
                if self.downloads.open {
                    self.hide_downloads()?;
                } else {
                    self.show_downloads(window, x)?;
                }
            }
            DownloadsAction::Dismiss => self.hide_downloads()?,
            DownloadsAction::All => {
                self.hide_downloads()?;
                self.dispatch.send(Action::OpenInternal("downloads"));
            }
            DownloadsAction::Row(index, action) => self.downloads_row(window, index, &action)?,
            DownloadsAction::Verify(input) => self.verify_download_hash(&input),
            DownloadsAction::HashProgress(id)
                if self.downloads.open && self.downloads.hash_id == Some(id) =>
            {
                self.update_popup_hash(id);
            }
            DownloadsAction::HashProgress(_) => {}
            DownloadsAction::Refresh => {
                let result = self.flush_downloads(window);
                self.publish_downloads(window);
                self.schedule_download_refresh();
                result?;
            }
        }
        Ok(())
    }

    pub(super) fn download_event(
        &mut self,
        window: &AppWindow,
        tab: i32,
        event: DownloadEvent,
    ) -> AppResult {
        let Some(view) = self.views.get(&tab) else {
            return Ok(());
        };
        self.handle_download_event(window, (tab, view.generation), event)
    }

    fn download_view(&self, (tab, generation): DownloadSource) -> Option<&LiveView> {
        self.views
            .get(&tab)
            .filter(|view| view.generation == generation)
            .or_else(|| self.downloads.lingering.get(&(tab, generation)))
    }

    fn handle_download_event(
        &mut self,
        window: &AppWindow,
        source: DownloadSource,
        event: DownloadEvent,
    ) -> AppResult {
        let notify = match event {
            DownloadEvent::Started {
                download,
                url,
                path,
                mime,
                total_bytes,
            } => {
                let Some(view) = self.download_view(source) else {
                    return Ok(());
                };
                let profile = view.view.profile();
                let started_at = unix_now();
                let saved_url = url.clone();
                let saved_path = path.to_string_lossy().into_owned();
                let saved = self.persist.add_download(&NewDownload {
                    url,
                    path: path.to_string_lossy().into_owned(),
                    mime,
                    total_bytes: total_bytes.map(sql_bytes),
                    started_at,
                });
                let id = match saved {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = view.view.cancel_download(download);
                        return Err(error.into());
                    }
                };
                self.downloads.recent.push_front(DownloadRecord {
                    id,
                    url: saved_url,
                    path: saved_path,
                    mime: String::new(),
                    total_bytes: total_bytes.map(sql_bytes),
                    received_bytes: 0,
                    state: DownloadState::InProgress,
                    started_at,
                    finished_at: None,
                });
                self.downloads.retry_profiles.insert(id, profile);
                if self.downloads.recent.len() > 6
                    && let Some(old) = self.downloads.recent.pop_back()
                {
                    self.downloads.retry_profiles.remove(&old.id);
                    self.release_interrupted_download(old.id);
                }
                self.downloads.active.insert(
                    download,
                    ActiveDownload {
                        id,
                        tab: source.0,
                        generation: source.1,
                        received: 0,
                        total: total_bytes,
                        last_write: Instant::now(),
                        dirty: false,
                        terminal: None,
                        terminal_saved: false,
                        paused: false,
                    },
                );
                self.downloads.recent_until = started_at + RECENT_SECONDS;
                self.schedule_download_refresh();
                true
            }
            DownloadEvent::Progress {
                download,
                received_bytes,
                total_bytes,
            } => {
                let restarted = self.downloads.active.get(&download).is_some_and(|entry| {
                    entry.source() == source
                        && entry.terminal == Some(DownloadState::Interrupted)
                        && self
                            .download_view(source)
                            .is_some_and(|view| view.view.download_is_running(download))
                });
                if restarted {
                    self.mark_download_running(download)?;
                }
                let Some(entry) = self
                    .downloads
                    .active
                    .get_mut(&download)
                    .filter(|entry| entry.source() == source)
                else {
                    return Ok(());
                };
                entry.received = received_bytes;
                entry.total = total_bytes.or(entry.total);
                entry.dirty = true;
                if let Some(record) = self
                    .downloads
                    .recent
                    .iter_mut()
                    .find(|record| record.id == entry.id)
                {
                    record.received_bytes = sql_bytes(entry.received);
                    record.total_bytes = entry.total.map(sql_bytes);
                }
                if entry.last_write.elapsed() >= WRITE_INTERVAL {
                    entry.persist_progress(&self.persist)?;
                    true
                } else {
                    restarted
                }
            }
            DownloadEvent::Finished { download, outcome } => {
                let Some(entry) = self.downloads.active.get_mut(&download).filter(|entry| {
                    entry.is_active_in(source)
                        || (entry.source() == source
                            && entry.terminal == Some(DownloadState::Interrupted))
                }) else {
                    return Ok(());
                };
                entry.terminal = Some(outcome_state(outcome));
                entry.terminal_saved = false;
                entry.paused = false;
                self.flush_downloads(window)?;
                self.schedule_download_refresh();
                false
            }
        };
        self.publish_downloads(window);
        if notify {
            self.notify_pages(window, PageData::Downloads)?;
        }
        Ok(())
    }

    fn mark_download_running(&mut self, download: u64) -> AppResult {
        let Some(entry) = self.downloads.active.get_mut(&download) else {
            return Ok(());
        };
        entry.terminal = None;
        entry.terminal_saved = false;
        entry.paused = false;
        if let Some(record) = self
            .downloads
            .recent
            .iter_mut()
            .find(|record| record.id == entry.id)
        {
            record.state = DownloadState::InProgress;
            record.finished_at = None;
        }
        if !self.persist.is_private() {
            self.store.reopen_interrupted_download(entry.id)?;
        }
        self.schedule_download_refresh();
        Ok(())
    }

    fn release_interrupted_download(&mut self, id: i64) {
        if let Some((&download, entry)) = self.downloads.active.iter().find(|(_, entry)| {
            entry.id == id
                && entry.terminal == Some(DownloadState::Interrupted)
                && entry.terminal_saved
        }) {
            if let Some(view) = self.download_view(entry.source()) {
                view.view.release_download(download);
            }
            self.downloads.active.remove(&download);
        }
    }

    fn retry_download(&mut self, window: &AppWindow, record: DownloadRecord) -> AppResult {
        let Some(profile) = self
            .downloads
            .retry_profiles
            .get(&record.id)
            .copied()
            .filter(|profile| profile.private == self.kind.is_private())
        else {
            return Ok(());
        };
        if let Some((&download, entry)) = self.downloads.active.iter().find(|(_, entry)| {
            entry.id == record.id && entry.terminal == Some(DownloadState::Interrupted)
        }) && let Some(view) = self.download_view(entry.source())
            && view.view.profile() == profile
            && (view.view.download_is_running(download)
                || view.view.try_resume_download(download)?)
        {
            return Ok(());
        }
        if super::web_host(&record.url).is_some()
            && profile
                .container
                .is_none_or(|id| self.containers.iter().any(|container| container.id == id))
        {
            self.hide_downloads()?;
            self.open_tab_in(window, record.url, profile.container)?;
        }
        Ok(())
    }

    /// Keep the WebView hidden until WebView2 has finished its downloads.
    pub(super) fn downloads_tab_closing(&mut self, tab: i32, view: LiveView) {
        let source = (tab, view.generation);
        if self
            .downloads
            .active
            .values()
            .any(|entry| entry.source() == source)
        {
            if let Err(error) = view.view.set_visible(false) {
                eprintln!("Manul: {error}");
            }
            self.downloads.lingering.insert(source, view);
        }
    }

    /// Route events only from the retained generation of a closed tab.
    pub(super) fn lingering_download_event(
        &mut self,
        window: &AppWindow,
        tab: i32,
        generation: u64,
        event: DownloadEvent,
    ) -> AppResult {
        if self.downloads.lingering.contains_key(&(tab, generation)) {
            self.handle_download_event(window, (tab, generation), event)?;
        }
        Ok(())
    }

    pub(super) fn cancel_download_record(&mut self, id: i64) -> AppResult {
        if let Some((&download, entry)) = self
            .downloads
            .active
            .iter()
            .find(|(_, entry)| entry.id == id && entry.terminal.is_none())
            && let Some(view) = self.download_view(entry.source())
        {
            view.view.cancel_download(download)?;
        }
        Ok(())
    }

    /// M8 (W2): pause / resume a running download (in-session only).
    pub(super) fn control_download_record(
        &mut self,
        id: i64,
        control: manul_engine::DownloadControl,
    ) -> AppResult {
        if let Some((&download, entry)) = self
            .downloads
            .active
            .iter()
            .find(|(_, entry)| entry.id == id && entry.terminal.is_none())
            && let Some(view) = self.download_view(entry.source())
        {
            view.view.control_download(download, control)?;
            if let Some(entry) = self.downloads.active.get_mut(&download) {
                entry.paused = control == manul_engine::DownloadControl::Pause;
            }
            self.publish_download_rows();
            self.publish_paused_downloads();
        }
        Ok(())
    }

    /// M8 (W2): SHA-256 of a finished download (CNG, background thread).
    pub(super) fn hash_download_record(&mut self, id: i64) -> AppResult<serde_json::Value> {
        let entry = if self.kind.is_private() {
            self.downloads
                .recent
                .iter()
                .find(|entry| entry.id == id)
                .cloned()
        } else {
            self.store.download(id)?
        }
        .ok_or("Download removed.")?;
        if entry.state != DownloadState::Completed {
            return Err("This download has not completed.".into());
        }
        let expected = u64::try_from(entry.received_bytes)?;
        let file = File::open(&entry.path)?;
        let metadata = file.metadata()?;
        let modified = metadata.modified()?;
        if metadata.len() != expected {
            return Err("The downloaded file size changed.".into());
        }
        if let Some(job) = self.downloads.hashes.get(&id)
            && job.modified == modified
            && job.path == entry.path
            && job.size == expected
        {
            return job.json();
        }
        let progress = Arc::new(AtomicU64::new(0));
        let result = Arc::new(Mutex::new(None));
        let worker = (progress.clone(), result.clone());
        std::thread::Builder::new()
            .name("manul-sha256".into())
            .spawn(move || {
                let digest = (|| {
                    let hash = sha256(&file, |bytes| worker.0.store(bytes, Ordering::Relaxed))?;
                    let end = file.metadata()?;
                    if end.len() != expected || end.modified()? != modified {
                        return Err("The downloaded file changed during hashing.".into());
                    }
                    Ok(hash)
                })()
                .map_err(|error: Box<dyn std::error::Error>| error.to_string());
                if let Ok(mut result) = worker.1.lock() {
                    *result = Some(digest);
                }
            })?;
        let job = HashJob {
            path: entry.path,
            size: expected,
            modified,
            progress,
            result,
        };
        let response = job.json();
        self.downloads.hashes.insert(id, job);
        response
    }

    fn show_downloads(&mut self, window: &AppWindow, anchor: f32) -> AppResult {
        let Some((origin, scale)) = window
            .window()
            .with_winit_window(|native| {
                native
                    .inner_position()
                    .ok()
                    .map(|origin| (origin, native.scale_factor()))
            })
            .flatten()
        else {
            return Ok(());
        };
        let Some((_, y, _, height, _)) = super::shields_button_bounds(window) else {
            return Ok(());
        };
        if self.downloads.popup.is_none() {
            let popup = DownloadsPopover::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            popup.on_all(move || dispatch.send(Action::Downloads(DownloadsAction::All)));
            let dispatch = self.dispatch.clone();
            popup.on_verify(move |input| {
                dispatch.send(Action::Downloads(DownloadsAction::Verify(
                    input.to_string(),
                )))
            });
            let dispatch = self.dispatch.clone();
            popup.on_row_action(move |index, action| {
                dispatch.send(Action::Downloads(DownloadsAction::Row(
                    index as usize,
                    action.to_string(),
                )))
            });
            let dispatch = self.dispatch.clone();
            popup.on_dismiss(move || dispatch.send(Action::Downloads(DownloadsAction::Dismiss)));
            let dispatch = self.dispatch.clone();
            popup.window().on_winit_window_event(move |_, event| {
                use slint::winit_030::{EventResult, winit::event::WindowEvent};
                if matches!(event, WindowEvent::Focused(false)) {
                    dispatch.send(Action::Downloads(DownloadsAction::Dismiss));
                }
                EventResult::Propagate
            });
            self.downloads.popup = Some(popup);
        }
        self.downloads.open = true;
        self.publish_download_rows();
        let popup = self
            .downloads
            .popup
            .as_ref()
            .expect("downloads popup created");
        popup.set_private_window(self.kind.is_private());
        popup.window().set_position(PhysicalPosition::new(
            origin.x + ((f64::from(anchor) + 32.0 - 372.0).max(0.0) * scale).round() as i32,
            y + height + (8.0 * scale).round() as i32,
        ));
        popup.show()?;
        if let (Some(owner), Some(child)) = (
            super::window_hwnd(window.window()),
            super::window_hwnd(popup.window()),
        ) {
            unsafe {
                SetWindowLongPtrW(child, GWLP_HWNDPARENT, owner.0 as isize);
            }
        }
        popup.window().with_winit_window(|native| {
            use slint::winit_030::winit::platform::windows::WindowExtWindows;
            native.set_skip_taskbar(true);
            native.focus_window();
        });
        popup.set_open(true);
        popup.invoke_focus_panel();
        Ok(())
    }

    fn hide_downloads(&mut self) -> AppResult {
        self.downloads.open = false;
        self.downloads.hash_id = None;
        self.downloads.hash_value = None;
        if let Some(popup) = &self.downloads.popup {
            popup.set_open(false);
            popup.set_hash_open(false);
            popup.set_verify_result("".into());
            popup.hide()?;
        }
        Ok(())
    }

    fn publish_download_rows(&self) {
        let Some(popup) = self
            .downloads
            .popup
            .as_ref()
            .filter(|_| self.downloads.open)
        else {
            return;
        };
        let mut names = Vec::<SharedString>::new();
        let mut statuses = Vec::<SharedString>::new();
        let mut actions = Vec::<SharedString>::new();
        let mut progress = Vec::new();
        for record in &self.downloads.recent {
            names.push(
                Path::new(&record.path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Download")
                    .into(),
            );
            let paused = self
                .downloads
                .active
                .values()
                .any(|entry| entry.id == record.id && entry.paused);
            let (status, action) = match record.state {
                DownloadState::Completed => ("Done", "SHA-256"),
                DownloadState::Cancelled => ("Cancelled", ""),
                DownloadState::Interrupted => ("Failed", "Retry"),
                DownloadState::InProgress if paused => ("Paused", "Resume"),
                DownloadState::InProgress => ("", "Pause"),
            };
            statuses.push(download_status(status, record).into());
            actions.push(action.into());
            progress.push(if record.state == DownloadState::InProgress {
                record
                    .total_bytes
                    .filter(|&total| total > 0)
                    .map_or(0.0, |total| {
                        (record.received_bytes as f32 / total as f32).clamp(0.0, 1.0)
                    })
            } else {
                -1.0
            });
        }
        popup.set_names(Rc::new(VecModel::from(names)).into());
        popup.set_statuses(Rc::new(VecModel::from(statuses)).into());
        popup.set_actions(Rc::new(VecModel::from(actions)).into());
        popup.set_progress(Rc::new(VecModel::from(progress)).into());
        let hash_row = self.downloads.hash_id.and_then(|id| {
            self.downloads
                .recent
                .iter()
                .position(|record| record.id == id)
        });
        popup.set_hash_row(hash_row.map_or(-1, |row| row as i32));
    }

    fn downloads_row(&mut self, window: &AppWindow, index: usize, action: &str) -> AppResult {
        let Some(record) = self.downloads.recent.get(index).cloned() else {
            return Ok(());
        };
        match action {
            "Pause" => {
                self.control_download_record(record.id, manul_engine::DownloadControl::Pause)?
            }
            "Resume" => {
                self.control_download_record(record.id, manul_engine::DownloadControl::Resume)?
            }
            "Cancel" => self.cancel_download_record(record.id)?,
            "Retry" if record.state == DownloadState::Interrupted => {
                self.retry_download(window, record)?
            }
            "SHA-256" if record.state == DownloadState::Completed => {
                self.downloads.hash_id = Some(record.id);
                self.downloads.hash_value = None;
                if let Some(popup) = &self.downloads.popup {
                    popup.set_hash_open(true);
                    popup.set_hash_ready(false);
                    popup.set_verify_result("".into());
                }
                self.publish_download_rows();
                self.update_popup_hash(record.id);
            }
            "Show in folder" if record.state == DownloadState::Completed => {
                let path = Path::new(&record.path);
                if !path.is_absolute() || !path.is_file() {
                    return Err("The downloaded file could not be found.".into());
                }
                let mut item = std::ptr::null_mut();
                unsafe {
                    SHParseDisplayName(&HSTRING::from(record.path), None, &mut item, 0, None)?;
                    let result = SHOpenFolderAndSelectItems(item, None, 0);
                    CoTaskMemFree(Some(item.cast()));
                    result?;
                }
            }
            _ => {}
        }
        self.notify_pages(window, PageData::Downloads)
    }

    fn update_popup_hash(&mut self, id: i64) {
        let result = self.hash_download_record(id);
        let Some(popup) = &self.downloads.popup else {
            return;
        };
        match result {
            Ok(value) if value["hash"].is_string() => {
                let hash = value["hash"].as_str().unwrap_or_default();
                self.downloads.hash_value = Some(hash.to_owned());
                popup.set_hash_value(hash.into());
                popup.set_hash_ready(true);
            }
            Ok(value) => {
                popup.set_hash_value(
                    format!("Hashing {} / {} bytes", value["received"], value["total"]).into(),
                );
                let dispatch = Rc::downgrade(&self.dispatch);
                Timer::single_shot(Duration::from_millis(250), move || {
                    if let Some(dispatch) = dispatch.upgrade() {
                        dispatch.send(Action::Downloads(DownloadsAction::HashProgress(id)));
                    }
                });
            }
            Err(error) => popup.set_hash_value(error.to_string().into()),
        }
    }

    fn verify_download_hash(&self, input: &str) {
        let Some(popup) = &self.downloads.popup else {
            return;
        };
        let normalized = normalize_hash(input);
        let matches = normalized
            .as_ref()
            .is_some_and(|hash| self.downloads.hash_value.as_ref() == Some(hash));
        popup.set_verify_match(matches);
        popup.set_verify_result(
            if input.trim().is_empty() || self.downloads.hash_value.is_none() {
                ""
            } else if normalized.is_none() {
                "That isn’t a SHA-256 hash"
            } else if matches {
                "Hash matches"
            } else {
                "Don’t open this file"
            }
            .into(),
        );
    }

    fn flush_downloads(&mut self, window: &AppWindow) -> AppResult {
        let mut finished = Vec::new();
        let mut changed = false;
        for (&download, entry) in &mut self.downloads.active {
            let lost_view = self
                .views
                .get(&entry.tab)
                .is_none_or(|view| view.generation != entry.generation)
                && !self.downloads.lingering.contains_key(&entry.source());
            if lost_view {
                entry.terminal.get_or_insert(DownloadState::Interrupted);
            }
            if entry.dirty
                && (entry.terminal.is_some() || entry.last_write.elapsed() >= WRITE_INTERVAL)
            {
                entry.persist_progress(&self.persist)?;
                changed = true;
            }
            if let Some(state) = entry.terminal {
                if !entry.terminal_saved {
                    let now = unix_now();
                    self.persist.finish_download(entry.id, state, now)?;
                    if let Some(record) = self
                        .downloads
                        .recent
                        .iter_mut()
                        .find(|record| record.id == entry.id)
                    {
                        record.state = state;
                        record.finished_at = Some(now);
                    }
                    entry.terminal_saved = true;
                    changed = true;
                }
                if lost_view
                    || state != DownloadState::Interrupted
                    || !self.downloads.retry_profiles.contains_key(&entry.id)
                {
                    finished.push(download);
                }
            }
        }
        for download in finished {
            if let Some(entry) = self.downloads.active.remove(&download)
                && let Some(view) = self.download_view(entry.source())
            {
                view.view.release_download(download);
            }
        }
        let active = &self.downloads.active;
        self.downloads
            .lingering
            .retain(|&source, _| active.values().any(|entry| entry.source() == source));
        if !active
            .values()
            .any(|entry| entry.terminal.is_none() || !entry.terminal_saved)
        {
            self.downloads.recent_until = self
                .downloads
                .recent
                .front()
                .map_or(self.downloads.recent_until, |entry| {
                    entry.started_at.saturating_add(RECENT_SECONDS)
                });
        }
        if changed {
            self.notify_pages(window, PageData::Downloads)?;
        }
        Ok(())
    }

    fn schedule_download_refresh(&self) {
        let delay = if !self
            .downloads
            .active
            .values()
            .any(|entry| entry.terminal.is_none() || !entry.terminal_saved)
        {
            let remaining = self.downloads.recent_until.saturating_sub(unix_now());
            if remaining <= 0 {
                self.downloads.timer.stop();
                return;
            }
            Duration::from_secs((remaining as u64).min(60))
        } else {
            WRITE_INTERVAL
        };
        let dispatch = self.dispatch.clone();
        self.downloads
            .timer
            .start(TimerMode::SingleShot, delay, move || {
                dispatch.send(Action::Downloads(DownloadsAction::Refresh));
            });
    }

    fn publish_paused_downloads(&self) {
        if self.kind.is_private() {
            return;
        }
        let paused: Vec<_> = self
            .downloads
            .active
            .values()
            .filter(|entry| entry.paused && entry.terminal.is_none())
            .map(|entry| entry.id)
            .collect();
        let message = serde_json::json!({ "pausedDownloads": paused }).to_string();
        let url = manul_engine::internal_url("downloads");
        for tab in &self.tabs.tabs {
            if tab.record.url.split(['?', '#']).next() == Some(url.as_str())
                && let Some(view) = self.views.get(&tab.id)
            {
                let _ = view.view.post_message(&message);
            }
        }
    }

    fn publish_downloads(&self, window: &AppWindow) {
        self.publish_download_rows();
        self.publish_paused_downloads();
        let active = &self.downloads.active;
        let total: u128 = active
            .values()
            .filter_map(|entry| entry.total)
            .map(u128::from)
            .sum();
        let received: u128 = active
            .values()
            .map(|entry| u128::from(entry.received.min(entry.total.unwrap_or(0))))
            .sum();
        let determined = total > 0 && active.values().all(|entry| entry.total.is_some());
        window
            .set_downloads_visible(!active.is_empty() || unix_now() < self.downloads.recent_until);
        window.set_downloads_active(!active.is_empty());
        window.set_download_progress(if determined {
            (received as f64 / total as f64) as f32
        } else {
            -1.0
        });
    }
}

fn normalize_hash(input: &str) -> Option<String> {
    let lower = input.trim().to_ascii_lowercase();
    let hex = lower.strip_prefix("sha256:").unwrap_or(&lower).trim();
    (hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| hex.to_owned())
}

struct HashJob {
    path: String,
    size: u64,
    modified: SystemTime,
    progress: Arc<AtomicU64>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

impl HashJob {
    fn json(&self) -> AppResult<serde_json::Value> {
        let result = self.result.lock().map_err(|_| "SHA-256 worker failed.")?;
        match result.as_ref() {
            Some(Ok(hash)) => Ok(serde_json::json!({ "hash": hash })),
            Some(Err(error)) => Err(error.clone().into()),
            None => Ok(
                serde_json::json!({ "received": self.progress.load(Ordering::Relaxed), "total": self.size }),
            ),
        }
    }
}

struct HashHandle(BCRYPT_HASH_HANDLE);

impl Drop for HashHandle {
    fn drop(&mut self) {
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

fn sha256(mut input: impl Read, mut progress: impl FnMut(u64)) -> AppResult<String> {
    let mut raw = BCRYPT_HASH_HANDLE::default();
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut raw, None, None, 0) }.ok()?;
    let handle = HashHandle(raw);
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        unsafe { BCryptHashData(handle.0, &buffer[..count], 0) }.ok()?;
        total += count as u64;
        progress(total);
    }
    let mut digest = [0; 32];
    unsafe { BCryptFinishHash(handle.0, &mut digest, 0) }.ok()?;
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

/// Row status line: "Paused · 1.1 of 3.0 MB", "1.4 of 3.0 MB · 46%", "Done · 2.4 MB",
/// "Failed · 212 of 640 MB". `label` is empty for a running download.
fn download_status(label: &str, record: &DownloadRecord) -> String {
    let received = record.received_bytes.max(0) as u64;
    let total = record.total_bytes.filter(|&t| t > 0).map(|t| t as u64);
    let bytes = match (record.state, total) {
        (DownloadState::Cancelled, _) => String::new(),
        (DownloadState::Completed, Some(total)) => size_label(total),
        (DownloadState::Completed, None) => size_label(received),
        (_, Some(total)) => format!("{} of {}", size_number(received, total), size_label(total)),
        (_, None) => size_label(received),
    };
    match (label.is_empty(), bytes.is_empty()) {
        (_, true) => label.to_owned(),
        (true, false) => match total {
            Some(total) => format!("{bytes} · {}%", received.min(total) * 100 / total),
            None => bytes,
        },
        (false, false) => format!("{label} · {bytes}"),
    }
}

/// Decimal size with its unit ("4 KB", "2.4 MB", "640 MB", "1.2 GB").
fn size_label(bytes: u64) -> String {
    let unit = match bytes {
        0..=999_999 => "KB",
        1_000_000..=999_999_999 => "MB",
        _ => "GB",
    };
    format!("{} {unit}", size_number(bytes, bytes))
}

/// `bytes` in the unit and precision `size_label` picks for `scale`.
fn size_number(bytes: u64, scale: u64) -> String {
    let (divisor, decimals) = match scale {
        0..=999_999 => (1_000.0, 0),
        1_000_000..=99_999_999 => (1_000_000.0, 1),
        100_000_000..=999_999_999 => (1_000_000.0, 0),
        _ => (1_000_000_000.0, 1),
    };
    let value = bytes as f64 / divisor;
    // Never show a non-empty file as "0 KB".
    let value = if bytes > 0 && decimals == 0 {
        value.max(1.0)
    } else {
        value
    };
    format!("{value:.decimals$}")
}

fn sql_bytes(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

fn outcome_state(outcome: DownloadOutcome) -> DownloadState {
    match outcome {
        DownloadOutcome::Completed => DownloadState::Completed,
        DownloadOutcome::Interrupted => DownloadState::Interrupted,
        DownloadOutcome::Cancelled => DownloadState::Cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_status_lines_show_bytes() {
        let record = |state, received, total| DownloadRecord {
            id: 1,
            url: String::new(),
            path: String::new(),
            mime: String::new(),
            total_bytes: total,
            received_bytes: received,
            state,
            started_at: 0,
            finished_at: None,
        };
        let running = record(DownloadState::InProgress, 1_200_000, Some(24_000_000));
        assert_eq!(download_status("", &running), "1.2 of 24.0 MB · 5%");
        let paused = record(DownloadState::InProgress, 1_100_000, Some(3_000_000));
        assert_eq!(download_status("Paused", &paused), "Paused · 1.1 of 3.0 MB");
        let done = record(DownloadState::Completed, 4_096, Some(4_096));
        assert_eq!(download_status("Done", &done), "Done · 4 KB");
        let failed = record(DownloadState::Interrupted, 212_000_000, Some(640_000_000));
        assert_eq!(download_status("Failed", &failed), "Failed · 212 of 640 MB");
        let cancelled = record(DownloadState::Cancelled, 10, Some(20));
        assert_eq!(download_status("Cancelled", &cancelled), "Cancelled");
        let unknown = record(DownloadState::InProgress, 300, None);
        assert_eq!(download_status("", &unknown), "1 KB");
    }

    #[test]
    fn verifies_normalized_sha256_text() {
        assert_eq!(
            normalize_hash(&format!(" SHA256: {} ", "AB".repeat(32))),
            Some("ab".repeat(32))
        );
        assert_eq!(normalize_hash(&"g".repeat(64)), None);
        assert_eq!(normalize_hash(&"a".repeat(63)), None);
    }

    #[test]
    fn hashes_known_vector() {
        assert_eq!(
            sha256(&b"abc"[..], |_| {}).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn only_unfinished_downloads_match_the_retained_view_generation() {
        let mut download = ActiveDownload {
            id: 1,
            tab: 2,
            generation: 3,
            received: 1,
            total: Some(2),
            last_write: Instant::now(),
            dirty: true,
            terminal: None,
            terminal_saved: false,
            paused: false,
        };
        assert!(download.is_active_in((2, 3)));
        assert!(!download.is_active_in((1, 3)));
        assert!(!download.is_active_in((2, 4)));
        download.terminal = Some(DownloadState::Completed);
        assert!(!download.is_active_in((2, 3)));
    }

    #[test]
    fn terminal_states_match_the_download_store() {
        assert_eq!(
            outcome_state(DownloadOutcome::Completed),
            DownloadState::Completed
        );
        assert_eq!(
            outcome_state(DownloadOutcome::Interrupted),
            DownloadState::Interrupted
        );
        assert_eq!(
            outcome_state(DownloadOutcome::Cancelled),
            DownloadState::Cancelled
        );
        assert_eq!(sql_bytes(u64::MAX), i64::MAX);
    }
}
