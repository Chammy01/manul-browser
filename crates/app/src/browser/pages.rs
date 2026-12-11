//! IPC for the Bookmarks, History, and Downloads pages.

use std::{
    cell::RefCell,
    path::Path,
    rc::Rc,
    time::{Duration, Instant, UNIX_EPOCH},
};

use manul_engine::{ClearData, DownloadControl, INTERNAL_ORIGIN, TabProfile, is_internal_url};
use manul_storage::{DownloadRecord, DownloadState};
use manul_ui::AppWindow;
use serde::Deserialize;
use serde_json::{Value, json};
use slint::{ComponentHandle, Timer, TimerMode};
use windows::Win32::Foundation::HWND;

use super::{Action, AppResult, Browser, privacy::PrivacyRequest, unix_now};

const HISTORY_PAGE_SIZE: usize = 100;
const DOWNLOAD_NOTICE_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct PagesState {
    last_download_notice: Option<Instant>,
    download_timer: Timer,
}

pub(super) enum PagesAction {
    DownloadNotice,
    Cleared {
        tab: i32,
        generation: u64,
        id: String,
        options: ClearOptions,
        since: Option<i64>,
        result: manul_engine::Result<()>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageData {
    Bookmarks,
    History,
    Downloads,
    Privacy,
    // ---- M5 ----
    Passwords,
    Scripts,
    // ---- M6 ----
    Dashboard,
    NewTab,
    Settings,
    // ---- v0.2.0 ----
    Reader,
}

impl PageData {
    fn from_url(url: &str) -> Option<Self> {
        if !is_internal_url(url) {
            return None;
        }
        match url[INTERNAL_ORIGIN.len()..].split(['?', '#']).next()? {
            "/bookmarks" => Some(Self::Bookmarks),
            "/history" => Some(Self::History),
            "/downloads" => Some(Self::Downloads),
            "/privacy" => Some(Self::Privacy),
            "/passwords" => Some(Self::Passwords),
            "/scripts" => Some(Self::Scripts),
            "/dashboard" => Some(Self::Dashboard),
            "/newtab" => Some(Self::NewTab),
            "/settings" => Some(Self::Settings),
            "/reader" => Some(Self::Reader),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Bookmarks => "bookmarks",
            Self::History => "history",
            Self::Downloads => "downloads",
            Self::Privacy => "privacy",
            Self::Passwords => "passwords",
            Self::Scripts => "scripts",
            Self::Dashboard => "dashboard",
            Self::NewTab => "newtab",
            Self::Settings => "settings",
            Self::Reader => "reader",
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    id: String,
    #[serde(flatten)]
    message: Value,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum Request {
    #[serde(rename = "bookmarks.list")]
    Bookmarks,
    #[serde(rename = "bookmarks.addFolder")]
    AddFolder { name: String },
    #[serde(rename = "bookmarks.renameFolder")]
    RenameFolder { id: i64, name: String },
    #[serde(rename = "bookmarks.deleteFolder")]
    DeleteFolder { id: i64 },
    #[serde(rename = "bookmarks.save")]
    SaveBookmark {
        id: Option<i64>,
        folder: Option<i64>,
        title: String,
        url: String,
    },
    #[serde(rename = "bookmarks.delete")]
    DeleteBookmark { id: i64 },
    #[serde(rename = "bookmarks.move")]
    MoveBookmark {
        id: i64,
        folder: Option<i64>,
        index: usize,
    },
    /// M7 (W2): import a bookmarks export chosen in a file dialog.
    #[serde(rename = "bookmarks.import")]
    ImportBookmarks,
    /// Wave 1: export all bookmarks via a native save dialog.
    #[serde(rename = "bookmarks.export")]
    ExportBookmarks,
    #[serde(rename = "history.list")]
    History { query: String, before: Option<i64> },
    #[serde(rename = "history.delete")]
    DeleteVisits { ids: Vec<i64> },
    #[serde(rename = "history.cacheSize")]
    CacheSize,
    #[serde(rename = "history.clear")]
    Clear(ClearOptions),
    #[serde(rename = "downloads.list")]
    Downloads,
    #[serde(rename = "downloads.open")]
    OpenDownload { id: i64 },
    #[serde(rename = "downloads.show")]
    ShowDownload { id: i64 },
    #[serde(rename = "downloads.cancel")]
    CancelDownload { id: i64 },
    // ---- M8 (W2) ----
    #[serde(rename = "downloads.pause")]
    PauseDownload { id: i64 },
    #[serde(rename = "downloads.resume")]
    ResumeDownload { id: i64 },
    #[serde(rename = "downloads.hash")]
    HashDownload { id: i64 },
    #[serde(rename = "downloads.remove")]
    RemoveDownload { id: i64 },
    #[serde(rename = "downloads.clear")]
    ClearDownloads,
    #[serde(rename = "navigate")]
    Navigate { url: String, new_tab: bool },
}

#[derive(Deserialize)]
pub(super) struct ClearOptions {
    range: TimeRange,
    history: bool,
    cookies: bool,
    cache: bool,
    downloads: bool,
    /// M6: Shields statistics (unchecked by default on the page).
    #[serde(default)]
    stats: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum TimeRange {
    Hour,
    Today,
    Week,
    All,
}

impl TimeRange {
    fn since(&self, now: i64) -> Option<i64> {
        let seconds = match self {
            Self::Hour => 3600,
            Self::Today => 86_400,
            Self::Week => 604_800,
            Self::All => return None,
        };
        Some((now - seconds).max(0))
    }
}

impl Browser {
    pub(super) fn page_message(&mut self, window: &AppWindow, tab: i32, json: String) -> AppResult {
        if json.len() > 256 * 1024 {
            return Ok(());
        }
        let Ok(envelope) = serde_json::from_str::<Envelope>(&json) else {
            return Ok(());
        };
        let Some(view) = self.views.get(&tab) else {
            return Ok(());
        };
        let generation = view.generation;
        // M5: manul://passwords and manul://scripts; M6: manul://dashboard,
        // manul://newtab and manul://settings. Each page's requests are
        // accepted only from that page.
        let kind = envelope.message["type"].as_str().unwrap_or_default();
        let owned_page = [
            ("passwords.", PageData::Passwords),
            ("scripts.", PageData::Scripts),
            ("dashboard.", PageData::Dashboard),
            ("newtab.", PageData::NewTab),
            ("settings.", PageData::Settings),
            ("reader.", PageData::Reader),
        ]
        .into_iter()
        .find_map(|(prefix, page)| kind.starts_with(prefix).then_some(page));
        if let Some(page) = owned_page {
            let on_page = self.tabs.tabs.iter().any(|entry| {
                entry.id == tab && PageData::from_url(&entry.record.url) == Some(page)
            });
            if !on_page {
                let message = format!("This request requires manul://{}.", page.name());
                return self.page_reply(tab, generation, &envelope.id, Err(message.into()));
            }
            let (id, message) = (&envelope.id, envelope.message);
            let response = match page {
                PageData::Passwords => self.passwords_request(window, tab, generation, id, message),
                PageData::Dashboard => self.dashboard_request(window, tab, generation, id, message),
                PageData::NewTab => self.newtab_request(window, tab, generation, id, message),
                PageData::Settings => self.settings_request(window, tab, generation, id, message),
                PageData::Reader => self.reader_request(window, tab, generation, id, message),
                _ => self.scripts_request(window, tab, generation, id, message),
            };
            return match response {
                Ok(None) => Ok(()),
                Ok(Some(value)) => self.page_reply(tab, generation, &envelope.id, Ok(value)),
                Err(error) => self.page_reply(tab, generation, &envelope.id, Err(error)),
            };
        }
        // M7: favicons for any manul:// page (data: URLs over IPC only).
        if kind.starts_with("favicons.") {
            let response = self.favicons_request(envelope.message);
            return self.page_reply(tab, generation, &envelope.id, response);
        }
        if envelope.message["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("privacy."))
        {
            let on_privacy_page = self.tabs.tabs.iter().any(|entry| {
                entry.id == tab && PageData::from_url(&entry.record.url) == Some(PageData::Privacy)
            });
            if !on_privacy_page {
                return self.page_reply(
                    tab,
                    generation,
                    &envelope.id,
                    Err("Privacy requests require manul://privacy.".into()),
                );
            }
            let response = (|| {
                let request = serde_json::from_value::<PrivacyRequest>(envelope.message)?;
                self.privacy_request(window, tab, generation, &envelope.id, request)
            })();
            return match response {
                Ok(None) => Ok(()),
                Ok(Some(value)) => self.page_reply(tab, generation, &envelope.id, Ok(value)),
                Err(error) => self.page_reply(tab, generation, &envelope.id, Err(error)),
            };
        }
        let request = match serde_json::from_value::<Request>(envelope.message) {
            Ok(request) => request,
            Err(error) => return self.page_reply(tab, generation, &envelope.id, Err(error.into())),
        };

        if let Request::Clear(options) = request {
            if options.stats && !self.persist.is_private() {
                self.store.clear_stats()?;
            }
            let since = options.range.since(unix_now());
            let data = ClearData {
                cookies_and_site_data: options.cookies,
                cache: options.cache,
            };
            let dispatch = Rc::downgrade(&self.dispatch);
            let id = envelope.id;
            let done = move |result| {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Pages(PagesAction::Cleared {
                        tab,
                        generation,
                        id,
                        options,
                        since,
                        result,
                    }));
                }
            };
            let since = since.map(|time| UNIX_EPOCH + Duration::from_secs(time as u64));
            if self.persist.is_private() {
                return Ok(view.view.clear_browsing_data(data, since, Box::new(done))?);
            }
            let profiles = self.store.containers()?;
            let count = 1 + profiles.len();
            let batch = Rc::new(RefCell::new((count, Ok(()), Some(done))));
            for container in std::iter::once(None).chain(profiles.into_iter().map(|c| Some(c.id))) {
                let profile = TabProfile {
                    container,
                    private: false,
                };
                let completion = batch.clone();
                let finish = move |result: manul_engine::Result<()>| {
                    let mut state = completion.borrow_mut();
                    state.0 -= 1;
                    if state.1.is_ok() && result.is_err() {
                        state.1 = result;
                    }
                    if state.0 == 0
                        && let Some(done) = state.2.take()
                    {
                        done(std::mem::replace(&mut state.1, Ok(())));
                    }
                };
                if data == ClearData::default() {
                    finish(Ok(()));
                    continue;
                }
                let maintenance = self.engine.maintain_profile(
                    &window.window().window_handle(),
                    profile,
                    self.live_profile(profile),
                );
                match maintenance {
                    Ok(maintenance) => {
                        if let Err(error) = maintenance.clear(data, since, Box::new(finish.clone()))
                        {
                            finish(Err(error));
                        }
                    }
                    Err(error) => finish(Err(error)),
                }
            }
            return Ok(());
        }

        let response = self.page_request(window, tab, request);
        self.page_reply(tab, generation, &envelope.id, response)
    }

    pub(super) fn page_reply(
        &self,
        tab: i32,
        generation: u64,
        id: &str,
        response: AppResult<Value>,
    ) -> AppResult {
        if let Some(view) = self
            .views
            .get(&tab)
            .filter(|view| view.generation == generation)
        {
            let message = match response {
                Ok(data) => json!({ "id": id, "ok": true, "data": data }),
                Err(error) => json!({ "id": id, "ok": false, "error": error.to_string() }),
            };
            view.view.post_message(&message.to_string())?;
        }
        Ok(())
    }

    fn page_request(&mut self, window: &AppWindow, tab: i32, request: Request) -> AppResult<Value> {
        let changed = match request {
            Request::Bookmarks => {
                let folders: Vec<_> = self
                    .store
                    .bookmark_folders()?
                    .into_iter()
                    .map(|folder| json!({ "id": folder.id, "name": folder.name }))
                    .collect();
                let bookmarks: Vec<_> = self.store.bookmarks()?.into_iter()
                    .map(|bookmark| json!({
                        "id": bookmark.id, "folder": bookmark.folder_id, "title": bookmark.title,
                        "url": bookmark.url, "added_at": bookmark.added_at,
                    }))
                    .collect();
                return Ok(json!({ "folders": folders, "bookmarks": bookmarks }));
            }
            Request::AddFolder { name } => {
                let id = self.store.add_bookmark_folder(nonempty(&name)?)?;
                self.notify_pages(window, PageData::Bookmarks)?;
                return Ok(json!({ "id": id }));
            }
            Request::RenameFolder { id, name } => {
                self.store.rename_bookmark_folder(id, nonempty(&name)?)?;
                PageData::Bookmarks
            }
            Request::DeleteFolder { id } => {
                self.store.delete_bookmark_folder(id)?;
                PageData::Bookmarks
            }
            Request::SaveBookmark {
                id,
                folder,
                title,
                url,
            } => {
                let title = nonempty(&title)?;
                let url = web_url(&url)?;
                if let Some(id) = id {
                    self.store.update_bookmark(id, folder, title, url)?;
                } else {
                    self.store.add_bookmark(folder, title, url, unix_now())?;
                }
                PageData::Bookmarks
            }
            Request::DeleteBookmark { id } => {
                self.store.delete_bookmark(id)?;
                PageData::Bookmarks
            }
            Request::ImportBookmarks => return self.import_bookmarks(window),
            Request::ExportBookmarks => return self.export_bookmarks(window),
            Request::MoveBookmark { id, folder, index } => {
                if self
                    .store
                    .bookmarks()?
                    .iter()
                    .any(|bookmark| bookmark.id == id)
                {
                    self.store.move_bookmark(id, folder, index)?;
                }
                PageData::Bookmarks
            }
            Request::History { query, before } => {
                let visits = self
                    .store
                    .history(query.trim(), before, HISTORY_PAGE_SIZE + 1)?;
                let next = (visits.len() > HISTORY_PAGE_SIZE)
                    .then(|| visits[HISTORY_PAGE_SIZE - 1].visit_id);
                let items: Vec<_> = visits
                    .into_iter()
                    .take(HISTORY_PAGE_SIZE)
                    .map(|visit| {
                        json!({
                            "id": visit.visit_id, "title": visit.title, "url": visit.url,
                            "visited_at": visit.visited_at,
                        })
                    })
                    .collect();
                return Ok(json!({ "items": items, "next": next }));
            }
            Request::DeleteVisits { ids } => {
                self.store.delete_visits(&ids)?;
                PageData::History
            }
            Request::CacheSize => return Ok(json!(self.engine.cache_size())),
            Request::Clear(_) => unreachable!("handled asynchronously"),
            Request::Downloads => {
                let records: Vec<_> = self
                    .store
                    .downloads(i32::MAX as usize)?
                    .into_iter()
                    .map(download_json)
                    .collect();
                return Ok(json!(records));
            }
            Request::OpenDownload { id } => {
                let download = self.download_record(id)?;
                if download.state != DownloadState::Completed {
                    return Err("This download has not completed.".into());
                }
                open_download(super::window_hwnd(window.window()), &download, false)?;
                return Ok(Value::Null);
            }
            Request::ShowDownload { id } => {
                let download = self.download_record(id)?;
                open_download(super::window_hwnd(window.window()), &download, true)?;
                return Ok(Value::Null);
            }
            Request::CancelDownload { id } => {
                self.cancel_download_record(id)?;
                PageData::Downloads
            }
            Request::PauseDownload { id } => {
                self.control_download_record(id, DownloadControl::Pause)?;
                PageData::Downloads
            }
            Request::ResumeDownload { id } => {
                self.control_download_record(id, DownloadControl::Resume)?;
                PageData::Downloads
            }
            Request::HashDownload { id } => return self.hash_download_record(id),
            Request::RemoveDownload { id } => {
                if self.download_record(id)?.state == DownloadState::InProgress {
                    return Err("Cancel the download before removing it.".into());
                }
                self.store.delete_download(id)?;
                PageData::Downloads
            }
            Request::ClearDownloads => {
                self.store.clear_downloads(None)?;
                PageData::Downloads
            }
            Request::Navigate { url, new_tab } => {
                let url = web_url(&url)?;
                if new_tab {
                    self.dispatch.send(Action::OpenUrl(url.to_owned()));
                } else if let Some(view) = self.views.get(&tab) {
                    view.view.navigate(url)?;
                    if self.tabs.active().id == tab {
                        view.view.focus()?;
                    }
                }
                return Ok(Value::Null);
            }
        };
        self.notify_pages(window, changed)?;
        Ok(Value::Null)
    }

    fn download_record(&self, id: i64) -> AppResult<DownloadRecord> {
        self.store
            .download(id)?
            .ok_or_else(|| "Download record no longer exists.".into())
    }

    pub(super) fn pages_action(&mut self, window: &AppWindow, action: PagesAction) -> AppResult {
        match action {
            PagesAction::DownloadNotice => self.notify_pages(window, PageData::Downloads),
            PagesAction::Cleared {
                tab,
                generation,
                id,
                options,
                since,
                result,
            } => {
                let response = (|| {
                    result?;
                    if options.history {
                        self.store.clear_history(since)?;
                        // v0.1.10: the address bar's remembered searches go with it.
                        self.store.clear_recent_searches(since)?;
                        // Recently closed tabs hold URLs but no timestamps:
                        // clear them all (privacy-conservative), in the
                        // store and in every window's in-memory list.
                        self.store.clear_closed_tabs()?;
                        self.persist.forget_closed_tabs();
                        self.broadcast(|| Action::ClosedTabsCleared);
                        // Per-site Shields tracker stats go with history;
                        // the aggregate blocked counters stay. Honours
                        // `since` at the rows' whole-day granularity.
                        self.store.clear_blocked_domains(since)?;
                        self.favicons_history_cleared(since)?;
                        self.notify_pages(window, PageData::History)?;
                        self.broadcast_pages(PageData::Dashboard);
                    }
                    if options.downloads {
                        self.store.clear_downloads(since)?;
                        self.notify_pages(window, PageData::Downloads)?;
                    }
                    Ok(Value::Null)
                })();
                self.page_reply(tab, generation, &id, response)
            }
        }
    }

    pub(super) fn notify_pages(&mut self, _window: &AppWindow, data: PageData) -> AppResult {
        let mut views = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| PageData::from_url(&tab.record.url) == Some(data))
            .filter_map(|tab| self.views.get(&tab.id))
            .peekable();
        if views.peek().is_none() {
            return Ok(());
        }

        if data == PageData::Downloads {
            if let Some(delay) = self
                .pages
                .last_download_notice
                .and_then(|last| DOWNLOAD_NOTICE_INTERVAL.checked_sub(last.elapsed()))
            {
                if !self.pages.download_timer.running() {
                    let dispatch = Rc::downgrade(&self.dispatch);
                    self.pages
                        .download_timer
                        .start(TimerMode::SingleShot, delay, move || {
                            if let Some(dispatch) = dispatch.upgrade() {
                                dispatch.send(Action::Pages(PagesAction::DownloadNotice));
                            }
                        });
                }
                return Ok(());
            }
            self.pages.download_timer.stop();
            self.pages.last_download_notice = Some(Instant::now());
        }

        let notice = json!({ "changed": data.name() }).to_string();
        for view in views {
            view.view.post_message(&notice)?;
        }
        Ok(())
    }
}

fn nonempty(text: &str) -> AppResult<&str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("A name or title is required.".into());
    }
    Ok(text)
}

fn web_url(url: &str) -> AppResult<&str> {
    let url = url.trim();
    let network_url = url.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !rest.starts_with(['/', '\\', '?', '#'])
            && !rest.is_empty()
    });
    if !network_url || url.chars().any(char::is_control) || is_internal_url(url) {
        return Err("Enter an HTTP or HTTPS address.".into());
    }
    Ok(url)
}

fn download_json(download: DownloadRecord) -> Value {
    let filename = Path::new(&download.path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Download");
    json!({
        "id": download.id, "url": download.url, "filename": filename,
        "total": download.total_bytes, "received": download.received_bytes,
        "state": download.state.as_str(), "started_at": download.started_at,
    })
}

/// Both downloads-page actions go through the guard in `downloads.rs`
/// (spec 5.2, M2), the same one the toolbar popup row uses.
fn open_download(owner: Option<HWND>, record: &DownloadRecord, show_in_folder: bool) -> AppResult {
    let path = Path::new(&record.path);
    if show_in_folder {
        super::downloads::show_download_in_folder(path, record)
    } else {
        super::downloads::open_download_guarded(owner, path, record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_typed_request_and_rejects_untyped_payload() {
        let envelope: Envelope =
            serde_json::from_str(r#"{"id":"page-1","type":"downloads.open","payload":{"id":42}}"#)
                .unwrap();
        assert_eq!(envelope.id, "page-1");
        assert!(matches!(
            serde_json::from_value(envelope.message).unwrap(),
            Request::OpenDownload { id: 42 }
        ));
        assert!(
            serde_json::from_value::<Request>(
                json!({ "type": "downloads.open", "payload": { "path": "C:/file" } })
            )
            .is_err()
        );
    }

    #[test]
    fn checks_page_routes_and_ranges() {
        assert_eq!(
            PageData::from_url("https://manul.localhost/downloads?x=1"),
            Some(PageData::Downloads)
        );
        assert_eq!(
            PageData::from_url("https://manul.localhost.example/history"),
            None
        );
        assert_eq!(TimeRange::Hour.since(3601), Some(1));
        assert_eq!(TimeRange::Today.since(86_402), Some(2));
        assert_eq!(TimeRange::Week.since(604_803), Some(3));
        assert_eq!(TimeRange::All.since(604_800), None);
        assert!(web_url("javascript:alert(1)").is_err());
    }
}
