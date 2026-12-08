//! Document-start site scripts (Shields scriptlets).
//!
//! `AddScriptToExecuteOnDocumentCreated` is asynchronous: the script only
//! applies to documents created after its completion handler ran. A script
//! chosen at `NavigationStarting` would therefore race the navigation (YouTube
//! reads its embedded player response while the document is being parsed). The
//! `WebResourceRequested` event for the main document request supports a
//! deferral, so the request is held until the script is registered.
//!
//! One script is registered per tab at a time, for the host being loaded. It
//! is removed when the tab navigates to another host or to a page without one.
//! Scripts registered with `AddScriptToExecuteOnDocumentCreated` stay in the
//! document, so in-page (SPA) navigations and later fetches keep their hooks.

use std::{cell::RefCell, rc::Rc};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2WebResourceRequestedEventArgs},
};
use windows::core::HSTRING;

use crate::{ContentHooks, interception::same_uri};

struct Registered {
    id: String,
    host: String,
    script: String,
}

#[derive(Default)]
struct State {
    /// URL of the main-frame navigation in progress (latest `NavigationStarting`).
    main_url: Option<String>,
    registered: Option<Registered>,
    /// Host of a registration whose completion handler has not run yet.
    in_flight: Option<String>,
}

/// Per-tab bookkeeping shared by the interception and cosmetic modules.
#[derive(Default)]
pub(crate) struct DocScripts {
    state: RefCell<State>,
}

/// Lowercased host of an http(s) URL without port, userinfo or trailing dot.
pub(crate) fn host_of(url: &str) -> Option<String> {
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
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The script as injected: main frame only, and only on the host it was
/// chosen for, so a leftover registration can never run elsewhere.
pub(crate) fn wrap(host: &str, script: &str) -> String {
    let host = serde_json::Value::String(host.to_owned());
    format!(
        "(() => {{ try {{ if (window !== window.top || location.hostname !== {host}) return;\n{script}\n}} catch (e) {{}} }})();"
    )
}

impl DocScripts {
    /// A main-frame navigation to `url` is starting. Drops a registration for
    /// another host immediately (`RemoveScript…` takes effect synchronously).
    pub(crate) fn note_navigation(&self, core: &ICoreWebView2, url: &str) {
        let host = host_of(url);
        let mut state = self.state.borrow_mut();
        state.main_url = Some(url.to_owned());
        if state
            .registered
            .as_ref()
            .is_some_and(|registered| Some(&registered.host) != host.as_ref())
        {
            remove(core, &mut state);
        }
    }

    /// Navigation to a page that never gets scripts (internal, non-http).
    pub(crate) fn clear(&self, core: &ICoreWebView2) {
        let mut state = self.state.borrow_mut();
        state.main_url = None;
        remove(core, &mut state);
    }

    /// True when a document-start script for `url`'s host is registered, so
    /// the late (post-load) injection must not run the same scriptlets again.
    pub(crate) fn covers(&self, url: &str) -> bool {
        let host = host_of(url);
        self.state
            .borrow()
            .registered
            .as_ref()
            .is_some_and(|registered| Some(&registered.host) == host.as_ref())
    }

    /// `WebResourceRequested` for a document request. Registers the page's
    /// script before the request is sent when it is the main document.
    pub(crate) fn on_document_request(
        self: &Rc<Self>,
        core: &ICoreWebView2,
        args: &ICoreWebView2WebResourceRequestedEventArgs,
        url: &str,
        hooks: &ContentHooks,
    ) -> windows::core::Result<()> {
        let is_main = self
            .state
            .borrow()
            .main_url
            .as_deref()
            .is_some_and(|main| same_uri(main, url));
        let Some(host) = host_of(url).filter(|_| is_main) else {
            return Ok(());
        };
        let Some(script) = (hooks.document_script)(url) else {
            remove(core, &mut self.state.borrow_mut());
            return Ok(());
        };
        let script = wrap(&host, &script);
        {
            let mut state = self.state.borrow_mut();
            if state
                .registered
                .as_ref()
                .is_some_and(|registered| registered.script == script)
            {
                return Ok(());
            }
            remove(core, &mut state);
            state.in_flight = Some(host.clone());
        }
        let deferral = unsafe { args.GetDeferral()? };
        let this = self.clone();
        let registered_script = script.clone();
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
            move |result, id| {
                {
                    let mut state = this.state.borrow_mut();
                    state.in_flight = None;
                    if result.is_ok() {
                        state.registered = Some(Registered {
                            id,
                            host,
                            script: registered_script,
                        });
                    }
                }
                // Release the held request whether or not registration worked.
                unsafe { deferral.Complete() }
            },
        ));
        let started =
            unsafe { core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &handler) };
        if started.is_err() {
            // The handler will not run: unblock the request ourselves.
            self.state.borrow_mut().in_flight = None;
        }
        started.map(|_| ())
    }
}

fn remove(core: &ICoreWebView2, state: &mut State) {
    if let Some(registered) = state.registered.take() {
        let _ =
            unsafe { core.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(registered.id)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_of_handles_ports_userinfo_and_case() {
        assert_eq!(
            host_of("https://WWW.YouTube.com/watch?v=1"),
            Some("www.youtube.com".into())
        );
        assert_eq!(
            host_of("http://user:pw@a.test:8080/x#y"),
            Some("a.test".into())
        );
        assert_eq!(host_of("https://a.test./"), Some("a.test".into()));
        assert_eq!(host_of("https://[::1]:3000/"), Some("[::1]".into()));
        assert_eq!(host_of("manul://settings"), None);
        assert_eq!(host_of("file:///C:/x.html"), None);
    }

    #[test]
    fn wrapper_gates_on_top_frame_and_host() {
        let wrapped = wrap("www.youtube.com", "run();");
        assert!(wrapped.contains("window !== window.top"));
        assert!(wrapped.contains("location.hostname !== \"www.youtube.com\""));
        assert!(wrapped.contains("\nrun();\n"));
        // A hostile host string cannot break out of the literal.
        assert!(wrap("a\"); evil(); (\"", "x").contains("\\\""));
    }
}
