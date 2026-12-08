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
    resources::Resource,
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
    fn prepare(
        config: &ShieldsConfig,
        text: &str,
        per_list: Vec<ListRuleCount>,
        downloaded_at: SystemTime,
        resources: Option<Vec<Resource>>,
    ) -> Self {
        let rule_count = per_list.iter().map(|list| list.rules).sum();
        let serialized = build_engine(text).serialize();
        let status = ListStatus {
            rule_count,
            per_list,
            last_updated: Some(downloaded_at),
        };
        if let Err(error) = cache::save(config, &serialized, &status, downloaded_at, text) {
            eprintln!("Manul Shields cache: {error}");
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
        let resources = library::load(&config).unwrap_or_default();
        if !resources.is_empty() {
            engine.use_resources(resources.clone());
        }
        Self {
            engine,
            status,
            resources,
            exceptions: RefCell::new(None),
        }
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
        PageCosmetics {
            css: hide_css(resources.hide_selectors),
            script: Some(resources.injected_script).filter(|script| !script.is_empty()),
            generichide: resources.generichide,
        }
    }

    /// Generic hiding for class names / ids observed in the DOM. Returns CSS
    /// (empty if nothing matches).
    pub fn generic_hide_css(&self, url: &str, classes: &[String], ids: &[String]) -> String {
        let mut cached = self.exceptions.borrow_mut();
        if cached.as_ref().is_none_or(|(page, _)| page != url) {
            let resources = self.engine.url_cosmetic_resources(url);
            *cached = Some((
                url.to_owned(),
                GenericExceptions {
                    generichide: resources.generichide,
                    exceptions: resources.exceptions,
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
        if !self.resources.is_empty() {
            engine.use_resources(self.resources.clone());
        }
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

fn count_rules(text: &str) -> usize {
    let options = ParseOptions::default();
    // adblock exposes its rule counts behind an optional feature.
    text.lines()
        .filter(|line| parse_filter(line, false, options).is_ok())
        .count()
}

fn build_engine(text: &str) -> Engine {
    let mut filters = FilterSet::new(false);
    filters.add_filter_list(text.to_owned(), ParseOptions::default());
    Engine::new_with_filter_set(filters)
}

fn hide_css(selectors: impl IntoIterator<Item = String>) -> String {
    const MAX_SELECTORS: usize = 500;
    const HIDE: &str = "{display:none!important}\n";
    let mut css = String::new();
    let mut in_rule = 0;
    for selector in selectors {
        if in_rule != 0 {
            css.push(',');
        }
        css.push_str(&selector);
        in_rule += 1;
        if in_rule == MAX_SELECTORS {
            css.push_str(HIDE);
            in_rule = 0;
        }
    }
    if in_rule != 0 {
        css.push_str(HIDE);
    }
    css
}

/// True when the cached lists are missing or older than `LIST_MAX_AGE`.
pub fn update_due(config: &ShieldsConfig) -> bool {
    cache::last_updated(config)
        .and_then(|timestamp| timestamp.elapsed().ok())
        .is_none_or(|age| age > LIST_MAX_AGE)
        // An install upgraded from a build without the scriptlet library
        // fetches it on the next refresh rather than waiting a day.
        || library::fetch_due(config)
}

const DEFAULT_LISTS: &[(&str, &str)] = &[
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    (
        "EasyPrivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "uBlock Origin filters",
        "https://ublockorigin.github.io/uAssetsCDN/filters/filters.min.txt",
    ),
    (
        "uBlock Origin privacy",
        "https://ublockorigin.github.io/uAssetsCDN/filters/privacy.min.txt",
    ),
    (
        "uBlock Origin unbreak",
        "https://ublockorigin.github.io/uAssetsCDN/filters/unbreak.min.txt",
    ),
    (
        "Peter Lowe's ad and tracking server list",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblock&showintro=1&mimetype=plaintext",
    ),
];

/// Download all default filter lists (blocking network I/O). Run on a
/// background thread, then hand the result to `Shields::install_update` on
/// the UI thread.
pub fn download_lists(config: &ShieldsConfig) -> Result<ListUpdate> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("Manul/0.1")
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut text = String::new();
    let mut per_list = Vec::new();
    for (name, url) in DEFAULT_LISTS {
        match agent
            .get(*url)
            .call()
            .and_then(|mut response| response.body_mut().read_to_string())
        {
            Ok(list) if !list.trim().is_empty() => {
                per_list.push(ListRuleCount {
                    name: (*name).to_owned(),
                    rules: count_rules(&list),
                });
                text.push_str(&list);
                text.push('\n');
            }
            Ok(_) => eprintln!("Manul Shields skipped {name}: empty list"),
            Err(error) => eprintln!("Manul Shields skipped {name}: {error}"),
        }
    }
    if text.is_empty() {
        return Err(ShieldsError(
            "all Shields filter list downloads failed".into(),
        ));
    }
    // The scriptlet library is pinned: reuse the cache, download only when it
    // is missing. A failure leaves the lists usable and is retried next time.
    let resources = library::load(config).or_else(|| match library::download() {
        Ok(resources) => {
            if let Err(error) = library::save(config, &resources) {
                eprintln!("Manul Shields scriptlet cache: {error}");
            }
            Some(resources)
        }
        Err(error) => {
            eprintln!("Manul Shields scriptlets: {error}");
            library::note_failure(config);
            None
        }
    });
    Ok(ListUpdate::prepare(
        config,
        &text,
        per_list,
        SystemTime::now(),
        resources,
    ))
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
