//! M3 data: bookmarks, history, downloads, per-site settings and permissions.
//!
//! CONTRACT (frozen for M3): public types and `SessionStore` methods below.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Row, params};

use crate::{Result, SessionStore};

pub(crate) const SCHEMA_V3: &str = "
CREATE TABLE bookmark_folders (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    position INTEGER NOT NULL
);
CREATE TABLE bookmarks (
    id INTEGER PRIMARY KEY,
    folder_id INTEGER REFERENCES bookmark_folders(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    position INTEGER NOT NULL,
    added_at INTEGER NOT NULL
);
CREATE INDEX bookmarks_url ON bookmarks(url);
CREATE TABLE history_urls (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    visit_count INTEGER NOT NULL,
    last_visit INTEGER NOT NULL
);
CREATE TABLE visits (
    id INTEGER PRIMARY KEY,
    url_id INTEGER NOT NULL REFERENCES history_urls(id) ON DELETE CASCADE,
    visited_at INTEGER NOT NULL
);
CREATE INDEX visits_time ON visits(visited_at);
CREATE INDEX visits_url ON visits(url_id);
CREATE TABLE downloads (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL,
    path TEXT NOT NULL,
    mime TEXT NOT NULL,
    total_bytes INTEGER,
    received_bytes INTEGER NOT NULL,
    state TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER
);
CREATE TABLE site_settings (
    host TEXT PRIMARY KEY,
    zoom REAL NOT NULL,
    force_dark INTEGER NOT NULL
);
CREATE TABLE site_permissions (
    host TEXT NOT NULL,
    kind TEXT NOT NULL,
    allow INTEGER NOT NULL,
    PRIMARY KEY (host, kind)
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkFolder {
    pub id: i64,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub id: i64,
    /// `None` = top level ("Unsorted"). Folders are one level deep.
    pub folder_id: Option<i64>,
    pub title: String,
    pub url: String,
    pub position: i64,
    pub added_at: i64,
}

/// One visit (History page rows, newest first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryVisit {
    pub visit_id: i64,
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

/// One URL ranked by frecency (Command Palette / address suggestions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySuggestion {
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visit: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    InProgress,
    Completed,
    Interrupted,
    Cancelled,
}

impl DownloadState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            "cancelled" => Self::Cancelled,
            _ => Self::Interrupted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDownload {
    pub url: String,
    /// Absolute destination path chosen by WebView2.
    pub path: String,
    pub mime: String,
    pub total_bytes: Option<i64>,
    pub started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRecord {
    pub id: i64,
    pub url: String,
    pub path: String,
    pub mime: String,
    pub total_bytes: Option<i64>,
    pub received_bytes: i64,
    pub state: DownloadState,
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteSettings {
    /// WebView2 zoom factor (1.0 = 100%).
    pub zoom: f64,
    pub force_dark: bool,
}

impl Default for SiteSettings {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            force_dark: false,
        }
    }
}

/// A remembered permission decision. `kind` is `manul_engine::PermissionKind::as_str()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitePermission {
    pub host: String,
    pub kind: String,
    pub allow: bool,
}

/// `LIKE` pattern matching `query` anywhere (use with `ESCAPE '\'`).
pub(crate) fn like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for ch in query.trim().chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn bookmark_row(row: &Row<'_>) -> rusqlite::Result<Bookmark> {
    Ok(Bookmark {
        id: row.get(0)?,
        folder_id: row.get(1)?,
        title: row.get(2)?,
        url: row.get(3)?,
        position: row.get(4)?,
        added_at: row.get(5)?,
    })
}

fn download_row(row: &Row<'_>) -> rusqlite::Result<DownloadRecord> {
    Ok(DownloadRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        path: row.get(2)?,
        mime: row.get(3)?,
        total_bytes: row.get(4)?,
        received_bytes: row.get(5)?,
        state: DownloadState::parse(&row.get::<_, String>(6)?),
        started_at: row.get(7)?,
        finished_at: row.get(8)?,
    })
}

const BOOKMARK_COLUMNS: &str = "id, folder_id, title, url, position, added_at";
const DOWNLOAD_COLUMNS: &str =
    "id, url, path, mime, total_bytes, received_bytes, state, started_at, finished_at";

impl SessionStore {
    // ---- bookmarks -------------------------------------------------------

    pub fn bookmark_folders(&self) -> Result<Vec<BookmarkFolder>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, position FROM bookmark_folders ORDER BY position, id")?;
        Ok(stmt
            .query_map([], |row| {
                Ok(BookmarkFolder {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    position: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_bookmark_folder(&self, name: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO bookmark_folders (name, position)
             VALUES (?1, (SELECT COALESCE(MAX(position) + 1, 0) FROM bookmark_folders))",
            [name],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_bookmark_folder(&self, id: i64, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE bookmark_folders SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    /// Deletes the folder and the bookmarks in it.
    pub fn delete_bookmark_folder(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM bookmark_folders WHERE id = ?1", [id])?;
        Ok(())
    }

    /// All bookmarks: top level first, then by folder, each in position order.
    pub fn bookmarks(&self) -> Result<Vec<Bookmark>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {BOOKMARK_COLUMNS} FROM bookmarks
             ORDER BY folder_id IS NOT NULL, folder_id, position, id"
        ))?;
        Ok(stmt
            .query_map([], bookmark_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Appends a bookmark to the end of `folder_id`.
    pub fn add_bookmark(
        &self,
        folder_id: Option<i64>,
        title: &str,
        url: &str,
        added_at: i64,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO bookmarks (folder_id, title, url, position, added_at)
             VALUES (?1, ?2, ?3,
                (SELECT COALESCE(MAX(position) + 1, 0) FROM bookmarks WHERE folder_id IS ?1), ?4)",
            params![folder_id, title, url, added_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Edit a bookmark. Moving it to another folder appends it there.
    pub fn update_bookmark(
        &self,
        id: i64,
        folder_id: Option<i64>,
        title: &str,
        url: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE bookmarks SET title = ?2, url = ?3,
                position = CASE WHEN folder_id IS ?4 THEN position ELSE
                    (SELECT COALESCE(MAX(position) + 1, 0) FROM bookmarks WHERE folder_id IS ?4) END,
                folder_id = ?4
             WHERE id = ?1",
            params![id, title, url, folder_id],
        )?;
        Ok(())
    }

    /// Move a bookmark to `index` (0-based, clamped) within `folder_id` (drag to reorder).
    pub fn move_bookmark(&self, id: i64, folder_id: Option<i64>, index: usize) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let mut ids: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM bookmarks WHERE folder_id IS ?1 AND id != ?2
                 ORDER BY position, id",
            )?;
            stmt.query_map(params![folder_id, id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        ids.insert(index.min(ids.len()), id);
        for (position, bookmark) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE bookmarks SET folder_id = ?2, position = ?3 WHERE id = ?1",
                params![bookmark, folder_id, position as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_bookmark(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM bookmarks WHERE id = ?1", [id])?;
        Ok(())
    }

    /// First bookmark with exactly this URL (drives the address-bar star).
    pub fn bookmark_by_url(&self, url: &str) -> Result<Option<Bookmark>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {BOOKMARK_COLUMNS} FROM bookmarks WHERE url = ?1 ORDER BY id LIMIT 1"
                ),
                [url],
                bookmark_row,
            )
            .optional()?)
    }

    /// Bookmarks whose title or URL contains `query` (case-insensitive ASCII).
    pub fn search_bookmarks(&self, query: &str, limit: usize) -> Result<Vec<Bookmark>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {BOOKMARK_COLUMNS} FROM bookmarks
             WHERE title LIKE ?1 ESCAPE '\\' OR url LIKE ?1 ESCAPE '\\'
             ORDER BY added_at DESC, id DESC LIMIT ?2"
        ))?;
        Ok(stmt
            .query_map(params![like_pattern(query), limit as i64], bookmark_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    // ---- history ---------------------------------------------------------

    /// Record a completed top-level visit. An empty `title` keeps the stored one.
    pub fn record_visit(&self, url: &str, title: &str, visited_at: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO history_urls (url, title, visit_count, last_visit) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(url) DO UPDATE SET
                visit_count = visit_count + 1,
                last_visit = MAX(last_visit, excluded.last_visit),
                title = CASE WHEN excluded.title = '' THEN title ELSE excluded.title END",
            params![url, title, visited_at],
        )?;
        tx.execute(
            "INSERT INTO visits (url_id, visited_at)
             VALUES ((SELECT id FROM history_urls WHERE url = ?1), ?2)",
            params![url, visited_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_history_title(&self, url: &str, title: &str) -> Result<()> {
        if !title.is_empty() {
            self.conn.execute(
                "UPDATE history_urls SET title = ?2 WHERE url = ?1",
                params![url, title],
            )?;
        }
        Ok(())
    }

    /// Visits newest first, optionally filtered by `query` (title/URL) and
    /// paged with `before_visit_id` (pass the last row's `visit_id`).
    pub fn history(
        &self,
        query: &str,
        before_visit_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<HistoryVisit>> {
        let mut stmt = self.conn.prepare(
            "SELECT v.id, u.url, u.title, v.visited_at
             FROM visits v JOIN history_urls u ON u.id = v.url_id
             WHERE (?1 = '%%' OR u.title LIKE ?1 ESCAPE '\\' OR u.url LIKE ?1 ESCAPE '\\')
               AND (?2 IS NULL OR (v.visited_at, v.id) <
                   (SELECT visited_at, id FROM visits WHERE id = ?2))
             ORDER BY v.visited_at DESC, v.id DESC LIMIT ?3",
        )?;
        Ok(stmt
            .query_map(
                params![like_pattern(query), before_visit_id, limit as i64],
                |row| {
                    Ok(HistoryVisit {
                        visit_id: row.get(0)?,
                        url: row.get(1)?,
                        title: row.get(2)?,
                        visited_at: row.get(3)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// URLs matching `query`, ranked by frecency (visit count decayed by age in days).
    pub fn suggest_history(
        &self,
        query: &str,
        now: i64,
        limit: usize,
    ) -> Result<Vec<HistorySuggestion>> {
        let mut stmt = self.conn.prepare(
            "SELECT url, title, visit_count, last_visit FROM history_urls
             WHERE ?1 = '%%' OR title LIKE ?1 ESCAPE '\\' OR url LIKE ?1 ESCAPE '\\'
             ORDER BY visit_count / (1.0 + MAX(?2 - last_visit, 0) / 86400.0) DESC, last_visit DESC
             LIMIT ?3",
        )?;
        Ok(stmt
            .query_map(params![like_pattern(query), now, limit as i64], |row| {
                Ok(HistorySuggestion {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    visit_count: row.get(2)?,
                    last_visit: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_visits(&self, visit_ids: &[i64]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for id in visit_ids {
            tx.execute("DELETE FROM visits WHERE id = ?1", [id])?;
        }
        Self::reconcile_history(&tx)?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }

    /// Remove one URL and all its visits (the address bar's ✕ on a history row).
    pub fn delete_history_url(&self, url: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM visits WHERE url_id IN (SELECT id FROM history_urls WHERE url = ?1)",
            [url],
        )?;
        Self::reconcile_history(&tx)?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }

    /// Delete visits at or after `since` (all history when `None`).
    pub fn clear_history(&self, since: Option<i64>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM visits WHERE ?1 IS NULL OR visited_at >= ?1",
            [since],
        )?;
        Self::reconcile_history(&tx)?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }

    fn reconcile_history(conn: &rusqlite::Connection) -> Result<()> {
        conn.execute_batch(
            "DELETE FROM history_urls WHERE id NOT IN (SELECT url_id FROM visits);
             UPDATE history_urls SET
                visit_count = (SELECT COUNT(*) FROM visits WHERE url_id = history_urls.id),
                last_visit = (SELECT MAX(visited_at) FROM visits WHERE url_id = history_urls.id);",
        )?;
        Ok(())
    }

    // ---- downloads -------------------------------------------------------

    pub fn add_download(&self, download: &NewDownload) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO downloads (url, path, mime, total_bytes, received_bytes, state, started_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            params![
                download.url,
                download.path,
                download.mime,
                download.total_bytes,
                DownloadState::InProgress.as_str(),
                download.started_at
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_download_progress(
        &self,
        id: i64,
        received_bytes: i64,
        total_bytes: Option<i64>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE downloads SET received_bytes = ?2, total_bytes = COALESCE(?3, total_bytes)
             WHERE id = ?1",
            params![id, received_bytes, total_bytes],
        )?;
        Ok(())
    }

    pub fn finish_download(&self, id: i64, state: DownloadState, finished_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE downloads SET state = ?2, finished_at = ?3 WHERE id = ?1",
            params![id, state.as_str(), finished_at],
        )?;
        Ok(())
    }

    /// Mark downloads left `InProgress` by a previous run as interrupted (call at startup).
    pub fn interrupt_stale_downloads(&self, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE downloads SET state = ?1, finished_at = ?2 WHERE state = ?3",
            params![
                DownloadState::Interrupted.as_str(),
                at,
                DownloadState::InProgress.as_str()
            ],
        )?;
        Ok(())
    }

    /// Newest first.
    pub fn downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM downloads ORDER BY id DESC LIMIT ?1"
        ))?;
        Ok(stmt
            .query_map([limit as i64], download_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn download(&self, id: i64) -> Result<Option<DownloadRecord>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {DOWNLOAD_COLUMNS} FROM downloads WHERE id = ?1"),
                [id],
                download_row,
            )
            .optional()?)
    }

    /// Removes the record only, never the file.
    pub fn delete_download(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Remove finished download records started at or after `since` (all when `None`).
    pub fn clear_downloads(&self, since: Option<i64>) -> Result<()> {
        self.conn.execute(
            "DELETE FROM downloads WHERE state != ?1 AND (?2 IS NULL OR started_at >= ?2)",
            params![DownloadState::InProgress.as_str(), since],
        )?;
        self.checkpoint();
        Ok(())
    }

    // ---- per-site settings -----------------------------------------------

    pub fn site_settings(&self, host: &str) -> Result<SiteSettings> {
        Ok(self
            .conn
            .query_row(
                "SELECT zoom, force_dark FROM site_settings WHERE host = ?1",
                [host],
                |row| {
                    Ok(SiteSettings {
                        zoom: row.get(0)?,
                        force_dark: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_site_zoom(&self, host: &str, zoom: f64) -> Result<()> {
        let settings = SiteSettings {
            zoom,
            ..self.site_settings(host)?
        };
        self.write_site_settings(host, settings)
    }

    pub fn set_site_force_dark(&self, host: &str, force_dark: bool) -> Result<()> {
        let settings = SiteSettings {
            force_dark,
            ..self.site_settings(host)?
        };
        self.write_site_settings(host, settings)
    }

    fn write_site_settings(&self, host: &str, settings: SiteSettings) -> Result<()> {
        if settings == SiteSettings::default() {
            self.conn
                .execute("DELETE FROM site_settings WHERE host = ?1", [host])?;
        } else {
            self.conn.execute(
                "INSERT INTO site_settings (host, zoom, force_dark) VALUES (?1, ?2, ?3)
                 ON CONFLICT(host) DO UPDATE SET zoom = excluded.zoom, force_dark = excluded.force_dark",
                params![host, settings.zoom, settings.force_dark],
            )?;
        }
        Ok(())
    }

    /// Hosts with force-dark on (loaded once for request-time hooks).
    pub fn force_dark_hosts(&self) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT host FROM site_settings WHERE force_dark = 1")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // ---- per-site permissions --------------------------------------------

    /// `Some(allow)` if remembered, `None` = ask.
    pub fn site_permission(&self, host: &str, kind: &str) -> Result<Option<bool>> {
        Ok(self
            .conn
            .query_row(
                "SELECT allow FROM site_permissions WHERE host = ?1 AND kind = ?2",
                [host, kind],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// `None` forgets the decision (back to ask).
    pub fn set_site_permission(&self, host: &str, kind: &str, allow: Option<bool>) -> Result<()> {
        match allow {
            Some(allow) => self.conn.execute(
                "INSERT INTO site_permissions (host, kind, allow) VALUES (?1, ?2, ?3)
                 ON CONFLICT(host, kind) DO UPDATE SET allow = excluded.allow",
                params![host, kind, allow],
            )?,
            None => self.conn.execute(
                "DELETE FROM site_permissions WHERE host = ?1 AND kind = ?2",
                [host, kind],
            )?,
        };
        Ok(())
    }

    /// All remembered decisions (loaded once for request-time hooks).
    pub fn site_permissions(&self) -> Result<Vec<SitePermission>> {
        let mut stmt = self
            .conn
            .prepare("SELECT host, kind, allow FROM site_permissions ORDER BY host, kind")?;
        Ok(stmt
            .query_map([], |row| {
                Ok(SitePermission {
                    host: row.get(0)?,
                    kind: row.get(1)?,
                    allow: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Raw bytes of the database and its write-ahead log.
    fn raw_bytes(path: &std::path::Path) -> Vec<u8> {
        let mut bytes = std::fs::read(path).unwrap_or_default();
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        bytes.extend(std::fs::read(std::path::PathBuf::from(wal)).unwrap_or_default());
        bytes
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    #[test]
    fn cleared_history_is_gone_from_the_database_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manul.db");
        let store = SessionStore::open(&path).unwrap();
        let marker = "https://secure-delete-marker-7d41.example/page";
        store
            .record_visit(marker, "Marker title 7d41", 1_000)
            .unwrap();
        assert!(
            contains(&raw_bytes(&path), "secure-delete-marker-7d41"),
            "the marker must be on disk before the clear"
        );
        store.clear_history(None).unwrap();
        let after = raw_bytes(&path);
        assert!(!contains(&after, "secure-delete-marker-7d41"));
        assert!(!contains(&after, "Marker title 7d41"));
    }

    #[test]
    fn deleted_visit_urls_are_gone_from_the_database_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manul.db");
        let store = SessionStore::open(&path).unwrap();
        let marker = "https://secure-delete-visit-9e2c.example/page";
        store
            .record_visit(marker, "Visit marker 9e2c", 1_000)
            .unwrap();
        assert!(contains(&raw_bytes(&path), "secure-delete-visit-9e2c"));
        let visit_id = store.history("", None, 1).unwrap()[0].visit_id;
        store.delete_visits(&[visit_id]).unwrap();
        let after = raw_bytes(&path);
        assert!(!contains(&after, "secure-delete-visit-9e2c"));
        assert!(!contains(&after, "Visit marker 9e2c"));
    }

    fn store() -> SessionStore {
        SessionStore::open_in_memory().unwrap()
    }

    #[test]
    fn history_orders_and_pages_by_visit_time_then_id() {
        let store = SessionStore::open_in_memory().unwrap();
        for (url, at) in [
            ("https://a.test", 30),
            ("https://b.test", 20),
            ("https://c.test", 30),
        ] {
            store.record_visit(url, "", at).unwrap();
        }
        let first = store.history("", None, 1).unwrap();
        assert_eq!(first[0].url, "https://c.test");
        let rest = store.history("", Some(first[0].visit_id), 2).unwrap();
        assert_eq!(
            rest.iter()
                .map(|visit| visit.url.as_str())
                .collect::<Vec<_>>(),
            ["https://a.test", "https://b.test"]
        );
    }

    #[test]
    fn bookmarks_crud_reorder_and_folder_cascade() {
        let store = store();
        let folder = store.add_bookmark_folder("Research").unwrap();
        let a = store
            .add_bookmark(Some(folder), "A", "https://a.test/", 1)
            .unwrap();
        let b = store
            .add_bookmark(Some(folder), "B", "https://b.test/", 2)
            .unwrap();
        let top = store
            .add_bookmark(None, "Top", "https://top.test/", 3)
            .unwrap();

        store.move_bookmark(b, Some(folder), 0).unwrap();
        let order: Vec<_> = store.bookmarks().unwrap().iter().map(|b| b.id).collect();
        assert_eq!(order, [top, b, a]);

        store
            .update_bookmark(top, Some(folder), "Top2", "https://top.test/")
            .unwrap();
        let moved = store.bookmark_by_url("https://top.test/").unwrap().unwrap();
        assert_eq!(
            (moved.folder_id, moved.title.as_str(), moved.position),
            (Some(folder), "Top2", 2)
        );
        assert_eq!(store.search_bookmarks("B.TEST", 10).unwrap().len(), 1);
        assert_eq!(store.search_bookmarks("100%", 10).unwrap().len(), 0);

        store.delete_bookmark_folder(folder).unwrap();
        assert!(store.bookmarks().unwrap().is_empty());
        assert!(store.bookmark_folders().unwrap().is_empty());
    }

    #[test]
    fn history_visits_search_suggest_and_delete() {
        let store = store();
        store
            .record_visit("https://rust-lang.org/", "Rust", 100)
            .unwrap();
        store
            .record_visit("https://rust-lang.org/", "", 200)
            .unwrap();
        store
            .record_visit("https://example.org/", "Example", 300)
            .unwrap();
        store
            .update_history_title("https://example.org/", "Example Domain")
            .unwrap();

        let all = store.history("", None, 10).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].title, "Example Domain");
        assert_eq!(all[1].title, "Rust");
        let page = store.history("", Some(all[0].visit_id), 1).unwrap();
        assert_eq!(page[0].visit_id, all[1].visit_id);
        assert_eq!(store.history("rust", None, 10).unwrap().len(), 2);

        let suggestions = store.suggest_history("", 300, 10).unwrap();
        assert_eq!(suggestions[0].url, "https://rust-lang.org/");
        assert_eq!(suggestions[0].visit_count, 2);

        store.delete_visits(&[all[1].visit_id]).unwrap();
        let rust = store.suggest_history("rust", 300, 10).unwrap();
        assert_eq!((rust[0].visit_count, rust[0].last_visit), (1, 100));

        store.clear_history(Some(250)).unwrap();
        assert!(
            store
                .suggest_history("example", 300, 10)
                .unwrap()
                .is_empty()
        );
        store.clear_history(None).unwrap();
        assert!(store.history("", None, 10).unwrap().is_empty());
    }

    #[test]
    fn downloads_lifecycle() {
        let store = store();
        let id = store
            .add_download(&NewDownload {
                url: "https://a.test/f.zip".into(),
                path: "C:\\Downloads\\f.zip".into(),
                mime: "application/zip".into(),
                total_bytes: None,
                started_at: 10,
            })
            .unwrap();
        store.update_download_progress(id, 50, Some(100)).unwrap();
        let record = store.download(id).unwrap().unwrap();
        assert_eq!((record.received_bytes, record.total_bytes), (50, Some(100)));
        assert_eq!(record.state, DownloadState::InProgress);

        store.clear_downloads(None).unwrap();
        assert_eq!(store.downloads(10).unwrap().len(), 1, "in-progress kept");
        store.interrupt_stale_downloads(20).unwrap();
        assert_eq!(
            store.download(id).unwrap().unwrap().state,
            DownloadState::Interrupted
        );
        store
            .finish_download(id, DownloadState::Completed, 30)
            .unwrap();
        store.clear_downloads(None).unwrap();
        assert!(store.downloads(10).unwrap().is_empty());
    }

    #[test]
    fn site_settings_and_permissions() {
        let store = store();
        assert_eq!(
            store.site_settings("a.test").unwrap(),
            SiteSettings::default()
        );
        store.set_site_zoom("a.test", 1.25).unwrap();
        store.set_site_force_dark("a.test", true).unwrap();
        assert_eq!(
            store.site_settings("a.test").unwrap(),
            SiteSettings {
                zoom: 1.25,
                force_dark: true
            }
        );
        assert!(store.force_dark_hosts().unwrap().contains("a.test"));
        store.set_site_zoom("a.test", 1.0).unwrap();
        store.set_site_force_dark("a.test", false).unwrap();
        assert!(store.force_dark_hosts().unwrap().is_empty());

        assert_eq!(store.site_permission("a.test", "camera").unwrap(), None);
        store
            .set_site_permission("a.test", "camera", Some(false))
            .unwrap();
        assert_eq!(
            store.site_permission("a.test", "camera").unwrap(),
            Some(false)
        );
        assert_eq!(store.site_permissions().unwrap().len(), 1);
        store.set_site_permission("a.test", "camera", None).unwrap();
        assert!(store.site_permissions().unwrap().is_empty());
    }

    #[test]
    fn migrates_v2_database_to_v3() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manul.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE session (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
                 CREATE TABLE closed_tabs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
                 CREATE TABLE site_shields (host TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
                 CREATE TABLE shields_prefs (id INTEGER PRIMARY KEY CHECK (id = 1),
                    block_ads_trackers INTEGER NOT NULL, upgrade_https INTEGER NOT NULL,
                    strip_tracking_params INTEGER NOT NULL, hide_ad_boxes INTEGER NOT NULL);
                 INSERT INTO shields_prefs VALUES (1, 1, 1, 1, 1);
                 CREATE TABLE shields_stats (id INTEGER PRIMARY KEY CHECK (id = 1), blocked INTEGER NOT NULL);
                 INSERT INTO shields_stats VALUES (1, 7);
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.blocked_requests().unwrap(), 7);
        store.record_visit("https://a.test/", "A", 1).unwrap();
        drop(store);
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.history("", None, 10).unwrap().len(), 1);
    }

    #[test]
    fn migrates_v3_database_to_v4_keeping_m3_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manul.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store.record_visit("https://a.test/", "A", 1).unwrap();
            store.set_site_zoom("a.test", 1.5).unwrap();
            drop(store);
            // Roll the file back to a v3 database.
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "DROP TABLE containers; DROP TABLE prefs; DROP TABLE site_privacy;
                 DROP TABLE credentials; DROP TABLE never_save; DROP TABLE user_scripts;
                 DROP TABLE stats_hourly; DROP TABLE blocked_domains; DROP TABLE favicons;
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.history("", None, 10).unwrap().len(), 1);
        assert_eq!(store.site_settings("a.test").unwrap().zoom, 1.5);
        assert!(store.containers().unwrap().is_empty());
        assert_eq!(
            store.privacy_prefs().unwrap(),
            crate::PrivacyPrefs::default()
        );
        let version: u32 = store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 10);
    }
}
