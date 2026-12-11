//! Release signing tool (dev only, v0.1.9 H1, `docs/v0.1.9-spec.md` 3.1/3.5).
//!
//!   release_sign keygen <private-key-file>
//!       Writes a new private key (standard base64 of the 32-byte seed) to the
//!       file, refusing to overwrite, and prints the PUBLIC key to paste into
//!       `crates/app/src/update_keys.rs`. Run it offline; keep the file outside
//!       the repository and off CI.
//!   release_sign sign <SHA256SUMS.txt> <out.sig>
//!       Signs the exact bytes of the sums file. The private key comes from the
//!       file named by `MANUL_SIGNING_KEY_FILE`, or from the base64 text in
//!       `MANUL_SIGNING_KEY`. It is never taken from a command-line argument.
//!   release_sign verify <SHA256SUMS.txt> <file.sig> <public-key-base64>...
//!       Verifies with the given public keys (or the `MANUL_PUBLIC_KEYS` env
//!       var, comma separated) using the same rules as the app.
//!
//! The scheme (keep in sync with `crates/app/src/update.rs`): Ed25519 over
//! `b"manul-release-sums-v1\n" || sums_bytes`; the .sig file is the single line
//! `manul-sig-v1 <base64 of the 64-byte signature>\n`.
//!
//! Scriptlet-library manifests use the same line format under their own
//! domain (`manul-scriptlets-manifest-v1\n`, see manul-shields
//! `library::manifest`):
//!   release_sign manifest <ubo-version> <commit> <sequence> <out.json> <out.sig> [key-file-path]
//!       Downloads the pinned uBO source files at <commit> from
//!       raw.githubusercontent.com, hashes them, writes the manifest and
//!       signs its exact bytes. The private key is read from the key file
//!       named by the optional last argument (a path only; its contents are
//!       never printed or logged) or, without it, from MANUL_SIGNING_KEY_FILE
//!       / MANUL_SIGNING_KEY as for `sign`.
//!   release_sign manifest-verify <manifest.json> <file.sig> [public-key-base64...]
//!       Verifies a manifest signature the same way `verify` does for sums.

use std::{env, fs, process::ExitCode};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use manul_shields::library::manifest;
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"manul-release-sums-v1\n";
const PREFIX: &str = "manul-sig-v1 ";
const MAX_SIG: usize = 256;

fn message(sums: &[u8]) -> Vec<u8> {
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(sums);
    message
}

fn load_private_key() -> Result<SigningKey, String> {
    load_private_key_from(None)
}

fn load_private_key_from(path: Option<&str>) -> Result<SigningKey, String> {
    let text = match path {
        Some(path) => fs::read_to_string(path)
            .map_err(|error| format!("cannot read key file {path}: {error}"))?,
        None => match (
            env::var_os("MANUL_SIGNING_KEY_FILE"),
            env::var("MANUL_SIGNING_KEY"),
        ) {
            (Some(path), _) => fs::read_to_string(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy()))?,
            (None, Ok(text)) => text,
            (None, Err(_)) => {
                return Err("set MANUL_SIGNING_KEY_FILE (a path) or MANUL_SIGNING_KEY".into());
            }
        },
    };
    let seed: [u8; 32] = STANDARD
        .decode(text.trim())
        .map_err(|error| format!("private key is not base64: {error}"))?
        .try_into()
        .map_err(|_| "private key must be 32 bytes".to_owned())?;
    Ok(SigningKey::from_bytes(&seed))
}

fn keygen(path: &str) -> Result<(), String> {
    use std::io::Write;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|error| format!("no randomness: {error}"))?;
    let key = SigningKey::from_bytes(&seed);
    // create_new: never overwrite an existing key file.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("cannot create {path}: {error}"))?;
    writeln!(file, "{}", STANDARD.encode(seed)).map_err(|error| error.to_string())?;
    println!("private key written to {path} (keep it offline, never commit it)");
    println!(
        "public key: {}",
        STANDARD.encode(key.verifying_key().to_bytes())
    );
    Ok(())
}

fn sign(sums_path: &str, out_path: &str) -> Result<(), String> {
    let sums = fs::read(sums_path).map_err(|error| format!("cannot read {sums_path}: {error}"))?;
    let key = load_private_key()?;
    let signature = key.sign(&message(&sums));
    let line = format!("{PREFIX}{}\n", STANDARD.encode(signature.to_bytes()));
    fs::write(out_path, line).map_err(|error| format!("cannot write {out_path}: {error}"))?;
    println!(
        "signed {sums_path} -> {out_path} (public key {})",
        STANDARD.encode(key.verifying_key().to_bytes())
    );
    Ok(())
}

fn verify(sums_path: &str, sig_path: &str, keys: &[String]) -> Result<(), String> {
    verify_with(DOMAIN, sums_path, sig_path, keys)
}

fn verify_manifest(manifest_path: &str, sig_path: &str, keys: &[String]) -> Result<(), String> {
    verify_with(manifest::MANIFEST_SIG_DOMAIN, manifest_path, sig_path, keys)
}

fn verify_with(
    domain: &[u8],
    sums_path: &str,
    sig_path: &str,
    keys: &[String],
) -> Result<(), String> {
    let sums = fs::read(sums_path).map_err(|error| format!("cannot read {sums_path}: {error}"))?;
    let sig = fs::read(sig_path).map_err(|error| format!("cannot read {sig_path}: {error}"))?;
    if sig.is_empty() || sig.len() > MAX_SIG {
        return Err("signature file is empty or over 256 bytes".into());
    }
    let text = std::str::from_utf8(&sig).map_err(|_| "signature file is not ASCII")?;
    let body = text
        .strip_prefix(PREFIX)
        .ok_or("signature file does not start with `manul-sig-v1 `")?;
    let body = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    let raw: [u8; 64] = STANDARD
        .decode(body)
        .map_err(|error| format!("signature is not base64: {error}"))?
        .try_into()
        .map_err(|_| "signature must be 64 bytes".to_owned())?;
    let signature = Signature::from_bytes(&raw);
    let mut message = domain.to_vec();
    message.extend_from_slice(&sums);
    let mut usable = 0;
    for key in keys.iter().filter(|key| !key.is_empty()) {
        let bytes: [u8; 32] = STANDARD
            .decode(key)
            .map_err(|error| format!("public key is not base64: {error}"))?
            .try_into()
            .map_err(|_| "public key must be 32 bytes".to_owned())?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|error| error.to_string())?;
        usable += 1;
        if key.verify_strict(&message, &signature).is_ok() {
            println!(
                "OK: signature verifies for public key {}",
                STANDARD.encode(bytes)
            );
            return Ok(());
        }
    }
    Err(if usable == 0 {
        "no public key given".into()
    } else {
        "signature does NOT verify".into()
    })
}

const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;

/// Detached signature line over `domain || bytes`, as `sign` writes it.
fn sig_line(key: &SigningKey, domain: &[u8], bytes: &[u8]) -> String {
    let mut message = domain.to_vec();
    message.extend_from_slice(bytes);
    format!(
        "{PREFIX}{}\n",
        STANDARD.encode(key.sign(&message).to_bytes())
    )
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a unix timestamp (UTC, civil-from-days).
fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn manifest(
    version: &str,
    commit: &str,
    sequence: &str,
    out_path: &str,
    out_sig: &str,
    key_path: Option<&str>,
) -> Result<(), String> {
    let sequence: u64 = sequence
        .parse()
        .map_err(|_| format!("sequence {sequence:?} is not an integer"))?;
    if !manifest::valid_commit(commit) {
        return Err("commit must be 40 lowercase hex characters".into());
    }
    if !manifest::sequence_acceptable(sequence, 0) {
        return Err("sequence is below the accepted floor".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("Manul/0.1")
        .https_only(true)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into();
    let mut files = Vec::with_capacity(manul_shields::library::FILES.len());
    for (path, _) in manul_shields::library::FILES {
        let url = manifest::file_url(commit, path).map_err(|error| error.0)?;
        let bytes = agent
            .get(&url)
            .call()
            .and_then(|mut response| {
                response
                    .body_mut()
                    .with_config()
                    .limit(MAX_SOURCE_BYTES)
                    .read_to_vec()
            })
            .map_err(|error| format!("download {path}: {error}"))?;
        let hash = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        files.push(manifest::ManifestFile {
            path: (*path).to_owned(),
            sha256: hash,
        });
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let manifest = manifest::Manifest::build(sequence, version, commit, &iso_utc(now), files);
    manifest.validate().map_err(|error| error.0)?;
    let bytes = manifest.to_bytes();
    fs::write(out_path, &bytes).map_err(|error| format!("cannot write {out_path}: {error}"))?;
    let key = load_private_key_from(key_path)?;
    let line = sig_line(&key, manifest::MANIFEST_SIG_DOMAIN, &bytes);
    fs::write(out_sig, line).map_err(|error| format!("cannot write {out_sig}: {error}"))?;
    println!(
        "wrote {out_path} (uBO {version}, sequence {sequence}, {} files) and signed it -> {out_sig} (public key {})",
        manifest.files.len(),
        STANDARD.encode(key.verifying_key().to_bytes())
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["keygen", path] => keygen(path),
        ["sign", sums, out] => sign(sums, out),
        ["verify", sums, sig, keys @ ..] => {
            let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
            if keys.is_empty() {
                keys = env::var("MANUL_PUBLIC_KEYS")
                    .unwrap_or_default()
                    .split(',')
                    .map(|key| key.trim().to_owned())
                    .collect();
            }
            verify(sums, sig, &keys)
        }
        ["manifest", version, commit, sequence, out, out_sig] => {
            manifest(version, commit, sequence, out, out_sig, None)
        }
        ["manifest", version, commit, sequence, out, out_sig, key_path] => manifest(
            version,
            commit,
            sequence,
            out,
            out_sig,
            Some(key_path),
        ),
        ["manifest-verify", man, sig, keys @ ..] => {
            let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
            if keys.is_empty() {
                keys = env::var("MANUL_PUBLIC_KEYS")
                    .unwrap_or_default()
                    .split(',')
                    .map(|key| key.trim().to_owned())
                    .collect();
            }
            verify_manifest(man, sig, &keys)
        }
        _ => Err("usage: release_sign keygen <private-key-file> | sign <sums> <out.sig> | verify <sums> <sig> [public-key-base64...] | manifest <ubo-version> <commit> <sequence> <out.json> <out.sig> [key-file-path] | manifest-verify <manifest.json> <sig> [public-key-base64...]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("release_sign: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_sign_verify_round_trip_with_throwaway_key() {
        // Generated in-test only; never a real key.
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        let hash = Sha256::digest(b"function x() {}\n");
        let manifest = manifest::Manifest::build(
            1,
            "1.78.0",
            "0123456789abcdef0123456789abcdef01234567",
            &iso_utc(1_700_000_000),
            vec![manifest::ManifestFile {
                path: "resources/set-constant.js".into(),
                sha256: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
            }],
        );
        let bytes = manifest.to_bytes();
        let sig = sig_line(&key, manifest::MANIFEST_SIG_DOMAIN, &bytes).into_bytes();
        assert!(manul_shields::library::verify_detached(
            manifest::MANIFEST_SIG_DOMAIN,
            &bytes,
            &sig,
            &[&public],
        ));
        let mut tampered = bytes.clone();
        tampered[30] ^= 1;
        assert!(!manul_shields::library::verify_detached(
            manifest::MANIFEST_SIG_DOMAIN,
            &tampered,
            &sig,
            &[&public],
        ));
        // The sums domain must not verify a manifest signature.
        assert!(!manul_shields::library::verify_detached(
            DOMAIN,
            &bytes,
            &sig,
            &[&public],
        ));
    }

    #[test]
    fn iso_utc_formats_known_timestamps() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    }
}
