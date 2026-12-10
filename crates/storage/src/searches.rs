//! v0.1.10 recent searches: what you typed into the address bar and searched.
//!
//! Local only. The app never records in a private window or when the
//! "Remember searches" setting is off, and Clear browsing data removes these
//! rows with the history (`secure_delete` + WAL truncate, see `checkpoint`).

use rusqlite::{Transaction, params};

use crate::{Result, SessionStore, data::like_pattern};

/// Oldest searches beyond this many are dropped on every record.
pub const RECENT_SEARCH_LIMIT: usize = 100;

pub(crate) fn migrate_v10(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS recent_searches (
            id INTEGER PRIMARY KEY,
            query TEXT NOT NULL UNIQUE COLLATE NOCASE,
            last_at INTEGER NOT NULL,
            times INTEGER NOT NULL DEFAULT 1
        );
        CREATE INDEX IF NOT EXISTS recent_searches_last ON recent_searches (last_at DESC);",
    )
}

/// One remembered search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentSearch {
    pub id: i64,
    pub query: String,
    pub last_at: i64,
    pub times: i64,
}

impl SessionStore {
    /// Remember (or bump) a search. Blank queries are ignored.
    pub fn record_search(&self, query: &str, now: i64) -> Result<()> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 300 {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO recent_searches (query, last_at) VALUES (?1, ?2)
             ON CONFLICT(query) DO UPDATE SET last_at = ?2, times = times + 1",
            params![query, now],
        )?;
        tx.execute(
            "DELETE FROM recent_searches WHERE id NOT IN
             (SELECT id FROM recent_searches ORDER BY last_at DESC, id DESC LIMIT ?1)",
            [RECENT_SEARCH_LIMIT as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Searches containing `prefix` (all when empty), newest first.
    pub fn recent_searches(&self, prefix: &str, limit: usize) -> Result<Vec<RecentSearch>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, query, last_at, times FROM recent_searches
             WHERE ?1 = '%%' OR query LIKE ?1 ESCAPE '\\'
             ORDER BY last_at DESC, id DESC LIMIT ?2",
        )?;
        Ok(stmt
            .query_map(params![like_pattern(prefix), limit as i64], |row| {
                Ok(RecentSearch {
                    id: row.get(0)?,
                    query: row.get(1)?,
                    last_at: row.get(2)?,
                    times: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_recent_search(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM recent_searches WHERE id = ?1", [id])?;
        self.checkpoint();
        Ok(())
    }

    /// Delete searches at or after `since` (all when `None`).
    pub fn clear_recent_searches(&self, since: Option<i64>) -> Result<()> {
        self.conn.execute(
            "DELETE FROM recent_searches WHERE ?1 IS NULL OR last_at >= ?1",
            [since],
        )?;
        self.checkpoint();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_bumps_and_orders_newest_first() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_search("rust lifetimes", 10).unwrap();
        store.record_search("solar mini 4", 20).unwrap();
        store.record_search("RUST lifetimes", 30).unwrap();
        let all = store.recent_searches("", 10).unwrap();
        assert_eq!(all.len(), 2, "same query, any case, is one row");
        assert_eq!(all[0].times, 2);
        assert_eq!(all[0].last_at, 30);
        assert_eq!(all[1].query, "solar mini 4");
        assert_eq!(store.recent_searches("sol", 10).unwrap().len(), 1);
        assert!(store.recent_searches("zzz", 10).unwrap().is_empty());
    }

    #[test]
    fn blank_and_oversized_queries_are_ignored() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_search("   ", 1).unwrap();
        store.record_search(&"x".repeat(301), 1).unwrap();
        assert!(store.recent_searches("", 10).unwrap().is_empty());
    }

    #[test]
    fn keeps_only_the_newest_hundred() {
        let store = SessionStore::open_in_memory().unwrap();
        for index in 0..110 {
            store.record_search(&format!("q{index}"), index).unwrap();
        }
        let all = store.recent_searches("", 500).unwrap();
        assert_eq!(all.len(), RECENT_SEARCH_LIMIT);
        assert_eq!(all[0].query, "q109");
        assert_eq!(all.last().unwrap().query, "q10");
    }

    #[test]
    fn delete_and_clear_remove_rows_for_good() {
        let store = SessionStore::open_in_memory().unwrap();
        store.record_search("old", 5).unwrap();
        store.record_search("new", 50).unwrap();
        let old = store.recent_searches("old", 1).unwrap()[0].id;
        store.delete_recent_search(old).unwrap();
        assert_eq!(store.recent_searches("", 10).unwrap().len(), 1);
        store.record_search("older", 1).unwrap();
        store.clear_recent_searches(Some(40)).unwrap();
        let left = store.recent_searches("", 10).unwrap();
        assert_eq!(left.len(), 1, "only the range was cleared");
        assert_eq!(left[0].query, "older");
        store.clear_recent_searches(None).unwrap();
        assert!(store.recent_searches("", 10).unwrap().is_empty());
    }

    #[test]
    fn a_cleared_search_leaves_no_trace_in_the_database_file() {
        let dir = std::env::temp_dir().join(format!("manul-searches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("manul.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store.record_search("zxqmarkerzxq secret", 1).unwrap();
            store.clear_recent_searches(None).unwrap();
        }
        for name in ["manul.db", "manul.db-wal"] {
            if let Ok(bytes) = std::fs::read(dir.join(name)) {
                assert!(
                    !bytes.windows(9).any(|window| window == b"zxqmarker"),
                    "{name} still holds the search"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
