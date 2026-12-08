//! Profile-scoped cookie and storage maintenance.

use std::{path::PathBuf, rc::Rc, time::SystemTime};

use raw_window_handle::HasWindowHandle;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, GetCookiesCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::{
    ClearData, Engine, Result, TabProfile, TabView, browser_arguments, engine_error, internal,
};

/// A WebView2 core for profile operations. A hidden controller is owned only
/// when the caller has no live view for this profile.
#[derive(Clone)]
pub struct ProfileMaintenance {
    core: ICoreWebView2,
    _hidden: Option<Rc<WebView>>,
}

impl Engine {
    pub fn cookie_matches(domain: &str, site: &str) -> bool {
        domain_matches(domain, site)
    }

    pub fn maintain_profile(
        &self,
        parent: &impl HasWindowHandle,
        profile: TabProfile,
        live: Option<&TabView>,
    ) -> Result<ProfileMaintenance> {
        if let Some(live) = live.filter(|view| view.profile() == profile) {
            return Ok(ProfileMaintenance {
                core: live.core.clone(),
                _hidden: None,
            });
        }
        let mut context = self.context.try_borrow_mut().map_err(engine_error)?;
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_visible(false)
            .with_focused(false)
            .with_incognito(profile.private)
            .with_additional_browser_args(browser_arguments());
        if let Some(name) = profile.profile_name() {
            builder = builder.with_profile_name(name);
        }
        if let Some(environment) = self.shared_environment() {
            builder = builder.with_environment(environment);
        }
        let view = builder.build_as_child(parent).map_err(engine_error)?;
        self.remember_environment(&view);
        let core = unsafe { view.controller().CoreWebView2() }.map_err(engine_error)?;
        Ok(ProfileMaintenance {
            core,
            _hidden: Some(Rc::new(view)),
        })
    }
}

/// WebView2 reports cookie domains with a leading dot for domain cookies.
fn domain_matches(cookie_domain: &str, site: &str) -> bool {
    let cookie_domain = cookie_domain.trim_start_matches('.').trim_end_matches('.');
    let site = site.trim_end_matches('.');
    !site.is_empty()
        && (cookie_domain.eq_ignore_ascii_case(site)
            || cookie_domain
                .len()
                .checked_sub(site.len())
                .is_some_and(|index| {
                    index > 0
                        && cookie_domain.as_bytes()[index - 1] == b'.'
                        && cookie_domain
                            .get(index..)
                            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(site))
                }))
}

impl ProfileMaintenance {
    fn profile(&self) -> windows::core::Result<ICoreWebView2Profile> {
        unsafe { self.core.cast::<ICoreWebView2_13>()?.Profile() }
    }

    /// Use WebView2's actual profile directory (named profile folders are
    /// assigned by the runtime and need not equal the profile name).
    pub fn disk_size(&self) -> Result<u64> {
        let mut path = PWSTR::null();
        unsafe {
            self.profile()
                .and_then(|profile| profile.ProfilePath(&mut path))
        }
        .map_err(engine_error)?;
        let path = PathBuf::from(take_pwstr(path));
        Ok(internal::directory_size(&path))
    }

    pub fn delete(self) -> Result<()> {
        unsafe {
            self.profile()
                .and_then(|profile| profile.cast::<ICoreWebView2Profile8>()?.Delete())
        }
        .map_err(engine_error)
    }

    pub fn clear(
        &self,
        data: ClearData,
        since: Option<SystemTime>,
        done: Box<dyn FnOnce(Result<()>)>,
    ) -> Result<()> {
        let keep_alive = self.clone();
        internal::clear_profile_data(
            &self.core,
            data,
            since,
            Box::new(move |result| {
                done(result);
                drop(keep_alive);
            }),
        )
    }

    pub fn delete_cookies(
        &self,
        matches: impl Fn(&str) -> bool + 'static,
        done: impl FnOnce(Result<()>) + 'static,
    ) -> Result<()> {
        let manager = unsafe {
            self.profile()
                .and_then(|profile| profile.cast::<ICoreWebView2Profile5>()?.CookieManager())
        }
        .map_err(engine_error)?;
        let keep_alive = self.clone();
        let callback_manager = manager.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |status, list| {
            let result: windows::core::Result<()> = (|| unsafe {
                status?;
                let Some(list) = list else { return Ok(()) };
                let mut count = 0;
                list.Count(&mut count)?;
                for index in 0..count {
                    let cookie = list.GetValueAtIndex(index)?;
                    let mut domain = PWSTR::null();
                    cookie.Domain(&mut domain)?;
                    if matches(&take_pwstr(domain)) {
                        callback_manager.DeleteCookie(&cookie)?;
                    }
                }
                Ok(())
            })();
            done(result.map_err(engine_error));
            drop(keep_alive);
            Ok(())
        }));
        unsafe { manager.GetCookies(&HSTRING::new(), &handler) }.map_err(engine_error)
    }

    pub fn clear_origin(
        &self,
        origin: &str,
        done: impl FnOnce(Result<()>) + 'static,
    ) -> Result<()> {
        let request = serde_json::json!({"origin": origin, "storageTypes": "all"});
        let keep_alive = self.clone();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, _| {
                done(status.map_err(engine_error));
                drop(keep_alive);
                Ok(())
            }));
        unsafe {
            self.core.CallDevToolsProtocolMethod(
                &HSTRING::from("Storage.clearDataForOrigin"),
                &HSTRING::from(request.to_string()),
                &handler,
            )
        }
        .map_err(engine_error)
    }
}

#[cfg(test)]
mod tests {
    use super::domain_matches;

    #[test]
    fn matches_only_a_whole_dns_suffix() {
        assert!(domain_matches(".foo.example.com", "example.com"));
        assert!(domain_matches(".EXAMPLE.COM", "example.com"));
        assert!(!domain_matches("notexample.com", "example.com"));
        assert!(!domain_matches("example.com.evil", "example.com"));
    }
}
