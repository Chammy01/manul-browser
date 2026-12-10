//! M5 power data: saved credentials (DPAPI blobs), never-save origins and
//! user scripts/styles.
//!
//! CONTRACT (frozen for M5): public types and `SessionStore` methods below.
//! Passwords are stored only as opaque encrypted blobs; this crate never sees
//! plaintext. Origins are normalized `scheme://host[:port]` strings supplied
//! by the caller.

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Result, SessionStore};

pub(crate) const SCHEMA_V5: &str = "
CREATE TABLE credentials (
    id INTEGER PRIMARY KEY,
    origin TEXT NOT NULL,
    username TEXT NOT NULL,
    password BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    times_used INTEGER NOT NULL DEFAULT 0,
    UNIQUE (origin, username)
);
CREATE TABLE never_save (
    origin TEXT PRIMARY KEY,
    added_at INTEGER NOT NULL
);
CREATE TABLE user_scripts (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
";

/// v0.1.9 H2: per-row `vault_version` (1 = DPAPI blob, 2 = AES-256-GCM blob)
/// and the single `vault_meta` row. Storage never sees keys or plaintext.
pub(crate) fn migrate_v9(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    // Idempotent: tests (and a restored backup) can re-run it on a v9 shape.
    let has_column: bool = tx.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('credentials') WHERE name = 'vault_version'",
        [],
        |row| row.get(0),
    )?;
    if !has_column {
        tx.execute_batch(
            "ALTER TABLE credentials ADD COLUMN vault_version INTEGER NOT NULL DEFAULT 1;",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS vault_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            vault_id BLOB NOT NULL,
            hello_key TEXT NOT NULL,
            wrapped_vk BLOB NOT NULL,
            created_at INTEGER NOT NULL
        );",
    )
}

/// The v2 vault's public bookkeeping: everything here is safe to store
/// (the wrapped key is useless without a Windows Hello approval).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultMeta {
    pub vault_id: Vec<u8>,
    pub hello_key: String,
    pub wrapped_vk: Vec<u8>,
    pub created_at: i64,
}

/// Why `migrate_vault_v2` rolled back.
#[derive(Debug, thiserror::Error)]
pub enum VaultMigrationError {
    #[error("{0}")]
    Storage(#[from] crate::StorageError),
    #[error("{0}")]
    Seal(String),
}

/// A saved login. `password` is the encrypted blob (DPAPI for
/// `vault_version` 1, AES-256-GCM for 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub id: i64,
    pub origin: String,
    pub username: String,
    pub password: Vec<u8>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub times_used: i64,
    pub vault_version: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCredential<'a> {
    pub origin: &'a str,
    pub username: &'a str,
    pub password: &'a [u8],
    pub created_at: i64,
    pub vault_version: u8,
}

/// Result of `save_credential`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Added(i64),
    /// An existing (origin, username) row got a new password blob.
    Updated(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Js,
    Css,
}

impl ScriptKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Js => "js",
            Self::Css => "css",
        }
    }

    fn parse(value: &str) -> Self {
        if value == "css" { Self::Css } else { Self::Js }
    }
}

/// A user script or style as stored. Metadata (`@match` etc.) lives inside
/// `source` and is parsed by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScriptRecord {
    pub id: i64,
    pub kind: ScriptKind,
    pub name: String,
    pub source: String,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

fn credential(row: &rusqlite::Row<'_>) -> rusqlite::Result<Credential> {
    Ok(Credential {
        id: row.get(0)?,
        origin: row.get(1)?,
        username: row.get(2)?,
        password: row.get(3)?,
        created_at: row.get(4)?,
        last_used_at: row.get(5)?,
        times_used: row.get(6)?,
        vault_version: row.get(7)?,
    })
}

const CREDENTIAL_COLUMNS: &str =
    "id, origin, username, password, created_at, last_used_at, times_used, vault_version";

fn script(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserScriptRecord> {
    Ok(UserScriptRecord {
        id: row.get(0)?,
        kind: ScriptKind::parse(&row.get::<_, String>(1)?),
        name: row.get(2)?,
        source: row.get(3)?,
        enabled: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

const SCRIPT_COLUMNS: &str = "id, kind, name, source, enabled, created_at, updated_at";

impl SessionStore {
    // ---- credentials ------------------------------------------------------

    /// All credentials, ordered by origin then username.
    pub fn credentials(&self) -> Result<Vec<Credential>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CREDENTIAL_COLUMNS} FROM credentials ORDER BY origin, username"
        ))?;
        Ok(stmt
            .query_map([], credential)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Credentials for one exact origin, most recently used first.
    pub fn credentials_for(&self, origin: &str) -> Result<Vec<Credential>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CREDENTIAL_COLUMNS} FROM credentials WHERE origin = ?1
             ORDER BY COALESCE(last_used_at, created_at) DESC, id DESC"
        ))?;
        Ok(stmt
            .query_map([origin], credential)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn credential(&self, id: i64) -> Result<Option<Credential>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {CREDENTIAL_COLUMNS} FROM credentials WHERE id = ?1"),
                [id],
                credential,
            )
            .optional()?)
    }

    /// Insert, or replace the password of an existing (origin, username).
    pub fn save_credential(&self, new: &NewCredential<'_>) -> Result<SaveOutcome> {
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM credentials WHERE origin = ?1 AND username = ?2",
                params![new.origin, new.username],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            self.conn.execute(
                "UPDATE credentials SET password = ?2, vault_version = ?3 WHERE id = ?1",
                params![id, new.password, new.vault_version],
            )?;
            return Ok(SaveOutcome::Updated(id));
        }
        self.conn.execute(
            "INSERT INTO credentials (origin, username, password, created_at, vault_version)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                new.origin,
                new.username,
                new.password,
                new.created_at,
                new.vault_version
            ],
        )?;
        Ok(SaveOutcome::Added(self.conn.last_insert_rowid()))
    }

    /// Edit a saved login (manul://passwords). Fails on a duplicate
    /// (origin, username).
    pub fn update_credential(
        &self,
        id: i64,
        username: &str,
        password: &[u8],
        vault_version: u8,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE credentials SET username = ?2, password = ?3, vault_version = ?4 WHERE id = ?1",
            params![id, username, password, vault_version],
        )?;
        Ok(())
    }

    /// Record a fill.
    pub fn touch_credential(&self, id: i64, used_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE credentials SET last_used_at = ?2, times_used = times_used + 1 WHERE id = ?1",
            params![id, used_at],
        )?;
        Ok(())
    }

    pub fn delete_credential(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM credentials WHERE id = ?1", [id])?;
        self.checkpoint();
        Ok(())
    }

    // ---- vault v2 (v0.1.9 H2) ---------------------------------------------

    pub fn vault_meta(&self) -> Result<Option<VaultMeta>> {
        Ok(self
            .conn
            .query_row(
                "SELECT vault_id, hello_key, wrapped_vk, created_at FROM vault_meta WHERE id = 1",
                [],
                |row| {
                    Ok(VaultMeta {
                        vault_id: row.get(0)?,
                        hello_key: row.get(1)?,
                        wrapped_vk: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Atomically switch the vault to v2: insert `meta` and re-seal every
    /// `vault_version = 1` row with `seal` (which must also verify its own
    /// output). Any error rolls everything back, so the rows are all v1 or
    /// all v2, never mixed. The WAL is truncated afterwards so the old DPAPI
    /// blobs do not linger.
    pub fn migrate_vault_v2(
        &self,
        meta: &VaultMeta,
        mut seal: impl FnMut(&Credential) -> std::result::Result<Vec<u8>, String>,
    ) -> std::result::Result<(), VaultMigrationError> {
        let storage = crate::StorageError::from;
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(storage)?;
        transaction
            .execute(
                "INSERT INTO vault_meta (id, vault_id, hello_key, wrapped_vk, created_at)
                 VALUES (1, ?1, ?2, ?3, ?4)",
                params![
                    meta.vault_id,
                    meta.hello_key,
                    meta.wrapped_vk,
                    meta.created_at
                ],
            )
            .map_err(storage)?;
        let rows: Vec<Credential> = {
            let mut stmt = transaction
                .prepare(&format!(
                    "SELECT {CREDENTIAL_COLUMNS} FROM credentials WHERE vault_version = 1"
                ))
                .map_err(storage)?;
            stmt.query_map([], credential)
                .map_err(storage)?
                .collect::<rusqlite::Result<_>>()
                .map_err(storage)?
        };
        for row in rows {
            let sealed = seal(&row).map_err(VaultMigrationError::Seal)?;
            transaction
                .execute(
                    "UPDATE credentials SET password = ?2, vault_version = 2 WHERE id = ?1",
                    params![row.id, sealed],
                )
                .map_err(storage)?;
        }
        let left: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM credentials WHERE vault_version <> 2",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if left != 0 {
            return Err(VaultMigrationError::Seal(
                "The vault migration left mixed rows.".into(),
            ));
        }
        transaction.commit().map_err(storage)?;
        self.checkpoint();
        Ok(())
    }

    /// "Reset vault": delete every saved login and the vault metadata.
    pub fn reset_vault(&self) -> Result<()> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM credentials", [])?;
        transaction.execute("DELETE FROM vault_meta", [])?;
        transaction.commit()?;
        self.checkpoint();
        Ok(())
    }

    // ---- never save --------------------------------------------------------

    /// (origin, added_at), newest first.
    pub fn never_save(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT origin, added_at FROM never_save ORDER BY added_at DESC, origin")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn is_never_save(&self, origin: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM never_save WHERE origin = ?1",
                [origin],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn add_never_save(&self, origin: &str, added_at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO never_save (origin, added_at) VALUES (?1, ?2)
             ON CONFLICT(origin) DO NOTHING",
            params![origin, added_at],
        )?;
        Ok(())
    }

    pub fn remove_never_save(&self, origin: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM never_save WHERE origin = ?1", [origin])?;
        Ok(())
    }

    // ---- user scripts -------------------------------------------------------

    /// All scripts and styles, scripts first, then by name.
    pub fn user_scripts(&self) -> Result<Vec<UserScriptRecord>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SCRIPT_COLUMNS} FROM user_scripts ORDER BY kind DESC, name COLLATE NOCASE, id"
        ))?;
        Ok(stmt
            .query_map([], script)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn user_script(&self, id: i64) -> Result<Option<UserScriptRecord>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {SCRIPT_COLUMNS} FROM user_scripts WHERE id = ?1"),
                [id],
                script,
            )
            .optional()?)
    }

    /// Add an enabled script; returns its id.
    pub fn add_user_script(
        &self,
        kind: ScriptKind,
        name: &str,
        source: &str,
        now: i64,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO user_scripts (kind, name, source, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, ?4, ?4)",
            params![kind.as_str(), name, source, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_user_script(&self, id: i64, name: &str, source: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE user_scripts SET name = ?2, source = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, name, source, now],
        )?;
        Ok(())
    }

    pub fn set_user_script_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE user_scripts SET enabled = ?2 WHERE id = ?1",
            params![id, enabled],
        )?;
        Ok(())
    }

    pub fn delete_user_script(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM user_scripts WHERE id = ?1", [id])?;
        Ok(())
    }
}

impl SessionStore {
    pub fn reopen_interrupted_download(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE downloads SET state = ?2, finished_at = NULL WHERE id = ?1 AND state = ?3",
            params![
                id,
                crate::DownloadState::InProgress.as_str(),
                crate::DownloadState::Interrupted.as_str(),
            ],
        )?;
        Ok(())
    }
}

fn zap_header(host: &str) -> String {
    format!(
        "/* ==UserStyle==\n * @name Zapped · {host}\n * @match *://{host}/*\n * @run-at document-start\n * ==/UserStyle== */\n"
    )
}

impl SessionStore {
    pub fn zapped_style(&self, host: &str) -> Result<Option<UserScriptRecord>> {
        Ok(self.conn.query_row(
            &format!("SELECT {SCRIPT_COLUMNS} FROM user_scripts WHERE kind = 'css' AND name = ?1 ORDER BY id LIMIT 1"),
            [format!("Zapped · {host}")], script,
        ).optional()?)
    }

    pub fn append_zap_rule(&self, host: &str, selector: &str, now: i64) -> Result<bool> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let header = zap_header(host);
        let rule = format!("{selector} {{ display: none !important; }}");
        if let Some(row) = self.zapped_style(host)? {
            let Some(rules) = row.source.strip_prefix(&header) else {
                return Ok(false);
            };
            if rules.lines().any(|line| line == rule) || rules.lines().count() >= 200 {
                return Ok(false);
            }
            self.update_user_script(
                row.id,
                &row.name,
                &format!("{}\n{rule}\n", row.source.trim_end()),
                now,
            )?;
        } else {
            self.add_user_script(
                ScriptKind::Css,
                &format!("Zapped · {host}"),
                &format!("{header}{rule}\n"),
                now,
            )?;
        }
        transaction.commit()?;
        Ok(true)
    }

    pub fn remove_zap_rule(&self, host: &str, selector: &str, now: i64) -> Result<()> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if let Some(row) = self.zapped_style(host)? {
            let header = zap_header(host);
            let Some(body) = row.source.strip_prefix(&header) else {
                return Ok(());
            };
            let rule = format!("{selector} {{ display: none !important; }}");
            let rules: Vec<_> = body.lines().filter(|line| *line != rule).collect();
            if rules.is_empty() {
                self.delete_user_script(row.id)?;
            } else {
                self.update_user_script(
                    row.id,
                    &row.name,
                    &format!("{header}{}\n", rules.join("\n")),
                    now,
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new<'a>(origin: &'a str, username: &'a str, password: &'a [u8]) -> NewCredential<'a> {
        NewCredential {
            origin,
            username,
            password,
            created_at: 10,
            vault_version: 1,
        }
    }

    fn meta() -> VaultMeta {
        VaultMeta {
            vault_id: vec![7; 16],
            hello_key: "Manul.Vault.test".into(),
            wrapped_vk: vec![9; 60],
            created_at: 11,
        }
    }

    #[test]
    fn schema_9_migration_keeps_rows_and_defaults_to_version_1() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_V5).unwrap();
        conn.execute(
            "INSERT INTO credentials (origin, username, password, created_at)
             VALUES ('https://a.test', 'me', x'0102', 5)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 8).unwrap();
        let store = SessionStore::migrate(conn).unwrap();
        let rows = store.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].password, [1, 2]);
        assert_eq!(rows[0].vault_version, 1);
        assert_eq!(store.vault_meta().unwrap(), None);
    }

    #[test]
    fn vault_migration_reseals_every_row_in_one_transaction() {
        let store = SessionStore::open_in_memory().unwrap();
        for index in 0..5 {
            store
                .save_credential(&new("https://a.test", &format!("u{index}"), b"old"))
                .unwrap();
        }
        store
            .migrate_vault_v2(&meta(), |row| {
                Ok([b"new-", row.username.as_bytes()].concat())
            })
            .unwrap();
        let rows = store.credentials().unwrap();
        assert!(rows.iter().all(|row| row.vault_version == 2));
        assert_eq!(rows[3].password, b"new-u3");
        assert_eq!(store.vault_meta().unwrap(), Some(meta()));
    }

    #[test]
    fn vault_migration_failure_rolls_back_rows_and_meta() {
        let store = SessionStore::open_in_memory().unwrap();
        for index in 0..4 {
            store
                .save_credential(&new("https://a.test", &format!("u{index}"), b"old"))
                .unwrap();
        }
        let mut sealed = 0;
        let error = store
            .migrate_vault_v2(&meta(), |_| {
                sealed += 1;
                if sealed == 3 {
                    Err("crash".into())
                } else {
                    Ok(b"new".to_vec())
                }
            })
            .unwrap_err();
        assert!(matches!(error, VaultMigrationError::Seal(_)));
        let rows = store.credentials().unwrap();
        assert!(
            rows.iter()
                .all(|row| row.vault_version == 1 && row.password == b"old")
        );
        assert_eq!(store.vault_meta().unwrap(), None);
    }

    #[test]
    fn reset_vault_deletes_logins_and_meta_but_not_never_save() {
        let store = SessionStore::open_in_memory().unwrap();
        store
            .save_credential(&new("https://a.test", "me", b"x"))
            .unwrap();
        store.add_never_save("https://b.test", 1).unwrap();
        store
            .migrate_vault_v2(&meta(), |_| Ok(b"y".to_vec()))
            .unwrap();
        store.reset_vault().unwrap();
        assert!(store.credentials().unwrap().is_empty());
        assert_eq!(store.vault_meta().unwrap(), None);
        assert_eq!(store.never_save().unwrap().len(), 1);
    }

    #[test]
    fn zap_rules_are_unique_capped_and_removed_with_their_row() {
        let store = SessionStore::open_in_memory().unwrap();
        for index in 0..200 {
            assert!(
                store
                    .append_zap_rule("fixture.test", &format!(".item{index}"), 1)
                    .unwrap()
            );
        }
        assert!(!store.append_zap_rule("fixture.test", ".extra", 2).unwrap());
        assert!(!store.append_zap_rule("fixture.test", ".item0", 2).unwrap());
        let row = store.zapped_style("fixture.test").unwrap().unwrap();
        assert!(row.source.contains("@match *://fixture.test/*"));
        assert_eq!(row.kind, ScriptKind::Css);
        for index in 0..200 {
            store
                .remove_zap_rule("fixture.test", &format!(".item{index}"), 2)
                .unwrap();
        }
        assert!(store.zapped_style("fixture.test").unwrap().is_none());
    }

    #[test]
    fn credentials_save_update_touch_delete() {
        let store = SessionStore::open_in_memory().unwrap();
        let a = store
            .save_credential(&new("https://github.com", "sam", b"blob1"))
            .unwrap();
        let SaveOutcome::Added(id) = a else {
            panic!("expected add")
        };
        store
            .save_credential(&new("https://crates.io", "sam", b"blob2"))
            .unwrap();
        assert_eq!(
            store
                .save_credential(&new("https://github.com", "sam", b"blob3"))
                .unwrap(),
            SaveOutcome::Updated(id)
        );
        let github = store.credentials_for("https://github.com").unwrap();
        assert_eq!(github.len(), 1);
        assert_eq!(github[0].password, b"blob3");
        assert!(
            store
                .credentials_for("https://sub.github.com")
                .unwrap()
                .is_empty()
        );

        store.touch_credential(id, 50).unwrap();
        let touched = store.credential(id).unwrap().unwrap();
        assert_eq!((touched.last_used_at, touched.times_used), (Some(50), 1));

        store.update_credential(id, "sam2", b"blob4", 1).unwrap();
        assert_eq!(store.credential(id).unwrap().unwrap().username, "sam2");
        store.delete_credential(id).unwrap();
        assert_eq!(store.credentials().unwrap().len(), 1);
    }

    #[test]
    fn never_save_list() {
        let store = SessionStore::open_in_memory().unwrap();
        store.add_never_save("https://bank.example", 1).unwrap();
        store.add_never_save("https://bank.example", 2).unwrap();
        assert!(store.is_never_save("https://bank.example").unwrap());
        assert_eq!(
            store.never_save().unwrap(),
            vec![("https://bank.example".to_owned(), 1)]
        );
        store.remove_never_save("https://bank.example").unwrap();
        assert!(!store.is_never_save("https://bank.example").unwrap());
    }

    #[test]
    fn user_scripts_crud() {
        let store = SessionStore::open_in_memory().unwrap();
        let css = store
            .add_user_script(ScriptKind::Css, "b style", "/* css */", 1)
            .unwrap();
        let js = store
            .add_user_script(ScriptKind::Js, "a script", "// js", 1)
            .unwrap();
        let all = store.user_scripts().unwrap();
        assert_eq!(
            all.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![js, css],
            "scripts before styles"
        );
        store.set_user_script_enabled(js, false).unwrap();
        store.update_user_script(js, "renamed", "// v2", 5).unwrap();
        let updated = store.user_script(js).unwrap().unwrap();
        assert!(!updated.enabled);
        assert_eq!((updated.name.as_str(), updated.updated_at), ("renamed", 5));
        store.delete_user_script(css).unwrap();
        assert_eq!(store.user_scripts().unwrap().len(), 1);
    }

    #[test]
    fn migrates_v4_database_to_v5_keeping_m4_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manul.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store
                .add_container("Work", crate::GroupColor::Teal, 1)
                .unwrap();
            store.record_visit("https://a.test/", "A", 1).unwrap();
            drop(store);
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "DROP TABLE credentials; DROP TABLE never_save; DROP TABLE user_scripts;
                 DROP TABLE stats_hourly; DROP TABLE blocked_domains; DROP TABLE favicons;
                 PRAGMA user_version = 4;",
            )
            .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.containers().unwrap().len(), 1);
        assert_eq!(store.history("", None, 10).unwrap().len(), 1);
        assert!(store.credentials().unwrap().is_empty());
        assert!(store.user_scripts().unwrap().is_empty());
        let version: u32 = store
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 10);
    }
}
