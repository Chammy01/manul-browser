//! Per-container cookie auto-delete, including tabs without a live WebView.

use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    rc::Rc,
    time::Duration,
};

use manul_engine::{Engine, TabProfile, TabView};
use manul_storage::TabRecord;
use manul_ui::AppWindow;
use slint::{ComponentHandle, Timer, TimerMode};

use super::{Action, AppResult, Browser, privacy::PrivacyAction};
use crate::shields::web_host;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Site {
    container: Option<u32>,
    domain: String,
}

#[derive(Default)]
pub(super) struct AutoDeleteState {
    open: HashSet<Site>,
    origins: HashMap<Site, HashSet<String>>,
    pending: HashMap<Site, Timer>,
}

pub(super) fn registrable(host: &str) -> &str {
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
        return host;
    }
    psl::domain_str(host).unwrap_or(host)
}

fn site_origin(record: &TabRecord) -> Option<(Site, String)> {
    let host = web_host(&record.url)?;
    let (scheme, rest) = record.url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let origin = format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase()
    );
    Some((
        Site {
            container: record.container,
            domain: registrable(&host).to_owned(),
        },
        origin,
    ))
}

fn update_open<'a>(
    open: &mut HashSet<Site>,
    origins: &mut HashMap<Site, HashSet<String>>,
    records: impl IntoIterator<Item = &'a TabRecord>,
) -> Vec<Site> {
    let next = records
        .into_iter()
        .filter_map(site_origin)
        .map(|(site, origin)| {
            origins.entry(site.clone()).or_default().insert(origin);
            site
        })
        .collect();
    let previous = std::mem::replace(open, next);
    previous.difference(open).cloned().collect()
}

fn log_cleanup(result: manul_engine::Result<()>) {
    if let Err(error) = result {
        eprintln!("Manul cookie auto-delete: {error}");
    }
}

impl Browser {
    pub(super) fn live_profile(&self, profile: TabProfile) -> Option<&TabView> {
        self.views
            .values()
            .map(|live| &live.view)
            .find(|view| view.profile() == profile)
    }

    fn autodelete_enabled(&self) -> bool {
        !self.persist.is_private() && self.privacy.prefs().cookie_autodelete
    }

    pub(super) fn autodelete_startup(&mut self, window: &AppWindow) -> AppResult {
        self.autodelete_changed(window)?;
        if !self.autodelete_enabled() {
            return Ok(());
        }
        for container in std::iter::once(None).chain(self.containers.iter().map(|c| Some(c.id))) {
            let open: Vec<_> = self
                .autodelete
                .open
                .iter()
                .filter(|site| site.container == container)
                .map(|site| site.domain.clone())
                .collect();
            let privacy = self.privacy.clone();
            let profile = TabProfile {
                container,
                private: false,
            };
            let maintenance = self.engine.maintain_profile(
                &window.window().window_handle(),
                profile,
                self.live_profile(profile),
            )?;
            maintenance.delete_cookies(
                move |domain| {
                    let host = domain.trim_matches('.').to_ascii_lowercase();
                    !privacy.keeps_cookies(&host)
                        && !privacy.keeps_cookie_domain(registrable(&host))
                        && !open.iter().any(|site| Engine::cookie_matches(domain, site))
                },
                log_cleanup,
            )?;
        }
        Ok(())
    }

    pub(super) fn autodelete_navigated(&mut self, window: &AppWindow, _tab: i32) -> AppResult {
        self.autodelete_changed(window)
    }

    pub(super) fn autodelete_tab_closed(
        &mut self,
        window: &AppWindow,
        record: &TabRecord,
    ) -> AppResult {
        if !self.persist.is_private()
            && let Some((site, origin)) = site_origin(record)
        {
            // A new tab can close before its first URL notification.
            self.autodelete
                .origins
                .entry(site.clone())
                .or_default()
                .insert(origin);
            self.autodelete.open.insert(site);
        }
        self.autodelete_changed(window)
    }

    pub(super) fn cancel_autodelete(&mut self) {
        self.autodelete.pending.clear();
    }

    fn autodelete_changed(&mut self, window: &AppWindow) -> AppResult {
        if self.persist.is_private() {
            return Ok(());
        }
        let state = &mut self.autodelete;
        let closed = update_open(
            &mut state.open,
            &mut state.origins,
            self.tabs.tabs.iter().map(|tab| &tab.record),
        );
        state.pending.retain(|site, _| !state.open.contains(site));
        if !self.autodelete_enabled() {
            self.cancel_autodelete();
            return Ok(());
        }
        let delay = Duration::from_secs(self.privacy.prefs().cookie_autodelete_delay_secs.into());
        for site in closed {
            if self.privacy.keeps_cookie_domain(&site.domain) {
                continue;
            }
            if delay.is_zero() {
                self.autodelete_site(window, site)?;
                continue;
            }
            let dispatch = Rc::downgrade(&self.dispatch);
            let key = site.clone();
            let timer = Timer::default();
            timer.start(TimerMode::SingleShot, delay, move || {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Privacy(PrivacyAction::AutoDelete(key.clone())));
                }
            });
            self.autodelete.pending.insert(site, timer);
        }
        Ok(())
    }

    pub(super) fn autodelete_due(&mut self, window: &AppWindow, site: Site) -> AppResult {
        // A newer timer might have replaced the timer whose action was queued.
        if self
            .autodelete
            .pending
            .get(&site)
            .is_some_and(|timer| !timer.running())
        {
            self.autodelete.pending.remove(&site);
            self.autodelete_site(window, site)?;
        }
        Ok(())
    }

    fn autodelete_site(&mut self, window: &AppWindow, site: Site) -> AppResult {
        if !self.autodelete_enabled()
            || self.privacy.keeps_cookie_domain(&site.domain)
            || site
                .container
                .is_some_and(|id| !self.containers.iter().any(|c| c.id == id))
            || self
                .tabs
                .tabs
                .iter()
                .filter_map(|tab| site_origin(&tab.record))
                .any(|(open, _)| open == site)
        {
            return Ok(());
        }
        let profile = TabProfile {
            container: site.container,
            private: false,
        };
        let maintenance = self.engine.maintain_profile(
            &window.window().window_handle(),
            profile,
            self.live_profile(profile),
        )?;
        let origins = self
            .autodelete
            .origins
            .get(&site)
            .cloned()
            .unwrap_or_default();
        let callback_view = maintenance.clone();
        let allowed = {
            let browser = self.dispatch.browser.clone();
            let site = site.clone();
            move || {
                browser.upgrade().is_some_and(|browser| {
                    browser.try_borrow().is_ok_and(|state| {
                        state.autodelete_enabled()
                            && !state.privacy.keeps_cookie_domain(&site.domain)
                            && !state
                                .tabs
                                .tabs
                                .iter()
                                .filter_map(|tab| site_origin(&tab.record))
                                .any(|(open, _)| open == site)
                    })
                })
            }
        };
        let matches = allowed.clone();
        maintenance.delete_cookies(
            move |domain| matches() && Engine::cookie_matches(domain, &site.domain),
            move |result| {
                let success = result.is_ok();
                log_cleanup(result);
                if success && allowed() {
                    for origin in origins {
                        log_cleanup(callback_view.clear_origin(&origin, log_cleanup));
                    }
                }
            },
        )?;
        // M6: dashboard "Cookies auto-deleted" counts cleaned sites.
        self.pending_stats.cookies_deleted = self.pending_stats.cookies_deleted.saturating_add(1);
        if !self.save_timer.running() {
            self.schedule_save();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(url: &str, container: Option<u32>) -> TabRecord {
        TabRecord {
            url: url.into(),
            title: String::new(),
            group_id: None,
            container,
            pinned: false,
        }
    }

    #[test]
    fn groups_hosts_by_registrable_domain_and_container() {
        let a = record("https://a.example.co.uk/", None);
        let b = record("http://b.example.co.uk:8080/", None);
        let c = record("https://a.example.co.uk/", Some(2));
        let mut open = HashSet::new();
        let mut origins = HashMap::new();
        assert!(update_open(&mut open, &mut origins, [&a, &b, &c]).is_empty());
        assert_eq!(open.len(), 2);
        assert!(update_open(&mut open, &mut origins, [&b, &c]).is_empty());
        let closed = update_open(&mut open, &mut origins, [&c]);
        assert_eq!(
            closed,
            [Site {
                container: None,
                domain: "example.co.uk".into()
            }]
        );
        assert_eq!(origins[&closed[0]].len(), 2);
    }

    #[test]
    fn keeps_ip_whole_and_skips_internal_pages() {
        assert_eq!(registrable("127.0.0.1"), "127.0.0.1");
        let ipv6 = record("http://[::1]:3000/", None);
        assert_eq!(site_origin(&ipv6).unwrap().1, "http://[::1]:3000");
        assert!(site_origin(&record("https://manul.localhost/privacy", None)).is_none());
    }
}
