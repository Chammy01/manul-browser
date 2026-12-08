//! M4 privacy data: containers, privacy preferences, per-site privacy flags.
//!
//! CONTRACT (frozen for M4): public types and `SessionStore` methods below.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{GroupColor, Result, SessionStore};

pub(crate) const SCHEMA_V4: &str = "
CREATE TABLE containers (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    position INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE prefs (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE site_privacy (
    host TEXT PRIMARY KEY,
    keep_cookies INTEGER NOT NULL,
    fingerprint_off INTEGER NOT NULL
);
";

/// A named cookie/storage jar (WebView2 profile `c<id>`). The default
/// container is implicit (`None` everywhere) and is not stored here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Container {
    pub id: u32,
    pub name: String,
    pub color: GroupColor,
    pub position: i64,
    pub created_at: i64,
}

/// Global privacy preferences (M4). DoH is deferred (WebView2 ignores the
/// Chromium DoH flags; see HANDOFF), so there is no DoH preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivacyPrefs {
    /// Delete a site's cookies and storage after its last tab closes.
    pub cookie_autodelete: bool,
    /// Grace period before auto-delete runs (0 = immediately).
    pub cookie_autodelete_delay_secs: u32,
    /// Fingerprint randomization default (per-site exceptions in `site_privacy`).
    pub fingerprint_protection: bool,
}

impl Default for PrivacyPrefs {
    fn default() -> Self {
        Self {
            cookie_autodelete: false,
            cookie_autodelete_delay_secs: 60,
            fingerprint_protection: true,
        }
    }
}

const PREF_AUTODELETE: &str = "privacy.cookie_autodelete";
const PREF_AUTODELETE_DELAY: &str = "privacy.cookie_autodelete_delay_secs";
const PREF_FINGERPRINT: &str = "privacy.fingerprint_protection";

fn color_name(color: GroupColor) -> &'static str {
    match color {
        GroupColor::Teal => "teal",
        GroupColor::Primary => "primary",
        GroupColor::Blue => "blue",
        GroupColor::Lavender => "lavender",
    }
}

fn parse_color(name: &str) -> GroupColor {
    match name {
        "primary" => GroupColor::Primary,
        "blue" => GroupColor::Blue,
        "lavender" => GroupColor::Lavender,
        _ => GroupColor::Teal,
    }
}

impl SessionStore {
    // ---- containers ------------------------------------------------------

    pub fn containers(&self) -> Result<Vec<Container>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, color, position, created_at FROM containers ORDER BY position, id",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok(Container {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    color: parse_color(&row.get::<_, String>(2)?),
                    position: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn container(&self, id: u32) -> Result<Option<Container>> {
        Ok(self.containers()?.into_iter().find(|c| c.id == id))
    }

    /// Append a container; returns its id.
    pub fn add_container(&self, name: &str, color: GroupColor, created_at: i64) -> Result<u32> {
        self.conn.execute(
            "INSERT INTO containers (name, color, position, created_at)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position) + 1, 0) FROM containers), ?3)",
            params![name, color_name(color), created_at],
        )?;
        Ok(self.conn.last_insert_rowid() as u32)
    }

    pub fn rename_container(&self, id: u32, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE containers SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    pub fn set_container_color(&self, id: u32, color: GroupColor) -> Result<()> {
        self.conn.execute(
            "UPDATE containers SET color = ?2 WHERE id = ?1",
            params![id, color_name(color)],
        )?;
        Ok(())
    }

    /// Remove the row only. The caller closes the container's tabs and deletes
    /// its WebView2 profile data.
    pub fn delete_container(&self, id: u32) -> Result<()> {
        self.conn
            .execute("DELETE FROM containers WHERE id = ?1", [id])?;
        Ok(())
    }

    // ---- preferences -----------------------------------------------------

    pub fn pref(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM prefs WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_pref(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO prefs (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub fn privacy_prefs(&self) -> Result<PrivacyPrefs> {
        let defaults = PrivacyPrefs::default();
        let flag = |key, default| -> Result<bool> {
            Ok(self.pref(key)?.map_or(default, |value| value == "1"))
        };
        Ok(PrivacyPrefs {
            cookie_autodelete: flag(PREF_AUTODELETE, defaults.cookie_autodelete)?,
            cookie_autodelete_delay_secs: self
                .pref(PREF_AUTODELETE_DELAY)?
                .and_then(|value| value.parse().ok())
                .unwrap_or(defaults.cookie_autodelete_delay_secs),
            fingerprint_protection: flag(PREF_FINGERPRINT, defaults.fingerprint_protection)?,
        })
    }

    pub fn set_privacy_prefs(&self, prefs: PrivacyPrefs) -> Result<()> {
        let bit = |value: bool| if value { "1" } else { "0" };
        let tx = self.conn.unchecked_transaction()?;
        self.set_pref(PREF_AUTODELETE, bit(prefs.cookie_autodelete))?;
        self.set_pref(
            PREF_AUTODELETE_DELAY,
            &prefs.cookie_autodelete_delay_secs.to_string(),
        )?;
        self.set_pref(PREF_FINGERPRINT, bit(prefs.fingerprint_protection))?;
        tx.commit()?;
        Ok(())
    }

    // ---- per-site privacy flags ------------------------------------------

    /// Keep this host's cookies when cookie auto-delete runs.
    pub fn set_site_keep_cookies(&self, host: &str, keep: bool) -> Result<()> {
        self.write_site_privacy(host, "keep_cookies", keep)
    }

    /// Turn fingerprint randomization off for this host.
    pub fn set_site_fingerprint_off(&self, host: &str, off: bool) -> Result<()> {
        self.write_site_privacy(host, "fingerprint_off", off)
    }

    pub fn kept_cookie_hosts(&self) -> Result<HashSet<String>> {
        self.site_privacy_hosts("keep_cookies")
    }

    pub fn fingerprint_off_hosts(&self) -> Result<HashSet<String>> {
        self.site_privacy_hosts("fingerprint_off")
    }

    fn site_privacy_hosts(&self, column: &str) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT host FROM site_privacy WHERE {column} = 1"))?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn write_site_privacy(&self, host: &str, column: &str, value: bool) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO site_privacy (host, keep_cookies, fingerprint_off) VALUES (?1, 0, 0)
             ON CONFLICT(host) DO NOTHING",
            [host],
        )?;
        tx.execute(
            &format!("UPDATE site_privacy SET {column} = ?2 WHERE host = ?1"),
            params![host, value],
        )?;
        tx.execute(
            "DELETE FROM site_privacy WHERE host = ?1 AND keep_cookies = 0 AND fingerprint_off = 0",
            [host],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, TabRecord};

    #[test]
    fn containers_round_trip() {
        let store = SessionStore::open_in_memory().unwrap();
        assert!(store.containers().unwrap().is_empty());
        let work = store.add_container("Work", GroupColor::Blue, 10).unwrap();
        let shop = store
            .add_container("Shopping", GroupColor::Lavender, 11)
            .unwrap();
        store.rename_container(work, "Office").unwrap();
        store
            .set_container_color(shop, GroupColor::Primary)
            .unwrap();
        let all = store.containers().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "Office");
        assert_eq!(all[0].color, GroupColor::Blue);
        assert_eq!(all[1].color, GroupColor::Primary);
        assert!(all[0].position < all[1].position);
        store.delete_container(work).unwrap();
        assert!(store.container(work).unwrap().is_none());
        assert_eq!(store.container(shop).unwrap().unwrap().name, "Shopping");
    }

    #[test]
    fn privacy_prefs_default_and_persist() {
        let store = SessionStore::open_in_memory().unwrap();
        assert_eq!(store.privacy_prefs().unwrap(), PrivacyPrefs::default());
        let prefs = PrivacyPrefs {
            cookie_autodelete: true,
            cookie_autodelete_delay_secs: 0,
            fingerprint_protection: false,
        };
        store.set_privacy_prefs(prefs).unwrap();
        assert_eq!(store.privacy_prefs().unwrap(), prefs);
    }

    #[test]
    fn site_privacy_flags_are_independent() {
        let store = SessionStore::open_in_memory().unwrap();
        store.set_site_keep_cookies("github.com", true).unwrap();
        store.set_site_fingerprint_off("github.com", true).unwrap();
        store
            .set_site_fingerprint_off("maps.example", true)
            .unwrap();
        store.set_site_keep_cookies("github.com", false).unwrap();
        assert!(store.kept_cookie_hosts().unwrap().is_empty());
        let off = store.fingerprint_off_hosts().unwrap();
        assert!(off.contains("github.com") && off.contains("maps.example"));
        store.set_site_fingerprint_off("github.com", false).unwrap();
        store
            .set_site_fingerprint_off("maps.example", false)
            .unwrap();
        let rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM site_privacy", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0, "all-default rows are removed");
    }

    #[test]
    fn tab_container_survives_session_and_old_json_loads() {
        let store = SessionStore::open_in_memory().unwrap();
        let session = Session {
            tabs: vec![TabRecord {
                url: "https://example.com/".into(),
                title: "Example".into(),
                group_id: None,
                container: Some(3),
                pinned: false,
            }],
            groups: vec![],
            active: 0,
        };
        store.save(&session).unwrap();
        assert_eq!(store.load().unwrap().unwrap(), session);
        // M1-M3 sessions have no `container` field.
        let old: TabRecord =
            serde_json::from_str(r#"{"url":"https://a.test/","title":"A","group_id":null}"#)
                .unwrap();
        assert_eq!(old.container, None);
    }
}
