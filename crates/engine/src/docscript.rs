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
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ContentLoadingEventHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2,
};
use windows::core::HSTRING;

use crate::ContentHooks;

struct Registered {
    id: String,
    host: String,
    script: String,
    /// Navigation sequence the registration was made for (reaffirmed when a
    /// later navigation reuses the identical script).
    nav: u64,
    /// The registration completed before that navigation's document was
    /// created, so the script actually ran in it. A registration that
    /// completed after `ContentLoading` applies only to future documents.
    before_doc: bool,
}

#[derive(Default)]
struct State {
    /// URL of the main-frame navigation in progress (latest `NavigationStarting`).
    main_url: Option<String>,
    registered: Option<Registered>,
    /// Incremented at every main-frame `NavigationStarting` (and on clear),
    /// so completions and coverage can tell which navigation they belong to.
    nav_seq: u64,
    /// `nav_seq` whose document has been created (`ContentLoading` seen).
    doc_boundary_nav: u64,
}

/// Outcome of asking whether a completed document-start script already ran
/// in the document a late (post-load) injection would target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// It ran in this document; the late injection must be skipped.
    Covered,
    /// No applicable completed registration.
    NotCovered,
    /// A registration completed, but only after this document was created:
    /// it will apply to future documents, not this one, so the late
    /// injection must still run now.
    RegistrationLostRace,
    /// The tab has moved on from the document being asked about (or it is
    /// not an http(s) document at all).
    NavigationMovedOn,
}

/// Inputs to [`coverage_decision`], gathered from `DocScripts` state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CoverageInput<'a> {
    pub registered_host: Option<&'a str>,
    pub registered_nav: u64,
    pub completed_before_doc: bool,
    pub current_nav: u64,
    pub url_host: Option<&'a str>,
    pub main_host: Option<&'a str>,
}

/// The late-injection coverage decision, pure so every case is testable
/// without WebView2. Covered only when a registration for this host and this
/// navigation completed before the document was created.
pub(crate) fn coverage_decision(input: &CoverageInput) -> Coverage {
    let Some(host) = input.url_host else {
        return Coverage::NotCovered;
    };
    if input.main_host != Some(host) {
        return Coverage::NavigationMovedOn;
    }
    let Some(registered_host) = input.registered_host else {
        return Coverage::NotCovered;
    };
    if registered_host != host || input.registered_nav != input.current_nav {
        return Coverage::NotCovered;
    }
    if !input.completed_before_doc {
        return Coverage::RegistrationLostRace;
    }
    Coverage::Covered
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
        let nav_seq = {
            let mut state = self.state.borrow_mut();
            state.nav_seq = state.nav_seq.wrapping_add(1);
            state.main_url = Some(url.to_owned());
            state.nav_seq
        };
        let Some(script) = (hooks.document_script)(url) else {
            remove(core, &mut self.state.borrow_mut());
            return;
        };
        let script = wrap(&host, &script);
        {
            let mut state = self.state.borrow_mut();
            if let Some(registered) = state.registered.as_mut()
                && registered.script == script
            {
                // Identical script already registered: it will run at this
                // navigation's document creation (registration completed
                // long before it), so reaffirm coverage for this navigation.
                registered.nav = nav_seq;
                registered.before_doc = true;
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
                    let stale = state.nav_seq != nav_seq
                        || state.main_url.as_deref().and_then(host_of).as_ref() != Some(&host);
                    if stale {
                        // The tab moved on before the registration completed.
                        let _ = unsafe {
                            core_for_handler
                                .RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id))
                        };
                    } else {
                        // Completed before this navigation's document was
                        // created (`ContentLoading` not seen for it yet)?
                        // Only then did the script run in this document.
                        let before_doc = state.doc_boundary_nav != nav_seq;
                        remove(&core_for_handler, &mut state);
                        state.registered = Some(Registered {
                            id,
                            host,
                            script: registered_script,
                            nav: nav_seq,
                            before_doc,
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
        state.nav_seq = state.nav_seq.wrapping_add(1);
        remove(core, &mut state);
    }

    /// The current document of the main navigation was created. Registrations
    /// completing after this point lose the race for this document (they
    /// still apply to future documents).
    pub(crate) fn on_content_loading(&self) {
        let mut state = self.state.borrow_mut();
        if state.nav_seq != 0 {
            state.doc_boundary_nav = state.nav_seq;
        }
    }

    /// Whether a document-start script already ran in `url`'s document, per
    /// [`coverage_decision`]; the late injection runs unless `Covered`.
    pub(crate) fn coverage(&self, url: &str) -> Coverage {
        let state = self.state.borrow();
        coverage_decision(&CoverageInput {
            registered_host: state.registered.as_ref().map(|r| r.host.as_str()),
            registered_nav: state.registered.as_ref().map_or(0, |r| r.nav),
            completed_before_doc: state
                .registered
                .as_ref()
                .is_some_and(|r| r.before_doc),
            current_nav: state.nav_seq,
            url_host: host_of(url).as_deref(),
            main_host: state.main_url.as_deref().and_then(host_of).as_deref(),
        })
    }

    /// True only when a document-start script already covered `url`'s
    /// document, so the late (post-load) injection must not run it again.
    pub(crate) fn covers(&self, url: &str) -> bool {
        self.coverage(url) == Coverage::Covered
    }
}

/// Mark the document-created boundary for the shared `DocScripts` state.
/// `ContentLoading` fires for the main frame after its document (and any
/// document-created scripts registered in time) exists.
pub(crate) fn register(
    core: &ICoreWebView2,
    doc_scripts: &Rc<DocScripts>,
) -> windows::core::Result<()> {
    let mut token = 0;
    let doc_scripts = doc_scripts.clone();
    unsafe {
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, _| {
                doc_scripts.on_content_loading();
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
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
    fn coverage_decision_distinguishes_all_cases() {
        let covered = CoverageInput {
            registered_host: Some("www.youtube.com"),
            registered_nav: 7,
            completed_before_doc: true,
            current_nav: 7,
            url_host: Some("www.youtube.com"),
            main_host: Some("www.youtube.com"),
        };
        assert_eq!(coverage_decision(&covered), Coverage::Covered);

        let no_registration = CoverageInput {
            registered_host: None,
            registered_nav: 0,
            completed_before_doc: false,
            ..covered
        };
        assert_eq!(coverage_decision(&no_registration), Coverage::NotCovered);

        let other_host = CoverageInput {
            registered_host: Some("example.com"),
            ..covered
        };
        assert_eq!(coverage_decision(&other_host), Coverage::NotCovered);

        let stale_navigation = CoverageInput {
            registered_nav: 6,
            ..covered
        };
        assert_eq!(coverage_decision(&stale_navigation), Coverage::NotCovered);

        let lost_race = CoverageInput {
            completed_before_doc: false,
            ..covered
        };
        assert_eq!(
            coverage_decision(&lost_race),
            Coverage::RegistrationLostRace,
            "completed after the document was created: late injection runs"
        );

        let moved_on = CoverageInput {
            main_host: Some("example.com"),
            ..covered
        };
        assert_eq!(coverage_decision(&moved_on), Coverage::NavigationMovedOn);

        let cleared = CoverageInput {
            main_host: None,
            ..covered
        };
        assert_eq!(coverage_decision(&cleared), Coverage::NavigationMovedOn);

        let internal = CoverageInput {
            url_host: None,
            main_host: None,
            ..covered
        };
        assert_eq!(coverage_decision(&internal), Coverage::NotCovered);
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
