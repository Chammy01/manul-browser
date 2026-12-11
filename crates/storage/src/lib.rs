//! Manul persistent storage (SQLite). M1: session restore + recently closed tabs.
//! M2: Shields prefs/stats. M3 (`data.rs`): bookmarks, history, downloads,
//! per-site settings and permissions. M4 (`privacy.rs`): containers, privacy
//! prefs. M5 (`power.rs`): credentials, never-save, user scripts.
//! M6: Shields statistics (`stats.rs`, schema v7) and settings (`settings.rs`).
//!
//! CONTRACT: the public types and method signatures are frozen (M3 included).
//! Timestamps are Unix seconds supplied by the caller.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, StorageError>;

/// Brand palette colors a tab group may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupColor {
    Primary,  // #2D5B8A
    Teal,     // #34C7B6
    Blue,     // #7CB7FF
    Lavender, // #BDA0FF
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub id: u32,
    pub name: String,
    pub color: GroupColor,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabRecord {
    pub url: String,
    pub title: String,
    pub group_id: Option<u32>,
    /// M4: container id (`None` = default container). Absent in M1-M3 data.
    #[serde(default)]
    pub container: Option<u32>,
    /// M8: pinned tabs form a prefix of `Session::tabs` (see
    /// `Session::normalize_pins`). Absent (= false) in M1-M7 data.
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Session {
    pub tabs: Vec<TabRecord>,
    pub groups: Vec<GroupRecord>,
    /// Index into `tabs` of the active tab.
    pub active: usize,
}

impl Session {
    /// M8: move pinned tabs to the front (stable), keep `active` on the same
    /// tab, and ungroup pinned tabs. Returns whether anything changed.
    pub fn normalize_pins(&mut self) -> bool {
        let mut changed = false;
        for tab in self.tabs.iter_mut().filter(|tab| tab.pinned) {
            changed |= tab.group_id.take().is_some();
        }
        let active = self.active.min(self.tabs.len().saturating_sub(1));
        let mut order: Vec<usize> = (0..self.tabs.len()).collect();
        order.sort_by_key(|&index| !self.tabs[index].pinned);
        if order
            .iter()
            .enumerate()
            .any(|(position, &index)| position != index)
        {
            changed = true;
            let mut tabs: Vec<Option<TabRecord>> = self.tabs.drain(..).map(Some).collect();
            self.tabs = order
                .iter()
                .map(|&index| tabs[index].take().expect("each index taken once"))
                .collect();
            self.active = order.iter().position(|&index| index == active).unwrap_or(0);
        }
        changed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldsPrefs {
    pub block_ads_trackers: bool,
    pub upgrade_https: bool,
    pub strip_tracking_params: bool,
    pub hide_ad_boxes: bool,
}

impl Default for ShieldsPrefs {
    fn default() -> Self {
        Self {
            block_ads_trackers: true,
            upgrade_https: true,
            strip_tracking_params: true,
            hide_ad_boxes: true,
        }
    }
}

mod data;
pub use data::{
    Bookmark, BookmarkFolder, DownloadRecord, DownloadState, HistorySuggestion, HistoryVisit,
    NewDownload, SitePermission, SiteSettings,
};
mod privacy;
pub use privacy::{Container, PrivacyPrefs};
mod power;
pub use power::{
    Credential, NewCredential, SaveOutcome, ScriptKind, UserScriptRecord, VaultMeta,
    VaultMigrationError,
};
pub use searches::{RECENT_SEARCH_LIMIT, RecentSearch};
mod stats;
pub use stats::{
    DOMAIN_RETENTION_DAYS, DomainCount, StatsBucket, StatsDelta, StatsRange, StatsSummary,
    StatsTally,
};
mod settings;
pub use settings::{
    READER_FONT_STEP_MAX, ReaderFont, ReaderPrefs, ReaderTheme, ReaderWidth, SearchEngine,
    Settings, Startup, ThemeId, UpdateNotice,
};
mod favicons;
mod searches;
pub use favicons::FAVICON_MAX_BYTES;
mod import;
pub use import::{
    IMPORT_MAX_BYTES, IMPORT_TITLE_MAX_CHARS, ImportSummary, ImportedBookmark, NotAnExport,
    parse_bookmarks_html,
};

mod url_rewrite;

const SCHEMA_VERSION: u32 = 10;
const CLOSED_TAB_LIMIT: u32 = 25;

/// SQLite-backed store. One file per profile (e.g. `<data_dir>/manul.db`).
pub struct SessionStore {
    conn: Connection,
}

impl SessionStore {
    /// Open (creating + migrating if needed) the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::migrate(conn)
    }

    /// Fold the write-ahead log into the database and truncate it, so rows
    /// deleted by a "clear" do not linger in the `-wal` file. Best effort:
    /// the delete itself already succeeded, so a busy checkpoint (column 0
    /// of the result row) is logged, never propagated as a failure.
    pub(crate) fn checkpoint(&self) {
        match self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                row.get::<_, i64>(0)
            }) {
            Ok(0) => {}
            Ok(busy) => eprintln!(
                "Manul storage: WAL checkpoint still busy ({busy} frames); \
                 deleted rows may linger in the -wal file until the next checkpoint"
            ),
            Err(error) => eprintln!("Manul storage: WAL checkpoint failed: {error}"),
        }
    }

    /// In-memory store, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::migrate(Connection::open_in_memory()?)
    }

    fn migrate(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        // v0.1.9: deleted rows are overwritten with zeros, not just unlinked.
        conn.pragma_update(None, "secure_delete", true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
                Some(format!(
                    "unsupported Manul database schema version {version}"
                )),
            )
            .into());
        }
        if version < 1 {
            tx.execute_batch(
                "CREATE TABLE session (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    data TEXT NOT NULL
                );
                CREATE TABLE closed_tabs (
                    id INTEGER PRIMARY KEY,
                    data TEXT NOT NULL
                );",
            )?;
        }
        if version < 2 {
            tx.execute_batch(
                "CREATE TABLE site_shields (
                    host TEXT PRIMARY KEY, enabled INTEGER NOT NULL
                );
                CREATE TABLE shields_prefs (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    block_ads_trackers INTEGER NOT NULL,
                    upgrade_https INTEGER NOT NULL,
                    strip_tracking_params INTEGER NOT NULL,
                    hide_ad_boxes INTEGER NOT NULL
                );
                INSERT INTO shields_prefs VALUES (1, 1, 1, 1, 1);
                CREATE TABLE shields_stats (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    blocked INTEGER NOT NULL
                );
                INSERT INTO shields_stats VALUES (1, 0);",
            )?;
        }
        if version < 3 {
            tx.execute_batch(data::SCHEMA_V3)?;
        }
        if version < 4 {
            tx.execute_batch(privacy::SCHEMA_V4)?;
        }
        if version < 5 {
            tx.execute_batch(power::SCHEMA_V5)?;
        }
        if version < 6 {
            url_rewrite::run(&tx)?;
        }
        if version < 7 {
            tx.execute_batch(stats::SCHEMA_V7)?;
        }
        if version < 8 {
            tx.execute_batch(favicons::SCHEMA_V8)?;
        }
        if version < 9 {
            power::migrate_v9(&tx)?;
        }
        if version < 10 {
            searches::migrate_v10(&tx)?;
        }
        if version < SCHEMA_VERSION {
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    pub fn site_shields(&self, host: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT enabled FROM site_shields WHERE host = ?1",
                [host],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    /// Load only exceptions for request-time lookups without SQLite calls.
    pub fn shields_disabled_hosts(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT host FROM site_shields WHERE enabled = 0")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_site_shields(&self, host: &str, enabled: bool) -> Result<()> {
        if enabled {
            self.conn
                .execute("DELETE FROM site_shields WHERE host = ?1", [host])?;
        } else {
            self.conn.execute(
                "INSERT INTO site_shields (host, enabled) VALUES (?1, 0)
                 ON CONFLICT(host) DO UPDATE SET enabled = 0",
                [host],
            )?;
        }
        Ok(())
    }

    pub fn shields_prefs(&self) -> Result<ShieldsPrefs> {
        Ok(self.conn.query_row(
            "SELECT block_ads_trackers, upgrade_https, strip_tracking_params, hide_ad_boxes
             FROM shields_prefs WHERE id = 1",
            [],
            |row| {
                Ok(ShieldsPrefs {
                    block_ads_trackers: row.get(0)?,
                    upgrade_https: row.get(1)?,
                    strip_tracking_params: row.get(2)?,
                    hide_ad_boxes: row.get(3)?,
                })
            },
        )?)
    }

    pub fn set_shields_prefs(&self, prefs: ShieldsPrefs) -> Result<()> {
        self.conn.execute(
            "UPDATE shields_prefs SET block_ads_trackers = ?1, upgrade_https = ?2,
             strip_tracking_params = ?3, hide_ad_boxes = ?4 WHERE id = 1",
            [
                prefs.block_ads_trackers,
                prefs.upgrade_https,
                prefs.strip_tracking_params,
                prefs.hide_ad_boxes,
            ],
        )?;
        Ok(())
    }

    pub fn blocked_requests(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT blocked FROM shields_stats WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn add_blocked_requests(&self, count: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE shields_stats SET blocked = blocked + ?1 WHERE id = 1",
            [count],
        )?;
        Ok(())
    }

    /// Replace the saved session atomically.
    pub fn save(&self, session: &Session) -> Result<()> {
        let data = serde_json::to_string(session)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO session (id, data) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            [data],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Last saved session, or `None` if nothing was saved yet.
    pub fn load(&self) -> Result<Option<Session>> {
        let data: Option<String> = self
            .conn
            .query_row("SELECT data FROM session WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        data.map(|data| serde_json::from_str(&data))
            .transpose()
            .map_err(Into::into)
    }

    /// Remember a closed tab (most recent first, capped at 25).
    pub fn push_closed_tab(&self, tab: &TabRecord) -> Result<()> {
        let data = serde_json::to_string(tab)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("INSERT INTO closed_tabs (data) VALUES (?1)", [data])?;
        tx.execute(
            "DELETE FROM closed_tabs WHERE id IN (
                SELECT id FROM closed_tabs ORDER BY id DESC LIMIT -1 OFFSET ?1
            )",
            [CLOSED_TAB_LIMIT],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Pop the most recently closed tab (Ctrl+Shift+T).
    pub fn pop_closed_tab(&self) -> Result<Option<TabRecord>> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let data: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, data FROM closed_tabs ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let tab = if let Some((id, data)) = data {
            let tab = serde_json::from_str(&data)?;
            tx.execute("DELETE FROM closed_tabs WHERE id = ?1", [id])?;
            Some(tab)
        } else {
            None
        };
        tx.commit()?;
        Ok(tab)
    }

    /// Clear every recently closed tab (they hold URLs). The rows carry no
    /// timestamp, so `since` cannot be honoured here: privacy-conservative
    /// callers clear all of them whenever history is cleared.
    pub fn clear_closed_tabs(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM closed_tabs", [])?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }
}

/// Fold a database's WAL into its main file and truncate the WAL (`TRUNCATE`
/// checkpoint). Does nothing if `path` does not exist; errors if the database
/// is busy. Used by the profile migration before moving files.
pub fn checkpoint_truncate(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            Some("WAL checkpoint blocked by another connection".into()),
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod pin_tests {
    use super::{Session, TabRecord};

    fn tab(url: &str, pinned: bool) -> TabRecord {
        TabRecord {
            url: url.into(),
            title: url.into(),
            group_id: Some(1),
            container: None,
            pinned,
        }
    }

    #[test]
    fn m7_session_json_loads_unpinned() {
        let json = r#"{"tabs":[{"url":"https://a.test","title":"A","group_id":null,"container":null}],"groups":[],"active":0}"#;
        let session: Session = serde_json::from_str(json).unwrap();
        assert!(!session.tabs[0].pinned);
        let round: Session =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        assert_eq!(round, session);
    }

    #[test]
    fn normalize_pins_moves_pinned_first_and_keeps_active() {
        let mut session = Session {
            tabs: vec![
                tab("a", false),
                tab("b", true),
                tab("c", false),
                tab("d", true),
            ],
            groups: Vec::new(),
            active: 2,
        };
        assert!(session.normalize_pins());
        let urls: Vec<_> = session.tabs.iter().map(|tab| tab.url.as_str()).collect();
        assert_eq!(urls, ["b", "d", "a", "c"]);
        assert_eq!(session.tabs[session.active].url, "c");
        assert!(
            session
                .tabs
                .iter()
                .filter(|tab| tab.pinned)
                .all(|tab| tab.group_id.is_none())
        );
        assert!(!session.normalize_pins());
    }
}
