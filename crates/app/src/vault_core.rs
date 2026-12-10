//! v0.1.9 H2 vault v2 crypto and key state (`docs/v0.1.9-spec.md` section 4).
//!
//! Pure and platform-free so it is unit-tested without Windows Hello:
//!
//! ```text
//! S  = Hello signature over SHA256("manul-vault-v2-kdf" || vault_id)   (Windows)
//! K  = HKDF-SHA256(salt = vault_id, ikm = S, info = "manul vault v2 wrap")
//! VK = 32 random bytes, stored only as AES-256-GCM(K, aad = "manul-vault-v2|" || vault_id)
//! row = AES-256-GCM(VK, aad = "manul-pw-v2|" || origin || 0x00 || username)
//! ```
//!
//! `VK`, `S` and `K` only ever live in `Zeroizing` buffers, and `VK` only
//! while the vault is unlocked (idle lock: [`IDLE`]).

use std::{
    fmt,
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use manul_storage::VaultMeta;
use sha2::{Digest, Sha256};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use zeroize::Zeroizing;

/// The vault key is zeroized after this long without use.
pub const IDLE: Duration = Duration::from_secs(300);

const NONCE: usize = 12;
const TAG: usize = 16;
const KDF_DOMAIN: &[u8] = b"manul-vault-v2-kdf";
const WRAP_INFO: &[u8] = b"manul vault v2 wrap";
const WRAP_AAD: &[u8] = b"manul-vault-v2|";
const ROW_AAD: &[u8] = b"manul-pw-v2|";

/// A saved login's storage format (`credentials.vault_version`).
pub const V1_DPAPI: u8 = 1;
pub const V2_AES: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// The v2 vault is locked: a Hello approval is needed first.
    Locked,
    /// Windows Hello (or its key) is not usable. Never falls back to v1.
    HelloUnavailable,
    /// The user dismissed or failed the Hello prompt.
    Cancelled,
    /// A blob or the wrapped key failed authentication or is malformed.
    Corrupt,
    Other(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Locked => "Unlock your passwords with Windows Hello first.",
            Self::HelloUnavailable => HELLO_UNAVAILABLE,
            Self::Cancelled => "Windows Hello did not verify your identity.",
            Self::Corrupt => "A saved password could not be decrypted.",
            Self::Other(message) => message,
        })
    }
}

impl std::error::Error for VaultError {}

/// Fixed wording for a v2 vault whose Hello key can no longer be used.
pub const HELLO_UNAVAILABLE: &str = "Windows Hello is not available, so the saved passwords stay locked. If you removed your PIN or reset Windows Hello or the TPM, they cannot be recovered. Reset the vault to start over.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultStatus {
    /// No v2 vault yet: logins are DPAPI blobs (a Hello action upgrades them).
    V1Dpapi,
    V2Locked,
    V2Unlocked,
}

/// 16 or 32 random bytes from the system RNG.
pub fn random<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut bytes = [0u8; N];
    unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(|error| {
            VaultError::Other(format!("The system random generator failed: {error}"))
        })?;
    Ok(bytes)
}

/// The fixed message the Hello key signs; the signature is `S`.
pub fn challenge(vault_id: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(KDF_DOMAIN)
        .chain_update(vault_id)
        .finalize()
        .into()
}

fn wrap_key(secret: &[u8], vault_id: &[u8]) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(vault_id), secret)
        .expand(WRAP_INFO, key.as_mut())
        .map_err(|_| VaultError::Corrupt)?;
    Ok(key)
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, VaultError> {
    Aes256Gcm::new_from_slice(key).map_err(|_| VaultError::Corrupt)
}

fn encrypt(key: &[u8], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, VaultError> {
    let nonce = random::<NONCE>()?;
    let sealed = cipher(key)?
        .encrypt(&nonce.into(), Payload { msg: plain, aad })
        .map_err(|_| VaultError::Corrupt)?;
    Ok([nonce.as_slice(), &sealed].concat())
}

fn decrypt(key: &[u8], aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if blob.len() < NONCE + TAG {
        return Err(VaultError::Corrupt);
    }
    let (nonce, sealed) = blob.split_at(NONCE);
    let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| VaultError::Corrupt)?;
    cipher(key)?
        .decrypt(&nonce.into(), Payload { msg: sealed, aad })
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Corrupt)
}

fn wrap_aad(vault_id: &[u8]) -> Vec<u8> {
    [WRAP_AAD, vault_id].concat()
}

/// Per-row AAD: binds a ciphertext to its origin and username.
fn row_aad(origin: &str, username: &str) -> Vec<u8> {
    [ROW_AAD, origin.as_bytes(), &[0], username.as_bytes()].concat()
}

/// Create a vault from the Hello secret `S` (signed over
/// `challenge(vault_id)`): a random `VK` wrapped under `K`.
/// Returns the metadata to persist and the (now unlocked) `VK`.
pub fn create(
    vault_id: [u8; 16],
    secret: &[u8],
    hello_key: &str,
    now_unix: i64,
) -> Result<(VaultMeta, Zeroizing<[u8; 32]>), VaultError> {
    let vk = Zeroizing::new(random::<32>()?);
    let key = wrap_key(secret, &vault_id)?;
    let wrapped_vk = encrypt(key.as_ref(), &wrap_aad(&vault_id), vk.as_ref())?;
    Ok((
        VaultMeta {
            vault_id: vault_id.to_vec(),
            hello_key: hello_key.to_owned(),
            wrapped_vk,
            created_at: now_unix,
        },
        vk,
    ))
}

/// Recover `VK` from the stored wrapped key and a fresh Hello secret `S`.
pub fn unwrap_vk(meta: &VaultMeta, secret: &[u8]) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let key = wrap_key(secret, &meta.vault_id)?;
    let vk = decrypt(key.as_ref(), &wrap_aad(&meta.vault_id), &meta.wrapped_vk)?;
    let mut out = Zeroizing::new([0u8; 32]);
    if vk.len() != out.len() {
        return Err(VaultError::Corrupt);
    }
    out.copy_from_slice(&vk);
    Ok(out)
}

pub fn seal_row(
    vk: &[u8; 32],
    origin: &str,
    username: &str,
    plain: &[u8],
) -> Result<Vec<u8>, VaultError> {
    encrypt(vk, &row_aad(origin, username), plain)
}

pub fn open_row(
    vk: &[u8; 32],
    origin: &str,
    username: &str,
    blob: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    decrypt(vk, &row_aad(origin, username), blob)
}

/// The vault's key state. `VK` exists only while unlocked; every use renews
/// the idle clock.
#[derive(Default)]
pub struct Keys {
    meta: Option<VaultMeta>,
    vk: Option<Zeroizing<[u8; 32]>>,
    last_used: Option<Instant>,
}

impl Keys {
    pub fn meta(&self) -> Option<&VaultMeta> {
        self.meta.as_ref()
    }

    /// Load (or clear) the persisted metadata. Always locks.
    pub fn set_meta(&mut self, meta: Option<VaultMeta>) {
        self.meta = meta;
        self.lock();
    }

    pub fn lock(&mut self) {
        self.vk = None;
        self.last_used = None;
    }

    /// Drop `VK` when the idle window has passed. Returns whether it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        let idle = self
            .last_used
            .is_none_or(|last| now.saturating_duration_since(last) >= IDLE);
        if self.vk.is_some() && idle {
            self.lock();
            return true;
        }
        false
    }

    pub fn status(&mut self, now: Instant) -> VaultStatus {
        self.expire(now);
        match (&self.meta, &self.vk) {
            (None, _) => VaultStatus::V1Dpapi,
            (Some(_), None) => VaultStatus::V2Locked,
            (Some(_), Some(_)) => VaultStatus::V2Unlocked,
        }
    }

    /// Milliseconds until the idle lock, 0 when locked.
    pub fn remaining(&mut self, now: Instant) -> Duration {
        self.expire(now);
        match (&self.vk, self.last_used) {
            (Some(_), Some(last)) => IDLE.saturating_sub(now.saturating_duration_since(last)),
            _ => Duration::ZERO,
        }
    }

    /// Unlock an existing vault from a fresh Hello secret.
    pub fn unlock(&mut self, secret: &[u8], now: Instant) -> Result<(), VaultError> {
        let meta = self.meta.as_ref().ok_or(VaultError::Corrupt)?;
        self.vk = Some(unwrap_vk(meta, secret)?);
        self.last_used = Some(now);
        Ok(())
    }

    /// Adopt a freshly created vault (enrolment), unlocked.
    pub fn adopt(&mut self, meta: VaultMeta, vk: Zeroizing<[u8; 32]>, now: Instant) {
        self.meta = Some(meta);
        self.vk = Some(vk);
        self.last_used = Some(now);
    }

    /// Seal a login in the vault's current format. A vault with no v2
    /// metadata uses `v1` (DPAPI); once v2 exists this never produces a v1
    /// blob, so a locked vault is `Locked`, never a silent downgrade.
    pub fn seal_any(
        &mut self,
        origin: &str,
        username: &str,
        plain: &[u8],
        now: Instant,
        v1: impl FnOnce(&[u8]) -> Result<Vec<u8>, VaultError>,
    ) -> Result<(Vec<u8>, u8), VaultError> {
        if self.meta.is_none() {
            return Ok((v1(plain)?, V1_DPAPI));
        }
        Ok((self.seal(origin, username, plain, now)?, V2_AES))
    }

    /// Open a stored blob by its `vault_version`. v1 blobs stay readable by
    /// DPAPI at any time (the migration reads them after the vault is v2).
    pub fn open_any(
        &mut self,
        origin: &str,
        username: &str,
        blob: &[u8],
        version: u8,
        now: Instant,
        v1: impl FnOnce(&[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError>,
    ) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        match version {
            V1_DPAPI => v1(blob),
            V2_AES => self.open(origin, username, blob, now),
            _ => Err(VaultError::Corrupt),
        }
    }

    /// Run `f` with the vault key borrowed in place. The key is never
    /// copied out by value, so no unwiped plain copy of `VK` is left on
    /// the stack.
    fn with_key<T>(
        &mut self,
        now: Instant,
        f: impl FnOnce(&[u8; 32]) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        self.expire(now);
        let vk = self.vk.as_ref().ok_or(VaultError::Locked)?;
        self.last_used = Some(now);
        f(vk)
    }

    /// Seal with `VK`. Only valid for a v2 vault (a v1 vault is sealed by DPAPI
    /// in `vault.rs`).
    pub fn seal(
        &mut self,
        origin: &str,
        username: &str,
        plain: &[u8],
        now: Instant,
    ) -> Result<Vec<u8>, VaultError> {
        self.with_key(now, |vk| seal_row(vk, origin, username, plain))
    }

    pub fn open(
        &mut self,
        origin: &str,
        username: &str,
        blob: &[u8],
        now: Instant,
    ) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        self.with_key(now, |vk| open_row(vk, origin, username, blob))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = &[0x42; 256];

    #[test]
    fn challenge_is_domain_separated_and_vault_specific() {
        assert_eq!(challenge(b"a"), challenge(b"a"));
        assert_ne!(challenge(b"a"), challenge(b"b"));
        let bare: [u8; 32] = Sha256::digest(b"a").into();
        assert_ne!(challenge(b"a"), bare);
    }

    #[test]
    fn wrapped_vault_key_round_trips_and_needs_the_exact_secret() {
        let (meta, vk) = create([3; 16], SECRET, "Manul.Vault.t", 1).unwrap();
        assert_eq!(*unwrap_vk(&meta, SECRET).unwrap(), *vk);
        assert_eq!(
            unwrap_vk(&meta, &[0x43; 256]).unwrap_err(),
            VaultError::Corrupt
        );
        let mut moved = meta.clone();
        moved.vault_id[0] ^= 1;
        assert_eq!(unwrap_vk(&moved, SECRET).unwrap_err(), VaultError::Corrupt);
    }

    #[test]
    fn row_round_trip_uses_a_fresh_nonce_each_time() {
        let (_, vk) = create([3; 16], SECRET, "k", 1).unwrap();
        let first = seal_row(&vk, "https://a.test", "me", b"hunter2").unwrap();
        let second = seal_row(&vk, "https://a.test", "me", b"hunter2").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.len(), NONCE + 7 + TAG);
        assert_eq!(
            *open_row(&vk, "https://a.test", "me", &first).unwrap(),
            b"hunter2"
        );
    }

    #[test]
    fn swapped_rows_fail_authentication() {
        let (_, vk) = create([3; 16], SECRET, "k", 1).unwrap();
        let blob = seal_row(&vk, "https://a.test", "me", b"pw").unwrap();
        for (origin, user) in [
            ("https://b.test", "me"),
            ("https://a.test", "you"),
            ("https://a.test", ""),
            ("https://a.testme", ""),
        ] {
            assert_eq!(
                open_row(&vk, origin, user, &blob).unwrap_err(),
                VaultError::Corrupt
            );
        }
        // The 0x00 separator keeps ("ab", "c") and ("a", "bc") distinct.
        let blob = seal_row(&vk, "ab", "c", b"pw").unwrap();
        assert!(open_row(&vk, "a", "bc", &blob).is_err());
    }

    #[test]
    fn tampered_or_truncated_blobs_fail() {
        let (_, vk) = create([3; 16], SECRET, "k", 1).unwrap();
        let blob = seal_row(&vk, "o", "u", b"secret").unwrap();
        for index in [0, NONCE, blob.len() - 1] {
            let mut bad = blob.clone();
            bad[index] ^= 1;
            assert!(open_row(&vk, "o", "u", &bad).is_err(), "byte {index}");
        }
        assert!(open_row(&vk, "o", "u", &blob[..NONCE + TAG - 1]).is_err());
        assert!(open_row(&vk, "o", "u", &[]).is_err());
    }

    #[test]
    fn keys_are_locked_until_unlocked_and_expire_after_the_idle_window() {
        let (meta, _) = create([3; 16], SECRET, "k", 1).unwrap();
        let mut keys = Keys::default();
        let start = Instant::now();
        assert_eq!(keys.status(start), VaultStatus::V1Dpapi);
        keys.set_meta(Some(meta));
        assert_eq!(keys.status(start), VaultStatus::V2Locked);
        assert_eq!(
            keys.seal("o", "u", b"x", start).unwrap_err(),
            VaultError::Locked
        );
        keys.unlock(SECRET, start).unwrap();
        assert_eq!(keys.status(start), VaultStatus::V2Unlocked);
        let blob = keys.seal("o", "u", b"x", start).unwrap();
        // Use renews the idle clock.
        let later = start + Duration::from_secs(299);
        assert_eq!(*keys.open("o", "u", &blob, later).unwrap(), b"x");
        let still = later + Duration::from_secs(299);
        assert_eq!(keys.status(still), VaultStatus::V2Unlocked);
        assert_eq!(
            keys.remaining(later + Duration::from_secs(100)),
            Duration::from_secs(200)
        );
        let gone = later + IDLE;
        assert_eq!(keys.status(gone), VaultStatus::V2Locked);
        assert_eq!(
            keys.open("o", "u", &blob, gone).unwrap_err(),
            VaultError::Locked
        );
    }

    #[test]
    fn a_wrong_hello_secret_keeps_the_vault_locked() {
        let (meta, _) = create([3; 16], SECRET, "k", 1).unwrap();
        let mut keys = Keys::default();
        keys.set_meta(Some(meta));
        let now = Instant::now();
        assert!(keys.unlock(&[1; 256], now).is_err());
        assert_eq!(keys.status(now), VaultStatus::V2Locked);
    }

    #[test]
    fn v2_vault_never_seals_with_the_v1_path() {
        let (meta, _) = create([3; 16], SECRET, "k", 1).unwrap();
        let now = Instant::now();
        let dpapi = |plain: &[u8]| Ok(plain.to_vec());
        let mut keys = Keys::default();
        let (blob, version) = keys.seal_any("o", "u", b"p", now, dpapi).unwrap();
        assert_eq!((blob.as_slice(), version), (&b"p"[..], V1_DPAPI));
        keys.set_meta(Some(meta));
        let called = std::cell::Cell::new(false);
        let spy = |plain: &[u8]| {
            called.set(true);
            Ok(plain.to_vec())
        };
        assert_eq!(
            keys.seal_any("o", "u", b"p", now, spy).unwrap_err(),
            VaultError::Locked
        );
        assert!(!called.get());
        keys.unlock(SECRET, now).unwrap();
        let (blob, version) = keys.seal_any("o", "u", b"p", now, dpapi).unwrap();
        assert_eq!(version, V2_AES);
        assert_ne!(blob, b"p");
        // Legacy v1 rows stay readable (migration), unknown versions do not.
        let legacy = |blob: &[u8]| Ok(Zeroizing::new(blob.to_vec()));
        assert_eq!(
            *keys
                .open_any("o", "u", b"old", V1_DPAPI, now, legacy)
                .unwrap(),
            b"old"
        );
        assert!(keys.open_any("o", "u", &blob, 3, now, legacy).is_err());
    }

    #[test]
    fn explicit_lock_and_meta_reload_drop_the_key() {
        let (meta, vk) = create([3; 16], SECRET, "k", 1).unwrap();
        let mut keys = Keys::default();
        let now = Instant::now();
        keys.adopt(meta.clone(), vk, now);
        assert_eq!(keys.status(now), VaultStatus::V2Unlocked);
        keys.lock();
        assert_eq!(keys.status(now), VaultStatus::V2Locked);
        keys.unlock(SECRET, now).unwrap();
        keys.set_meta(Some(meta));
        assert_eq!(keys.status(now), VaultStatus::V2Locked);
        keys.set_meta(None);
        assert_eq!(keys.status(now), VaultStatus::V1Dpapi);
    }
}
