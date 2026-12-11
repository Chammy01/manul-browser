//! Signed scriptlet-library manifest (`scriptlets-manifest.json`).
//!
//! The manifest names a uBlock Origin commit and the SHA-256 of every source
//! file Manul's converter needs at that commit. It is detached-signed with the
//! same Ed25519 scheme the app updater uses for `SHA256SUMS.txt`
//! (`manul-sig-v1 <base64>\n`, domain-separated so a signature for one
//! document type never verifies for the other). The app supplies the trusted
//! public keys (see `crates/app/src/update_keys.rs`); shields only defines
//! the format and the generic detached-signature check.

use std::collections::HashSet;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{Result, ShieldsError};

/// Manifest schema this build understands.
pub const SCHEMA_VERSION: u32 = 1;
/// At most this many files in a manifest (the pinned library needs 35).
pub const MAX_MANIFEST_FILES: usize = 64;
/// Largest accepted manifest body.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// Largest accepted detached-signature file (same line format as the updater).
pub const MAX_SIG_BYTES: u64 = 256;
/// Domain separation for manifest signatures: the key signs nothing else.
pub const MANIFEST_SIG_DOMAIN: &[u8] = b"manul-scriptlets-manifest-v1\n";
/// Prefix of the one-line detached signature file.
pub const SIG_PREFIX: &str = "manul-sig-v1 ";
/// Compiled-in anti-rollback floor: the built-in pin is sequence 0, so the
/// first acceptable refreshed manifest is sequence 1. Raising this in a
/// future release retires every older signed manifest.
pub const MIN_MANIFEST_SEQUENCE: u64 = 1;
/// Where the manifest is published (latest GitHub release assets).
pub const MANIFEST_URL: &str =
    "https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json";
/// The detached signature of [`MANIFEST_URL`].
pub const MANIFEST_SIG_URL: &str = "https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json.sig";
const RAW_BASE_URL: &str = "https://raw.githubusercontent.com/gorhill/uBlock";

/// One manifest file entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    pub path: String,
    pub sha256: String,
}

/// The signed manifest. Serialized field order is the on-disk order; the
/// signature covers the exact bytes produced by [`Manifest::to_bytes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub sequence: u64,
    pub ubo_version: String,
    pub commit: String,
    pub created: String,
    pub files: Vec<ManifestFile>,
}

impl Manifest {
    /// Build a manifest (files sorted by path for a stable encoding).
    pub fn build(
        sequence: u64,
        ubo_version: &str,
        commit: &str,
        created: &str,
        mut files: Vec<ManifestFile>,
    ) -> Self {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            schema: SCHEMA_VERSION,
            sequence,
            ubo_version: ubo_version.to_owned(),
            commit: commit.to_owned(),
            created: created.to_owned(),
            files,
        }
    }

    /// The exact bytes that get signed.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Parse and validate a manifest body.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ShieldsError(format!(
                "scriptlet manifest: over {} bytes",
                MAX_MANIFEST_BYTES
            )));
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|error| ShieldsError(format!("scriptlet manifest: {error}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Every format rule a manifest must satisfy, signature aside.
    pub fn validate(&self) -> Result<()> {
        let bad = |what: &str| ShieldsError(format!("scriptlet manifest: {what}"));
        if self.schema != SCHEMA_VERSION {
            return Err(bad("unsupported schema"));
        }
        if self.sequence == 0 {
            return Err(bad("sequence must be positive"));
        }
        if !valid_commit(&self.commit) {
            return Err(bad("commit is not 40 lowercase hex characters"));
        }
        if self.ubo_version.is_empty()
            || self.ubo_version.len() > 32
            || !self
                .ubo_version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(bad("invalid uBO version"));
        }
        if self.created.is_empty()
            || self.created.len() > 64
            || self.created.chars().any(|c| c.is_control())
        {
            return Err(bad("invalid created timestamp"));
        }
        if self.files.is_empty() || self.files.len() > MAX_MANIFEST_FILES {
            return Err(bad("file count out of range"));
        }
        let mut seen = HashSet::new();
        for file in &self.files {
            if !valid_path(&file.path) {
                return Err(bad(&format!("invalid file path {:?}", file.path)));
            }
            if !valid_sha256(&file.sha256) {
                return Err(bad(&format!("invalid SHA-256 for {:?}", file.path)));
            }
            if !seen.insert(file.path.as_str()) {
                return Err(bad(&format!("duplicate file path {:?}", file.path)));
            }
        }
        Ok(())
    }

    /// `(path, sha256)` pairs in manifest order.
    pub fn pins(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .map(|file| (file.path.clone(), file.sha256.clone()))
            .collect()
    }
}

/// Sequence rule: strictly newer than the active library and at or above the
/// compiled-in floor (anti-rollback / replay).
pub fn sequence_acceptable(manifest_sequence: u64, active_sequence: u64) -> bool {
    manifest_sequence > active_sequence && manifest_sequence >= MIN_MANIFEST_SEQUENCE
}

/// A 40-character lowercase hex commit id.
pub fn valid_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A 64-character lowercase hex SHA-256.
pub fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A safe relative `src/js/` path: `.js` name, `/` separators, no empty, `.`
/// or `..` segments, no backslash, colon or leading slash.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 256
        && path.ends_with(".js")
        && !path.starts_with('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'))
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// The raw.githubusercontent.com URL of a manifest file at its commit.
/// Paths and commits are validated first, so the result is always inside
/// `src/js/` on that host.
pub fn file_url(commit: &str, path: &str) -> Result<String> {
    if !valid_commit(commit) || !valid_path(path) {
        return Err(ShieldsError(format!(
            "scriptlet manifest: unsafe file URL for {path:?}"
        )));
    }
    Ok(format!("{RAW_BASE_URL}/{commit}/src/js/{path}"))
}

/// True for an https URL on one of `hosts` with no userinfo or explicit port.
/// Applied to URLs we build and to the final URL after redirects.
pub fn https_url_on_hosts(url: &str, hosts: &[&str]) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.port().is_none()
        && parsed.host_str().is_some_and(|host| {
            hosts
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(host))
        })
}

/// Hosts a GitHub release-asset download may end up on (initial URL plus the
/// redirect targets GitHub uses for `latest/download` assets).
pub const MANIFEST_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// Host scriptlet source files are downloaded from.
pub const SOURCE_HOSTS: &[&str] = &["raw.githubusercontent.com"];

fn parse_signature(sig: &[u8]) -> Option<Signature> {
    if sig.is_empty() || sig.len() as u64 > MAX_SIG_BYTES {
        return None;
    }
    let body = std::str::from_utf8(sig).ok()?.strip_prefix(SIG_PREFIX)?;
    let body = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    let bytes: [u8; 64] = STANDARD.decode(body).ok()?.try_into().ok()?;
    Some(Signature::from_bytes(&bytes))
}

/// Check a detached `manul-sig-v1` signature over `domain || message` against
/// base64 public keys. Valid if any usable key verifies; no usable key fails
/// closed. This is the one verification routine shared by the updater's
/// checksum signatures and the scriptlet manifest signatures.
pub fn verify_detached(domain: &[u8], message: &[u8], sig: &[u8], keys: &[&str]) -> bool {
    let Some(signature) = parse_signature(sig) else {
        return false;
    };
    let mut signed = Vec::with_capacity(domain.len() + message.len());
    signed.extend_from_slice(domain);
    signed.extend_from_slice(message);
    keys.iter().any(|key| {
        let Ok(bytes) = STANDARD.decode(key) else {
            return false;
        };
        let Ok(bytes) = <[u8; 32]>::try_from(bytes.as_slice()) else {
            return false;
        };
        VerifyingKey::from_bytes(&bytes)
            .map(|verifying| verifying.verify_strict(&signed, &signature).is_ok())
            .unwrap_or(false)
    })
}
