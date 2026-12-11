//! Opt-out update notice: asks GitHub at most once a day whether a newer
//! release exists. v0.1.6 adds a user-initiated update for installed copies:
//! download the installer, verify it against the release's SHA256SUMS.txt,
//! then hand off to it at exit (`docs/v0.1.6-spec.md`). The automatic check
//! never downloads anything; only a Settings click (the manual check or the
//! "Download & restart" confirmation) starts a download. Pure decisions
//! live here so they can be tested without a network.

use std::{
    ffi::c_void,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(test)]
use base64::{Engine as _, engine::general_purpose::STANDARD};
use manul_storage::UpdateNotice;
use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
            TokenOwner, TokenUser,
        },
        Storage::FileSystem::CreateDirectoryW,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::{PCWSTR, PWSTR},
};

#[path = "update_keys.rs"]
mod update_keys;

const API_URL: &str = "https://api.github.com/repos/Chammy01/manul-browser/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/Chammy01/manul-browser/releases/tag/";
const DOWNLOAD_BASE: &str = "https://github.com/Chammy01/manul-browser/releases/download/";
pub const SUMS_NAME: &str = "SHA256SUMS.txt";
/// The detached signature of `SHA256SUMS.txt` (v0.1.9 H1).
pub const SIG_NAME: &str = "SHA256SUMS.txt.sig";
const MAX_SUMS: u64 = 64 * 1024;
const MAX_SIG: u64 = 256;
/// Domain separation: the key signs nothing but release checksum files.
const SIG_DOMAIN: &[u8] = b"manul-release-sums-v1\n";
#[cfg(test)]
const SIG_PREFIX: &str = "manul-sig-v1 ";
pub const MAX_INSTALLER: u64 = 64 * 1024 * 1024;
/// Old (<= 0.1.8) staging folder under `%TEMP%`; only cleaned up now.
const LEGACY_DOWNLOAD_DIR: &str = "manul-update";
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
    /// The checksum file has no valid signature from an embedded release key
    /// (missing, malformed or not verifying). There is no unsigned fallback.
    BadSignature,
}

impl DownloadError {
    /// Fixed text for Settings; never includes response or error text.
    pub fn message(self, installer: &str) -> String {
        match self {
            Self::Network | Self::TooLarge => {
                "The update could not be downloaded. Check your connection and try again.".into()
            }
            Self::Cancelled => "The update was cancelled. Nothing was installed.".into(),
            Self::Io => "The update could not be saved to the update folder. Nothing was installed.".into(),
            Self::NoChecksum => format!(
                "The update could not be verified (no checksum published for {installer}). Nothing was installed."
            ),
            Self::Mismatch => "The downloaded update did not match its published checksum and was deleted. Nothing was installed.".into(),
            Self::BadSignature => "The update could not be verified (signature). Nothing was installed.".into(),
        }
    }
}

/// `manul-sig-v1 <base64 of 64 bytes>` plus an optional line ending, at most
/// [`MAX_SIG`] bytes. Anything else is `None`.
/// Check the detached signature of the exact `sums` bytes against `keys`
/// (standard-base64 public keys; unusable or empty ones are skipped). Valid if
/// any key verifies; with no usable key this always fails (fail closed). The
/// parsing/verification itself is shared with the scriptlet manifest check
/// (`manul_shields::library::verify_detached`).
pub fn verify_sums_signature(sums: &[u8], sig: &[u8], keys: &[&str]) -> Result<(), DownloadError> {
    manul_shields::library::verify_detached(SIG_DOMAIN, sums, sig, keys)
        .then_some(())
        .ok_or(DownloadError::BadSignature)
}

/// Verifier for signed scriptlet-library manifests, against the same embedded
/// release keys as the updater (`CURRENT`/`NEXT`), domain-separated so a
/// release-checksum signature can never verify a scriptlet manifest.
pub fn manifest_verifier() -> manul_shields::library::ManifestVerifier {
    let keys = update_keys::embedded();
    std::sync::Arc::new(move |message, sig| {
        manul_shields::library::verify_detached(
            manul_shields::library::manifest::MANIFEST_SIG_DOMAIN,
            message,
            sig,
            &keys,
        )
    })
}

/// Verify first, then hand the authenticated bytes to `parse`. `parse` never
/// runs on unauthenticated text.
pub fn authenticate_sums<T>(
    sums: &[u8],
    sig: &[u8],
    keys: &[&str],
    parse: impl FnOnce(&[u8]) -> T,
) -> Result<T, DownloadError> {
    verify_sums_signature(sums, sig, keys)?;
    Ok(parse(sums))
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

/// A downloaded installer that passed every check, and the SHA-256 it was
/// verified against (re-checked right before it runs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub path: PathBuf,
    pub sha256: [u8; 32],
}

/// Download the installer for `version` into `dir` and verify it.
/// `fetch_sums` returns `SHA256SUMS.txt` and its detached signature (bytes);
/// `open_installer` returns the installer body and its length when known.
/// The signature is checked against `keys` before the checksum text is parsed,
/// and the checksum is required before the installer is fetched. On any
/// failure nothing is left in `dir` for this version.
pub fn download_verified<R: Read>(
    version: Version,
    dir: &Path,
    cancel: &AtomicBool,
    keys: &[&str],
    fetch_sums: impl FnOnce() -> Result<(Vec<u8>, Vec<u8>), DownloadError>,
    open_installer: impl FnOnce() -> Result<(R, Option<u64>), DownloadError>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Staged, DownloadError> {
    let name = installer_name(version);
    let (sums, sig) = fetch_sums()?;
    let expected = authenticate_sums(&sums, &sig, keys, |sums| {
        let text = std::str::from_utf8(sums).map_err(|_| DownloadError::NoChecksum)?;
        expected_hash(text, &name).map_err(|_| DownloadError::NoChecksum)
    })??;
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
    Ok(Staged {
        path,
        sha256: expected,
    })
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
) -> Result<Staged, DownloadError> {
    let agent = download_agent();
    let dir = staging_dir().ok_or(DownloadError::Io)?;
    prepare_staging_dir(&dir).map_err(|_| DownloadError::Io)?;
    let fetch_sums = || {
        let sums = agent
            .get(asset_url(version, SUMS_NAME))
            .call()
            .map_err(|_| DownloadError::Network)?
            .body_mut()
            .with_config()
            .limit(MAX_SUMS)
            .read_to_vec()
            .map_err(|_| DownloadError::NoChecksum)?;
        // A missing, oversize or unreadable signature is a rejection; only a
        // transport failure is reported as a network problem.
        let sig = match agent.get(asset_url(version, SIG_NAME)).call() {
            Ok(mut response) => response
                .body_mut()
                .with_config()
                .limit(MAX_SIG)
                .read_to_vec()
                .map_err(|_| DownloadError::BadSignature)?,
            Err(ureq::Error::StatusCode(_)) => return Err(DownloadError::BadSignature),
            Err(_) => return Err(DownloadError::Network),
        };
        Ok((sums, sig))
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
        &dir,
        cancel,
        &update_keys::embedded(),
        fetch_sums,
        open_installer,
        progress,
    )
}

// ---- v0.1.9 H1: private staging folder ----

/// `%LOCALAPPDATA%\Manul\updates`, next to the profile. `None` when
/// `LOCALAPPDATA` is not an absolute path.
pub fn staging_dir() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    base.is_absolute()
        .then(|| base.join("Manul").join("updates"))
}

/// Protected DACL with one inheritable full-control entry for `sid`.
fn staging_sddl(sid: &str) -> String {
    format!("D:PAI(A;OICI;FA;;;{sid})")
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sid_to_string(sid: PSID) -> io::Result<String> {
    unsafe {
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text)?;
        let result = text.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        result
    }
}

/// A SID from the current process token: `TokenUser` or `TokenOwner`.
fn token_sid(class: TOKEN_INFORMATION_CLASS) -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, class, None, 0, &mut len);
        // u64 backing keeps the TOKEN_USER / TOKEN_OWNER view aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let read = GetTokenInformation(
            token,
            class,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        read?;
        // Both structs are a single leading SID pointer.
        let sid = if class == TokenOwner {
            (*(buf.as_ptr().cast::<TOKEN_OWNER>())).Owner
        } else {
            (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid
        };
        sid_to_string(sid)
    }
}

fn current_user_sid() -> io::Result<String> {
    token_sid(TokenUser)
}

/// The owner Windows gives objects this process creates. It is the user for a
/// normal token but the Administrators group for an elevated one.
fn token_default_owner_sid() -> io::Result<String> {
    token_sid(TokenOwner)
}

/// The owner of `path` as a SID string.
fn owner_sid(path: &Path) -> io::Result<String> {
    let path = wide(&path.to_string_lossy());
    unsafe {
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let status = GetNamedSecurityInfoW(
            PCWSTR(path.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        );
        if status.is_err() {
            return Err(io::Error::from_raw_os_error(status.0 as i32));
        }
        let text = sid_to_string(owner);
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        text
    }
}

fn is_reparse_point(path: &Path) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    Ok(fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Create `dir` with an owner-only, protected, inheritable DACL, or accept an
/// existing one that is a real directory owned by `user_sid` or by
/// `default_owner` (this process's `TokenOwner`, see [`token_default_owner_sid`]).
/// The DACL is always user-only. A reparse point (junction, symlink) or a
/// foreign owner is refused, never followed.
fn prepare_dir(dir: &Path, user_sid: &str, default_owner: Option<&str>) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    let sddl = wide(&staging_sddl(user_sid));
    let name = wide(&dir.to_string_lossy());
    let created = unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let created = CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&attributes));
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        created
    };
    match created {
        Ok(()) => return Ok(()),
        Err(error) if error.code() == ERROR_ALREADY_EXISTS.to_hresult() => {}
        Err(error) => return Err(error.into()),
    }
    if is_reparse_point(dir)? || !fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::other("update folder is a link or not a folder"));
    }
    let owner = owner_sid(dir)?;
    if owner != user_sid && default_owner != Some(owner.as_str()) {
        return Err(io::Error::other("update folder is owned by someone else"));
    }
    Ok(())
}

/// [`prepare_dir`] for the current user.
pub fn prepare_staging_dir(dir: &Path) -> io::Result<()> {
    // A failed owner lookup only narrows what is accepted (user SID alone).
    prepare_dir(
        dir,
        &current_user_sid()?,
        token_default_owner_sid().ok().as_deref(),
    )
}

/// Delete the files of a leftover staging folder (never through a link) and
/// then the folder itself.
fn clean_dir(dir: &Path) {
    if !is_reparse_point(dir).is_ok_and(|link| !link) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let _ = fs::remove_dir(dir);
}

/// Remove leftovers: `.part` files and the installer of a finished update, in
/// the staging folder and (once, v0.1.9) in the old `%TEMP%\manul-update`.
/// A file still in use (the installer that just relaunched Manul) stays.
pub fn clean_download_dir() {
    if let Some(dir) = staging_dir() {
        clean_dir(&dir);
    }
    clean_dir(&std::env::temp_dir().join(LEGACY_DOWNLOAD_DIR));
}

/// A verified installer waiting for exit, with the digest it must still match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInstaller {
    pub path: PathBuf,
    pub sha256: [u8; 32],
}

static PENDING_INSTALLER: Mutex<Option<PendingInstaller>> = Mutex::new(None);

/// Run this verified installer once Manul has saved and closed everything.
pub fn set_pending_installer(staged: Staged) {
    *PENDING_INSTALLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(PendingInstaller {
        path: staged.path,
        sha256: staged.sha256,
    });
}

pub fn take_pending_installer() -> Option<PendingInstaller> {
    PENDING_INSTALLER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// Re-hash `path` under a read-sharing handle (writers, renames and deletes
/// are denied while it is open), compare with `expected`, and run `run` while
/// the handle is still held. A mismatch deletes the file and runs nothing.
fn rehash_then(
    path: &Path,
    expected: &[u8; 32],
    run: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    let actual = copy_hashed(
        &mut file,
        io::sink(),
        MAX_INSTALLER,
        &AtomicBool::new(false),
        |_| {},
    )
    .map_err(|_| io::Error::other("the update could not be read back"))?;
    if actual != *expected {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(io::Error::other(
            "The update changed on disk and was not run.",
        ));
    }
    let result = run(path);
    drop(file);
    result
}

/// Start the installer detached after re-checking it against the verified
/// digest; Manul exits right after.
pub fn spawn_installer(pending: &PendingInstaller) -> io::Result<()> {
    rehash_then(&pending.path, &pending.sha256, spawn_detached)
}

fn spawn_detached(path: &Path) -> io::Result<()> {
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

    // ---- v0.1.9 H1: signatures ----

    use ed25519_dalek::{Signer, SigningKey};

    /// A throwaway keypair: the signing key and its base64 public key.
    fn keypair(seed: u8) -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        (key, public)
    }

    fn raw_sig(key: &SigningKey, message: &[u8]) -> [u8; 64] {
        key.sign(message).to_bytes()
    }

    fn sig_file(raw: &[u8]) -> Vec<u8> {
        format!("{SIG_PREFIX}{}\n", STANDARD.encode(raw)).into_bytes()
    }

    /// The release signature of `sums`, as `release_sign sign` writes it.
    fn sign(key: &SigningKey, sums: &[u8]) -> Vec<u8> {
        let mut message = SIG_DOMAIN.to_vec();
        message.extend_from_slice(sums);
        sig_file(&raw_sig(key, &message))
    }

    fn sums_for(name: &str, body: &[u8]) -> String {
        format!("{} *{name}\n", sha(body))
    }

    type SumsAndSig = Result<(Vec<u8>, Vec<u8>), DownloadError>;

    fn fetch(
        sums: &str,
        key: &SigningKey,
    ) -> impl FnOnce() -> Result<(Vec<u8>, Vec<u8>), DownloadError> {
        let sums = sums.as_bytes().to_vec();
        let sig = sign(key, &sums);
        move || Ok((sums, sig))
    }

    #[test]
    fn a_valid_signature_is_accepted() {
        let (key, public) = keypair(1);
        let sums = SUMS_V015.as_bytes();
        assert_eq!(
            verify_sums_signature(sums, &sign(&key, sums), &[&public]),
            Ok(())
        );
        // Line ending variants of the one-line file.
        let line = sign(&key, sums);
        let bare = &line[..line.len() - 1];
        assert_eq!(verify_sums_signature(sums, bare, &[&public]), Ok(()));
        let crlf = [bare, b"\r\n"].concat();
        assert_eq!(verify_sums_signature(sums, &crlf, &[&public]), Ok(()));
    }

    #[test]
    fn a_flipped_signature_byte_is_rejected() {
        let (key, public) = keypair(1);
        let sums = SUMS_V015.as_bytes();
        let mut message = SIG_DOMAIN.to_vec();
        message.extend_from_slice(sums);
        for index in [0, 31, 32, 63] {
            let mut raw = raw_sig(&key, &message);
            raw[index] ^= 1;
            assert_eq!(
                verify_sums_signature(sums, &sig_file(&raw), &[&public]),
                Err(DownloadError::BadSignature),
                "byte {index}"
            );
        }
    }

    #[test]
    fn a_flipped_sums_byte_is_rejected() {
        let (key, public) = keypair(1);
        let sums = SUMS_V015.as_bytes().to_vec();
        let sig = sign(&key, &sums);
        for index in [0, 10, sums.len() - 1] {
            let mut tampered = sums.clone();
            tampered[index] ^= 1;
            assert_eq!(
                verify_sums_signature(&tampered, &sig, &[&public]),
                Err(DownloadError::BadSignature),
                "byte {index}"
            );
        }
        let longer = [&sums[..], b"\n"].concat();
        assert_eq!(
            verify_sums_signature(&longer, &sig, &[&public]),
            Err(DownloadError::BadSignature)
        );
    }

    #[test]
    fn the_wrong_key_or_no_key_is_rejected() {
        let (key, _) = keypair(1);
        let (_, other) = keypair(2);
        let sums = SUMS_V015.as_bytes();
        let sig = sign(&key, sums);
        assert_eq!(
            verify_sums_signature(sums, &sig, &[&other]),
            Err(DownloadError::BadSignature)
        );
        // Unconfigured (empty) or unusable keys never verify anything.
        for keys in [vec![], vec![""], vec!["", ""], vec!["not base64!", "AAAA"]] {
            assert_eq!(
                verify_sums_signature(sums, &sig, &keys),
                Err(DownloadError::BadSignature),
                "{keys:?}"
            );
        }
        // The shipped build has no real keys until the lead pastes them in.
        for key in update_keys::embedded() {
            assert_eq!(STANDARD.decode(key).map(|k| k.len()).ok(), Some(32));
        }
    }

    #[test]
    fn malformed_signature_files_are_rejected() {
        let (key, public) = keypair(1);
        let sums = SUMS_V015.as_bytes();
        let good = sign(&key, sums);
        let b64 = std::str::from_utf8(&good).unwrap()[SIG_PREFIX.len()..].trim_end();
        let mut message = SIG_DOMAIN.to_vec();
        message.extend_from_slice(sums);
        let raw = raw_sig(&key, &message);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("missing", Vec::new()),
            ("oversize", [&good[..], &[b' '; 300][..]].concat()),
            (
                "oversize payload",
                format!("{SIG_PREFIX}{}\n", "A".repeat(300)).into_bytes(),
            ),
            (
                "bad base64",
                format!("{SIG_PREFIX}!!!{}\n", &b64[3..]).into_bytes(),
            ),
            ("wrong prefix", format!("manul-sig-v2 {b64}\n").into_bytes()),
            ("no prefix", format!("{b64}\n").into_bytes()),
            ("no space", format!("manul-sig-v1{b64}\n").into_bytes()),
            ("short signature", sig_file(&raw[..63])),
            ("long signature", sig_file(&[&raw[..], &[0u8][..]].concat())),
            ("not utf-8", vec![0xff; 20]),
            ("two lines", [&good[..], &good[..]].concat()),
            ("leading space", [&b" "[..], &good[..]].concat()),
        ];
        for (what, sig) in cases {
            assert_eq!(
                verify_sums_signature(sums, &sig, &[&public]),
                Err(DownloadError::BadSignature),
                "{what}"
            );
        }
    }

    #[test]
    fn current_only_and_next_only_keys_both_verify() {
        let (current_key, current) = keypair(1);
        let (next_key, next) = keypair(2);
        let (_, stranger) = keypair(3);
        let sums = SUMS_V015.as_bytes();
        // Signed with CURRENT, only CURRENT configured (NEXT unset) and vice versa.
        assert_eq!(
            verify_sums_signature(sums, &sign(&current_key, sums), &[&current, ""]),
            Ok(())
        );
        assert_eq!(
            verify_sums_signature(sums, &sign(&next_key, sums), &["", &next]),
            Ok(())
        );
        // Both configured: a signature from either verifies, a third key does not.
        let both = [current.as_str(), next.as_str()];
        assert_eq!(
            verify_sums_signature(sums, &sign(&current_key, sums), &both),
            Ok(())
        );
        assert_eq!(
            verify_sums_signature(sums, &sign(&next_key, sums), &both),
            Ok(())
        );
        let outsider = SigningKey::from_bytes(&[3; 32]);
        assert_eq!(
            verify_sums_signature(sums, &sign(&outsider, sums), &both),
            Err(DownloadError::BadSignature)
        );
        assert_eq!(
            verify_sums_signature(sums, &sign(&outsider, sums), &[&stranger]),
            Ok(())
        );
        // Only the other key is configured: the signature does not carry over.
        assert_eq!(
            verify_sums_signature(sums, &sign(&current_key, sums), &["", &next]),
            Err(DownloadError::BadSignature)
        );
    }

    #[test]
    fn the_domain_prefix_is_required() {
        let (key, public) = keypair(1);
        let sums = SUMS_V015.as_bytes();
        // A signature over the bare sums (no domain prefix) must not verify.
        let bare = sig_file(&raw_sig(&key, sums));
        assert_eq!(
            verify_sums_signature(sums, &bare, &[&public]),
            Err(DownloadError::BadSignature)
        );
        let mut other_domain = b"manul-release-sums-v2\n".to_vec();
        other_domain.extend_from_slice(sums);
        assert_eq!(
            verify_sums_signature(sums, &sig_file(&raw_sig(&key, &other_domain)), &[&public]),
            Err(DownloadError::BadSignature)
        );
        assert_eq!(
            verify_sums_signature(sums, &sign(&key, sums), &[&public]),
            Ok(())
        );
    }

    #[test]
    fn manifest_verifier_accepts_current_and_next_keys_only() {
        let manifest = br#"{"schema":1,"sequence":1}"#;
        let sign_manifest = |key: &SigningKey, message: &[u8]| {
            let mut signed = manul_shields::library::manifest::MANIFEST_SIG_DOMAIN.to_vec();
            signed.extend_from_slice(message);
            sig_file(&raw_sig(key, &signed))
        };
        let (current_key, current) = keypair(1);
        let (next_key, next) = keypair(2);
        let (outsider_key, _) = keypair(3);
        // Both embedded slots verify (the closure reads update_keys in the
        // shipped binary; here the keys are injected the same way via
        // verify_detached with throwaway keys).
        for keys in [
            vec![current.as_str(), ""],
            vec![next.as_str()],
            vec!["", next.as_str()],
        ] {
            let key = if keys.contains(&current.as_str()) {
                &current_key
            } else {
                &next_key
            };
            assert!(keys.iter().any(|k| {
                manul_shields::library::verify_detached(
                    manul_shields::library::manifest::MANIFEST_SIG_DOMAIN,
                    manifest,
                    &sign_manifest(key, manifest),
                    &[k],
                )
            }));
        }
        let verifier = |message: &[u8], sig: &[u8]| {
            manul_shields::library::verify_detached(
                manul_shields::library::manifest::MANIFEST_SIG_DOMAIN,
                message,
                sig,
                &[current.as_str(), next.as_str()],
            )
        };
        assert!(verifier(manifest, &sign_manifest(&current_key, manifest)));
        assert!(verifier(manifest, &sign_manifest(&next_key, manifest)));
        assert!(
            !verifier(manifest, &sign_manifest(&outsider_key, manifest)),
            "wrong key"
        );
        let mut tampered = manifest.to_vec();
        tampered[12] ^= 1;
        assert!(
            !verifier(&tampered, &sign_manifest(&current_key, manifest)),
            "tampered manifest"
        );
        let mut bad_sig = sign_manifest(&current_key, manifest);
        bad_sig[40] ^= 1;
        assert!(!verifier(manifest, &bad_sig), "tampered signature");
        // A sums-domain signature must not verify a manifest (and vice versa).
        assert!(!verifier(manifest, &sign(&current_key, manifest)));
        assert_eq!(
            verify_sums_signature(
                manifest,
                &sign_manifest(&current_key, manifest),
                &[&current]
            ),
            Err(DownloadError::BadSignature)
        );
        // The shipped verifier is bound to the embedded keys and fails closed
        // for a throwaway signature.
        assert!(!manifest_verifier()(
            manifest,
            &sign_manifest(&outsider_key, manifest)
        ));
    }

    #[test]
    fn sums_are_never_parsed_before_verification() {
        let (key, public) = keypair(1);
        let (_, other) = keypair(2);
        let sums = SUMS_V015.as_bytes();
        let sig = sign(&key, sums);
        let parsed = Cell::new(0);
        let spy = |bytes: &[u8]| {
            parsed.set(parsed.get() + 1);
            bytes.len()
        };
        for (sums, sig, keys) in [
            (sums, &sig[..], vec![other.as_str()]),
            (sums, &b""[..], vec![public.as_str()]),
            (&b"tampered"[..], &sig[..], vec![public.as_str()]),
            (sums, &sig[..], vec![]),
        ] {
            assert_eq!(
                authenticate_sums(sums, sig, &keys, spy),
                Err(DownloadError::BadSignature)
            );
        }
        assert_eq!(parsed.get(), 0, "unauthenticated text was parsed");
        assert_eq!(
            authenticate_sums(sums, &sig, &[&public], spy),
            Ok(sums.len())
        );
        assert_eq!(parsed.get(), 1);
    }

    #[test]
    fn a_bad_signature_means_no_installer_request() {
        let (key, public) = keypair(1);
        let (other_key, _) = keypair(2);
        let dir = temp_dir("badsig");
        let body = b"installer bytes";
        let sums = sums_for("ManulSetup-0.1.6.exe", body);
        let good_sig = sign(&key, sums.as_bytes());
        let forged = sign(&other_key, sums.as_bytes());
        // Valid checksum text, but signed with the wrong key, missing, or
        // reported missing by the network side.
        let cases: [SumsAndSig; 4] = [
            Ok((sums.as_bytes().to_vec(), forged)),
            Ok((sums.as_bytes().to_vec(), Vec::new())),
            Err(DownloadError::BadSignature),
            Ok((format!("{sums}x").into_bytes(), good_sig)),
        ];
        for sums_and_sig in cases {
            let opened = Cell::new(false);
            let result = download_verified(
                (0, 1, 6),
                &dir,
                &AtomicBool::new(false),
                &[&public],
                || sums_and_sig,
                || {
                    opened.set(true);
                    Ok((&body[..], None))
                },
                |_, _| {},
            );
            assert_eq!(result, Err(DownloadError::BadSignature));
            assert!(!opened.get(), "installer fetched without a valid signature");
        }
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signed_but_unusable_sums_file_is_no_checksum() {
        let (key, public) = keypair(1);
        let dir = temp_dir("signed-nosum");
        for text in [
            sums_for("ManulSetup-0.1.5.exe", b"x"),
            "not a sums file".to_owned(),
        ] {
            let result = download_verified(
                (0, 1, 6),
                &dir,
                &AtomicBool::new(false),
                &[&public],
                fetch(&text, &key),
                || Ok((&b"x"[..], None)),
                |_, _| {},
            );
            assert_eq!(result, Err(DownloadError::NoChecksum));
        }
        let non_utf8 = vec![0xff, 0xfe, 0x00];
        let sig = sign(&key, &non_utf8);
        let result = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            &[&public],
            || Ok((non_utf8, sig)),
            || Ok((&b"x"[..], None)),
            |_, _| {},
        );
        assert_eq!(result, Err(DownloadError::NoChecksum));
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verified_download_lands_under_its_final_name() {
        let (key, public) = keypair(1);
        let dir = temp_dir("ok");
        let body = b"installer bytes".to_vec();
        let sums = sums_for("ManulSetup-0.1.6.exe", &body);
        let staged = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            &[&public],
            fetch(&sums, &key),
            || Ok((&body[..], Some(body.len() as u64))),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(staged.path, dir.join("ManulSetup-0.1.6.exe"));
        assert_eq!(hex(staged.sha256), sha(&body));
        assert_eq!(fs::read(&staged.path).unwrap(), body);
        assert_eq!(files_in(&dir), ["ManulSetup-0.1.6.exe"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mismatch_deletes_the_download() {
        let (key, public) = keypair(1);
        let dir = temp_dir("mismatch");
        let sums = sums_for("ManulSetup-0.1.6.exe", b"the real installer");
        let result = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            &[&public],
            fetch(&sums, &key),
            || Ok((&b"tampered"[..], None)),
            |_, _| {},
        );
        assert_eq!(result, Err(DownloadError::Mismatch));
        assert!(files_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_checksum_means_no_installer_request() {
        let (key, public) = keypair(1);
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
            let fetched = match sums {
                Ok(text) => Ok((text.as_bytes().to_vec(), sign(&key, text.as_bytes()))),
                Err(error) => Err(error),
            };
            let opened = Cell::new(false);
            let result = download_verified(
                (0, 1, 6),
                &dir,
                &AtomicBool::new(false),
                &[&public],
                || fetched,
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
        let (key, public) = keypair(1);
        let dir = temp_dir("big");
        let sums = format!("{HASH_A} *ManulSetup-0.1.6.exe\n");
        let big = download_verified(
            (0, 1, 6),
            &dir,
            &AtomicBool::new(false),
            &[&public],
            fetch(&sums, &key),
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
            &[&public],
            fetch(&sums, &key),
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

    // ---- v0.1.9 H1: staging folder ----

    /// The DACL of `path` as an SDDL string, read back from the file system.
    fn dacl_sddl(path: &Path) -> String {
        use windows::Win32::Security::{
            Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW,
            DACL_SECURITY_INFORMATION,
        };
        let name = wide(&path.to_string_lossy());
        unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let status = GetNamedSecurityInfoW(
                PCWSTR(name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut descriptor,
            );
            assert!(status.is_ok(), "{status:?}");
            let mut text = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .unwrap();
            let sddl = text.to_string().unwrap();
            let _ = LocalFree(Some(HLOCAL(text.0.cast())));
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
            sddl
        }
    }

    #[test]
    fn staging_dir_is_under_local_app_data() {
        if let Some(dir) = staging_dir() {
            assert!(dir.ends_with(Path::new("Manul").join("updates")));
            assert!(dir.is_absolute());
        }
        assert_eq!(staging_sddl("S-1-5-21-1"), "D:PAI(A;OICI;FA;;;S-1-5-21-1)");
    }

    /// Whether an SDDL string's only ACE trusts `sid`. SDDL prints the built-in
    /// Administrator account (RID 500) by its alias "LA", so accept that form.
    fn names_trustee(sddl: &str, sid: &str) -> bool {
        sddl.ends_with(&format!("{sid})")) || (sid.ends_with("-500") && sddl.ends_with(";;;LA)"))
    }

    #[test]
    fn staging_dir_is_created_with_an_owner_only_protected_dacl() {
        let root = temp_dir("stage-acl");
        let dir = root.join("Manul").join("updates");
        prepare_staging_dir(&dir).unwrap();
        let sid = current_user_sid().unwrap();
        assert!(dir.is_dir());
        // An elevated token owns new objects as Administrators, not the user.
        let owner = owner_sid(&dir).unwrap();
        assert!(
            owner == sid || owner == token_default_owner_sid().unwrap(),
            "{owner}"
        );
        let sddl = dacl_sddl(&dir);
        // Protected (no inherited entries), one inheritable full-control ACE
        // for the current user and nobody else.
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(sddl.matches('(').count(), 1, "{sddl}");
        assert!(sddl.contains(";OICI;FA;;;"), "{sddl}");
        assert!(names_trustee(&sddl, &sid), "{sddl}");
        // A file created inside inherits exactly that and is usable.
        fs::write(dir.join("probe"), b"x").unwrap();
        let inherited = dacl_sddl(&dir.join("probe"));
        assert_eq!(inherited.matches('(').count(), 1, "{inherited}");
        assert!(names_trustee(&inherited, &sid), "{inherited}");
        // Preparing an existing folder of ours again is fine.
        prepare_staging_dir(&dir).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_refuses_a_reparse_point() {
        let root = temp_dir("stage-link");
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"x").unwrap();
        let link = root.join("updates");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink failed");
        assert!(is_reparse_point(&link).unwrap());
        assert!(prepare_staging_dir(&link).is_err());
        // Cleaning never reaches through the link either.
        clean_dir(&link);
        assert!(target.join("keep.txt").exists());
        let _ = fs::remove_dir(&link);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_reuses_its_own_folder_when_the_token_owner_is_not_the_user() {
        // What an elevated process sees: the folder is owned by the token's
        // default owner, which differs from the user SID.
        let root = temp_dir("stage-elevated");
        let dir = root.join("updates");
        let user = current_user_sid().unwrap();
        prepare_dir(&dir, &user, None).unwrap();
        let owner = owner_sid(&dir).unwrap();
        assert!(prepare_dir(&dir, "S-1-5-18", Some(&owner)).is_ok());
        assert!(prepare_dir(&dir, "S-1-5-18", Some("S-1-5-19")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_refuses_a_foreign_owner_and_a_plain_file() {
        let root = temp_dir("stage-owner");
        let dir = root.join("updates");
        let sid = current_user_sid().unwrap();
        prepare_dir(&dir, &sid, None).unwrap();
        // The same folder seen from a different user's point of view.
        assert!(prepare_dir(&dir, "S-1-5-18", None).is_err());
        // A default owner that is not the folder's owner does not help.
        assert!(prepare_dir(&dir, "S-1-5-18", Some("S-1-5-19")).is_err());
        let file = root.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(prepare_dir(&file, &sid, None).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_removes_part_files_and_the_old_temp_leftovers() {
        let root = temp_dir("clean");
        for name in ["new", "legacy"] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("ManulSetup-0.1.8.exe.part"), b"x").unwrap();
            fs::write(dir.join("ManulSetup-0.1.8.exe"), b"x").unwrap();
            clean_dir(&dir);
            assert!(!dir.exists(), "{name}");
        }
        // Missing folders are a no-op.
        clean_dir(&root.join("never-existed"));
        let _ = fs::remove_dir_all(&root);
    }

    // ---- v0.1.9 H1: re-hash before spawn ----

    #[test]
    fn a_changed_installer_is_deleted_and_not_run() {
        let dir = temp_dir("rehash-bad");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ManulSetup-0.1.6.exe");
        fs::write(&path, b"verified bytes").unwrap();
        let expected: [u8; 32] = Sha256::digest(b"verified bytes").into();
        // Swapped after verification.
        fs::write(&path, b"swapped bytes!").unwrap();
        let ran = Cell::new(false);
        let error = rehash_then(&path, &expected, |_| {
            ran.set(true);
            Ok(())
        })
        .unwrap_err();
        assert!(!ran.get(), "a changed installer was run");
        assert!(!path.exists(), "a changed installer was kept");
        assert_eq!(
            error.to_string(),
            "The update changed on disk and was not run."
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_matching_installer_runs_while_it_is_locked_against_writers() {
        let dir = temp_dir("rehash-ok");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ManulSetup-0.1.6.exe");
        fs::write(&path, b"verified bytes").unwrap();
        let expected: [u8; 32] = Sha256::digest(b"verified bytes").into();
        let ran = Cell::new(false);
        rehash_then(&path, &expected, |run_path| {
            ran.set(true);
            assert_eq!(run_path, path);
            // Writers, renames and deletes are refused while the handle is held.
            assert!(fs::OpenOptions::new().write(true).open(run_path).is_err());
            assert!(fs::remove_file(run_path).is_err());
            assert!(fs::rename(run_path, dir.join("moved.exe")).is_err());
            Ok(())
        })
        .unwrap();
        assert!(ran.get());
        assert_eq!(fs::read(&path).unwrap(), b"verified bytes");
        // The lock is gone afterwards.
        fs::write(&path, b"free again").unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_still_loads_an_image_held_under_the_read_share_handle() {
        // The hand-test question from the spec, answered on this machine with
        // a harmless system tool copied next to the staged installer.
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap();
        let source = system.join("System32").join("whoami.exe");
        let dir = temp_dir("rehash-image");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ManulSetup-0.1.6.exe");
        fs::copy(source, &path).unwrap();
        let expected: [u8; 32] = Sha256::digest(fs::read(&path).unwrap()).into();
        let status = Cell::new(None);
        rehash_then(&path, &expected, |run_path| {
            let output = std::process::Command::new(run_path).output()?;
            status.set(Some(output.status.success()));
            Ok(())
        })
        .unwrap();
        assert_eq!(status.get(), Some(true));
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
            DownloadError::BadSignature,
        ]
        .map(|error| error.message("ManulSetup-0.1.6.exe"));
        assert!(messages[1].contains("ManulSetup-0.1.6.exe"));
        assert!(messages.iter().all(|m| m.ends_with('.')));
    }
}
