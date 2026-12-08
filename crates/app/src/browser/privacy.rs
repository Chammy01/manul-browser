//! Privacy preferences and manul://privacy requests.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use crate::shields::web_host;
use manul_engine::{ClearData, ContentHooks, FingerprintConfig, TabProfile};
use manul_storage::GroupColor;
use manul_storage::{PrivacyPrefs, SessionStore};
use manul_ui::AppWindow;
use serde::Deserialize;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{
    Action, AppResult, Browser,
    autodelete::{Site, registrable},
    pages::PageData,
    unix_now,
};
use crate::persist::Persist;

struct PrivacyData {
    prefs: PrivacyPrefs,
    fingerprint_off: HashSet<String>,
    keep_cookies: HashSet<String>,
}

#[derive(Clone)]
pub(crate) struct PrivacyState {
    data: Rc<RefCell<PrivacyData>>,
}

impl PrivacyState {
    pub(crate) fn new(store: &SessionStore) -> AppResult<Self> {
        Ok(Self {
            data: Rc::new(RefCell::new(PrivacyData {
                prefs: store.privacy_prefs()?,
                fingerprint_off: store.fingerprint_off_hosts()?,
                keep_cookies: store.kept_cookie_hosts()?,
            })),
        })
    }

    /// Install the fingerprint hook (read at tab creation / refresh).
    pub(crate) fn extend_hooks(&self, hooks: &mut ContentHooks) {
        let data = self.data.clone();
        hooks.fingerprint = Rc::new(move || {
            let data = data.borrow();
            let mut exempt_hosts: Vec<String> = data.fingerprint_off.iter().cloned().collect();
            exempt_hosts.sort();
            FingerprintConfig {
                enabled: data.prefs.fingerprint_protection,
                exempt_hosts,
            }
        });
    }

    pub(crate) fn prefs(&self) -> PrivacyPrefs {
        self.data.borrow().prefs
    }

    pub(super) fn keeps_cookie_domain(&self, domain: &str) -> bool {
        self.keeps_cookies(domain)
            || self
                .data
                .borrow()
                .keep_cookies
                .iter()
                .any(|host| registrable(host) == domain)
    }

    /// Whether fingerprint protection is off for `host` (per-site exception).
    pub(crate) fn fingerprint_off(&self, host: &str) -> bool {
        self.data.borrow().fingerprint_off.contains(host)
    }

    /// Whether cookie auto-delete keeps `host`.
    pub(crate) fn keeps_cookies(&self, host: &str) -> bool {
        self.data.borrow().keep_cookies.contains(host)
    }

    /// Caller then calls `TabView::refresh_fingerprint` on that host's tabs.
    pub(crate) fn set_fingerprint_off(
        &self,
        persist: &Persist,
        host: &str,
        off: bool,
    ) -> AppResult {
        persist.set_site_fingerprint_off(host, off)?;
        let mut data = self.data.borrow_mut();
        if off {
            data.fingerprint_off.insert(host.to_owned());
        } else {
            data.fingerprint_off.remove(host);
        }
        Ok(())
    }

    /// Private windows never keep cookies (the UI disables the row there).
    pub(crate) fn set_keep_cookies(&self, persist: &Persist, host: &str, keep: bool) -> AppResult {
        if persist.is_private() {
            return Ok(());
        }
        persist.set_site_keep_cookies(host, keep)?;
        let mut data = self.data.borrow_mut();
        if keep {
            data.keep_cookies.insert(host.to_owned());
        } else {
            data.keep_cookies.remove(host);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
pub(super) enum PrivacyRequest {
    #[serde(rename = "privacy.list")]
    List,
    #[serde(rename = "privacy.addContainer")]
    AddContainer { name: String, color: ContainerColor },
    #[serde(rename = "privacy.renameContainer")]
    RenameContainer { id: u32, name: String },
    #[serde(rename = "privacy.colorContainer")]
    ColorContainer { id: u32, color: ContainerColor },
    #[serde(rename = "privacy.clearContainer")]
    ClearContainer { id: Option<u32> },
    #[serde(rename = "privacy.deleteContainer")]
    DeleteContainer { id: u32 },
    #[serde(rename = "privacy.cookieAutodelete")]
    CookieAutodelete { enabled: bool },
    #[serde(rename = "privacy.cookieDelay")]
    CookieDelay { seconds: u32 },
    #[serde(rename = "privacy.keepCookies")]
    KeepCookies { host: String, keep: bool },
    #[serde(rename = "privacy.fingerprint")]
    Fingerprint { enabled: bool },
    #[serde(rename = "privacy.fingerprintException")]
    FingerprintException { host: String, off: bool },
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ContainerColor {
    Teal,
    Primary,
    Blue,
    Lavender,
}

impl From<ContainerColor> for GroupColor {
    fn from(color: ContainerColor) -> Self {
        match color {
            ContainerColor::Teal => Self::Teal,
            ContainerColor::Primary => Self::Primary,
            ContainerColor::Blue => Self::Blue,
            ContainerColor::Lavender => Self::Lavender,
        }
    }
}

pub(super) enum PrivacyAction {
    AutoDelete(Site),
    Cleared {
        tab: i32,
        generation: u64,
        request_id: String,
        result: manul_engine::Result<()>,
    },
}

fn name_input(name: &str) -> AppResult<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err("Enter a container name of 1–40 characters.".into());
    }
    Ok(trimmed)
}

fn host_input(host: &str) -> AppResult<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let ipv6 = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'));
    if ipv6.is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok()) {
        return Ok(host);
    }
    if host.len() > 253
        || !host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err("Enter a valid hostname.".into());
    }
    Ok(host)
}

impl Browser {
    pub(super) fn privacy_action(
        &mut self,
        window: &AppWindow,
        action: PrivacyAction,
    ) -> AppResult {
        match action {
            PrivacyAction::AutoDelete(site) => self.autodelete_due(window, site),
            PrivacyAction::Cleared {
                tab,
                generation,
                request_id,
                result,
            } => {
                self.page_reply(
                    tab,
                    generation,
                    &request_id,
                    result.map(|()| Value::Null).map_err(Into::into),
                )?;
                self.notify_pages(window, PageData::Privacy)
            }
        }
    }

    fn check_container(&self, id: u32) -> AppResult {
        if self.store.container(id)?.is_none() {
            return Err("Container no longer exists.".into());
        }
        Ok(())
    }

    fn profile_size(&self, window: &AppWindow, container: Option<u32>) -> AppResult<u64> {
        let profile = TabProfile {
            container,
            private: false,
        };
        Ok(self
            .engine
            .maintain_profile(
                &window.window().window_handle(),
                profile,
                self.live_profile(profile),
            )?
            .disk_size()?)
    }

    fn refresh_fingerprints(&self, affected: Option<&str>) -> AppResult {
        for tab in &self.tabs.tabs {
            if let Some(view) = self.views.get(&tab.id) {
                let reload = tab.residency == super::Residency::Live
                    && web_host(&tab.record.url)
                        .is_some_and(|host| affected.is_none_or(|affected| host == affected));
                view.view.update_fingerprint(reload)?;
            }
        }
        Ok(())
    }

    fn save_privacy_prefs(&self, prefs: PrivacyPrefs) -> AppResult {
        self.store.set_privacy_prefs(prefs)?;
        self.privacy.data.borrow_mut().prefs = prefs;
        Ok(())
    }

    fn privacy_snapshot(&self, window: &AppWindow) -> AppResult<Value> {
        let count = |id| {
            self.tabs
                .tabs
                .iter()
                .filter(|tab| tab.record.container == id)
                .count()
        };
        let mut containers = vec![json!({
            "id": null, "name": "Default", "color": "default",
            "tabs": count(None), "size": self.profile_size(window, None)?,
        })];
        for container in self.store.containers()? {
            let id = Some(container.id);
            let color = match container.color {
                GroupColor::Teal => "teal",
                GroupColor::Primary => "primary",
                GroupColor::Blue => "blue",
                GroupColor::Lavender => "lavender",
            };
            containers.push(json!({
                "id": id, "name": container.name, "color": color,
                "tabs": count(id), "size": self.profile_size(window, id)?,
            }));
        }
        let data = self.privacy.data.borrow();
        let mut kept: Vec<_> = data.keep_cookies.iter().collect();
        let mut exceptions: Vec<_> = data.fingerprint_off.iter().collect();
        kept.sort_unstable();
        exceptions.sort_unstable();
        Ok(json!({
            "containers": containers, "kept": kept, "exceptions": exceptions,
            "autodelete": data.prefs.cookie_autodelete,
            "delay": data.prefs.cookie_autodelete_delay_secs,
            "fingerprint": data.prefs.fingerprint_protection,
            "private": self.persist.is_private(),
        }))
    }

    pub(super) fn privacy_request(
        &mut self,
        window: &AppWindow,
        tab: i32,
        generation: u64,
        request_id: &str,
        request: PrivacyRequest,
    ) -> AppResult<Option<Value>> {
        match request {
            PrivacyRequest::List => return self.privacy_snapshot(window).map(Some),
            PrivacyRequest::AddContainer { name, color } => {
                self.store
                    .add_container(name_input(&name)?, color.into(), unix_now())?;
                self.reload_containers(window)?;
            }
            PrivacyRequest::RenameContainer { id, name } => {
                self.check_container(id)?;
                self.store.rename_container(id, name_input(&name)?)?;
                self.reload_containers(window)?;
            }
            PrivacyRequest::ColorContainer { id, color } => {
                self.check_container(id)?;
                self.store.set_container_color(id, color.into())?;
                self.reload_containers(window)?;
            }
            PrivacyRequest::ClearContainer { id } => {
                if let Some(id) = id {
                    self.check_container(id)?;
                }
                let profile = TabProfile {
                    container: id,
                    private: false,
                };
                let maintenance = self.engine.maintain_profile(
                    &window.window().window_handle(),
                    profile,
                    self.live_profile(profile),
                )?;
                let dispatch = Rc::downgrade(&self.dispatch);
                let request_id = request_id.to_owned();
                maintenance.clear(
                    ClearData {
                        cookies_and_site_data: true,
                        cache: false,
                    },
                    None,
                    Box::new(move |result| {
                        if let Some(dispatch) = dispatch.upgrade() {
                            dispatch.send(Action::Privacy(PrivacyAction::Cleared {
                                tab,
                                generation,
                                request_id,
                                result,
                            }));
                        }
                    }),
                )?;
                return Ok(None);
            }
            PrivacyRequest::DeleteContainer { id } => {
                self.check_container(id)?;
                let tabs: Vec<_> = self
                    .tabs
                    .tabs
                    .iter()
                    .filter(|tab| tab.record.container == Some(id))
                    .map(|tab| tab.id)
                    .collect();
                for tab in tabs {
                    self.close_tab(window, tab)?;
                }
                let profile = TabProfile {
                    container: Some(id),
                    private: false,
                };
                self.engine
                    .maintain_profile(&window.window().window_handle(), profile, None)?
                    .delete()?;
                self.store.delete_container(id)?;
                self.reload_containers(window)?;
            }
            PrivacyRequest::CookieAutodelete { enabled } => {
                let mut prefs = self.privacy.prefs();
                prefs.cookie_autodelete = enabled;
                self.save_privacy_prefs(prefs)?;
                if !enabled {
                    self.cancel_autodelete();
                }
            }
            PrivacyRequest::CookieDelay { seconds } => {
                if !matches!(seconds, 0 | 60 | 900) {
                    return Err("Invalid cleanup delay.".into());
                }
                let mut prefs = self.privacy.prefs();
                prefs.cookie_autodelete_delay_secs = seconds;
                self.save_privacy_prefs(prefs)?;
            }
            PrivacyRequest::KeepCookies { host, keep } => {
                if self.persist.is_private() {
                    return Err("Kept sites are unavailable in private windows.".into());
                }
                self.privacy
                    .set_keep_cookies(&self.persist, &host_input(&host)?, keep)?;
            }
            PrivacyRequest::Fingerprint { enabled } => {
                let mut prefs = self.privacy.prefs();
                if prefs.fingerprint_protection != enabled {
                    prefs.fingerprint_protection = enabled;
                    self.save_privacy_prefs(prefs)?;
                    self.refresh_fingerprints(None)?;
                }
            }
            PrivacyRequest::FingerprintException { host, off } => {
                let host = host_input(&host)?;
                if off != self.privacy.fingerprint_off(&host) {
                    self.privacy
                        .set_fingerprint_off(&self.persist, &host, off)?;
                    self.refresh_fingerprints(Some(&host))?;
                }
            }
        }
        self.notify_pages(window, PageData::Privacy)?;
        Ok(Some(Value::Null))
    }
}
