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

use std::{env, fs, process::ExitCode};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

const DOMAIN: &[u8] = b"manul-release-sums-v1\n";
const PREFIX: &str = "manul-sig-v1 ";
const MAX_SIG: usize = 256;

fn message(sums: &[u8]) -> Vec<u8> {
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(sums);
    message
}

fn load_private_key() -> Result<SigningKey, String> {
    let text = match (
        env::var_os("MANUL_SIGNING_KEY_FILE"),
        env::var("MANUL_SIGNING_KEY"),
    ) {
        (Some(path), _) => fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy()))?,
        (None, Ok(text)) => text,
        (None, Err(_)) => {
            return Err("set MANUL_SIGNING_KEY_FILE (a path) or MANUL_SIGNING_KEY".into());
        }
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
    let message = message(&sums);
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
        _ => Err("usage: release_sign keygen <private-key-file> | sign <sums> <out.sig> | verify <sums> <sig> [public-key-base64...]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("release_sign: {error}");
            ExitCode::FAILURE
        }
    }
}
