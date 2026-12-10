//! Opt-out update notice: asks GitHub at most once a day whether a newer
//! release exists. v0.1.6 adds a user-initiated update for installed copies:
//! download the installer, verify it against the release's SHA256SUMS.txt,
//! then hand off to it at exit (`docs/v0.1.6-spec.md`). Nothing is ever
//! downloaded in the background. Pure decisions live here so they can be
//! tested without a network.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use manul_storage::UpdateNotice;
use sha2::{Digest, Sha256};

const API_URL: &str = "https://api.github.com/repos/Chammy01/manul-browser/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/Chammy01/manul-browser/releases/tag/";
const DOWNLOAD_BASE: &str = "https://github.com/Chammy01/manul-browser/releases/download/";
pub const SUMS_NAME: &str = "SHA256SUMS.txt";
const MAX_SUMS: u64 = 64 * 1024;
pub const MAX_INSTALLER: u64 = 64 * 1024 * 1024;
const DOWNLOAD_DIR: &str = "manul-update";
/// Arguments for the in-app upgrade. `/MANULUPDATE=1` makes the installer
/// relaunch Manul when it finishes (`tools/installer/manul.iss`, `IsSelfUpdate`).
pub const INSTALLER_ARGS: [&str; 6] = [
    "/SILENT",
    "/SUPPRESSMSGBOXES",
    "/CURRENTUSER",
    "/NORESTART",
    "/CLOSEAPPLICATIONS",
    "/MANULUPDATE=1",
];
/// At most one request per this long (also the retry spacing after a success).
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: u64 = 256 * 1024;

pub type Version = (u64, u64, u64);

/// `v0.1.4` or `0.1.4` (numbers only; pre-releases and anything else are not
/// offered to the user).
pub fn parse_version(tag: &str) -> Option<Version> {
    let mut parts = tag
        .trim()
        .strip_prefix('v')
        .unwrap_or(tag.trim())
        .split('.');
    let mut next = || {
        let part = parts.next()?;
        (!part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())?
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// The tag shown and linked, rebuilt from numbers so no text from the
/// response ever reaches the UI or a URL.
pub fn tag((major, minor, patch): Version) -> String {
    format!("v{major}.{minor}.{patch}")
}

pub fn release_url(tag: &str) -> String {
    format!("{RELEASE_PAGE}{tag}")
}

/// `tag` is a release newer than `current` (the running build's version).
pub fn is_newer(tag: &str, current: &str) -> bool {
    match (parse_version(tag), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// A new check is due when none succeeded in the last 24 hours (a clock set
/// back counts as due).
pub fn check_due(last_check: Option<u64>, now: u64) -> bool {
    last_check.is_none_or(|last| now < last || now - last >= CHECK_EVERY.as_secs())
}

/// Run one check. `fetch` returns the latest release tag. `None` means
/// nothing changed: checks are off, not due, or the request failed (a failure
/// leaves the last-check time alone, so the next launch tries again).
pub fn run_check(
    enabled: bool,
    notice: &UpdateNotice,
    now: u64,
    current: &str,
    fetch: impl FnOnce() -> Result<String, String>,
) -> Option<UpdateNotice> {
    if !enabled || !check_due(notice.last_check, now) {
        return None;
    }
    let latest = parse_version(&fetch().ok()?)?;
    Some(UpdateNotice {
        last_check: Some(now),
        available: is_newer(&tag(latest), current).then(|| tag(latest)),
    })
}

/// The latest release tag from the GitHub API.
pub fn fetch_latest_tag() -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("Manul")
        .https_only(true)
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let body = agent
        .get(API_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|error| error.to_string())?;
    tag_name(&body)
}

fn tag_name(body: &str) -> Result<String, String> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    json.get("tag_name")
        .and_then(|tag| tag.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "no tag_name in the response".to_owned())
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

// ---- v0.1.6: download, verify, hand off ----

/// `ManulSetup-0.1.6.exe`, built from numbers only.
pub fn installer_name((major, minor, patch): Version) -> String {
    format!("ManulSetup-{major}.{minor}.{patch}.exe")
}

/// The download URL of a release asset. Only names this module builds are
/// passed in; no URL or text from the API response is ever used.
pub fn asset_url(version: Version, name: &str) -> String {
    format!("{DOWNLOAD_BASE}{}/{name}", tag(version))
}

#[derive(Debug, PartialEq, Eq)]
pub enum SumsError {
    /// 1-based line number of a line that is not `<64 hex><sep><name>`.
    Malformed(usize),
    Missing,
    /// The name is listed more than once.
    Ambiguous,
}

/// The SHA-256 published for `name` in a sha256sum-style file. Each line is
/// `<64 hex> *<name>` (binary) or `<64 hex>  <name>` (text); names must match
/// exactly. Blank lines and `#` comments are skipped, anything else is an error.
pub fn expected_hash(sums: &str, name: &str) -> Result<[u8; 32], SumsError> {
    let sums = sums.strip_prefix('\u{feff}').unwrap_or(sums);
    let mut found = None;
    for (index, line) in sums.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let malformed = SumsError::Malformed(index + 1);
        let (hex, rest) = line.split_at_checked(64).ok_or(malformed)?;
        let file = rest
            .strip_prefix(" *")
            .or_else(|| rest.strip_prefix("  "))
            .filter(|file| !file.is_empty())
            .ok_or(SumsError::Malformed(index + 1))?;
        let hash = parse_hash(hex).ok_or(SumsError::Malformed(index + 1))?;
        if file == name {
            if found.is_some() {
                return Err(SumsError::Ambiguous);
            }
            found = Some(hash);
        }
    }
    found.ok_or(SumsError::Missing)
}

fn parse_hash(hex: &str) -> Option<[u8; 32]> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = hex.as_bytes();
    let mut hash = [0; 32];
    for (index, out) in hash.iter_mut().enumerate() {
        *out = digit(bytes[index * 2])? << 4 | digit(bytes[index * 2 + 1])?;
    }
    Some(hash)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadError {
    Network,
    TooLarge,
    Cancelled,
    Io,
    /// SHA256SUMS.txt has no usable entry for the installer.
    NoChecksum,
    Mismatch,
}

impl DownloadError {
    /// Fixed text for Settings; never includes response or error text.
    pub fn message(self, installer: &str) -> String {
        match self {
            Self::Network | Self::TooLarge => {
                "The update could not be downloaded. Check your connection and try again.".into()
            }
            Self::Cancelled => "The update was cancelled. Nothing was installed.".into(),
            Self::Io => "The update could not be saved to the temporary folder. Nothing was installed.".into(),
            Self::NoChecksum => format!(
                "The update could not be verified (no checksum published for {installer}). Nothing was installed."
            ),
            Self::Mismatch => "The downloaded update did not match its published checksum and was deleted. Nothing was installed.".into(),
        }
    }
}

/// Copy `reader` to `writer` while hashing, stopping at `cap` bytes or when
/// `cancel` is set. `progress` gets the running byte count.
pub fn copy_hashed(
    mut reader: impl Read,
    mut writer: impl Write,
    cap: u64,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<[u8; 32], DownloadError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(DownloadError::Network),
        };
        received += read as u64;
        if received > cap {
            return Err(DownloadError::TooLarge);
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|_| DownloadError::Io)?;
        progress(received);
    }
    writer.flush().map_err(|_| DownloadError::Io)?;
    Ok(hasher.finalize().into())
}

/// Download the installer for `version` into `dir` and verify it. `fetch_sums`
/// returns SHA256SUMS.txt; `open_installer` returns the installer body and its
/// length when known. The checksum is required before the installer is
/// fetched. On any failure nothing is left in `dir` for this version.
pub fn download_verified<R: Read>(
    version: Version,
    dir: &Path,
    cancel: &AtomicBool,
    fetch_sums: impl FnOnce() -> Result<String, DownloadError>,
    open_installer: impl FnOnce() -> Result<(R, Option<u64>), DownloadError>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, DownloadError> {
    let name = installer_name(version);
    let expected = expected_hash(&fetch_sums()?, &name).map_err(|_| DownloadError::NoChecksum)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }
    fs::create_dir_all(dir).map_err(|_| DownloadError::Io)?;
    let path = dir.join(&name);
    let part = dir.join(format!("{name}.part"));
    let result = (|| {
        let (body, total) = open_installer()?;
        if total.is_some_and(|total| total > MAX_INSTALLER) {
            return Err(DownloadError::TooLarge);
        }
        let file = fs::File::create(&part).map_err(|_| DownloadError::Io)?;
        let mut file = io::BufWriter::new(file);
        let actual = copy_hashed(body, &mut file, MAX_INSTALLER, cancel, |received| {
            progress(received, total)
        })?;
        file.into_inner()
            .map_err(|_| DownloadError::Io)?
            .sync_all()
            .map_err(|_| DownloadError::Io)?;
        if actual != expected {
            return Err(DownloadError::Mismatch);
        }
        let _ = fs::remove_file(&path);
        fs::rename(&part, &path).map_err(|_| DownloadError::Io)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&part);
        return Err(error);
    }
    Ok(path)
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("Manul")
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(15 * 60)))
        .build()
        .into()
}

/// The network side of [`download_verified`].
pub fn download_installer(
    version: Version,
    cancel: &AtomicBool,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, DownloadError> {
    let agent = download_agent();
    let fetch_sums = || {
        agent
            .get(asset_url(version, SUMS_NAME))
            .call()
            .map_err(|_| DownloadError::Network)?
            .body_mut()
            .with_config()
            .limit(MAX_SUMS)
            .read_to_string()
            .map_err(|_| DownloadError::NoChecksum)
    };
    let open_installer = || {
        let response = agent
            .get(asset_url(version, &installer_name(version)))
            .call()
            .map_err(|_| DownloadError::Network)?;
        let body = response.into_body();
        let total = body.content_length();
        Ok((body.into_reader(), total))
    };
    download_verified(
        version,
        &download_dir(),
        cancel,
        fetch_sums,
        open_installer,
        progress,
    )
}

pub fn download_dir() -> PathBuf {
    std::env::temp_dir().join(DOWNLOAD_DIR)
}

/// Remove leftovers: `.part` files and the installer of a finished update.
/// A file still in use (the installer that just relaunched Manul) stays.
pub fn clean_download_dir() {
    let Ok(entries) = fs::read_dir(download_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let _ = fs::remove_dir(download_dir());
}

static PENDING_INSTALLER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Run this verified installer once Manul has saved and closed everything.
pub fn set_pending_installer(path: PathBuf) {
    *PENDING_INSTALLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

pub fn take_pending_installer() -> Option<PathBuf> {
    PENDING_INSTALLER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// Start the installer detached; Manul exits right after.
pub fn spawn_installer(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut command = Command::new(path);
    command
        .args(INSTALLER_ARGS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
    }
    command.spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn parses_release_tags() {
        assert_eq!(parse_version("v0.1.4"), Some((0, 1, 4)));
        assert_eq!(parse_version("0.1.10"), Some((0, 1, 10)));
        for bad in [
            "",
            "v",
            "v1",
            "v1.2",
            "v1.2.3.4",
            "v1.2.x",
            "v1.2.3-beta",
            "v-1.2.3",
            "vv1.2.3",
            "1..3",
            "v1.2.3 ",
            "v1.2.99999999999",
        ] {
            // Trailing whitespace is trimmed; everything else is refused.
            let expected = (bad == "v1.2.3 ").then_some((1, 2, 3));
            assert_eq!(parse_version(bad), expected, "{bad:?}");
        }
        assert_eq!(tag((0, 1, 4)), "v0.1.4");
        assert_eq!(
            release_url(&tag((0, 1, 4))),
            "https://github.com/Chammy01/manul-browser/releases/tag/v0.1.4"
        );
    }

    #[test]
    fn compares_numerically_not_as_text() {
        let notice = UpdateNotice::default();
        let newer = |current: &str, latest: &str| {
            run_check(true, &notice, 100, current, || Ok(latest.to_owned()))
                .unwrap()
                .available
        };
        assert_eq!(newer("0.1.3", "v0.1.4").as_deref(), Some("v0.1.4"));
        assert_eq!(newer("0.1.9", "v0.1.10").as_deref(), Some("v0.1.10"));
        assert_eq!(newer("0.2.0", "v0.1.10"), None);
        assert_eq!(newer("0.1.3", "v0.1.3"), None);
        assert_eq!(newer("1.0.0", "v0.9.9"), None);
        // A running build with an odd version string never claims an update.
        assert_eq!(newer("dev", "v0.1.4"), None);
    }

    #[test]
    fn a_stored_notice_stops_showing_once_the_app_is_updated() {
        assert!(is_newer("v0.1.4", "0.1.3"));
        assert!(!is_newer("v0.1.4", "0.1.4"));
        assert!(!is_newer("v0.1.4", "0.1.5"));
        assert!(!is_newer("garbage", "0.1.3"));
    }

    #[test]
    fn checks_at_most_once_a_day() {
        assert!(check_due(None, 5));
        assert!(!check_due(Some(1000), 1000 + DAY - 1));
        assert!(check_due(Some(1000), 1000 + DAY));
        assert!(check_due(Some(5000), 100), "clock set back");
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok("v0.2.0".to_owned())
        };
        let recent = UpdateNotice {
            last_check: Some(1000),
            available: None,
        };
        assert_eq!(
            run_check(true, &recent, 1000 + DAY - 1, "0.1.3", fetch),
            None
        );
        assert_eq!(calls.get(), 0);
        let done = run_check(true, &recent, 1000 + DAY, "0.1.3", fetch).unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(done.last_check, Some(1000 + DAY));
        assert_eq!(done.available.as_deref(), Some("v0.2.0"));
    }

    #[test]
    fn off_makes_no_request() {
        let calls = Cell::new(0);
        let result = run_check(false, &UpdateNotice::default(), 100, "0.1.3", || {
            calls.set(calls.get() + 1);
            Ok("v9.9.9".to_owned())
        });
        assert_eq!(result, None);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn failures_and_junk_leave_the_notice_alone() {
        let notice = UpdateNotice {
            last_check: Some(1),
            available: Some("v0.1.4".into()),
        };
        for fetch in [
            Err("offline".to_owned()),
            Ok("not a version".to_owned()),
            Ok("v1.2.3-rc1".to_owned()),
        ] {
            assert_eq!(run_check(true, &notice, 10 * DAY, "0.1.3", || fetch), None);
        }
    }

    #[test]
    fn reads_tag_name_from_the_api_body() {
        assert_eq!(
            tag_name(r#"{"id":1,"tag_name":"v0.1.4","name":"Manul v0.1.4"}"#).unwrap(),
            "v0.1.4"
        );
        assert!(tag_name("{}").is_err());
        assert!(tag_name("<html>").is_err());
        assert!(tag_name(r#"{"tag_name":4}"#).is_err());
    }

    // ---- v0.1.6 ----

    /// The v0.1.5 release's SHA256SUMS.txt, verbatim.
    const SUMS_V015: &str = "7f33cbf0fb4383556f2bd06562f177e100823b4a6fb21e52db0a96a00323a284 *ManulSetup-0.1.5.exe\n\
fd356fe7012f644aeef290f03720ea9664c68c6b80f08c524b12dc47edfdbc52 *manul-v0.1.5-win-x64.zip\n";
    const HASH_A: &str = "7f33cbf0fb4383556f2bd06562f177e100823b4a6fb21e52db0a96a00323a284";

    fn hex(hash: [u8; 32]) -> String {
        hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sha(data: &[u8]) -> String {
        hex(Sha256::digest(data).into())
    }

    #[test]
    fn builds_asset_names_and_urls_from_numbers() {
        assert_eq!(installer_name((0, 1, 6)), "ManulSetup-0.1.6.exe");
        assert_eq!(installer_name((10, 0, 123)), "ManulSetup-10.0.123.exe");
        assert_eq!(
            asset_url((0, 1, 6), &installer_name((0, 1, 6))),
            "https://github.com/Chammy01/manul-browser/releases/download/v0.1.6/ManulSetup-0.1.6.exe"
        );
        assert_eq!(
            asset_url((0, 1, 6), SUMS_NAME),
            "https://github.com/Chammy01/manul-browser/releases/download/v0.1.6/SHA256SUMS.txt"
        );
    }

    #[test]
    fn reads_the_real_release_sums_file() {
        let hash = expected_hash(SUMS_V015, "ManulSetup-0.1.5.exe").unwrap();
        assert_eq!(hex(hash), HASH_A);
        let zip = expected_hash(SUMS_V015, "manul-v0.1.5-win-x64.zip").unwrap();
        assert_eq!(
            hex(zip),
            "fd356fe7012f644aeef290f03720ea9664c68c6b80f08c524b12dc47edfdbc52"
        );
    }

    #[test]
    fn accepts_text_mode_uppercase_crlf_bom_and_comments() {
        let upper = HASH_A.to_uppercase();
        let sums = format!("\u{feff}# release sums\r\n\r\n{upper}  ManulSetup-0.1.5.exe\r\n");
        assert_eq!(
            hex(expected_hash(&sums, "ManulSetup-0.1.5.exe").unwrap()),
            HASH_A
        );
    }

    #[test]
    fn refuses_anything_but_an_exact_single_entry() {
        let name = "ManulSetup-0.1.5.exe";
        assert_eq!(expected_hash("", name), Err(SumsError::Missing));
        assert_eq!(
            expected_hash(SUMS_V015, "ManulSetup-0.1.6.exe"),
            Err(SumsError::Missing)
        );
        // Case, path prefixes and globs never match.
        let line = |file: &str| format!("{HASH_A} *{file}\n");
        for other in [
            "manulsetup-0.1.5.exe",
            "./ManulSetup-0.1.5.exe",
            "dir/ManulSetup-0.1.5.exe",
            "ManulSetup-0.1.5.exe ",
        ] {
            assert_eq!(
                expected_hash(&line(other), name),
                Err(SumsError::Missing),
                "{other:?}"
            );
        }
        // Listed twice is ambiguous even when both hashes agree.
        assert_eq!(
            expected_hash(&format!("{}{}", line(name), line(name)), name),
            Err(SumsError::Ambiguous)
        );
        let short = &HASH_A[..63];
        let long = format!("{HASH_A}0");
        let not_hex = format!("{}g", &HASH_A[..63]);
        for bad in [
            format!("{short} *{name}"),
            format!("{long} *{name}"),
            format!("{not_hex} *{name}"),
            format!("{HASH_A} {name}"),
            format!("{HASH_A}*{name}"),
            format!("{HASH_A} *"),
            "garbage".to_owned(),
            format!("é{}", &HASH_A[..63]),
        ] {
            assert_eq!(
                expected_hash(&format!("{}{bad}\n", line("other.zip")), name),
                Err(SumsError::Malformed(2)),
                "{bad:?}"
            );
        }
    }

    /// Hands out data in uneven chunks, like a network body.
    struct Chunked<'a>(&'a [u8], usize);

    impl Read for Chunked<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = self.1 % 7 + 1;
            let n = self.0.len().min(buf.len()).min(self.1 * 997);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn streaming_hash_equals_one_shot_hash() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut out = Vec::new();
        let mut last = 0;
        let hash = copy_hashed(
            Chunked(&data, 0),
            &mut out,
            MAX_INSTALLER,
            &AtomicBool::new(false),
            |n| last = n,
        )
        .unwrap();
        assert_eq!(hex(hash), sha(&data));
        assert_eq!(out, data);
        assert_eq!(last, data.len() as u64);
        assert_eq!(
            hex(copy_hashed(&b"abc"[..], io::sink(), 3, &AtomicBool::new(false), |_| {}).unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            copy_hashed(&b"abcd"[..], io::sink(), 3, &AtomicBool::new(false), |_| {}),
            Err(DownloadError::TooLarge)
        );
        assert_eq!(
            copy_hashed(&b"abc"[..], io::sink(), 3, &AtomicBool::new(true), |_| {}),
            Err(DownloadError::Cancelled)
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("manul-update-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn verified_download_lands_under_its_final_name() {
        let dir = temp_dir("ok");
        let body = b"installer bytes".to_vec();
        let sums = format!("{} *ManulSetup-0.1.6.exe\n", sha(&body));
        let path = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            || Ok(sums),
            || Ok((&body[..], Some(body.len() as u64))),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(path, dir.join("ManulSetup-0.1.6.exe"));
        assert_eq!(fs::read(&path).unwrap(), body);
        assert_eq!(files_in(&dir), ["ManulSetup-0.1.6.exe"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mismatch_deletes_the_download() {
        let dir = temp_dir("mismatch");
        let sums = format!("{} *ManulSetup-0.1.6.exe\n", sha(b"the real installer"));
        let result = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            || Ok(sums),
            || Ok((&b"tampered"[..], None)),
            |_, _| {},
        );
        assert_eq!(result, Err(DownloadError::Mismatch));
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_checksum_means_no_installer_request() {
        let dir = temp_dir("nosum");
        for sums in [
            Ok(format!("{HASH_A} *ManulSetup-0.1.5.exe\n")),
            Ok("not a sums file".to_owned()),
            Err(DownloadError::Network),
        ] {
            let expect = match &sums {
                Err(error) => *error,
                Ok(_) => DownloadError::NoChecksum,
            };
            let opened = Cell::new(false);
            let result = download_verified(
                (0, 1, 6),
                &dir,
                &AtomicBool::new(false),
                || sums,
                || {
                    opened.set(true);
                    Ok((&b"x"[..], None))
                },
                |_, _| {},
            );
            assert_eq!(result, Err(expect));
            assert!(!opened.get(), "installer fetched without a checksum");
        }
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_or_cancelled_downloads_leave_nothing() {
        let dir = temp_dir("big");
        let sums = format!("{HASH_A} *ManulSetup-0.1.6.exe\n");
        let big = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            || Ok(sums.clone()),
            || Ok((&b""[..], Some(MAX_INSTALLER + 1))),
            |_, _| {},
        );
        assert_eq!(big, Err(DownloadError::TooLarge));
        let cancel = AtomicBool::new(false);
        let data = vec![7u8; 200_000];
        let cancelled = download_verified(
            (0, 1, 6),
            &dir,
            &cancel,
            || Ok(sums),
            || Ok((Chunked(&data, 0), None)),
            |received, _| {
                if received > 50_000 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert_eq!(cancelled, Err(DownloadError::Cancelled));
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn installer_arguments_relaunch_per_user_and_silently() {
        assert_eq!(
            INSTALLER_ARGS.join(" "),
            "/SILENT /SUPPRESSMSGBOXES /CURRENTUSER /NORESTART /CLOSEAPPLICATIONS /MANULUPDATE=1"
        );
        let messages = [
            DownloadError::Network,
            DownloadError::NoChecksum,
            DownloadError::Mismatch,
        ]
        .map(|error| error.message("ManulSetup-0.1.6.exe"));
        assert!(messages[1].contains("ManulSetup-0.1.6.exe"));
        assert!(messages.iter().all(|m| m.ends_with('.')));
    }
}
