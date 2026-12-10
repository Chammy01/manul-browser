//! M7 (W1): favicon store for the tab strip, palette and manul:// pages.
//!
//! CONTRACT (frozen for M7): `SCHEMA_V8`, `FAVICON_MAX_BYTES` and the
//! `SessionStore` methods below. Rows hold the app's own re-encoded PNG
//! (native size, at most 64x64; never the site's raw bytes), keyed by
//! lowercased host. Private
//! windows never call these (their favicons stay in memory). The table
//! reveals browsing history: it is cleared with history and pruned to hosts
//! still in history or bookmarks.

use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};

use crate::{Result, SessionStore};

pub(crate) const SCHEMA_V8: &str = "
CREATE TABLE favicons (
    host TEXT PRIMARY KEY,
    png BLOB NOT NULL,
    updated INTEGER NOT NULL
);
";

const TILE: &str = "tile:";
const ATTEMPT: &str = "tile-attempt:";

/// Largest sanitized PNG the store accepts.
pub const FAVICON_MAX_BYTES: usize = 32 * 1024;

impl SessionStore {
    /// The stored favicon PNG for `host`.
    pub fn favicon(&self, host: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT png FROM favicons WHERE host = ?1",
                [host.to_ascii_lowercase()],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Stored favicons for `hosts` (missing hosts are left out).
    pub fn favicons(&self, hosts: &[String]) -> Result<HashMap<String, Vec<u8>>> {
        let mut found = HashMap::new();
        for host in hosts {
            if let Some(png) = self.favicon(host)? {
                found.insert(host.to_ascii_lowercase(), png);
            }
        }
        Ok(found)
    }

    /// Store (or replace) `host`'s favicon. Empty or oversized blobs are ignored.
    pub fn set_favicon(&self, host: &str, png: &[u8], now: i64) -> Result<()> {
        if host.is_empty() || png.is_empty() || png.len() > FAVICON_MAX_BYTES {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO favicons (host, png, updated) VALUES (?1, ?2, ?3)
             ON CONFLICT(host) DO UPDATE SET png = excluded.png, updated = excluded.updated",
            params![host.to_ascii_lowercase(), png, now],
        )?;
        Ok(())
    }

    pub fn tile_icon(&self, host: &str) -> Result<Option<Vec<u8>>> {
        self.favicon(&format!("{TILE}{host}"))
    }

    pub fn claim_tile_icon(&self, site: &str, now_ms: i64) -> Result<bool> {
        const MONTH_MS: i64 = 30 * 24 * 60 * 60 * 1000;
        Ok(self.conn.execute(
            "INSERT INTO favicons (host, png, updated) VALUES (?1, X'', ?2)
             ON CONFLICT(host) DO UPDATE SET updated = excluded.updated
             WHERE favicons.updated <= ?3",
            params![format!("{ATTEMPT}{site}"), now_ms, now_ms - MONTH_MS],
        )? != 0)
    }

    pub fn set_tile_icon(&self, host: &str, site: &str, png: &[u8], claim: i64) -> Result<bool> {
        if png.is_empty() || png.len() > FAVICON_MAX_BYTES {
            return Ok(false);
        }
        Ok(self.conn.execute(
            "INSERT INTO favicons (host, png, updated)
             SELECT ?1, ?2, ?3 WHERE EXISTS
                 (SELECT 1 FROM favicons WHERE host = ?4 AND updated = ?3)
             ON CONFLICT(host) DO UPDATE SET png = excluded.png, updated = excluded.updated",
            params![
                format!("{TILE}{host}"),
                png,
                claim,
                format!("{ATTEMPT}{site}")
            ],
        )? != 0)
    }

    pub fn clear_favicons(&self) -> Result<()> {
        self.conn.execute("DELETE FROM favicons", [])?;
        self.checkpoint();
        Ok(())
    }

    /// Delete favicons whose host is in neither history nor bookmarks.
    /// Returns the number of rows deleted.
    pub fn prune_favicons(&self) -> Result<usize> {
        let transaction = self.conn.unchecked_transaction()?;
        let retained = self.referenced_favicon_hosts()?;
        let retained_sites: HashSet<_> = retained
            .iter()
            .filter_map(|host| psl::domain_str(host))
            .collect();
        let removed = {
            let mut select = transaction.prepare("SELECT host FROM favicons")?;
            let mut delete = transaction.prepare("DELETE FROM favicons WHERE host = ?1")?;
            let hosts = select
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut removed = 0;
            for host in hosts {
                let keep = if let Some(site) = host.strip_prefix(ATTEMPT) {
                    retained_sites.contains(site)
                } else {
                    retained.contains(host.strip_prefix(TILE).unwrap_or(&host))
                };
                if !keep {
                    removed += delete.execute([host])?;
                }
            }
            removed
        };
        transaction.commit()?;
        Ok(removed)
    }

    /// Hosts whose icons are eligible to survive a partial history clear.
    pub fn referenced_favicon_hosts(&self) -> Result<HashSet<String>> {
        let mut statement = self
            .conn
            .prepare("SELECT url FROM history_urls UNION SELECT url FROM bookmarks")?;
        let urls = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut hosts = HashSet::new();
        for url in urls {
            if let Some(host) = favicon_host(&url?) {
                hosts.insert(host);
            }
        }
        Ok(hosts)
    }
}

fn favicon_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = if authority.starts_with('[') {
        &authority[..=authority.find(']')?]
    } else {
        authority.split(':').next()?
    };
    let host = host.trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_claim_is_site_wide_and_cleared_with_history() {
        let store = SessionStore::open_in_memory().unwrap();
        let month = 30 * 24 * 60 * 60 * 1000;
        let site = "example.com";
        let host = "www.example.com";
        assert!(store.claim_tile_icon(site, 1).unwrap());
        assert!(!store.claim_tile_icon(site, month).unwrap());
        assert!(store.claim_tile_icon(site, month + 1).unwrap());
        assert!(!store.set_tile_icon(host, site, b"stale", 1).unwrap());
        assert!(
            store
                .set_tile_icon(host, site, b"large", month + 1)
                .unwrap()
        );
        store.set_favicon(host, b"small", 2).unwrap();
        assert_eq!(store.favicon(host).unwrap().as_deref(), Some(&b"small"[..]));
        assert_eq!(
            store.tile_icon(host).unwrap().as_deref(),
            Some(&b"large"[..])
        );
        assert_eq!(store.prune_favicons().unwrap(), 3);
        assert!(
            !store
                .set_tile_icon(host, site, b"stale", month + 1)
                .unwrap()
        );
    }

    #[test]
    fn favicons_round_trip_and_clear() {
        let store = SessionStore::open_in_memory().unwrap();
        store.set_favicon("Example.com", b"png-1", 1).unwrap();
        store.set_favicon("example.com", b"png-2", 2).unwrap();
        store.set_favicon("empty.test", b"", 3).unwrap();
        // A 64x64 RGBA PNG can exceed the previous 16 KiB limit.
        let large_icon = vec![0; 17 * 1024];
        store.set_favicon("large.test", &large_icon, 4).unwrap();
        assert_eq!(store.favicon("large.test").unwrap(), Some(large_icon));
        store
            .set_favicon("big.test", &vec![0; FAVICON_MAX_BYTES + 1], 4)
            .unwrap();
        assert_eq!(
            store.favicon("EXAMPLE.com").unwrap(),
            Some(b"png-2".to_vec())
        );
        let found = store
            .favicons(&["example.com".into(), "empty.test".into(), "big.test".into()])
            .unwrap();
        assert_eq!(found.len(), 1);
        store.clear_favicons().unwrap();
        assert_eq!(store.favicon("example.com").unwrap(), None);
    }

    #[test]
    fn prune_keeps_exact_history_and_bookmark_hosts() {
        let store = SessionStore::open_in_memory().unwrap();
        store
            .record_visit("HTTPS://History.test.:443/path", "History", 1)
            .unwrap();
        store
            .add_bookmark(None, "Bookmark", "https://u:p@[::1]:8080/?a=b", 1)
            .unwrap();
        for host in ["history.test", "[::1]", "sub.history.test", "orphan.test"] {
            store.set_favicon(host, b"png", 1).unwrap();
        }
        assert_eq!(store.prune_favicons().unwrap(), 2);
        assert_eq!(store.prune_favicons().unwrap(), 0);
        assert!(store.favicon("history.test").unwrap().is_some());
        assert!(store.favicon("[::1]").unwrap().is_some());
        assert!(store.favicon("sub.history.test").unwrap().is_none());
        assert!(store.favicon("orphan.test").unwrap().is_none());
    }

    #[test]
    fn v7_upgrade_adds_favicons_and_keeps_history() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("migration.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store
                .record_visit("https://example.com/", "Example", 1)
                .unwrap();
            store
                .conn
                .execute_batch("DROP TABLE favicons; PRAGMA user_version = 7;")
                .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.suggest_history("", 1, 1).unwrap()[0].title, "Example");
        let version: u32 = store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 10);
        store.set_favicon("example.com", b"png", 2).unwrap();
        assert!(store.favicon("example.com").unwrap().is_some());
    }
}
