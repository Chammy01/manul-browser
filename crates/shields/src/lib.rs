//! Manul Shields: ad/tracker blocking (adblock-rust), cosmetic filter data,
//! HTTPS upgrade and tracking-parameter stripping. Pure Rust — no WebView types.
//!
//! CONTRACT (M2): every public item below is frozen. Implementers fill the
//! `todo!()` bodies and may add private modules/items, and add new public
//! items only if strictly needed.

use std::{
    cell::RefCell,
    collections::HashSet,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use adblock::{
    Engine,
    lists::{FilterSet, ParseOptions, parse_filter},
    request::Request,
    resources::{PermissionMask, Resource},
};
use url::{Host, Url};

mod cache;
pub mod library;

#[derive(Debug)]
pub struct ShieldsError(pub String);

impl std::fmt::Display for ShieldsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ShieldsError {}

pub type Result<T> = std::result::Result<T, ShieldsError>;

/// Where Shields keeps its downloaded lists / engine cache
/// (e.g. `%LOCALAPPDATA%\Manul\shields\`).
#[derive(Debug, Clone)]
pub struct ShieldsConfig {
    pub data_dir: PathBuf,
}

/// Lists are refreshed when older than this.
pub const LIST_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockDecision {
    Allow,
    Block,
    /// Serve this URL instead (adblock `$redirect` resource, as a data: URL).
    Redirect(String),
}

/// Page-level cosmetic filtering data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageCosmetics {
    /// Ready-to-inject CSS hiding the page's specific + generic hide selectors.
    pub css: String,
    /// Scriptlet JS (`+js(...)`) to run at document start, if any.
    pub script: Option<String>,
    /// `$generichide` applies: skip class/id generic hiding.
    pub generichide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRuleCount {
    pub name: String,
    pub rules: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListStatus {
    /// Number of network + cosmetic rules loaded (0 = nothing loaded yet).
    pub rule_count: usize,
    /// Counts for the individual loaded lists, when their names are available.
    pub per_list: Vec<ListRuleCount>,
    /// When the loaded lists were downloaded.
    pub last_updated: Option<SystemTime>,
}

/// Freshly downloaded lists, produced off the UI thread. `Send`.
pub struct ListUpdate {
    /// Engine built and serialized off the UI thread; installing only deserializes.
    serialized: Vec<u8>,
    rule_count: usize,
    per_list: Vec<ListRuleCount>,
    downloaded_at: SystemTime,
    /// uBlock Origin scriptlet library (cached or freshly downloaded); `None`
    /// if it could not be obtained, in which case the engine keeps its own.
    resources: Option<Vec<Resource>>,
}

impl ListUpdate {
    /// Build + serialize the engine and persist the cache. Expensive (seconds
    /// for the full lists) — runs on the download thread, never the UI thread.
    /// `lists` are (text, trusted) pairs; see [`TRUSTED`].
    fn prepare(
        config: &ShieldsConfig,
        lists: &[(&str, bool)],
        per_list: Vec<ListRuleCount>,
        downloaded_at: SystemTime,
        resources: Option<Vec<Resource>>,
    ) -> Self {
        let rule_count = per_list.iter().map(|list| list.rules).sum();
        let serialized = build_engine_lists(lists).serialize();
        let status = ListStatus {
            rule_count,
            per_list,
            last_updated: Some(downloaded_at),
        };
        // The raw fallback (used only if the serialized engine cannot be read)
        // is parsed without trust, so it can never enable trusted scriptlets.
        let raw: String = lists.iter().map(|(text, _)| format!("{text}\n")).collect();
        match cache::save(config, &serialized, &status, downloaded_at, &raw) {
            Ok(()) => {
                let _ = std::fs::write(config.data_dir.join(LIST_SET_FILE), LIST_SET_ID);
            }
            Err(error) => eprintln!("Manul Shields cache: {error}"),
        }
        Self {
            serialized,
            rule_count,
            per_list: status.per_list,
            downloaded_at,
            resources,
        }
    }
}

/// Blocking engine. Lives on the UI thread.
pub struct Shields {
    engine: Engine,
    status: ListStatus,
    /// Scriptlet library given to `engine`; re-applied when the engine is replaced.
    resources: Vec<Resource>,
    /// Trusted scriptlets (used only by first-party uBO lists) are available.
    trusted_scriptlets: bool,
    /// Verifies signed scriptlet-library manifests at load (app-supplied
    /// release keys). The never-verify default loads only the built-in pin.
    verifier: library::ManifestVerifier,
    /// Cosmetic exceptions of the last page asked about by `generic_hide_css`
    /// (it runs on every DOM-mutation batch, so don't recompute per call).
    exceptions: RefCell<Option<(String, GenericExceptions)>>,
}

struct GenericExceptions {
    generichide: bool,
    exceptions: HashSet<String>,
}

impl Shields {
    /// Load cached lists/engine from `config.data_dir` if present. Never touches
    /// the network; with no cache it starts empty (allows everything).
    pub fn new(config: ShieldsConfig) -> Self {
        Self::new_with_verifier(config, library::never_verify())
    }

    /// Like [`Shields::new`], with the app's manifest-signature verifier so a
    /// refreshed (signed) scriptlet library also loads.
    pub fn new_with_verifier(config: ShieldsConfig, verifier: library::ManifestVerifier) -> Self {
        let cached = std::fs::create_dir_all(&config.data_dir)
            .and_then(|()| cache::load(&config))
            .unwrap_or_else(|error| {
                eprintln!("Manul Shields cache: {error}");
                None
            });
        let (mut engine, status) = cached.unwrap_or_else(|| {
            (
                Engine::default(),
                ListStatus {
                    rule_count: 0,
                    per_list: Vec::new(),
                    last_updated: None,
                },
            )
        });
        // Scriptlet library: without it `+js(...)` rules resolve to no script.
        let resources = library::load(&config, &verifier).unwrap_or_default();
        let mut shields = Self {
            engine: Engine::default(),
            status,
            resources,
            trusted_scriptlets: true,
            verifier,
            exceptions: RefCell::new(None),
        };
        shields.apply_resources(&mut engine);
        shields.engine = engine;
        shields
    }

    /// Allow or withhold trusted scriptlets. Off = strict mode: their resources
    /// are not given to the engine, so rules naming them resolve to nothing
    /// (other scriptlets of the same page are unaffected).
    pub fn set_trusted_scriptlets(&mut self, enabled: bool) {
        if self.trusted_scriptlets == enabled {
            return;
        }
        self.trusted_scriptlets = enabled;
        let mut engine = std::mem::take(&mut self.engine);
        self.apply_resources(&mut engine);
        self.engine = engine;
    }

    pub fn trusted_scriptlets(&self) -> bool {
        self.trusted_scriptlets
    }

    /// Provenance of the scriptlet library in `config` (Settings text).
    pub fn library_version_label(&self, config: &ShieldsConfig) -> String {
        library::version_label(config, &self.verifier)
    }

    fn apply_resources(&self, engine: &mut Engine) {
        let resources: Vec<Resource> = self
            .resources
            .iter()
            .filter(|resource| self.trusted_scriptlets || resource.permission.to_bits() == 0)
            .cloned()
            .collect();
        engine.use_resources(resources);
    }

    pub fn status(&self) -> ListStatus {
        self.status.clone()
    }

    /// `resource_type` uses adblock-rust names ("script", "image", "xmlhttprequest", ...).
    pub fn check_request(&self, url: &str, source_url: &str, resource_type: &str) -> BlockDecision {
        let resource_type = match resource_type {
            "document" | "main_frame" => return BlockDecision::Allow,
            "fetch" => "xmlhttprequest",
            other => other,
        };
        let Ok(request) = Request::new(url, source_url, resource_type, "") else {
            return BlockDecision::Allow;
        };
        let result = self.engine.check_network_request(&request);
        if result.exception.is_some() && !result.important {
            BlockDecision::Allow
        } else if let Some(url) = result.redirect {
            BlockDecision::Redirect(url)
        } else if result.filter.is_some() {
            BlockDecision::Block
        } else {
            BlockDecision::Allow
        }
    }

    pub fn page_cosmetics(&self, url: &str) -> PageCosmetics {
        let resources = self.engine.url_cosmetic_resources(url);
        let mut page = PageCosmetics {
            css: hide_css(resources.hide_selectors),
            script: Some(resources.injected_script).filter(|script| !script.is_empty()),
            generichide: resources.generichide,
        };
        // Direct visits to youtube-nocookie.com: the filter lists target
        // youtube.com hosts, which do not match the nocookie host, so merge
        // in what Shields would compute for the same path on www.youtube.com.
        // Scoped to exactly the two nocookie hosts (see `youtube_alias_url`).
        if let Some(aliased) = youtube_alias_url(url) {
            let alt = self.engine.url_cosmetic_resources(&aliased);
            page.generichide = page.generichide || alt.generichide;
            if page.script.is_none() {
                page.script =
                    Some(alt.injected_script).filter(|script| !script.is_empty());
            }
            let alt_css = hide_css(alt.hide_selectors);
            for line in alt_css.lines() {
                if !page.css.lines().any(|existing| existing == line) {
                    page.css.push_str(line);
                    page.css.push('\n');
                }
            }
        }
        page
    }

    /// Generic hiding for class names / ids observed in the DOM. Returns CSS
    /// (empty if nothing matches).
    pub fn generic_hide_css(&self, url: &str, classes: &[String], ids: &[String]) -> String {
        let mut cached = self.exceptions.borrow_mut();
        if cached.as_ref().is_none_or(|(page, _)| page != url) {
            let resources = self.engine.url_cosmetic_resources(url);
            let mut generichide = resources.generichide;
            let mut exceptions = resources.exceptions;
            if let Some(aliased) = youtube_alias_url(url) {
                let alt = self.engine.url_cosmetic_resources(&aliased);
                generichide = generichide || alt.generichide;
                exceptions.extend(alt.exceptions);
            }
            *cached = Some((
                url.to_owned(),
                GenericExceptions {
                    generichide,
                    exceptions,
                },
            ));
        }
        let Some((_, page)) = cached.as_ref() else {
            return String::new();
        };
        if page.generichide {
            return String::new();
        }
        hide_css(
            self.engine
                .hidden_class_id_selectors(classes, ids, &page.exceptions),
        )
    }

    /// Swap in freshly downloaded lists. The engine was already built and the
    /// cache persisted by `download_lists`, so this only deserializes.
    pub fn install_update(&mut self, update: ListUpdate) -> Result<()> {
        let mut engine = Engine::default();
        engine
            .deserialize(&update.serialized)
            .map_err(|error| ShieldsError(format!("Manul Shields engine: {error}")))?;
        if let Some(resources) = update.resources {
            self.resources = resources;
        }
        self.apply_resources(&mut engine);
        self.engine = engine;
        self.status = ListStatus {
            rule_count: update.rule_count,
            per_list: update.per_list,
            last_updated: Some(update.downloaded_at),
        };
        self.exceptions.borrow_mut().take();
        Ok(())
    }
}

/// The same URL on `www.youtube.com`, when `url` is a direct
/// youtube-nocookie.com visit (bare host or `www.`). Filter-list rules are
/// written for youtube.com hosts and do not match the nocookie host, so
/// direct visits borrow the youtube.com cosmetic/scriptlet set for the same
/// path. Every other host — including lookalikes such as
/// `youtube-nocookie.com.evil.example` — is left alone.
fn youtube_alias_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host != "youtube-nocookie.com" && host != "www.youtube-nocookie.com" {
        return None;
    }
    let mut aliased = parsed;
    aliased.set_host(Some("www.youtube.com")).ok()?;
    Some(aliased.to_string())
}

fn count_rules(text: &str) -> usize {
    let options = ParseOptions::default();
    // adblock exposes its rule counts behind an optional feature.
    text.lines()
        .filter(|line| parse_filter(line, false, options).is_ok())
        .count()
}

fn build_engine(text: &str) -> Engine {
    build_engine_lists(&[(text, false)])
}

/// Permission bit uBO's `requiresTrust` scriptlets need (see `library::convert`).
const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

fn build_engine_lists(lists: &[(&str, bool)]) -> Engine {
    let mut filters = FilterSet::new(false);
    for (text, trusted) in lists {
        let options = ParseOptions {
            permissions: if *trusted {
                TRUSTED
            } else {
                PermissionMask::default()
            },
            ..ParseOptions::default()
        };
        filters.add_filter_list((*text).to_owned(), options);
    }
    Engine::new_with_filter_set(filters)
}

/// uBO procedural operators adblock-rust passes through as selectors. They are
/// not CSS; the browser would reject them.
const PROCEDURAL: &[&str] = &[
    ":has-text(",
    ":-abp-",
    ":matches-attr(",
    ":matches-css",
    ":matches-media(",
    ":matches-path(",
    ":matches-prop(",
    ":min-text-length(",
    ":others(",
    ":remove(",
    ":remove-attr(",
    ":remove-class(",
    ":shadow(",
    ":style(",
    ":upward(",
    ":watch-attr(",
    ":xpath(",
];

/// One rule per selector: a browser drops a whole rule when any selector in
/// its list is invalid, so batching lets one bad selector disable every other
/// selector in the batch. Known procedural selectors are skipped outright.
fn hide_css(selectors: impl IntoIterator<Item = String>) -> String {
    const HIDE: &str = "{display:none!important}\n";
    let mut css = String::new();
    for selector in selectors {
        let selector = selector.trim();
        if selector.is_empty() || PROCEDURAL.iter().any(|op| selector.contains(op)) {
            continue;
        }
        css.push_str(selector);
        css.push_str(HIDE);
    }
    css
}

/// Hosts-style lists (Peter Lowe's) list bare hostnames, optionally with a
/// `*.` prefix. adblock-rust reads a bare `t.co` as "URL contains t.co", which
/// blocks `ggpht.com` and `googleusercontent.com`; uBO reads it as `||t.co^`.
fn normalize_hostnames(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    for line in text.lines() {
        let trimmed = line.trim();
        let host = trimmed.strip_prefix("*.").unwrap_or(trimmed);
        if is_hostname(host) {
            out.push_str("||");
            out.push_str(&host.to_ascii_lowercase());
            out.push('^');
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// A DNS name with at least two labels and an alphabetic last label.
fn is_hostname(text: &str) -> bool {
    let labels: Vec<&str> = text.split('.').collect();
    labels.len() >= 2
        && text.len() <= 253
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// True when the cached lists are missing or older than `LIST_MAX_AGE`.
pub fn update_due(config: &ShieldsConfig, verifier: &library::ManifestVerifier) -> bool {
    cache::last_updated(config)
        .and_then(|timestamp| timestamp.elapsed().ok())
        .is_none_or(|age| age > LIST_MAX_AGE)
        // An install upgraded from a build without the scriptlet library
        // fetches it on the next refresh rather than waiting a day.
        || library::fetch_due(config, verifier)
        // A signed-manifest refresh that is due rides along with the next
        // list refresh (at most once a week, 24 h backoff after failure).
        || library::refresh_due(config)
        // Lists downloaded by an older build lack Quick fixes and trust.
        || std::fs::read_to_string(config.data_dir.join(LIST_SET_FILE)).ok().as_deref()
            != Some(LIST_SET_ID)
}

/// Identifies the default list set and how it is parsed; a cache built for
/// another set is refreshed on the next start.
const LIST_SET_ID: &str = "manul-lists-2";
const LIST_SET_FILE: &str = "lists.id";

/// A default filter list.
struct ListSource {
    name: &'static str,
    url: &'static str,
    /// First-party uBlock Origin list: may use trusted scriptlets (as in uBO).
    trusted: bool,
    /// Hosts-style list of bare hostnames, normalized to `||host^` rules.
    hostnames: bool,
}

/// Whether the named default list may use trusted scriptlets.
pub fn is_trusted_list(name: &str) -> bool {
    DEFAULT_LISTS
        .iter()
        .any(|source| source.trusted && source.name == name)
}

const fn list(name: &'static str, url: &'static str) -> ListSource {
    ListSource {
        name,
        url,
        trusted: false,
        hostnames: false,
    }
}

const DEFAULT_LISTS: &[ListSource] = &[
    list("EasyList", "https://easylist.to/easylist/easylist.txt"),
    list(
        "EasyPrivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    ListSource {
        trusted: true,
        ..list(
            "uBlock Origin filters",
            "https://ublockorigin.github.io/uAssetsCDN/filters/filters.min.txt",
        )
    },
    ListSource {
        trusted: true,
        ..list(
            "uBlock Origin quick fixes",
            "https://ublockorigin.github.io/uAssetsCDN/filters/quick-fixes.min.txt",
        )
    },
    list(
        "uBlock Origin privacy",
        "https://ublockorigin.github.io/uAssetsCDN/filters/privacy.min.txt",
    ),
    list(
        "uBlock Origin unbreak",
        "https://ublockorigin.github.io/uAssetsCDN/filters/unbreak.min.txt",
    ),
    ListSource {
        hostnames: true,
        ..list(
            "Peter Lowe's ad and tracking server list",
            "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblock&showintro=1&mimetype=plaintext",
        )
    },
];

/// Download all default filter lists (blocking network I/O). Run on a
/// background thread, then hand the result to `Shields::install_update` on
/// the UI thread.
///
/// `cached` names the lists of the engine in use. If any of those fails to
/// download this is an error and nothing is installed: a flaky connection
/// must not drop a list (for instance a trusted one) from a working engine.
pub fn download_lists(
    config: &ShieldsConfig,
    cached: &[String],
    verifier: &library::ManifestVerifier,
) -> Result<ListUpdate> {
    let agent = list_agent();
    let (lists, per_list) = collect_lists(DEFAULT_LISTS, cached, |url| {
        fetch_text(&agent, url, MAX_LIST_BYTES)
    })?;
    // The scriptlet library: reuse the cache (built-in pin or a verified
    // signed refresh), download the pin only when nothing loads. A failure
    // leaves the lists usable and is retried next time.
    let mut resources = library::load(config, verifier).or_else(|| match library::download() {
        Ok(sources) => {
            if let Err(error) = library::save(config, &sources) {
                eprintln!("Manul Shields scriptlet cache: {error}");
            }
            library::convert(&sources)
                .map_err(|error| eprintln!("Manul Shields scriptlets: {error}"))
                .ok()
        }
        Err(error) => {
            eprintln!("Manul Shields scriptlets: {error}");
            library::note_failure(config);
            None
        }
    });
    // Signed-manifest refresh, at most weekly (24 h backoff after failure):
    // only a fully verified and converted library replaces the current one.
    if library::refresh_due(config) {
        match library::refresh(config, verifier) {
            Ok(Some(refreshed)) => resources = Some(refreshed),
            Ok(None) => {}
            Err(error) => eprintln!("Manul Shields scriptlet refresh: {error}"),
        }
    }
    let lists: Vec<(&str, bool)> = lists
        .iter()
        .map(|(text, trusted)| (text.as_str(), *trusted))
        .collect();
    Ok(ListUpdate::prepare(
        config,
        &lists,
        per_list,
        SystemTime::now(),
        resources,
    ))
}

/// Downloaded list texts with their trust flag, and the rule counts.
type Collected = (Vec<(String, bool)>, Vec<ListRuleCount>);

/// Fetch every source with `fetch`. Sources that fail are skipped unless the
/// current engine already has them (`cached`), which makes the update fail.
/// Largest filter list accepted (the biggest default list is about 4 MB).
const MAX_LIST_BYTES: u64 = 16 * 1024 * 1024;

/// HTTP agent for list downloads. `https_only` also rejects a redirect to
/// plain http.
fn list_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("Manul/0.1")
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// GET `url` as text; a body over `limit` bytes is an error.
fn fetch_text(agent: &ureq::Agent, url: &str, limit: u64) -> std::result::Result<String, String> {
    agent
        .get(url)
        .call()
        .and_then(|mut response| {
            response
                .body_mut()
                .with_config()
                .limit(limit)
                .read_to_string()
        })
        .map_err(|error| error.to_string())
}

fn collect_lists(
    sources: &[ListSource],
    cached: &[String],
    fetch: impl Fn(&str) -> std::result::Result<String, String>,
) -> Result<Collected> {
    let mut lists = Vec::new();
    let mut per_list = Vec::new();
    let mut failed = Vec::new();
    for source in sources {
        let name = source.name;
        match fetch(source.url) {
            Ok(list) if !list.trim().is_empty() => {
                let list = if source.hostnames {
                    normalize_hostnames(&list)
                } else {
                    list
                };
                per_list.push(ListRuleCount {
                    name: name.to_owned(),
                    rules: count_rules(&list),
                });
                lists.push((list, source.trusted));
            }
            other => {
                let reason = other.err().unwrap_or_else(|| "empty list".to_owned());
                eprintln!("Manul Shields skipped {name}: {reason}");
                if cached.iter().any(|known| known == name) {
                    failed.push(name);
                }
            }
        }
    }
    if lists.is_empty() {
        return Err(ShieldsError(
            "all Shields filter list downloads failed".into(),
        ));
    }
    if !failed.is_empty() {
        return Err(ShieldsError(format!(
            "could not download {}; kept the previous lists",
            failed.join(", ")
        )));
    }
    Ok((lists, per_list))
}

/// Upgrade HTTP to HTTPS for public DNS names, preserving the port, path,
/// query and fragment. Skip localhost, IP literals, single-label hosts and
/// the local suffixes `.local`, `.lan`, `.internal` and `.home.arpa`.
pub fn upgrade_https(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let Some(Host::Domain(host)) = parsed.host() else {
        return None;
    };
    let host = host.trim_end_matches('.');
    if parsed.scheme() != "http"
        || !host.contains('.')
        || host == "home.arpa"
        || [".localhost", ".local", ".lan", ".internal", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return None;
    }
    // Changing the scheme on the parsed URL loses an explicit default HTTP port.
    let (_, rest) = url.trim().split_once(':')?;
    Some(format!("https:{rest}"))
}

/// Remove known tracking query parameters (utm_*, fbclid, gclid, ...). `None`
/// if nothing was removed.
pub fn strip_tracking_params(url: &str) -> Option<String> {
    Url::parse(url).ok()?;
    let (before_fragment, fragment) = url
        .split_once('#')
        .map_or((url, None), |(base, fragment)| (base, Some(fragment)));
    let (base, query) = before_fragment.split_once('?')?;
    let mut kept = query.split('&').filter(|pair| !is_tracking_parameter(pair));
    let mut rewritten = base.to_owned();
    if let Some(first) = kept.next() {
        rewritten.push('?');
        rewritten.push_str(first);
        for pair in kept {
            rewritten.push('&');
            rewritten.push_str(pair);
        }
    }
    if rewritten == before_fragment {
        return None;
    }
    if rewritten.len() == base.len() + 1 {
        rewritten.pop();
    }
    if let Some(fragment) = fragment {
        rewritten.push('#');
        rewritten.push_str(fragment);
    }
    Some(rewritten)
}

fn is_tracking_parameter(pair: &str) -> bool {
    url::form_urlencoded::parse(pair.as_bytes())
        .next()
        .is_some_and(|(key, _)| {
            let key = key.to_ascii_lowercase();
            key.starts_with("utm_")
                || matches!(
                    key.as_str(),
                    "fbclid"
                        | "gclid"
                        | "dclid"
                        | "gbraid"
                        | "wbraid"
                        | "msclkid"
                        | "mc_cid"
                        | "mc_eid"
                        | "yclid"
                        | "_hsenc"
                        | "_hsmi"
                        | "igshid"
                        | "twclid"
                        | "ttclid"
                        | "li_fat_id"
                        | "oly_anon_id"
                        | "oly_enc_id"
                        | "vero_id"
                        | "mkt_tok"
                        | "ref_src"
                        | "s_cid"
                        | "_openstat"
                )
        })
}

#[cfg(test)]
mod tests;
