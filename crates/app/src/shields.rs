use std::{borrow::Cow, cell::RefCell, collections::HashSet, rc::Rc, time::SystemTime};

use manul_engine::{ContentHooks, CosmeticPage, NavigationRewrite, RequestVerdict};
use manul_shields::{BlockDecision, ListStatus, Shields, ShieldsConfig};
use manul_storage::{SessionStore, ShieldsPrefs};

pub struct ShieldsState {
    pub engine: Shields,
    pub config: ShieldsConfig,
    pub prefs: ShieldsPrefs,
    pub disabled_hosts: HashSet<String>,
    pub status: ListStatus,
}

impl ShieldsState {
    pub fn new(config: ShieldsConfig, store: &SessionStore) -> manul_storage::Result<Self> {
        let engine =
            Shields::new_with_verifier(config.clone(), crate::update::manifest_verifier());
        let status = engine.status();
        Ok(Self {
            engine,
            config,
            prefs: store.shields_prefs()?,
            disabled_hosts: store.shields_disabled_hosts()?,
            status,
        })
    }

    pub fn enabled(&self, url: &str) -> bool {
        web_host(url).is_none_or(|host| !self.disabled_hosts.contains(host.as_ref()))
    }

    pub fn hooks(shared: &Rc<RefCell<Self>>) -> ContentHooks {
        ContentHooks {
            check_request: Rc::new({
                let shared = shared.clone();
                move |request| {
                    let state = shared.borrow();
                    if !state.prefs.block_ads_trackers || !state.enabled(&request.source_url) {
                        return RequestVerdict::Allow;
                    }
                    match state.engine.check_request(
                        &request.url,
                        &request.source_url,
                        request.resource_type,
                    ) {
                        BlockDecision::Allow => RequestVerdict::Allow,
                        BlockDecision::Block => RequestVerdict::Block,
                        BlockDecision::Redirect(url) => RequestVerdict::Redirect(url),
                    }
                }
            }),
            rewrite_navigation: Rc::new({
                let shared = shared.clone();
                move |url, allow_upgrade| {
                    let state = shared.borrow();
                    if !state.enabled(url) {
                        return NavigationRewrite::default();
                    }
                    let stripped = state
                        .prefs
                        .strip_tracking_params
                        .then(|| manul_shields::strip_tracking_params(url))
                        .flatten();
                    let upgraded = (state.prefs.upgrade_https && allow_upgrade)
                        .then(|| manul_shields::upgrade_https(stripped.as_deref().unwrap_or(url)))
                        .flatten();
                    NavigationRewrite {
                        https_upgraded: upgraded.is_some(),
                        params_stripped: stripped.is_some(),
                        url: upgraded.or(stripped),
                    }
                }
            }),
            cosmetic_page: Rc::new({
                let shared = shared.clone();
                move |url| {
                    let state = shared.borrow();
                    if !state.prefs.hide_ad_boxes || !state.enabled(url) {
                        return CosmeticPage {
                            generichide: true,
                            ..CosmeticPage::default()
                        };
                    }
                    let page = state.engine.page_cosmetics(url);
                    CosmeticPage {
                        css: page.css,
                        script: page.script,
                        generichide: page.generichide,
                    }
                }
            }),
            document_script: Rc::new({
                let shared = shared.clone();
                move |url| {
                    let state = shared.borrow();
                    if !state.prefs.hide_ad_boxes || !state.enabled(url) {
                        return None;
                    }
                    state.engine.page_cosmetics(url).script
                }
            }),
            cosmetic_nodes: Rc::new({
                let shared = shared.clone();
                move |url, classes, ids| {
                    let state = shared.borrow();
                    if !state.prefs.hide_ad_boxes || !state.enabled(url) {
                        return String::new();
                    }
                    state.engine.generic_hide_css(url, classes, ids)
                }
            }),
            // M3 site hooks are filled in by `browser::site::SiteState::extend_hooks`.
            ..ContentHooks::default()
        }
    }
}

/// WebView2 supplies canonical absolute URLs. Use the host alone as the site
/// key, across schemes, ports and paths, retaining IPv6 brackets.
pub fn web_host(url: &str) -> Option<Cow<'_, str>> {
    // Internal manul:// pages have no site settings, Shields or permissions.
    if manul_engine::is_internal_url(url) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        &host_port[..=host_port.find(']')?]
    } else {
        host_port.split(':').next()?
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        None
    } else if host.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Some(Cow::Owned(host.to_ascii_lowercase()))
    } else {
        Some(Cow::Borrowed(host))
    }
}

pub fn list_age(updated: Option<SystemTime>) -> String {
    let Some(updated) = updated else {
        return "Filter lists awaiting download".into();
    };
    let minutes = updated.elapsed().unwrap_or_default().as_secs() / 60;
    let time = match minutes {
        0 => "just now".into(),
        1 => "1 minute ago".into(),
        2..60 => format!("{minutes} minutes ago"),
        60..120 => "1 hour ago".into(),
        120..1440 => format!("{} hours ago", minutes / 60),
        1440..2880 => "1 day ago".into(),
        _ => format!("{} days ago", minutes / 1440),
    };
    format!("Filter lists updated {time}")
}
