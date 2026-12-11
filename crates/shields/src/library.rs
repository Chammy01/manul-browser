//! uBlock Origin scriptlet library: pinned download, verification, conversion
//! to adblock-rust resources, and an on-disk cache.
//!
//! The `+js(...)` rules in the filter lists (YouTube's among them) only produce
//! script when the engine has the scriptlet resources they name. uBlock Origin
//! ships them as ES modules; this module downloads the pinned source files,
//! checks every file against its SHA-256, and converts them to the
//! "function-style" [`Resource`]s adblock-rust understands (the function text
//! is exactly what `Function.prototype.toString` yields for uBO's registered
//! scriptlets). Trusted scriptlets keep their permission bit, so they stay
//! disabled for filter lists parsed with the default (no) permissions.
//!
//! Provenance: see `docs/shields-scriptlets.md`.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use adblock::resources::{MimeType, PermissionMask, Resource, ResourceType};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Result, ShieldsConfig, ShieldsError};

pub mod manifest;

pub use manifest::verify_detached;

/// uBlock Origin release the library is pinned to.
pub const UBO_VERSION: &str = "1.77.4";
/// Commit of that release (tag `1.77.4`).
pub const UBO_COMMIT: &str = "107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa";
/// Identifies the pinned library inside the cache; changes with any pin change.
pub const LIBRARY_ID: &str = "ubo-1.77.4-107ff911f2c0-v2";

const BASE_URL: &str = "https://raw.githubusercontent.com/gorhill/uBlock";
const CACHE_FILE: &str = "scriptlets.cache";
const CACHE_PREV_FILE: &str = "scriptlets.cache.prev";
/// Cache id for a library installed from the signed manifest. The manifest
/// bytes and signature are stored inside the cache entry itself.
const REFRESHED_ID: &str = "refreshed-v1";
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Verifies a manifest and its detached signature. Supplied by the app, which
/// owns the trusted release keys; shields never sees a private key and does
/// not depend on the app crate. A verifier that always fails is the default
/// for caches that predate the refresh (the built-in pin needs no signature).
pub type ManifestVerifier = Arc<dyn Fn(&[u8], &[u8]) -> bool + Send + Sync>;

/// A verifier that rejects every manifest (fail closed).
pub fn never_verify() -> ManifestVerifier {
    Arc::new(|_, _| false)
}
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Every source file used (paths under `src/js/`) at [`UBO_COMMIT`] with its SHA-256.
pub const FILES: &[(&str, &str)] = &[
    (
        "arglist-parser.js",
        "57dbdf89705f59d79bb20189c8b1c784ea4105323d0bcd07eec74e818cc8c106",
    ),
    (
        "jsonpath.js",
        "2accde5c2b714e96b22e9811cd7accb6a964b5144a26c9586073560e648ead44",
    ),
    (
        "urlskip.js",
        "1d71ddafee30b70137e603e32c79b5ae65af65e7b71f4b61ae65301d76216d6d",
    ),
    (
        "resources/abort-current-script.js",
        "820b2234576b91a7d71b8ff380a03d604a561a83a0ad7334900d146b616e380d",
    ),
    (
        "resources/attribute.js",
        "c8cfbf5f44baa8d80f8150218540d50fce0a6d4f65823ec15648ae105603a90e",
    ),
    (
        "resources/base.js",
        "5eb0f5c20866149f99537e64959c51c466f9b43cd4fde1682ae0534a4096a4b8",
    ),
    (
        "resources/cookie.js",
        "31cf19e9dd0f6e5c957e9e952647e1bc7094ff603303924625c3c530a009a315",
    ),
    (
        "resources/create-html.js",
        "0d8025aa3748395c6d0c7bd1b7487a2d2d8b1632e109b509576341cb7254fedf",
    ),
    (
        "resources/href-sanitizer.js",
        "b17df68062d8d87240c970763c10e891224961759b6178cb7c58e1ade2ed7bfc",
    ),
    (
        "resources/json-edit.js",
        "56887ef336b10aec5319ac62deb9ce4800314d2893cddae512f531e2d18eb161",
    ),
    (
        "resources/json-prune.js",
        "e4f13cc99cb4ae8428de4889135ed5f62e30f02c397f3f5f4b2941189bd76ced",
    ),
    (
        "resources/localstorage.js",
        "ea2ebb44b8189fb4c98e08a86c2ac6afde781c6b3d6af03195b8fcaeaef89ced",
    ),
    (
        "resources/noeval.js",
        "0b42472114120bd586410d0bbfd912c198de1abb0b3b62d11183ff6b893e5731",
    ),
    (
        "resources/object-prune.js",
        "fc68ac88bcadc6774c0a1a3d87b142a9062d804dc5f0f87bb18a7d48c690d135",
    ),
    (
        "resources/parse-replace.js",
        "fca20f23d68dfc906a02838330e26d1123dce48fcdaa086b37dba5c0d5b38e57",
    ),
    (
        "resources/prevent-addeventlistener.js",
        "ce919028953e4cb4a49db61e0649d475ccab7b3cf150c77aeb001305a384b8c8",
    ),
    (
        "resources/prevent-bab.js",
        "ef5762c46a193211b335e0cb2ea439865cb98cb9cd4df8a90b159ddd35a66094",
    ),
    (
        "resources/prevent-clipboard-write.js",
        "d9e753154dd92972c87c3e93bff6547178947df4cac1736818fa50e0bc0d4a62",
    ),
    (
        "resources/prevent-dialog.js",
        "904fcae08eb72ea2e1624650c7e24741fc80f717f8c2438367807fbca195821d",
    ),
    (
        "resources/prevent-fetch.js",
        "46ab941003b999cb506201c786eaf428e78a4c3e519656f45361d7b0a1b6c887",
    ),
    (
        "resources/prevent-innerHTML.js",
        "18719306c7beb87b5f09d5b241cf2ec893638e3fb96a93d2218cbde217bbee2d",
    ),
    (
        "resources/prevent-navigation.js",
        "bd7031b200172aca316b489e4b4e95a52e891b1098b83c483a45f8cf7995ac49",
    ),
    (
        "resources/prevent-settimeout.js",
        "4a5152c4cc9715183bc9e49c4e4e27a87f02b978de89b71c6a1586cc9cc15f95",
    ),
    (
        "resources/prevent-xhr.js",
        "3619684e46f0cfc7a9f48553cc8e8f193c807b61a07e4b9e9a7ff043c242d9bf",
    ),
    (
        "resources/proxy-apply.js",
        "7fb12b6e29dcdae0dcaa5709e76271bf6152eb0dfc7e55894ffceb3eafd8a4ca",
    ),
    (
        "resources/replace-argument.js",
        "667a602eee73ced208f9f42a6eba85300a0fb81b6dedbd6abbbc1a974a6cde10",
    ),
    (
        "resources/run-at.js",
        "12daa1b79691095b8ba782b77122ef68923ff2dd1020f3b1b008fc33adf95a6c",
    ),
    (
        "resources/safe-self.js",
        "75739a88e26b0c389d800e1c145cb7ea9def918136a99cf0c0fe1455729d27d8",
    ),
    (
        "resources/scriptlets.js",
        "fadafd1f9b3b25ccfe29b98fb791014c169fd6337edd58d63fbe3633bfb50b91",
    ),
    (
        "resources/set-constant.js",
        "827d8ca244d2fbcdb967592c9247958e9e6eb7ebbe7186d0165015093ced0ab9",
    ),
    (
        "resources/shared.js",
        "26b04fa095d81230f46ac90addf6810a01bbf096f06afd14304dfbb9001995e2",
    ),
    (
        "resources/spoof-css.js",
        "dd30b098802b23ef0b46c62d9242c0af49997a6d66afac54493791d7fbcee225",
    ),
    (
        "resources/stack-trace.js",
        "7a912904f5816f09605cbafa6e40be595e520f96eeb8e267e4f628f29a9767db",
    ),
    (
        "resources/utils.js",
        "9d8781cc4ae1e16aa5330f18377addcbd2cd8f67d86edc20136f73df5ac2e40d",
    ),
    (
        "resources/vod.js",
        "8de2a299d79f51336ebaa5ac66c2c8f73e0ca34dfe562e1e18da557d0b594899",
    ),
];

// ---------------------------------------------------------------- download

/// https only: also rejects a redirect to plain http.
pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("Manul/0.1")
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// Download and verify the pinned sources. Blocking network I/O: run on a
/// background thread. Cache the result with [`save`], then [`convert`] it.
pub fn download() -> Result<Vec<(String, String)>> {
    let agent = agent();
    let mut sources = Vec::with_capacity(FILES.len());
    for (name, hash) in FILES {
        let url = format!("{BASE_URL}/{UBO_COMMIT}/src/js/{name}");
        let mut response = agent
            .get(&url)
            .call()
            .map_err(|error| ShieldsError(format!("scriptlet library {name}: {error}")))?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_FILE_BYTES)
            .read_to_vec()
            .map_err(|error| ShieldsError(format!("scriptlet library {name}: {error}")))?;
        verify(name, &bytes, hash)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| ShieldsError(format!("scriptlet library {name}: not UTF-8")))?;
        sources.push(((*name).to_owned(), text));
    }
    Ok(sources)
}

fn verify(name: &str, bytes: &[u8], expected: &str) -> Result<()> {
    let actual = hex(&Sha256::digest(bytes));
    if actual == expected {
        Ok(())
    } else {
        Err(ShieldsError(format!(
            "scriptlet library {name}: SHA-256 mismatch (expected {expected}, got {actual})"
        )))
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

// ---------------------------------------------------------------- cache

/// The cache holds the verified raw sources, not the converted resources:
/// a same-user attacker can rewrite a stored hash but not the SHA-256 pins
/// compiled into this binary, so `load` re-checks every file against [`FILES`]
/// and converts in-process (about 3 ms).
#[derive(Serialize, Deserialize)]
struct CacheFile {
    id: String,
    sources: Vec<(String, String)>,
    /// Signed manifest JSON text (`REFRESHED_ID` caches only).
    #[serde(default)]
    manifest: Option<String>,
    /// Detached signature text of `manifest` (`REFRESHED_ID` caches only).
    #[serde(default)]
    sig: Option<String>,
}

/// A library that passed every verification at load, with its provenance.
#[derive(Clone)]
pub struct LoadedLibrary {
    pub resources: Vec<Resource>,
    /// Manifest sequence; 0 for the built-in pin.
    pub sequence: u64,
    /// uBO version of the library (pinned version for the built-in pin).
    pub ubo_version: String,
}

#[cfg(test)]
thread_local! {
    /// Tests pin a small library instead of the real one.
    static PIN_OVERRIDE: std::cell::RefCell<Option<Vec<(String, String)>>> =
        const { std::cell::RefCell::new(None) };
}

/// (file name, SHA-256) pairs the cache must match.
fn pins() -> Vec<(String, String)> {
    #[cfg(test)]
    if let Some(pins) = PIN_OVERRIDE.with(|pins| pins.borrow().clone()) {
        return pins;
    }
    FILES
        .iter()
        .map(|(name, hash)| ((*name).to_owned(), (*hash).to_owned()))
        .collect()
}

fn cache_path(config: &ShieldsConfig) -> PathBuf {
    config.data_dir.join(CACHE_FILE)
}

fn cache_prev_path(config: &ShieldsConfig) -> PathBuf {
    config.data_dir.join(CACHE_PREV_FILE)
}

/// Verify and convert one cache file (active or `.prev`). A pinned cache is
/// re-hashed against the compiled-in pins; a refreshed cache has its stored
/// manifest signature re-verified and every source re-hashed against the
/// signed manifest. Any failure is `None` (the caller falls back).
fn load_from(path: &Path, verifier: &ManifestVerifier) -> Option<LoadedLibrary> {
    let bytes = fs::read(path).ok()?;
    let cache: CacheFile = serde_json::from_slice(&bytes).ok()?;
    if cache.id == LIBRARY_ID {
        let mut sources = Vec::new();
        for (name, hash) in pins() {
            let (_, text) = cache.sources.iter().find(|(file, _)| *file == name)?;
            verify(&name, text.as_bytes(), &hash).ok()?;
            sources.push((name, text.clone()));
        }
        let resources = convert(&sources).ok()?;
        return (!resources.is_empty()).then_some(LoadedLibrary {
            resources,
            sequence: 0,
            ubo_version: UBO_VERSION.to_owned(),
        });
    }
    if cache.id == REFRESHED_ID {
        let (manifest_text, sig_text) = (cache.manifest.as_ref()?, cache.sig.as_ref()?);
        if !verifier(manifest_text.as_bytes(), sig_text.as_bytes()) {
            return None;
        }
        let manifest = manifest::Manifest::parse(manifest_text.as_bytes()).ok()?;
        if !manifest::sequence_acceptable(manifest.sequence, 0) {
            return None;
        }
        if cache.sources.len() != manifest.files.len() {
            return None;
        }
        let mut sources = Vec::with_capacity(manifest.files.len());
        for file in &manifest.files {
            let (_, text) = cache.sources.iter().find(|(name, _)| *name == file.path)?;
            verify(&file.path, text.as_bytes(), &file.sha256).ok()?;
            sources.push((file.path.clone(), text.clone()));
        }
        let resources = convert(&sources).ok()?;
        return (!resources.is_empty()).then_some(LoadedLibrary {
            resources,
            sequence: manifest.sequence,
            ubo_version: manifest.ubo_version,
        });
    }
    None
}

/// The active cached library (active cache, then `.prev`), or `None` if
/// neither verifies. For a pinned cache this is exactly the pre-refresh
/// behaviour; for a refreshed cache the signature is re-verified and every
/// source re-hashed on each load.
pub fn load_info(config: &ShieldsConfig, verifier: &ManifestVerifier) -> Option<LoadedLibrary> {
    load_from(&cache_path(config), verifier)
        .or_else(|| load_from(&cache_prev_path(config), verifier))
}

/// The cached library's converted resources (see [`load_info`]).
pub fn load(config: &ShieldsConfig, verifier: &ManifestVerifier) -> Option<Vec<Resource>> {
    load_info(config, verifier).map(|loaded| loaded.resources)
}

/// Sequence of the active library (0 for the built-in pin / nothing cached).
pub fn active_sequence(config: &ShieldsConfig, verifier: &ManifestVerifier) -> u64 {
    load_info(config, verifier).map_or(0, |loaded| loaded.sequence)
}

/// Short provenance text for Settings, e.g. `uBlock Origin 1.77.4 (built-in)`
/// or `uBlock Origin 1.78.0 (signed manifest, sequence 3)`.
pub fn version_label(config: &ShieldsConfig, verifier: &ManifestVerifier) -> String {
    match load_info(config, verifier) {
        Some(loaded) if loaded.sequence == 0 => {
            format!("uBlock Origin {} (built-in)", loaded.ubo_version)
        }
        Some(loaded) => format!(
            "uBlock Origin {} (signed manifest, sequence {})",
            loaded.ubo_version, loaded.sequence
        ),
        None => format!("uBlock Origin {UBO_VERSION} (built-in)"),
    }
}

/// Cache verified sources (as returned by [`download`]).
pub fn save(config: &ShieldsConfig, sources: &[(String, String)]) -> io::Result<()> {
    #[derive(Serialize)]
    struct Out<'a> {
        id: &'a str,
        sources: &'a [(String, String)],
    }
    let bytes = serde_json::to_vec(&Out {
        id: LIBRARY_ID,
        sources,
    })
    .map_err(io::Error::other)?;
    fs::create_dir_all(&config.data_dir)?;
    let temp = config.data_dir.join(format!(
        "scriptlets-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, cache_path(config))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Atomically install a verified refreshed library: write the new cache to a
/// temp file, fsync, move the current cache to `.prev`, then rename the temp
/// into place. A crash between the renames leaves `.prev` for load fallback.
/// The signed manifest and its signature are stored inside the cache entry.
pub fn install_refreshed(
    config: &ShieldsConfig,
    sources: &[(String, String)],
    manifest_bytes: &[u8],
    sig_bytes: &[u8],
) -> io::Result<()> {
    let manifest = String::from_utf8(manifest_bytes.to_vec()).map_err(io::Error::other)?;
    let sig = String::from_utf8(sig_bytes.to_vec()).map_err(io::Error::other)?;
    let cache = CacheFile {
        id: REFRESHED_ID.to_owned(),
        sources: sources.to_vec(),
        manifest: Some(manifest),
        sig: Some(sig),
    };
    let bytes = serde_json::to_vec(&cache).map_err(io::Error::other)?;
    fs::create_dir_all(&config.data_dir)?;
    let temp = config.data_dir.join(format!(
        "scriptlets-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let write_temp = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        io::Result::Ok(())
    })();
    if let Err(error) = write_temp {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let current = cache_path(config);
    let result = (|| {
        if current.exists() {
            fs::rename(&current, cache_prev_path(config))?;
        }
        fs::rename(&temp, &current)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

const FAILURE_MARKER: &str = "scriptlets.failed";
/// After a failed download, wait this long before it makes lists "due" again.
const RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const REFRESH_MARKER: &str = "scriptlets.refreshed";
/// A manifest refresh is attempted at most once per this long on success.
const REFRESH_INTERVAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Record a failed download so an offline or blocked host does not re-download
/// every filter list on each start.
pub fn note_failure(config: &ShieldsConfig) {
    let _ = fs::create_dir_all(&config.data_dir)
        .and_then(|()| fs::write(config.data_dir.join(FAILURE_MARKER), b""));
}

/// What Settings shows about the scriptlet library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryStatus {
    /// Cached and readable.
    Ready,
    /// Not cached; the last download failed and is retried later.
    Failed,
    /// Not cached yet.
    Missing,
}

pub fn status(config: &ShieldsConfig, verifier: &ManifestVerifier) -> LibraryStatus {
    if load(config, verifier).is_some() {
        LibraryStatus::Ready
    } else if config.data_dir.join(FAILURE_MARKER).exists() {
        LibraryStatus::Failed
    } else {
        LibraryStatus::Missing
    }
}

/// Marker modification time, if the marker exists.
fn marker_time(config: &ShieldsConfig, marker: &str) -> Option<SystemTime> {
    fs::metadata(config.data_dir.join(marker))
        .and_then(|meta| meta.modified())
        .ok()
}

/// True when the library is not cached and no failed attempt is recent.
pub fn fetch_due(config: &ShieldsConfig, verifier: &ManifestVerifier) -> bool {
    load(config, verifier).is_none()
        && marker_time(config, FAILURE_MARKER)
            .and_then(|modified| modified.elapsed().ok())
            .is_none_or(|age| age > RETRY_AFTER)
}

/// Refresh schedule: at most once per [`REFRESH_INTERVAL`] after a success,
/// and not within [`RETRY_AFTER`] after a failure. A marker timestamp in the
/// future (clock moved back) counts as recent.
pub fn refresh_due_at(
    now: SystemTime,
    last_success: Option<SystemTime>,
    last_failure: Option<SystemTime>,
) -> bool {
    let recent = |time: Option<SystemTime>, window: Duration| {
        time.is_some_and(|time| now.duration_since(time).map_or(true, |age| age < window))
    };
    !recent(last_failure, RETRY_AFTER) && !recent(last_success, REFRESH_INTERVAL)
}

/// True when a signed-manifest refresh should be attempted now.
pub fn refresh_due(config: &ShieldsConfig) -> bool {
    refresh_due_at(
        SystemTime::now(),
        marker_time(config, REFRESH_MARKER),
        marker_time(config, FAILURE_MARKER),
    )
}

/// Record a completed refresh check (new library installed or already
/// current) and clear the failure marker.
fn note_refresh_success(config: &ShieldsConfig) {
    let _ = fs::create_dir_all(&config.data_dir)
        .and_then(|()| fs::write(config.data_dir.join(REFRESH_MARKER), b""));
    let _ = fs::remove_file(config.data_dir.join(FAILURE_MARKER));
}

// ---------------------------------------------------------------- refresh

/// HTTPS agent for manifest/source downloads: https only (a redirect to
/// plain http is refused) and redirect history kept so every hop's host can
/// be checked against an allowlist before the body is read.
fn refresh_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("Manul/0.1")
        .https_only(true)
        .save_redirect_history(true)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// GET `url` (at most `cap` bytes). Every URI in the redirect chain, final
/// included, must be https on one of `hosts`.
fn fetch_url(agent: &ureq::Agent, url: &str, cap: u64, hosts: &[&str]) -> Result<Vec<u8>> {
    use ureq::ResponseExt as _;
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| ShieldsError(format!("scriptlet refresh {url}: {error}")))?;
    let chain: Vec<String> = match response.get_redirect_history() {
        Some(history) => history.iter().map(ToString::to_string).collect(),
        None => vec![response.get_uri().to_string()],
    };
    if chain.is_empty()
        || !chain
            .iter()
            .all(|uri| manifest::https_url_on_hosts(uri, hosts))
    {
        return Err(ShieldsError(format!(
            "scriptlet refresh {url}: redirect outside the allowlist"
        )));
    }
    response
        .body_mut()
        .with_config()
        .limit(cap)
        .read_to_vec()
        .map_err(|error| ShieldsError(format!("scriptlet refresh {url}: {error}")))
}

/// Attempt a signed-manifest refresh (blocking network I/O; background
/// thread only). On success returns the resources to use (the new library,
/// or the current one when nothing newer is published) and stamps the
/// refresh marker. On any failure the failure marker is stamped (24 h
/// backoff), the error is returned, and nothing on disk has changed.
pub fn refresh(
    config: &ShieldsConfig,
    verifier: &ManifestVerifier,
) -> Result<Option<Vec<Resource>>> {
    let agent = refresh_agent();
    refresh_with(config, verifier, &|url, cap, hosts| {
        fetch_url(&agent, url, cap, hosts)
    })
}

type FetchBytes<'a> = dyn Fn(&str, u64, &[&str]) -> Result<Vec<u8>> + 'a;

fn refresh_with(
    config: &ShieldsConfig,
    verifier: &ManifestVerifier,
    fetch: &FetchBytes,
) -> Result<Option<Vec<Resource>>> {
    match refresh_inner(config, verifier, fetch) {
        Ok(resources) => {
            note_refresh_success(config);
            Ok(resources)
        }
        Err(error) => {
            note_failure(config);
            Err(error)
        }
    }
}

fn refresh_inner(
    config: &ShieldsConfig,
    verifier: &ManifestVerifier,
    fetch: &FetchBytes,
) -> Result<Option<Vec<Resource>>> {
    if !manifest::https_url_on_hosts(manifest::MANIFEST_URL, manifest::MANIFEST_HOSTS)
        || !manifest::https_url_on_hosts(manifest::MANIFEST_SIG_URL, manifest::MANIFEST_HOSTS)
    {
        return Err(ShieldsError(
            "scriptlet refresh: manifest URL is not an allowlisted https URL".into(),
        ));
    }
    let manifest_bytes = fetch(
        manifest::MANIFEST_URL,
        manifest::MAX_MANIFEST_BYTES,
        manifest::MANIFEST_HOSTS,
    )?;
    let sig_bytes = fetch(
        manifest::MANIFEST_SIG_URL,
        manifest::MAX_SIG_BYTES,
        manifest::MANIFEST_HOSTS,
    )?;
    if !verifier(&manifest_bytes, &sig_bytes) {
        return Err(ShieldsError(
            "scriptlet refresh: manifest signature does not verify".into(),
        ));
    }
    // Parse only after the signature has authenticated the bytes.
    let manifest = manifest::Manifest::parse(&manifest_bytes)?;
    let active = load_info(config, verifier);
    let active_sequence = active.as_ref().map_or(0, |loaded| loaded.sequence);
    if !manifest::sequence_acceptable(manifest.sequence, active_sequence) {
        return Ok(active.map(|loaded| loaded.resources));
    }
    let mut sources = Vec::with_capacity(manifest.files.len());
    for file in &manifest.files {
        let url = manifest::file_url(&manifest.commit, &file.path)?;
        if !manifest::https_url_on_hosts(&url, manifest::SOURCE_HOSTS) {
            return Err(ShieldsError(format!(
                "scriptlet refresh: source URL for {} is not allowlisted",
                file.path
            )));
        }
        let bytes = fetch(&url, MAX_FILE_BYTES, manifest::SOURCE_HOSTS)?;
        verify(&file.path, &bytes, &file.sha256)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| ShieldsError(format!("scriptlet library {}: not UTF-8", file.path)))?;
        sources.push((file.path.clone(), text));
    }
    // Convert the whole library before touching the cache: any failure here
    // leaves the active library (and `.prev`) exactly as they were.
    let resources = convert(&sources)?;
    install_refreshed(config, &sources, &manifest_bytes, &sig_bytes)
        .map_err(|error| ShieldsError(format!("scriptlet refresh: cache: {error}")))?;
    Ok(Some(resources))
}

// ---------------------------------------------------------------- conversion

/// Registration of one scriptlet or helper function.
struct Registration {
    function: String,
    name: String,
    aliases: Vec<String>,
    dependencies: Vec<String>,
    requires_trust: bool,
    isolated: bool,
}

/// Convert uBO scriptlet modules (path, text) into resources.
///
/// uBO registers each scriptlet with `registerScriptlet(fn, { name, aliases,
/// dependencies, requiresTrust, world })` and `fn` is a top-level `function`
/// declaration whose closing brace sits alone at column 0. Only that layout is
/// understood; anything else is an error, never a guess.
pub fn convert(files: &[(String, String)]) -> Result<Vec<Resource>> {
    let texts: Vec<String> = files
        .iter()
        .map(|(_, text)| text.replace("\r\n", "\n"))
        .collect();
    let mut registrations: Vec<(usize, Registration)> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let found = parse_registrations(text).map_err(|error| {
            ShieldsError(format!("scriptlet library {}: {error}", files[index].0))
        })?;
        registrations.extend(found.into_iter().map(|registration| (index, registration)));
    }
    // Dependencies reference function identifiers; map them to resource names.
    let names: HashMap<&str, &str> = registrations
        .iter()
        .map(|(_, r)| (r.function.as_str(), r.name.as_str()))
        .collect();
    let mut resources = Vec::new();
    let mut seen = HashSet::new();
    for (index, registration) in &registrations {
        if registration.isolated {
            // Extension-world scriptlets cannot run as page scripts.
            continue;
        }
        if !seen.insert(registration.name.as_str()) {
            return Err(ShieldsError(format!(
                "scriptlet library: duplicate resource {}",
                registration.name
            )));
        }
        // The function is normally in the registering file; `href-sanitizer.js`
        // registers one imported from `urlskip.js`.
        let source = function_source(&texts[*index], &registration.function)
            .or_else(|| {
                texts
                    .iter()
                    .find_map(|text| function_source(text, &registration.function))
            })
            .ok_or_else(|| {
                ShieldsError(format!(
                    "scriptlet library {}: function {} not found",
                    files[*index].0, registration.function
                ))
            })?;
        // Helper dependencies are function identifiers (`registerScriptlet`
        // style) or resource names (`builtinScriptlets.push` style).
        let dependencies = registration
            .dependencies
            .iter()
            .map(|dependency| {
                names
                    .get(dependency.as_str())
                    .map_or(dependency.as_str(), |name| *name)
                    .to_owned()
            })
            .collect();
        resources.push(Resource {
            name: registration.name.clone(),
            aliases: registration.aliases.clone(),
            kind: ResourceType::Mime(if registration.name.ends_with(".fn") {
                MimeType::FnJavascript
            } else {
                MimeType::ApplicationJavascript
            }),
            content: STANDARD.encode(source),
            dependencies,
            permission: PermissionMask::from_bits(u8::from(registration.requires_trust)),
        });
    }
    // A kept resource must not depend on one that was skipped.
    let kept: HashSet<&str> = resources.iter().map(|r| r.name.as_str()).collect();
    for resource in &resources {
        if let Some(missing) = resource
            .dependencies
            .iter()
            .find(|dependency| !kept.contains(dependency.as_str()))
        {
            return Err(ShieldsError(format!(
                "scriptlet library: {} depends on unavailable {missing}",
                resource.name
            )));
        }
    }
    if resources.is_empty() {
        return Err(ShieldsError(
            "scriptlet library: no scriptlets found".into(),
        ));
    }
    Ok(resources)
}

/// Text of a top-level `function <name>(` or `class <name>` declaration, from the keyword (or
/// `async`) keyword through the closing `}` alone on a line.
fn function_source(text: &str, function: &str) -> Option<String> {
    let mut start = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n');
        match start {
            None => {
                let declaration = trimmed.strip_prefix("export ").unwrap_or(trimmed);
                let plain = declaration.strip_prefix("async ").unwrap_or(declaration);
                let is_declaration = plain
                    .strip_prefix("function ")
                    .and_then(|rest| rest.strip_prefix(function))
                    .is_some_and(|rest| rest.trim_start().starts_with('('))
                    || plain
                        .strip_prefix("class ")
                        .and_then(|rest| rest.strip_prefix(function))
                        .is_some_and(|rest| {
                            rest.trim_start().starts_with(['{', 'e']) || rest.is_empty()
                        });
                if is_declaration {
                    start = Some(offset + (trimmed.len() - declaration.len()));
                }
            }
            Some(begin) if trimmed == "}" => {
                return Some(text[begin..offset + 1].to_owned());
            }
            Some(_) => {}
        }
        offset += line.len();
    }
    None
}

fn parse_registrations(text: &str) -> std::result::Result<Vec<Registration>, String> {
    // `registerScriptlet(fn, {...})` registers helpers and most scriptlets;
    // `scriptlets.js` also uses `builtinScriptlets.push({ ..., fn: ident, ... })`.
    let mut found = parse_calls(text, "registerScriptlet(", true)?;
    found.extend(parse_calls(text, "builtinScriptlets.push(", false)?);
    Ok(found)
}

fn parse_calls(
    text: &str,
    call: &str,
    function_first: bool,
) -> std::result::Result<Vec<Registration>, String> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(relative) = text[from..].find(call) {
        let at = from + relative;
        from = at + call.len();
        // Real calls start a line; skip the definition and any mention in text.
        if at != 0 && text.as_bytes()[at - 1] != b'\n' {
            continue;
        }
        let mut cursor = Cursor {
            rest: &text[from..],
        };
        let mut function = String::new();
        if function_first {
            function = cursor
                .identifier()
                .ok_or("registerScriptlet: no function")?;
            cursor.expect(',')?;
        }
        let object = cursor.object()?;
        cursor.expect(')')?;
        let mut registration = Registration {
            function,
            name: String::new(),
            aliases: Vec::new(),
            dependencies: Vec::new(),
            requires_trust: false,
            isolated: false,
        };
        for (key, value) in object {
            match (key.as_str(), value) {
                ("name", Value::Text(name)) => registration.name = name,
                ("fn", Value::Ident(ident)) if !function_first => registration.function = ident,
                ("aliases", Value::List(list)) => {
                    registration.aliases = list.into_iter().map(Value::into_text).collect();
                }
                ("dependencies", Value::List(list)) => {
                    registration.dependencies = list.into_iter().map(Value::into_text).collect();
                }
                ("requiresTrust", Value::Bool(flag)) => registration.requires_trust = flag,
                ("world", Value::Text(world)) => {
                    registration.isolated = world.eq_ignore_ascii_case("ISOLATED");
                }
                _ => {}
            }
        }
        if registration.name.is_empty() || registration.function.is_empty() {
            return Err(format!(
                "{call}{}): missing name or function",
                registration.function
            ));
        }
        found.push(registration);
    }
    Ok(found)
}

enum Value {
    Text(String),
    Ident(String),
    Bool(bool),
    Number,
    List(Vec<Value>),
}

impl Value {
    fn into_text(self) -> String {
        match self {
            Self::Text(text) | Self::Ident(text) => text,
            Self::Bool(_) | Self::Number | Self::List(_) => String::new(),
        }
    }
}

/// Tiny reader for the constrained JS object literals uBO passes to
/// `registerScriptlet`: identifier keys; string, boolean, number, identifier
/// and array-of-those values; comments and trailing commas.
struct Cursor<'a> {
    rest: &'a str,
}

impl Cursor<'_> {
    fn skip(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            if let Some(rest) = self.rest.strip_prefix("//") {
                self.rest = rest.split_once('\n').map_or("", |(_, tail)| tail);
            } else if let Some(rest) = self.rest.strip_prefix("/*") {
                self.rest = rest.split_once("*/").map_or("", |(_, tail)| tail);
            } else {
                return;
            }
        }
    }

    fn expect(&mut self, ch: char) -> std::result::Result<(), String> {
        self.skip();
        self.rest = self
            .rest
            .strip_prefix(ch)
            .ok_or_else(|| format!("expected '{ch}'"))?;
        Ok(())
    }

    fn peek(&mut self) -> Option<char> {
        self.skip();
        self.rest.chars().next()
    }

    fn identifier(&mut self) -> Option<String> {
        self.skip();
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '.'))
            .unwrap_or(self.rest.len());
        (end > 0).then(|| {
            let (ident, rest) = self.rest.split_at(end);
            self.rest = rest;
            ident.to_owned()
        })
    }

    fn string(&mut self, quote: char) -> std::result::Result<String, String> {
        let mut out = String::new();
        let mut chars = self.rest[quote.len_utf8()..].char_indices();
        while let Some((index, ch)) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some((_, escaped)) => out.push(escaped),
                    None => break,
                }
            } else if ch == quote {
                self.rest = &self.rest[quote.len_utf8() + index + ch.len_utf8()..];
                return Ok(out);
            } else {
                out.push(ch);
            }
        }
        Err("unterminated string".into())
    }

    fn value(&mut self) -> std::result::Result<Value, String> {
        match self.peek() {
            Some(quote @ ('\'' | '"' | '`')) => self.string(quote).map(Value::Text),
            Some('[') => {
                self.expect('[')?;
                let mut list = Vec::new();
                while self.peek() != Some(']') {
                    list.push(self.value()?);
                    if self.peek() == Some(',') {
                        self.expect(',')?;
                    }
                }
                self.expect(']')?;
                Ok(Value::List(list))
            }
            Some(c) if c.is_ascii_digit() || c == '-' => {
                let end = self
                    .rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
                    .unwrap_or(self.rest.len());
                self.rest = &self.rest[end..];
                Ok(Value::Number)
            }
            Some(_) => match self.identifier().as_deref() {
                Some("true") => Ok(Value::Bool(true)),
                Some("false") => Ok(Value::Bool(false)),
                Some(ident) => Ok(Value::Ident(ident.to_owned())),
                None => Err("unsupported value".into()),
            },
            None => Err("unexpected end".into()),
        }
    }

    fn object(&mut self) -> std::result::Result<Vec<(String, Value)>, String> {
        self.expect('{')?;
        let mut entries = Vec::new();
        while self.peek() != Some('}') {
            let key = self.identifier().ok_or("expected key")?;
            self.expect(':')?;
            entries.push((key, self.value()?));
            if self.peek() == Some(',') {
                self.expect(',')?;
            }
        }
        self.expect('}')?;
        Ok(entries)
    }
}

#[cfg(test)]
mod tests;
