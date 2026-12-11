//! Hello-gated plaintext CSV export (C3).
//!
//! The file is RFC 4180 (`name,url,username,password`, every field quoted,
//! embedded quotes doubled, CRLF rows) and contains PLAINTEXT passwords.
//! Before writing, each field whose first character is one of
//! `= + - @ \t \r` is prefixed with `'` so spreadsheet programs cannot treat
//! it as a formula. The importer ([`super::import`]) strips a leading `'`
//! only when the character after it is one of the neutralized characters,
//! which makes the pair an exact inverse for every value except the
//! inherently ambiguous one: a field that legitimately starts with `'`
//! followed by a neutralized character (say a password `'=x`) looks exactly
//! like a neutralized `=x`, so re-importing it here yields `=x`. Passwords
//! starting with `'` before an ordinary character round-trip exactly. The
//! apostrophe also changes formula-looking values if the file is
//! re-imported elsewhere without this importer, and bytes already written
//! to disk cannot be wiped by Manul.
//!
//! The CSV is built row by row directly into a `Zeroizing` buffer and the
//! buffer is zeroized after the write. Writing uses `create_new` for a new
//! path, or truncate for the dialog-confirmed path when the user picked an
//! existing file in the save dialog; reparse points (symlinks/junctions)
//! anywhere in the path are refused first.

use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::Write,
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            SystemInformation::GetLocalTime,
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FileSaveDialog, IFileSaveDialog,
            SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, HSTRING, w},
};
use zeroize::Zeroizing;

use super::AppResult;

const DANGEROUS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];
/// `FILE_ATTRIBUTE_REPARSE_POINT` (symlinks, junctions, ...).
const REPARSE_POINT: u32 = 0x400;

/// Prefix a field with `'` when a spreadsheet would read it as a formula:
/// its first character is one of `= + - @ \t \r`.
/// (Production writing applies the same check inline in `write_field` to
/// avoid copying each field; this helper exists for the tests.)
#[cfg(test)]
pub(super) fn neutralize(field: &str) -> String {
    if field
        .chars()
        .next()
        .is_some_and(|first| DANGEROUS.contains(&first))
    {
        format!("'{field}")
    } else {
        field.to_owned()
    }
}

/// The exact inverse of [`neutralize`] on bytes: strip one leading `'`
/// only when the byte after it is one of the neutralized characters.
pub(super) fn deneutralize_bytes(field: &[u8]) -> &[u8] {
    if field.len() >= 2
        && field[0] == b'\''
        && matches!(field[1], b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
    {
        &field[1..]
    } else {
        field
    }
}

fn write_field(out: &mut Vec<u8>, field: &str) {
    out.push(b'"');
    if field
        .chars()
        .next()
        .is_some_and(|first| DANGEROUS.contains(&first))
    {
        out.push(b'\'');
    }
    for ch in field.chars() {
        if ch == '"' {
            out.push(b'"');
        }
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }
    out.push(b'"');
}

/// Incremental CSV builder: rows are appended one at a time (each password
/// decrypted, written here, then zeroized by the caller) into a single
/// zeroizing buffer. `name` is the site host, matching what other browsers
/// put in the first column as far as Manul knows it.
pub(super) struct CsvWriter {
    buffer: Zeroizing<Vec<u8>>,
}

impl CsvWriter {
    pub(super) fn new() -> Self {
        Self {
            buffer: Zeroizing::new(b"name,url,username,password\r\n".to_vec()),
        }
    }

    pub(super) fn push_row(&mut self, name: &str, url: &str, username: &str, password: &str) {
        for (index, field) in [name, url, username, password].iter().enumerate() {
            if index > 0 {
                self.buffer.push(b',');
            }
            write_field(&mut self.buffer, field);
        }
        self.buffer.extend_from_slice(b"\r\n");
    }

    pub(super) fn into_bytes(self) -> Zeroizing<Vec<u8>> {
        self.buffer
    }
}

/// The export `name` for an origin: its host without the port.
pub(super) fn site_name(origin: &str) -> String {
    let authority = origin
        .split("://")
        .nth(1)
        .unwrap_or(origin)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .split(':')
        .next()
        .unwrap_or("");
    if host.is_empty() {
        origin.to_owned()
    } else {
        host.to_owned()
    }
}

/// Open the save dialog (pattern from `bookmark_export.rs`), defaulting to
/// `manul-passwords-YYYY-MM-DD.csv`. `Ok(None)` means the user cancelled:
/// the caller must write nothing.
pub(super) fn pick_save_path(owner: HWND) -> AppResult<Option<PathBuf>> {
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Password exports (*.csv)"),
            pszSpec: w!("*.csv"),
        }])?;
        let date = GetLocalTime();
        let default_name = format!(
            "manul-passwords-{:04}-{:02}-{:02}.csv",
            date.wYear, date.wMonth, date.wDay
        );
        dialog.SetFileName(&HSTRING::from(default_name))?;
        match dialog.Show(Some(owner)) {
            Err(error) if error.code() == HRESULT(0x800704c7_u32 as i32) => return Ok(None),
            result => result?,
        }
        let file = dialog.GetResult()?;
        let raw = file.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(PathBuf::from(path)))
    }
}

fn is_reparse(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0
    })
}

fn refuse_reparse_points(path: &Path) -> AppResult {
    let mut current: Option<&Path> = Some(path);
    while let Some(part) = current {
        if is_reparse(part) {
            return Err(
                "Refusing to write the export through a reparse point. Choose another folder."
                    .into(),
            );
        }
        current = part.parent();
    }
    Ok(())
}

/// Write the CSV to the dialog-confirmed path. A new path is created with
/// `create_new`; when the user picked an existing file in the save dialog
/// (which already asks before replacing), that same path is truncated after
/// re-checking it is a regular, non-reparse file. Reparse points anywhere in
/// the path are refused.
pub(super) fn write_export_file(path: &Path, bytes: &[u8]) -> AppResult {
    refuse_reparse_points(path)?;
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            file.write_all(bytes)?;
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(Box::new(error)),
    }
    // The dialog-confirmed path already exists: only a regular file that is
    // not a reparse point may be replaced.
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() || is_reparse(path) {
        return Err("Choose a new file name for the password export.".into());
    }
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::passwords::import;

    #[test]
    fn every_dangerous_first_character_is_neutralized_and_restored() {
        for field in ["=2+5", "+cmd", "-2+3", "@SUM(A1)", "\t=x", "\rx"] {
            let neutralized = neutralize(field);
            assert_eq!(neutralized, format!("'{field}"), "{field:?}");
            assert_eq!(deneutralize_bytes(neutralized.as_bytes()), field.as_bytes());
        }
        for field in ["plain", "https://example.com", "", "'", "'abc", "''=x"] {
            let neutralized = neutralize(field);
            assert_eq!(
                deneutralize_bytes(neutralized.as_bytes()),
                field.as_bytes(),
                "{field:?} must round-trip exactly"
            );
        }
        // The one inherently ambiguous shape (see module docs): a field
        // starting with ' before a dangerous character is indistinguishable
        // from a neutralized dangerous field, so import strips the '.
        assert_eq!(neutralize("'=x"), "'=x");
        assert_eq!(deneutralize_bytes("'=x".as_bytes()), "=x".as_bytes());
        // Import side: strip only before a dangerous character.
        assert_eq!(deneutralize_bytes(b"'twas"), b"'twas");
        assert_eq!(deneutralize_bytes(b"'"), b"'");
        assert_eq!(deneutralize_bytes(b""), b"");
    }

    #[test]
    fn csv_quotes_every_field_and_doubles_embedded_quotes() {
        let mut writer = CsvWriter::new();
        writer.push_row("example.com", "https://example.com", "user,x", "a\"b\r\nc");
        writer.push_row("b.test", "https://b.test", "=evil", "\ttab");
        let bytes = writer.into_bytes();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(
            text,
            "name,url,username,password\r\n\
             \"example.com\",\"https://example.com\",\"user,x\",\"a\"\"b\r\nc\"\r\n\
             \"b.test\",\"https://b.test\",\"'=evil\",\"'\ttab\"\r\n"
        );
    }

    #[test]
    fn exported_csv_round_trips_through_the_importer() {
        let rows: [(&str, &str, &str, &str); 6] = [
            ("example.com", "https://example.com", "user", "plain-pass"),
            ("a.test", "https://a.test", "=admin", "+pluspass"),
            ("b.test", "https://b.test", "-dash", "@atpass9"),
            ("c.test", "https://c.test", "\ttabuser", "-minuspass"),
            ("d.test", "https://d.test", "'quoted", "'twas-a-pass"),
            (
                "e.test",
                "https://e.test",
                "comma,user",
                "with\"quote,and\r\nnewline",
            ),
        ];
        let mut writer = CsvWriter::new();
        for row in rows {
            writer.push_row(row.0, row.1, row.2, row.3);
        }
        let bytes = writer.into_bytes();
        let text = std::str::from_utf8(&bytes).unwrap();
        let (logins, skipped) = import::parse(text).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(logins.len(), rows.len());
        for (login, row) in logins.iter().zip(rows) {
            assert_eq!(login.origin, row.1);
            assert_eq!(login.username, row.2);
            assert_eq!(login.password.expose(), row.3);
        }
    }

    #[test]
    fn write_export_file_creates_new_and_replaces_a_confirmed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.csv");
        write_export_file(&path, b"one").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        // A second write to the dialog-confirmed existing regular file.
        write_export_file(&path, b"two-two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two-two");
        // A directory is not a writable file.
        assert!(write_export_file(dir.path(), b"x").is_err());
    }

    #[test]
    fn site_name_is_the_host_without_port() {
        assert_eq!(site_name("https://example.com"), "example.com");
        assert_eq!(site_name("https://example.com:8443"), "example.com");
        assert_eq!(site_name("https://user@example.com"), "example.com");
    }
}
