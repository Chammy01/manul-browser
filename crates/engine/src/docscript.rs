//! Document-start site scripts (Shields scriptlets).
//!
//! `AddScriptToExecuteOnDocumentCreated` is asynchronous: the script only
//! applies to documents created after its registration completed. It is sent at
//! `NavigationStarting`, before the document request goes out, so it normally
//! wins the race with the network (YouTube reads its embedded player response
//! while the document is parsed). The navigation is never held: holding it
//! (a `WebResourceRequested` deferral) stops WebView2 from completing the
//! registration and the page never loads.
//!
//! One script is registered per tab at a time, for the host being loaded. It
//! is removed when the tab navigates to another host or to a page without one.
//! Scripts registered with `AddScriptToExecuteOnDocumentCreated` stay in the
//! document, so in-page (SPA) navigations and later fetches keep their hooks.

use std::{cell::RefCell, rc::Rc};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2,
};
use windows::core::HSTRING;

use crate::ContentHooks;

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
    /// A main-frame navigation to `url` is starting (also for each redirect).
    /// Registers the page's script, or drops a registration for another host.
    ///
    /// Nothing is held back: an earlier design deferred the document request
    /// until registration completed, but WebView2 does not complete the
    /// registration while the navigation is held, so pages never loaded. The
    /// registration is sent before the request goes out and normally wins the
    /// race with the network; if it has not completed when the page's late
    /// cosmetic message arrives, the late injection still runs.
    pub(crate) fn on_navigation(
        self: &Rc<Self>,
        core: &ICoreWebView2,
        url: &str,
        hooks: &ContentHooks,
    ) {
        let Some(host) = host_of(url) else {
            self.clear(core);
            return;
        };
        self.state.borrow_mut().main_url = Some(url.to_owned());
        let Some(script) = (hooks.document_script)(url) else {
            remove(core, &mut self.state.borrow_mut());
            return;
        };
        let script = wrap(&host, &script);
        {
            let mut state = self.state.borrow_mut();
            if state
                .registered
                .as_ref()
                .is_some_and(|registered| registered.script == script)
            {
                return;
            }
            remove(core, &mut state);
        }
        let this = self.clone();
        let registered_script = script.clone();
        let core_for_handler = core.clone();
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
            move |result, id| {
                if result.is_ok() {
                    let mut state = this.state.borrow_mut();
                    let stale = state.main_url.as_deref().and_then(host_of).as_ref() != Some(&host);
                    if stale {
                        // The tab moved on before the registration completed.
                        let _ = unsafe {
                            core_for_handler
                                .RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id))
                        };
                    } else {
                        remove(&core_for_handler, &mut state);
                        state.registered = Some(Registered {
                            id,
                            host,
                            script: registered_script,
                        });
                    }
                }
                Ok(())
            },
        ));
        let _ =
            unsafe { core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &handler) };
    }

    /// Navigation to a page that never gets scripts (internal, non-http).
    pub(crate) fn clear(&self, core: &ICoreWebView2) {
        let mut state = self.state.borrow_mut();
        state.main_url = None;
        remove(core, &mut state);
    }

    /// True when a completed document-start script for `url`'s host is
    /// registered, so the late (post-load) injection must not run it again.
    pub(crate) fn covers(&self, url: &str) -> bool {
        let host = host_of(url);
        self.state
            .borrow()
            .registered
            .as_ref()
            .is_some_and(|registered| Some(&registered.host) == host.as_ref())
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
