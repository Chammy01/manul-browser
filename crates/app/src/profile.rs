//! Profile directory resolution + one-time Velin -> Manul migration.
//!
//! Runs first in `main`, before any WebView2 or SQLite handle is opened. Every
//! step re-checks the filesystem, so a crash or a rerun at any point is safe.
//! Nothing is ever copied or merged: either the directory/file is renamed whole
//! or the migration fails with the old data untouched.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const OLD_DIR: &str = "Velin";
const NEW_DIR: &str = "Manul";
const OLD_DB: &str = "velin.db";
const NEW_DB: &str = "manul.db";
const RENAME_ATTEMPTS: u32 = 10;
const RENAME_DELAY: Duration = Duration::from_millis(300);

#[derive(Debug)]
pub enum ProfileError {
    /// The old profile directory could not be renamed (files still in use).
    Locked { path: PathBuf, source: io::Error },
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    Storage {
        path: PathBuf,
        source: manul_storage::StorageError,
    },
    /// `velin.db-wal` still holds data after a checkpoint.
    WalNotEmpty { path: PathBuf },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HINT: &str =
            "Close Velin and any msedgewebview2.exe processes, then start Manul again.";
        match self {
            Self::Locked { path, source } => write!(
                f,
                "could not move the old profile {} ({source}). {HINT}",
                path.display()
            ),
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "could not {action} {}: {source}", path.display()),
            Self::Storage { path, source } => write!(
                f,
                "could not checkpoint database {}: {source}. {HINT}",
                path.display()
            ),
            Self::WalNotEmpty { path } => write!(
                f,
                "{} still has unflushed data; refusing to migrate. {HINT}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ProfileError {}

/// Resolve (and if needed migrate) the profile dir under `local_app_data`.
pub fn resolve(local_app_data: &Path) -> Result<PathBuf, ProfileError> {
    resolve_with(local_app_data, RENAME_ATTEMPTS, RENAME_DELAY)
}

fn resolve_with(
    local_app_data: &Path,
    attempts: u32,
    delay: Duration,
) -> Result<PathBuf, ProfileError> {
    let old = local_app_data.join(OLD_DIR);
    let new = local_app_data.join(NEW_DIR);

    if new.exists() {
        if old.exists() {
            eprintln!(
                "Manul: old Velin profile kept at {}; delete it manually once you're happy.",
                old.display()
            );
        }
    } else if old.exists() {
        checkpoint(&old.join(OLD_DB))?;
        rename_dir(&old, &new, attempts, delay)?;
    } else {
        fs::create_dir_all(&new).map_err(|source| ProfileError::Io {
            action: "create",
            path: new.clone(),
            source,
        })?;
    }

    migrate_db(&new)?;
    Ok(new)
}

fn checkpoint(db: &Path) -> Result<(), ProfileError> {
    manul_storage::checkpoint_truncate(db).map_err(|source| ProfileError::Storage {
        path: db.to_path_buf(),
        source,
    })
}

fn is_in_use(error: &io::Error) -> bool {
    // 5 = ERROR_ACCESS_DENIED, 32 = ERROR_SHARING_VIOLATION, 33 = ERROR_LOCK_VIOLATION
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

fn rename_dir(old: &Path, new: &Path, attempts: u32, delay: Duration) -> Result<(), ProfileError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match fs::rename(old, new) {
            Ok(()) => return Ok(()),
            Err(error) if is_in_use(&error) && attempt < attempts => thread::sleep(delay),
            Err(source) => {
                let path = old.to_path_buf();
                return Err(if is_in_use(&source) {
                    ProfileError::Locked { path, source }
                } else {
                    ProfileError::Io {
                        action: "rename",
                        path,
                        source,
                    }
                });
            }
        }
    }
}

/// `velin.db` -> `manul.db` inside the profile dir. Sidecars are never renamed:
/// the WAL is folded into the main file first, then empty leftovers are deleted.
fn migrate_db(dir: &Path) -> Result<(), ProfileError> {
    let old_db = dir.join(OLD_DB);
    let new_db = dir.join(NEW_DB);
    if !old_db.exists() || new_db.exists() {
        return Ok(());
    }
    checkpoint(&old_db)?;
    let wal = dir.join(format!("{OLD_DB}-wal"));
    let shm = dir.join(format!("{OLD_DB}-shm"));
    if fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
        return Err(ProfileError::WalNotEmpty { path: wal });
    }
    fs::rename(&old_db, &new_db).map_err(|source| ProfileError::Io {
        action: "rename",
        path: old_db.clone(),
        source,
    })?;
    for leftover in [wal, shm] {
        match fs::remove_file(&leftover) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ProfileError::Io {
                    action: "remove",
                    path: leftover,
                    source,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use manul_storage::SessionStore;

    use super::*;

    const FAST: Duration = Duration::from_millis(1);
    const COOKIES: &str = "webview/EBWebView/WV2Profile_c1/Cookies";

    fn make_velin(root: &Path) -> PathBuf {
        let old = root.join(OLD_DIR);
        fs::create_dir_all(old.join("webview/EBWebView/WV2Profile_c1")).unwrap();
        fs::write(old.join(COOKIES), b"cookie-bytes").unwrap();
        fs::create_dir_all(old.join("shields")).unwrap();
        fs::write(old.join("shields/list.txt"), b"rules").unwrap();
        old
    }

    fn bookmark_urls(db: &Path) -> Vec<String> {
        SessionStore::open(db)
            .unwrap()
            .bookmarks()
            .unwrap()
            .into_iter()
            .map(|b| b.url)
            .collect()
    }

    #[test]
    fn only_velin_is_renamed_with_contents_intact() {
        let root = tempfile::tempdir().unwrap();
        let old = make_velin(root.path());
        let store = SessionStore::open(&old.join(OLD_DB)).unwrap();
        store
            .add_bookmark(None, "a", "https://example.org/", 1)
            .unwrap();
        drop(store);

        let dir = resolve_with(root.path(), 2, FAST).unwrap();
        assert_eq!(dir, root.path().join(NEW_DIR));
        assert!(!old.exists());
        assert!(!dir.join(OLD_DB).exists());
        assert_eq!(fs::read(dir.join(COOKIES)).unwrap(), b"cookie-bytes");
        assert_eq!(fs::read(dir.join("shields/list.txt")).unwrap(), b"rules");
        assert_eq!(
            bookmark_urls(&dir.join(NEW_DB)),
            ["https://example.org/".to_string()]
        );
    }

    #[test]
    fn rerun_is_a_no_op() {
        let root = tempfile::tempdir().unwrap();
        let old = make_velin(root.path());
        drop(SessionStore::open(&old.join(OLD_DB)).unwrap());
        let first = resolve_with(root.path(), 2, FAST).unwrap();
        let second = resolve_with(root.path(), 2, FAST).unwrap();
        assert_eq!(first, second);
        assert!(first.join(NEW_DB).exists());
        assert!(!first.join(OLD_DB).exists());
        assert!(!root.path().join(OLD_DIR).exists());
        assert!(first.join(COOKIES).exists());
    }

    #[test]
    fn both_dirs_uses_manul_and_leaves_velin_untouched() {
        let root = tempfile::tempdir().unwrap();
        let old = make_velin(root.path());
        fs::write(old.join(OLD_DB), b"velin-db").unwrap();
        let new = root.path().join(NEW_DIR);
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join("marker"), b"m").unwrap();

        let dir = resolve_with(root.path(), 2, FAST).unwrap();
        assert_eq!(dir, new);
        assert_eq!(fs::read(new.join("marker")).unwrap(), b"m");
        assert!(!new.join("webview").exists());
        assert_eq!(fs::read(old.join(OLD_DB)).unwrap(), b"velin-db");
        assert!(old.join(COOKIES).exists());
    }

    #[test]
    fn neither_dir_creates_fresh_profile() {
        let root = tempfile::tempdir().unwrap();
        let dir = resolve_with(root.path(), 2, FAST).unwrap();
        assert!(dir.is_dir());
        assert_eq!(dir, root.path().join(NEW_DIR));
        assert!(!root.path().join(OLD_DIR).exists());
    }

    #[test]
    fn both_db_files_keep_manul_db_and_leave_velin_db() {
        let root = tempfile::tempdir().unwrap();
        let new = root.path().join(NEW_DIR);
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join(OLD_DB), b"old").unwrap();
        fs::write(new.join(NEW_DB), b"new").unwrap();
        resolve_with(root.path(), 2, FAST).unwrap();
        assert_eq!(fs::read(new.join(OLD_DB)).unwrap(), b"old");
        assert_eq!(fs::read(new.join(NEW_DB)).unwrap(), b"new");
    }

    #[test]
    fn locked_file_fails_with_both_dirs_intact() {
        let root = tempfile::tempdir().unwrap();
        let old = make_velin(root.path());
        drop(SessionStore::open(&old.join(OLD_DB)).unwrap());
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(old.join(COOKIES))
            .unwrap();

        let err = resolve_with(root.path(), 3, FAST).unwrap_err();
        assert!(matches!(err, ProfileError::Locked { .. }), "{err}");
        assert!(err.to_string().contains("Close Velin"));
        assert!(old.join(OLD_DB).exists());
        assert!(old.join(COOKIES).exists());
        assert!(!root.path().join(NEW_DIR).exists());

        drop(held);
        let dir = resolve_with(root.path(), 3, FAST).unwrap();
        assert!(dir.join(NEW_DB).exists());
    }

    #[test]
    fn uncheckpointed_wal_rows_survive_migration() {
        let root = tempfile::tempdir().unwrap();
        let old = make_velin(root.path());
        let live = SessionStore::open(&old.join(OLD_DB)).unwrap();
        for i in 0..20 {
            live.add_bookmark(None, "b", &format!("https://example.org/{i}"), i)
                .unwrap();
        }
        // Snapshot db + WAL while the writer is still open: the rows live only in
        // the WAL, like a profile left behind by a crashed Velin.
        let wal = old.join(format!("{OLD_DB}-wal"));
        assert!(fs::metadata(&wal).unwrap().len() > 0, "WAL should be live");
        let stage = root.path().join("stage");
        fs::create_dir_all(&stage).unwrap();
        fs::copy(old.join(OLD_DB), stage.join(OLD_DB)).unwrap();
        fs::copy(&wal, stage.join("wal")).unwrap();
        drop(live); // closing the last connection checkpoints the real files
        fs::copy(stage.join(OLD_DB), old.join(OLD_DB)).unwrap();
        fs::copy(stage.join("wal"), &wal).unwrap();
        let _ = fs::remove_file(old.join(format!("{OLD_DB}-shm")));
        fs::remove_dir_all(&stage).unwrap();

        let dir = resolve_with(root.path(), 2, FAST).unwrap();
        assert!(!dir.join(format!("{OLD_DB}-wal")).exists());
        assert!(!dir.join(format!("{OLD_DB}-shm")).exists());
        let urls = bookmark_urls(&dir.join(NEW_DB));
        assert_eq!(urls.len(), 20);
        assert!(urls.contains(&"https://example.org/19".to_string()));
    }

    #[test]
    fn interrupted_after_dir_rename_finishes_db_rename() {
        let root = tempfile::tempdir().unwrap();
        let new = root.path().join(NEW_DIR);
        fs::create_dir_all(&new).unwrap();
        let store = SessionStore::open(&new.join(OLD_DB)).unwrap();
        store.add_bookmark(None, "a", "https://a.test/", 1).unwrap();
        drop(store);
        let dir = resolve_with(root.path(), 2, FAST).unwrap();
        assert!(!dir.join(OLD_DB).exists());
        assert_eq!(bookmark_urls(&dir.join(NEW_DB)).len(), 1);
    }
}
