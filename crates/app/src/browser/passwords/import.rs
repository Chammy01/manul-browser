use std::{
    ffi::OsString,
    fs::File,
    io::Read,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use manul_engine::{SecretString, TabView};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog,
            SIGDN_FILESYSPATH,
        },
    },
    core::HRESULT,
};
use zeroize::Zeroizing;

use super::AppResult;

const LIMIT: usize = 5 * 1024 * 1024;

pub(super) struct Login {
    pub origin: String,
    pub username: String,
    pub password: SecretString,
}

pub(super) fn read(owner: HWND) -> AppResult<Option<(Vec<Login>, usize, PathBuf)>> {
    let path = unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        match dialog.Show(Some(owner)) {
            Err(error) if error.code() == HRESULT(0x800704c7_u32 as i32) => return Ok(None),
            result => result?,
        }
        let file = dialog.GetResult()?;
        let raw = file.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(std::slice::from_raw_parts(raw.0, raw.len()));
        CoTaskMemFree(Some(raw.0.cast()));
        PathBuf::from(path)
    };
    read_csv(&path).map(Some)
}

/// Read and parse the chosen CSV, returning the logins, the skipped-row
/// count, and the chosen path (spec 5.5: the caller offers to delete the
/// plaintext file after a successful import).
fn read_csv(path: &Path) -> AppResult<(Vec<Login>, usize, PathBuf)> {
    let mut file = File::open(path)?.take(LIMIT as u64 + 1);
    let mut input = Zeroizing::new(vec![0; LIMIT + 1]);
    let mut length = 0;
    while length < input.len() {
        let count = file.read(&mut input[length..])?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length > LIMIT {
        return Err("Choose a CSV file of 5 MB or less.".into());
    }
    let text = std::str::from_utf8(&input[..length]).map_err(|_| "Choose a UTF-8 CSV file.")?;
    parse(text).map(|(logins, skipped)| (logins, skipped, path.to_path_buf()))
}

/// Permanently delete the imported CSV (not the Recycle Bin, which would
/// keep a plaintext copy). This is an ordinary file deletion; it makes no
/// claim about forensic wiping.
pub(super) fn delete_csv_file(path: &Path) -> AppResult {
    std::fs::remove_file(path)?;
    Ok(())
}

/// After a successful import, ask whether to delete the plaintext CSV now
/// (spec 5.5). Returns `Some(message)` when the user chose Delete but the
/// deletion failed, so the caller can report it without failing the import.
pub(super) fn offer_delete_csv(owner: HWND, path: &Path) -> Option<String> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !super::super::native_dialog::confirm_delete_csv(owner, &file_name) {
        return None;
    }
    match delete_csv_file(path) {
        Ok(()) => None,
        Err(error) => {
            let message = format!(
                "The CSV file {} could not be deleted: {error}",
                path.display()
            );
            super::super::native_dialog::show_message(
                owner,
                "Could not delete the CSV file",
                "The CSV file still exists and contains your passwords in plain text.",
                &message,
            );
            Some(message)
        }
    }
}

pub(super) fn parse(input: &str) -> AppResult<(Vec<Login>, usize)> {
    let mut bytes = input
        .trim_start_matches('\u{feff}')
        .as_bytes()
        .iter()
        .copied()
        .peekable();
    let header = row(&mut bytes)?.ok_or("The CSV is empty.")?;
    let column = |names: &[&[u8]]| {
        header
            .iter()
            .position(|field| names.iter().any(|name| field.eq_ignore_ascii_case(name)))
    };
    let url = column(&[b"url", b"origin", b"login_uri"])
        .ok_or("The CSV needs a URL or origin column.")?;
    let username =
        column(&[b"username", b"login_username"]).ok_or("The CSV needs a username column.")?;
    let password =
        column(&[b"password", b"login_password"]).ok_or("The CSV needs a password column.")?;

    let mut logins = Vec::new();
    let mut skipped = 0;
    while let Some(fields) = row(&mut bytes)? {
        let login = (|| {
            if fields.len() != header.len() || fields[password].is_empty() {
                return None;
            }
            // C3 export neutralizes formula-looking fields with a leading
            // apostrophe; strip it back only when the next byte is one of
            // the neutralized characters (the exact inverse in export.rs).
            // A password that legitimately starts with `'` before an
            // ordinary character is untouched.
            let origin = TabView::login_origin(
                std::str::from_utf8(super::export::deneutralize_bytes(&fields[url])).ok()?,
            )?;
            let username =
                std::str::from_utf8(super::export::deneutralize_bytes(&fields[username]))
                    .ok()?
                    .to_owned();
            let password =
                String::from_utf8(super::export::deneutralize_bytes(&fields[password]).to_vec())
                    .ok()?;
            Some(Login {
                origin,
                username,
                password: SecretString::new(password),
            })
        })();
        if let Some(login) = login {
            logins.push(login);
        } else {
            skipped += 1;
        }
    }
    Ok((logins, skipped))
}

// Parse one RFC 4180 record into zeroizing fields. Quoted fields can contain
// commas, line breaks and escaped quotes.
fn row(
    bytes: &mut std::iter::Peekable<impl Iterator<Item = u8>>,
) -> AppResult<Option<Vec<Zeroizing<Vec<u8>>>>> {
    if bytes.peek().is_none() {
        return Ok(None);
    }
    let mut fields = Vec::new();
    loop {
        let mut field = Zeroizing::new(Vec::new());
        if bytes.next_if_eq(&b'"').is_some() {
            loop {
                match bytes.next() {
                    Some(b'"') if bytes.next_if_eq(&b'"').is_some() => field.push(b'"'),
                    Some(b'"') => break,
                    Some(byte) => field.push(byte),
                    None => return Err("The CSV contains an unclosed quoted field.".into()),
                }
            }
        } else {
            while let Some(byte) = bytes.next_if(|byte| !matches!(byte, b',' | b'\n' | b'\r')) {
                if byte == b'"' {
                    return Err("The CSV contains an unexpected quote.".into());
                }
                field.push(byte);
            }
        }
        fields.push(field);
        match bytes.next() {
            Some(b',') => {}
            Some(b'\r') => {
                bytes.next_if_eq(&b'\n');
                return Ok(Some(fields));
            }
            Some(b'\n') | None => return Ok(Some(fields)),
            _ => return Err("The CSV contains text after a closing quote.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_browser_and_bitwarden_headers() {
        for header in [
            "name,url,username,password",
            "name,origin,username,password",
            "name,login_uri,login_username,login_password",
        ] {
            let input = Zeroizing::new(format!(
                "\u{feff}{header}\r\nTitle,https://EXAMPLE.com:443/login,\"user,x\",\"a\"\"b\r\nc\"\r\nIgnored,androidapp://foo,user,pw\r\n"
            ));
            let (rows, skipped) = parse(&input).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(skipped, 1);
            assert_eq!(rows[0].origin, "https://example.com");
            assert_eq!(rows[0].username, "user,x");
            assert_eq!(rows[0].password.expose(), "a\"b\r\nc");
        }
    }

    #[test]
    fn strips_the_export_apostrophe_only_before_a_neutralized_character() {
        // As written by passwords.export: dangerous first characters carry
        // a leading ', a password starting with ' before a letter does not.
        let input = "name,url,username,password\r\n\
            \"a.test\",\"https://a.test\",\"'=admin\",\"'+plus\"\r\n\
            \"b.test\",\"https://b.test\",\"'-dash\",\"'@at\"\r\n\
            \"c.test\",\"https://c.test\",\"user\",\"'twas-the-night\"\r\n\
            \"d.test\",\"https://d.test\",\"normal\",\"''=doubled\"\r\n";
        let (rows, skipped) = parse(input).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(rows[0].username, "=admin");
        assert_eq!(rows[0].password.expose(), "+plus");
        assert_eq!(rows[1].username, "-dash");
        assert_eq!(rows[1].password.expose(), "@at");
        // Legitimate leading apostrophe before an ordinary character: kept.
        assert_eq!(rows[2].password.expose(), "'twas-the-night");
        // A second ' is not a neutralized character, so nothing is stripped.
        assert_eq!(rows[3].password.expose(), "''=doubled");
    }

    #[test]
    fn rejects_missing_columns_and_unclosed_quotes() {
        assert!(parse("url,username\n").is_err());
        assert!(parse("url,username,password\nhttps://foo.test,u,\"p").is_err());
    }

    #[test]
    fn read_csv_returns_the_chosen_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.csv");
        std::fs::write(
            &path,
            "url,username,password\nhttps://example.com,user,secret\n",
        )
        .unwrap();
        let (rows, skipped, returned) = read_csv(&path).unwrap();
        assert_eq!(returned, path);
        assert_eq!(rows.len(), 1);
        assert_eq!(skipped, 0);
        assert_eq!(rows[0].password.expose(), "secret");
    }

    #[test]
    fn delete_helper_removes_a_file_and_errors_on_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.csv");
        std::fs::write(&path, "url,username,password\n").unwrap();
        delete_csv_file(&path).unwrap();
        assert!(!path.exists());
        assert!(delete_csv_file(&path).is_err());
    }
}
