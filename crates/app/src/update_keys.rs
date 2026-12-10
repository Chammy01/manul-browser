//! Release-signing public keys embedded in the binary (v0.1.9 H1,
//! `docs/v0.1.9-spec.md` section 3.1).
//!
//! Both constants are the standard-base64 form of a 32-byte Ed25519 public
//! key, as printed by `cargo run -p manul --example release_sign -- keygen`.
//! An empty string means "not configured"; an update is then refused (fail
//! closed) because no signature can verify.
//!
//! Rotation: ship an app whose `CURRENT` is the old `NEXT` and a fresh `NEXT`,
//! then sign releases with the new key. The private keys never live in the
//! repository.

/// The key releases are signed with today.
pub const CURRENT: &str = "gr8S6mL+rKibX+9RY4BzAsOi7HVIftus3WEPVWz6Ao8=";

/// The key the next rotation switches to. A signature from either verifies.
pub const NEXT: &str = "+mjSqtTXaO1jdEEabEmpw0WQwPshu20Cmp2Zr/cbMiw=";

/// The configured keys, `CURRENT` first. Unset (empty) entries are left out.
pub fn embedded() -> Vec<&'static str> {
    [CURRENT, NEXT]
        .into_iter()
        .filter(|key| !key.is_empty())
        .collect()
}
