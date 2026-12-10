//! M4 private-window write gate (Lead-owned).
//!
//! Every write that records browsing activity or a per-site decision goes
//! through `Persist`. A private window's `Persist` never touches the database:
//! closed tabs stay in memory, downloads get synthetic (negative) ids, and
//! everything else is dropped. Deliberate user management actions (bookmarks,
//! deleting history, Shields/privacy *preferences*) may still use the store.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use manul_storage::{
    DownloadState, NewCredential, NewDownload, Result, SaveOutcome, Session, SessionStore,
    StatsDelta, TabRecord,
};

const CLOSED_TAB_LIMIT: usize = 25;

pub struct Persist {
    store: Rc<SessionStore>,
    private: bool,
    closed_tabs: RefCell<Vec<TabRecord>>,
    next_download: Cell<i64>,
}

impl Persist {
    pub fn new(store: Rc<SessionStore>, private: bool) -> Self {
        Self {
            store,
            private,
            closed_tabs: RefCell::default(),
            next_download: Cell::new(-1),
        }
    }

    pub fn is_private(&self) -> bool {
        self.private
    }

    // ---- session ---------------------------------------------------------

    pub fn save_session(&self, session: &Session) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.save(session)
    }

    pub fn push_closed_tab(&self, tab: &TabRecord) -> Result<()> {
        if !self.private {
            return self.store.push_closed_tab(tab);
        }
        let mut closed = self.closed_tabs.borrow_mut();
        closed.push(tab.clone());
        if closed.len() > CLOSED_TAB_LIMIT {
            closed.remove(0);
        }
        Ok(())
    }

    /// Drop this window's in-memory recently closed tabs (private windows).
    /// Normal windows keep theirs in the store, which the caller clears.
    pub fn forget_closed_tabs(&self) {
        self.closed_tabs.borrow_mut().clear();
    }

    pub fn pop_closed_tab(&self) -> Result<Option<TabRecord>> {
        if self.private {
            return Ok(self.closed_tabs.borrow_mut().pop());
        }
        self.store.pop_closed_tab()
    }

    /// Aggregate blocked-request counter (no URLs or hosts). M6: private
    /// windows record nothing, so the dashboard's All time excludes them.
    pub fn add_blocked_requests(&self, count: u32) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.add_blocked_requests(count)
    }

    /// M6: dashboard statistics (hourly totals + blocked domains). Private
    /// windows record nothing.
    pub fn record_stats(&self, now: i64, delta: &StatsDelta) -> Result<()> {
        if self.private || delta.is_empty() {
            return Ok(());
        }
        self.store.record_stats(now, delta)
    }

    /// Cache a sanitized favicon in the normal profile.
    pub fn set_favicon(&self, host: &str, png: &[u8], now: i64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_favicon(host, png, now)
    }

    // ---- history ---------------------------------------------------------

    pub fn record_visit(&self, url: &str, title: &str, at: i64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.record_visit(url, title, at)
    }

    pub fn update_history_title(&self, url: &str, title: &str) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.update_history_title(url, title)
    }

    // ---- per-site decisions (private: in-memory caches only) --------------

    pub fn set_site_zoom(&self, host: &str, zoom: f64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_zoom(host, zoom)
    }

    pub fn set_site_force_dark(&self, host: &str, enabled: bool) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_force_dark(host, enabled)
    }

    pub fn set_site_permission(&self, host: &str, kind: &str, allow: Option<bool>) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_permission(host, kind, allow)
    }

    pub fn set_site_shields(&self, host: &str, enabled: bool) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_shields(host, enabled)
    }

    pub fn set_site_keep_cookies(&self, host: &str, keep: bool) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_keep_cookies(host, keep)
    }

    pub fn set_site_fingerprint_off(&self, host: &str, off: bool) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.set_site_fingerprint_off(host, off)
    }

    // ---- passwords (M5; private windows never save) ------------------------

    /// Save or update a login. Private: nothing is written (`None`).
    pub fn save_credential(&self, credential: &NewCredential<'_>) -> Result<Option<SaveOutcome>> {
        if self.private {
            return Ok(None);
        }
        self.store.save_credential(credential).map(Some)
    }

    pub fn add_never_save(&self, origin: &str, at: i64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.add_never_save(origin, at)
    }

    /// Record that a saved login was filled (usage stats).
    pub fn touch_credential(&self, id: i64, at: i64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.touch_credential(id, at)
    }

    // ---- downloads (private: in memory only) -------------------------------

    pub fn add_download(&self, download: &NewDownload) -> Result<i64> {
        if self.private {
            let id = self.next_download.get();
            self.next_download.set(id - 1);
            return Ok(id);
        }
        self.store.add_download(download)
    }

    pub fn update_download_progress(
        &self,
        id: i64,
        received: i64,
        total: Option<i64>,
    ) -> Result<()> {
        if self.private || id < 0 {
            return Ok(());
        }
        self.store.update_download_progress(id, received, total)
    }

    pub fn finish_download(&self, id: i64, state: DownloadState, at: i64) -> Result<()> {
        if self.private || id < 0 {
            return Ok(());
        }
        self.store.finish_download(id, state, at)
    }

    /// Mark downloads left running by a previous run. Normal window only: a
    /// private window opening later must not touch live downloads.
    pub fn interrupt_stale_downloads(&self, at: i64) -> Result<()> {
        if self.private {
            return Ok(());
        }
        self.store.interrupt_stale_downloads(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(url: &str) -> TabRecord {
        TabRecord {
            url: url.into(),
            title: "T".into(),
            group_id: None,
            container: Some(2),
            pinned: false,
        }
    }

    fn exercise(persist: &Persist) -> i64 {
        let session = Session {
            tabs: vec![record("https://a.test/")],
            ..Session::default()
        };
        persist.save_session(&session).unwrap();
        persist
            .push_closed_tab(&record("https://closed.test/"))
            .unwrap();
        persist.set_favicon("a.test", b"png", 10).unwrap();
        persist.record_visit("https://a.test/", "A", 10).unwrap();
        persist
            .update_history_title("https://a.test/", "A2")
            .unwrap();
        persist.set_site_zoom("a.test", 1.5).unwrap();
        persist.set_site_force_dark("a.test", true).unwrap();
        persist
            .set_site_permission("a.test", "camera", Some(true))
            .unwrap();
        persist.set_site_shields("a.test", false).unwrap();
        persist.set_site_keep_cookies("a.test", true).unwrap();
        persist.set_site_fingerprint_off("a.test", true).unwrap();
        let id = persist
            .add_download(&NewDownload {
                url: "https://a.test/f.zip".into(),
                path: "C:\\f.zip".into(),
                mime: "application/zip".into(),
                total_bytes: Some(10),
                started_at: 10,
            })
            .unwrap();
        persist.update_download_progress(id, 5, Some(10)).unwrap();
        persist
            .finish_download(id, DownloadState::Completed, 11)
            .unwrap();
        persist.interrupt_stale_downloads(12).unwrap();
        let saved = persist
            .save_credential(&NewCredential {
                origin: "https://a.test",
                username: "me",
                password: b"blob",
                created_at: 13,
                vault_version: 1,
            })
            .unwrap();
        if let Some(SaveOutcome::Added(credential) | SaveOutcome::Updated(credential)) = saved {
            persist.touch_credential(credential, 14).unwrap();
        }
        persist.add_never_save("https://b.test", 15).unwrap();
        id
    }

    #[test]
    fn private_window_writes_nothing_to_the_database() {
        let store = Rc::new(SessionStore::open_in_memory().unwrap());
        let persist = Persist::new(store.clone(), true);
        let id = exercise(&persist);
        assert!(id < 0, "private downloads get synthetic ids");

        assert_eq!(store.favicon("a.test").unwrap(), None);
        assert_eq!(store.load().unwrap(), None);
        assert_eq!(store.pop_closed_tab().unwrap(), None);
        assert!(store.history("", None, 10).unwrap().is_empty());
        assert!(store.suggest_history("a", 100, 10).unwrap().is_empty());
        assert_eq!(store.site_settings("a.test").unwrap(), Default::default());
        assert!(store.force_dark_hosts().unwrap().is_empty());
        assert!(store.site_permissions().unwrap().is_empty());
        assert!(store.shields_disabled_hosts().unwrap().is_empty());
        assert!(store.kept_cookie_hosts().unwrap().is_empty());
        assert!(store.fingerprint_off_hosts().unwrap().is_empty());
        assert!(store.downloads(10).unwrap().is_empty());
        assert!(store.credentials().unwrap().is_empty());
        assert!(store.never_save().unwrap().is_empty());

        // Reopen-closed-tab still works within the private window.
        assert_eq!(
            persist.pop_closed_tab().unwrap().unwrap().url,
            "https://closed.test/"
        );
        assert_eq!(persist.pop_closed_tab().unwrap(), None);
    }

    #[test]
    fn normal_window_persists_everything() {
        let store = Rc::new(SessionStore::open_in_memory().unwrap());
        let persist = Persist::new(store.clone(), false);
        let id = exercise(&persist);
        assert!(id > 0);
        assert_eq!(store.favicon("a.test").unwrap(), Some(b"png".to_vec()));

        assert_eq!(store.load().unwrap().unwrap().tabs[0].container, Some(2));
        assert_eq!(
            store.pop_closed_tab().unwrap().unwrap().url,
            "https://closed.test/"
        );
        let history = store.history("", None, 10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "A2");
        assert_eq!(store.site_settings("a.test").unwrap().zoom, 1.5);
        assert!(store.force_dark_hosts().unwrap().contains("a.test"));
        assert_eq!(store.site_permissions().unwrap().len(), 1);
        assert!(store.shields_disabled_hosts().unwrap().contains("a.test"));
        assert!(store.kept_cookie_hosts().unwrap().contains("a.test"));
        assert!(store.fingerprint_off_hosts().unwrap().contains("a.test"));
        let downloads = store.downloads(10).unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].state, DownloadState::Completed);
        assert_eq!(store.credentials().unwrap().len(), 1);
        assert!(store.is_never_save("https://b.test").unwrap());
    }

    #[test]
    fn private_closed_tabs_are_capped() {
        let store = Rc::new(SessionStore::open_in_memory().unwrap());
        let persist = Persist::new(store, true);
        for index in 0..30 {
            persist
                .push_closed_tab(&record(&format!("https://t{index}.test/")))
                .unwrap();
        }
        assert_eq!(persist.closed_tabs.borrow().len(), CLOSED_TAB_LIMIT);
        assert_eq!(
            persist.pop_closed_tab().unwrap().unwrap().url,
            "https://t29.test/"
        );
    }
}
