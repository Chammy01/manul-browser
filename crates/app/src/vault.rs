//! M5 password storage and Windows Hello; v0.1.9 H2 vault v2.
//!
//! v1 rows are DPAPI blobs. v2 rows are AES-256-GCM under a random vault key
//! that is wrapped by a secret only a Windows Hello approval can produce
//! (`vault_core.rs`, `docs/v0.1.9-spec.md` section 4). The vault never falls
//! back from v2 to v1.

use std::{
    cell::{Cell, RefCell},
    future::IntoFuture,
    rc::Rc,
    time::{Duration, Instant},
};

use manul_storage::{SessionStore, VaultMeta, VaultMigrationError};
use windows::{
    Security::{
        Credentials::{
            KeyCredential, KeyCredentialCreationOption, KeyCredentialManager, KeyCredentialStatus,
        },
        Cryptography::CryptographicBuffer,
    },
    Storage::Streams::{DataReader, IBuffer},
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HLOCAL, HWND, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
        UI::WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, PBT_APMSUSPEND, SetForegroundWindow,
            WM_POWERBROADCAST, WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT,
            WTS_SESSION_LOCK,
        },
    },
    core::{HSTRING, PCWSTR, w},
};
use zeroize::{Zeroize, Zeroizing};

use crate::vault_core::{self as core, Keys, V2_AES};
pub use crate::vault_core::{HELLO_UNAVAILABLE, IDLE, VaultError, VaultStatus};

pub type VaultResult<T> = Result<T, Box<dyn std::error::Error>>;

/// What a finished unlock changed.
pub enum Unlock {
    /// An existing v2 vault is unlocked.
    Unlocked,
    /// A v2 vault was just created from a v1 vault. `done` runs synchronously
    /// right after, so the caller persists `meta` and migrates the rows before
    /// any other work can seal with the new key (`migrate_to_v2`).
    Enrolled(VaultMeta),
}

/// Whether a window message means the machine is about to be without the
/// user, so the vault must lock (zeroize `VK`): a Windows session lock or
/// console/remote disconnect (`WM_WTSSESSION_CHANGE`), or the system
/// suspending (`WM_POWERBROADCAST` / `PBT_APMSUSPEND`). Every other event
/// (unlock, logon, connect, resume...) is ignored.
pub fn should_lock_on_window_message(message: u32, wparam: usize) -> bool {
    match message {
        WM_WTSSESSION_CHANGE => matches!(
            wparam,
            w if w == WTS_SESSION_LOCK as usize
                || w == WTS_CONSOLE_DISCONNECT as usize
                || w == WTS_REMOTE_DISCONNECT as usize
        ),
        WM_POWERBROADCAST => wparam == PBT_APMSUSPEND as usize,
        _ => false,
    }
}

/// Lock the vault if `message`/`wparam` should (see above).
pub fn lock_on_window_message(vault: &dyn Vault, message: u32, wparam: usize) {
    if should_lock_on_window_message(message, wparam) {
        vault.lock();
    }
}

pub trait Vault {
    fn status(&self) -> VaultStatus;
    /// Time until the idle lock; zero when locked.
    fn remaining(&self) -> Duration;
    fn hello_available(&self) -> bool;
    /// Load (or clear) the persisted vault metadata at startup. Locks.
    fn load_meta(&self, meta: Option<VaultMeta>);
    /// One Windows Hello prompt, in front of `owner`. Runs `done` on the UI
    /// thread. A v1 vault is enrolled into v2 here (`Unlock::Enrolled`).
    fn unlock(&self, owner: HWND, done: Box<dyn FnOnce(Result<Unlock, VaultError>)>);
    fn lock(&self);
    /// "Reset vault": forget the metadata and delete the Hello key (best effort).
    fn reset(&self);
    /// The ciphertext and its `vault_version`. Never produces v1 once a v2
    /// vault exists; a locked v2 vault is `VaultError::Locked`.
    fn seal(&self, origin: &str, username: &str, plain: &[u8])
    -> Result<(Vec<u8>, u8), VaultError>;
    fn open(
        &self,
        origin: &str,
        username: &str,
        blob: &[u8],
        version: u8,
    ) -> Result<Zeroizing<Vec<u8>>, VaultError>;
}

/// v1 -> v2 on the first Hello-gated action (never at startup). All rows and
/// the metadata change in one SQLite transaction; each new blob is decrypted
/// again and compared before commit, and any failure rolls everything back.
pub fn migrate_to_v2(
    store: &SessionStore,
    vault: &dyn Vault,
    meta: &VaultMeta,
) -> Result<(), VaultError> {
    store
        .migrate_vault_v2(meta, |row| {
            let plain = vault
                .open(&row.origin, &row.username, &row.password, row.vault_version)
                .map_err(|error| error.to_string())?;
            let (blob, version) = vault
                .seal(&row.origin, &row.username, &plain)
                .map_err(|error| error.to_string())?;
            if version != V2_AES {
                return Err("The vault produced a non-v2 blob.".into());
            }
            let again = vault
                .open(&row.origin, &row.username, &blob, version)
                .map_err(|error| error.to_string())?;
            if again.as_slice() != plain.as_slice() {
                return Err("A migrated password did not read back identically.".into());
            }
            Ok(blob)
        })
        .map_err(|error| match error {
            VaultMigrationError::Storage(error) => VaultError::Other(error.to_string()),
            VaultMigrationError::Seal(message) => VaultError::Other(message),
        })
}

/// Legacy pre-rebrand value: DPAPI blobs are bound to this exact entropy, so it
/// must never change or every saved password becomes undecryptable.
const ENTROPY: &[u8] = b"Velin password vault v1";

fn blob(bytes: &[u8]) -> VaultResult<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

#[derive(Default)]
struct LocalBlob(CRYPT_INTEGER_BLOB);

impl LocalBlob {
    fn bytes(&mut self) -> &mut [u8] {
        if self.0.pbData.is_null() {
            return &mut [];
        }
        // DPAPI supplies the length and owns this allocation until LocalFree.
        unsafe { std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
    }
}

impl Drop for LocalBlob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            self.bytes().zeroize();
            unsafe { LocalFree(Some(HLOCAL(self.0.pbData.cast()))) };
        }
    }
}

fn dpapi_protect(plain: &[u8]) -> VaultResult<Vec<u8>> {
    let mut output = LocalBlob::default();
    unsafe {
        CryptProtectData(
            &blob(plain)?,
            PCWSTR::null(),
            Some(&blob(ENTROPY)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )?;
    }
    Ok(output.bytes().to_vec())
}

fn dpapi_unprotect(encrypted: &[u8]) -> VaultResult<Zeroizing<Vec<u8>>> {
    let mut output = LocalBlob::default();
    unsafe {
        CryptUnprotectData(
            &blob(encrypted)?,
            None,
            Some(&blob(ENTROPY)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )?;
    }
    Ok(Zeroizing::new(output.bytes().to_vec()))
}

fn other(error: impl std::fmt::Display) -> VaultError {
    VaultError::Other(error.to_string())
}

/// Spec 4.8 requirement 1: the Hello dialog opens in a `CredentialUIBroker`
/// window that starts behind the app unless the app first grants and takes the
/// foreground. `ASFW_ANY` is short-lived (Windows revokes it at the next input
/// event), so this runs right before every create and sign. **[hand-test]**.
fn hello_foreground(owner: HWND) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetForegroundWindow(owner);
    }
}

fn buffer(bytes: &[u8]) -> Result<IBuffer, VaultError> {
    CryptographicBuffer::CreateFromByteArray(bytes).map_err(other)
}

fn buffer_bytes(buffer: &IBuffer) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let mut bytes = Zeroizing::new(vec![0u8; buffer.Length().map_err(other)? as usize]);
    DataReader::FromBuffer(buffer)
        .and_then(|reader| reader.ReadBytes(&mut bytes))
        .map_err(other)?;
    Ok(bytes)
}

fn retrieval(status: KeyCredentialStatus) -> VaultError {
    match status {
        KeyCredentialStatus::UserCanceled => VaultError::Cancelled,
        KeyCredentialStatus::NotFound
        | KeyCredentialStatus::SecurityDeviceLocked
        | KeyCredentialStatus::UserPrefersPassword => VaultError::HelloUnavailable,
        _ => VaultError::Other("Windows Hello could not open its key.".into()),
    }
}

/// A Hello approval over `challenge` -> the deterministic secret `S`.
async fn sign(
    owner: HWND,
    credential: &KeyCredential,
    challenge: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    hello_foreground(owner);
    let result = credential
        .RequestSignAsync(&buffer(challenge)?)
        .map_err(other)?
        .into_future()
        .await
        .map_err(other)?;
    match result.Status().map_err(other)? {
        KeyCredentialStatus::Success => buffer_bytes(&result.Result().map_err(other)?),
        status => Err(retrieval(status)),
    }
}

async fn open_credential(name: &str) -> Result<KeyCredential, VaultError> {
    let result = KeyCredentialManager::OpenAsync(&HSTRING::from(name))
        .map_err(other)?
        .into_future()
        .await
        .map_err(other)?;
    match result.Status().map_err(other)? {
        KeyCredentialStatus::Success => result.Credential().map_err(other),
        status => Err(retrieval(status)),
    }
}

async fn unlock_existing(
    keys: &RefCell<Keys>,
    owner: HWND,
    meta: &VaultMeta,
) -> Result<Unlock, VaultError> {
    let credential = open_credential(&meta.hello_key).await?;
    let secret = sign(owner, &credential, &core::challenge(&meta.vault_id)).await?;
    keys.borrow_mut().unlock(&secret, Instant::now())?;
    Ok(Unlock::Unlocked)
}

const WINDOWS_ACCOUNT_ONLY: &str = "Windows Hello cannot protect passwords on this PC, so they stay protected by your Windows account only.";

async fn enroll(keys: &RefCell<Keys>, owner: HWND, name: &str) -> Result<Unlock, VaultError> {
    let supported = KeyCredentialManager::IsSupportedAsync()
        .map_err(other)?
        .into_future()
        .await
        .map_err(other)?;
    if !supported {
        return Err(VaultError::HelloUnavailable);
    }
    hello_foreground(owner);
    let created = KeyCredentialManager::RequestCreateAsync(
        &HSTRING::from(name),
        KeyCredentialCreationOption::FailIfExists,
    )
    .map_err(other)?
    .into_future()
    .await
    .map_err(other)?;
    let credential = match created.Status().map_err(other)? {
        KeyCredentialStatus::Success => created.Credential().map_err(other)?,
        // A key left by an interrupted enrolment is harmless: reopen it.
        KeyCredentialStatus::CredentialAlreadyExists => open_credential(name).await?,
        status => return Err(retrieval(status)),
    };
    let vault_id = core::random::<16>()?;
    let challenge = core::challenge(&vault_id);
    // Self-test: the provider must be deterministic or `K` is not reproducible.
    let secret = sign(owner, &credential, &challenge).await?;
    let again = sign(owner, &credential, &challenge).await?;
    if secret.as_slice() != again.as_slice() || secret.is_empty() {
        return Err(VaultError::Other(WINDOWS_ACCOUNT_ONLY.into()));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    let (meta, vk) = core::create(vault_id, &secret, name, now)?;
    keys.borrow_mut().adopt(meta.clone(), vk, Instant::now());
    Ok(Unlock::Enrolled(meta))
}

struct WindowsVault {
    keys: Rc<RefCell<Keys>>,
    /// Name for a new Hello key: `Manul.Vault.<profile hash>`.
    key_name: String,
    idle: Rc<slint::Timer>,
    /// Guards against a second prompt while one is open.
    prompting: Rc<Cell<bool>>,
}

impl WindowsVault {
    fn new(key_name: String) -> Self {
        Self {
            keys: Rc::default(),
            key_name,
            idle: Rc::default(),
            prompting: Rc::default(),
        }
    }
}

/// Re-arm the idle lock after every use; the timer only calls `expire`, which
/// checks the real last-use time.
fn arm(timer: &slint::Timer, keys: &Rc<RefCell<Keys>>) {
    let keys = Rc::downgrade(keys);
    timer.start(slint::TimerMode::SingleShot, IDLE, move || {
        if let Some(keys) = keys.upgrade() {
            keys.borrow_mut().expire(Instant::now());
        }
    });
}

impl Vault for WindowsVault {
    fn status(&self) -> VaultStatus {
        self.keys.borrow_mut().status(Instant::now())
    }

    fn remaining(&self) -> Duration {
        self.keys.borrow_mut().remaining(Instant::now())
    }

    fn hello_available(&self) -> bool {
        KeyCredentialManager::IsSupportedAsync()
            .and_then(|operation| operation.join())
            .unwrap_or(false)
    }

    fn load_meta(&self, meta: Option<VaultMeta>) {
        self.keys.borrow_mut().set_meta(meta);
    }

    fn unlock(&self, owner: HWND, done: Box<dyn FnOnce(Result<Unlock, VaultError>)>) {
        if self.prompting.replace(true) {
            done(Err(VaultError::Other(
                "Finish the Windows Hello prompt first.".into(),
            )));
            return;
        }
        let keys = self.keys.clone();
        let prompting = self.prompting.clone();
        let name = self.key_name.clone();
        let idle = self.idle.clone();
        let run = async move {
            let meta = keys.borrow().meta().cloned();
            let result = match meta {
                Some(meta) => unlock_existing(&keys, owner, &meta).await,
                None => enroll(&keys, owner, &name).await,
            };
            prompting.set(false);
            if result.is_ok() {
                arm(&idle, &keys);
            }
            done(result);
        };
        if slint::spawn_local(run).is_err() {
            self.prompting.set(false);
        }
    }

    fn lock(&self) {
        self.idle.stop();
        self.keys.borrow_mut().lock();
    }

    fn reset(&self) {
        let name = self.keys.borrow().meta().map(|meta| meta.hello_key.clone());
        self.lock();
        self.keys.borrow_mut().set_meta(None);
        let name = name.unwrap_or_else(|| self.key_name.clone());
        // Best effort: an orphaned Hello key is harmless (spec 4.4).
        if let Ok(action) = KeyCredentialManager::DeleteAsync(&HSTRING::from(name)) {
            let _ = slint::spawn_local(async move {
                let _ = action.into_future().await;
            });
        }
    }

    fn seal(
        &self,
        origin: &str,
        username: &str,
        plain: &[u8],
    ) -> Result<(Vec<u8>, u8), VaultError> {
        let sealed =
            self.keys
                .borrow_mut()
                .seal_any(origin, username, plain, Instant::now(), |plain| {
                    dpapi_protect(plain).map_err(other)
                });
        if sealed.is_ok() {
            self.arm_if_unlocked();
        }
        sealed
    }

    fn open(
        &self,
        origin: &str,
        username: &str,
        blob: &[u8],
        version: u8,
    ) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        let opened = self.keys.borrow_mut().open_any(
            origin,
            username,
            blob,
            version,
            Instant::now(),
            |blob| dpapi_unprotect(blob).map_err(|_| VaultError::Corrupt),
        );
        if opened.is_ok() {
            self.arm_if_unlocked();
        }
        opened
    }
}

impl WindowsVault {
    fn arm_if_unlocked(&self) {
        if self.keys.borrow_mut().status(Instant::now()) == VaultStatus::V2Unlocked {
            arm(&self.idle, &self.keys);
        }
    }
}

/// `key_name` is `Manul.Vault.<profile hash>` (`InstanceNames::hello_key`).
pub fn windows_vault(key_name: String) -> Rc<dyn Vault> {
    Rc::new(WindowsVault::new(key_name))
}

const PRIVATE_CLIPBOARD_FORMATS: [(PCWSTR, u32); 3] = [
    (w!("ExcludeClipboardContentFromMonitorProcessing"), 0),
    (w!("CanIncludeInClipboardHistory"), 0),
    (w!("CanUploadToCloudClipboard"), 0),
];
const CLIPBOARD_CLEAR_DELAY: Duration = Duration::from_secs(30);

struct Clipboard;

impl Clipboard {
    fn open(owner: Option<HWND>) -> windows::core::Result<Self> {
        unsafe { OpenClipboard(owner)? };
        Ok(Self)
    }

    fn put(&self, format: u32, bytes: &[u8]) -> VaultResult<()> {
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? };
        let mut memory = ClipboardMemory(handle);
        let address = unsafe { GlobalLock(handle) };
        if address.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), address.cast(), bytes.len());
            let _ = GlobalUnlock(handle);
            if let Err(error) = SetClipboardData(format, Some(HANDLE(handle.0))) {
                let address = GlobalLock(handle);
                if !address.is_null() {
                    std::slice::from_raw_parts_mut(address.cast::<u8>(), bytes.len()).zeroize();
                    let _ = GlobalUnlock(handle);
                }
                return Err(error.into());
            }
        }
        memory.0 = HGLOBAL::default();
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

struct ClipboardMemory(HGLOBAL);

impl Drop for ClipboardMemory {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            let _ = unsafe { GlobalFree(Some(self.0)) };
        }
    }
}

pub(crate) fn copy_password(owner: HWND, password: &str) -> VaultResult<()> {
    if password.contains('\0') {
        return Err("This password contains a NUL character and cannot be copied.".into());
    }
    let bytes = Zeroizing::new(
        password
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let clipboard = Clipboard::open(Some(owner))?;
    let formats = PRIVATE_CLIPBOARD_FORMATS
        .map(|(name, value)| (unsafe { RegisterClipboardFormatW(name) }, value));
    if formats.iter().any(|&(format, _)| format == 0) {
        return Err("Could not set private clipboard formats.".into());
    }
    unsafe { EmptyClipboard()? };
    for (format, value) in formats {
        clipboard.put(format, &value.to_le_bytes())?;
    }
    clipboard.put(13, &bytes)?; // CF_UNICODETEXT
    let sequence = unsafe { GetClipboardSequenceNumber() };
    drop(clipboard);
    slint::Timer::single_shot(CLIPBOARD_CLEAR_DELAY, move || clear_clipboard(sequence, 10));
    Ok(())
}

fn clear_clipboard(sequence: u32, retries: u8) {
    if unsafe { GetClipboardSequenceNumber() } != sequence {
        return;
    }
    if let Ok(_clipboard) = Clipboard::open(None) {
        if unsafe { GetClipboardSequenceNumber() } == sequence {
            let _ = unsafe { EmptyClipboard() };
        }
    } else if retries > 0 {
        slint::Timer::single_shot(Duration::from_millis(100), move || {
            clear_clipboard(sequence, retries - 1)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_clipboard_formats_disable_monitoring_history_and_cloud_upload() {
        assert_eq!(
            PRIVATE_CLIPBOARD_FORMATS
                .map(|(name, value)| (unsafe { name.to_string().unwrap() }, value)),
            [
                ("ExcludeClipboardContentFromMonitorProcessing".to_owned(), 0),
                ("CanIncludeInClipboardHistory".to_owned(), 0),
                ("CanUploadToCloudClipboard".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn password_clipboard_clear_delay_is_thirty_seconds() {
        assert_eq!(CLIPBOARD_CLEAR_DELAY, Duration::from_secs(30));
    }

    #[test]
    fn dpapi_round_trip() {
        let plain = Zeroizing::new(b"test password".to_vec());
        let encrypted = dpapi_protect(&plain).unwrap();
        assert_ne!(&encrypted, &*plain);
        assert_eq!(*dpapi_unprotect(&encrypted).unwrap(), *plain);
        assert!(dpapi_unprotect(b"invalid").is_err());
    }

    /// The real vault logic with a fake "DPAPI" (byte reversal) and no Hello.
    struct FakeVault(RefCell<Keys>);

    fn reverse(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().rev().copied().collect()
    }

    impl Vault for FakeVault {
        fn status(&self) -> VaultStatus {
            self.0.borrow_mut().status(Instant::now())
        }
        fn remaining(&self) -> Duration {
            self.0.borrow_mut().remaining(Instant::now())
        }
        fn hello_available(&self) -> bool {
            false
        }
        fn load_meta(&self, meta: Option<VaultMeta>) {
            self.0.borrow_mut().set_meta(meta);
        }
        fn unlock(&self, _: HWND, done: Box<dyn FnOnce(Result<Unlock, VaultError>)>) {
            done(Err(VaultError::HelloUnavailable));
        }
        fn lock(&self) {
            self.0.borrow_mut().lock();
        }
        fn reset(&self) {
            self.0.borrow_mut().set_meta(None);
        }
        fn seal(&self, o: &str, u: &str, plain: &[u8]) -> Result<(Vec<u8>, u8), VaultError> {
            self.0
                .borrow_mut()
                .seal_any(o, u, plain, Instant::now(), |p| Ok(reverse(p)))
        }
        fn open(
            &self,
            o: &str,
            u: &str,
            blob: &[u8],
            version: u8,
        ) -> Result<Zeroizing<Vec<u8>>, VaultError> {
            self.0
                .borrow_mut()
                .open_any(o, u, blob, version, Instant::now(), |b| {
                    Ok(Zeroizing::new(reverse(b)))
                })
        }
    }

    fn v1_store(rows: usize) -> (SessionStore, FakeVault) {
        let vault = FakeVault(RefCell::default());
        let store = SessionStore::open_in_memory().unwrap();
        for index in 0..rows {
            let username = format!("user{index}");
            let (blob, version) = vault
                .seal("https://a.test", &username, format!("pw{index}").as_bytes())
                .unwrap();
            assert_eq!(version, 1);
            store
                .save_credential(&manul_storage::NewCredential {
                    origin: "https://a.test",
                    username: &username,
                    password: &blob,
                    created_at: 1,
                    vault_version: version,
                })
                .unwrap();
        }
        (store, vault)
    }

    fn enrol(vault: &FakeVault) -> VaultMeta {
        let (meta, vk) = core::create([5; 16], &[9; 256], "Manul.Vault.t", 2).unwrap();
        vault.0.borrow_mut().adopt(meta.clone(), vk, Instant::now());
        meta
    }

    #[test]
    fn migration_keeps_every_plaintext_and_moves_all_rows_to_v2() {
        let (store, vault) = v1_store(6);
        let meta = enrol(&vault);
        migrate_to_v2(&store, &vault, &meta).unwrap();
        let rows = store.credentials().unwrap();
        assert_eq!(rows.len(), 6);
        for row in rows {
            assert_eq!(row.vault_version, 2);
            let index = row.username.trim_start_matches("user");
            let plain = vault
                .open(&row.origin, &row.username, &row.password, row.vault_version)
                .unwrap();
            assert_eq!(*plain, format!("pw{index}").into_bytes());
        }
        assert_eq!(store.vault_meta().unwrap(), Some(meta));
    }

    #[test]
    fn migration_with_a_locked_vault_rolls_back_to_all_v1() {
        let (store, vault) = v1_store(4);
        let meta = enrol(&vault);
        vault.lock();
        assert!(migrate_to_v2(&store, &vault, &meta).is_err());
        let rows = store.credentials().unwrap();
        assert!(rows.iter().all(|row| row.vault_version == 1));
        assert_eq!(store.vault_meta().unwrap(), None);
        // The rows are still readable as v1 after the failed attempt.
        assert_eq!(
            *vault
                .open("https://a.test", "user0", &rows[0].password, 1)
                .unwrap(),
            b"pw0"
        );
    }

    #[test]
    fn a_v2_vault_stays_locked_and_never_writes_v1() {
        let (_, vault) = v1_store(0);
        let meta = enrol(&vault);
        vault.load_meta(Some(meta));
        assert_eq!(vault.status(), VaultStatus::V2Locked);
        assert_eq!(vault.seal("o", "u", b"x").unwrap_err(), VaultError::Locked);
        // Hello gone: unlock reports it, the vault stays locked (no downgrade).
        vault.unlock(
            HWND::default(),
            Box::new(|result| {
                assert!(matches!(result, Err(VaultError::HelloUnavailable)));
            }),
        );
        assert_eq!(vault.status(), VaultStatus::V2Locked);
        assert_eq!(vault.seal("o", "u", b"x").unwrap_err(), VaultError::Locked);
    }

    #[test]
    fn lock_disconnect_and_suspend_events_lock_the_vault() {
        use windows::Win32::UI::WindowsAndMessaging::{
            PBT_APMRESUMEAUTOMATIC, WTS_CONSOLE_CONNECT, WTS_SESSION_LOGON, WTS_SESSION_UNLOCK,
        };
        let (_, vault) = v1_store(0);
        let meta = enrol(&vault);
        vault.load_meta(Some(meta.clone()));
        // Unlock events never unlock a locked vault.
        lock_on_window_message(&vault, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK as usize);
        assert_eq!(vault.status(), VaultStatus::V2Locked);
        // Other events leave an unlocked vault unlocked.
        let (_, vk) = core::create([5; 16], &[9; 256], "Manul.Vault.t", 2).unwrap();
        vault.0.borrow_mut().adopt(meta.clone(), vk, Instant::now());
        assert_ne!(vault.status(), VaultStatus::V2Locked);
        for event in [WTS_SESSION_UNLOCK, WTS_SESSION_LOGON, WTS_CONSOLE_CONNECT] {
            lock_on_window_message(&vault, WM_WTSSESSION_CHANGE, event as usize);
            assert_ne!(vault.status(), VaultStatus::V2Locked);
        }
        lock_on_window_message(&vault, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize);
        assert_eq!(vault.status(), VaultStatus::V2Locked);
        // Console and remote disconnects lock too.
        for event in [WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT] {
            let (_, vk) = core::create([5; 16], &[9; 256], "Manul.Vault.t", 2).unwrap();
            vault.0.borrow_mut().adopt(meta.clone(), vk, Instant::now());
            lock_on_window_message(&vault, WM_WTSSESSION_CHANGE, event as usize);
            assert_eq!(vault.status(), VaultStatus::V2Locked, "{event}");
        }
        // The pure decision: suspend locks, resume and other messages do not.
        assert!(should_lock_on_window_message(
            WM_POWERBROADCAST,
            PBT_APMSUSPEND as usize
        ));
        assert!(!should_lock_on_window_message(
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC as usize
        ));
        assert!(!should_lock_on_window_message(
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK as usize
        ));
        assert!(!should_lock_on_window_message(0, PBT_APMSUSPEND as usize));
        let (_, vk) = core::create([5; 16], &[9; 256], "Manul.Vault.t", 2).unwrap();
        vault.0.borrow_mut().adopt(meta, vk, Instant::now());
        lock_on_window_message(&vault, WM_POWERBROADCAST, PBT_APMSUSPEND as usize);
        assert_eq!(vault.status(), VaultStatus::V2Locked);
    }

    #[test]
    fn reset_returns_to_an_empty_v1_state() {
        let (_, vault) = v1_store(0);
        enrol(&vault);
        vault.reset();
        assert_eq!(vault.status(), VaultStatus::V1Dpapi);
    }
}
