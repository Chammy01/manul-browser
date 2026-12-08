//! Document-start fingerprint randomization.
//!
//! Web workers run in a separate realm and are unaffected. Pages can also
//! obtain unmodified APIs through some about:blank and srcdoc iframe paths.

use std::{
    cell::RefCell, collections::hash_map::RandomState, hash::BuildHasher, rc::Rc, sync::OnceLock,
};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2,
};
use windows::{Win32::Foundation::E_FAIL, core::HSTRING};

use crate::{
    ContentHooks, FingerprintConfig, INTERNAL_ORIGIN, Result, TabProfile, TabView, engine_error,
};

const FARBLE: &str = include_str!("../scripts/farble.js");

pub(crate) struct TabFingerprint {
    script_id: RefCell<String>,
    profile: TabProfile,
    hooks: Rc<ContentHooks>,
}

fn script(config: FingerprintConfig, profile: TabProfile) -> String {
    if !config.enabled {
        // Keep an inert registration so refresh always has a completion handler.
        return String::new();
    }
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let key = KEY.get_or_init(RandomState::new);
    let seed = key.hash_one((profile.container, profile.private));
    let hosts = serde_json::to_string(&config.exempt_hosts).expect("strings serialize as JSON");
    format!(
        "{FARBLE}([{}, {}], {hosts}, {INTERNAL_ORIGIN:?});",
        seed as u32,
        (seed >> 32) as u32
    )
}

fn install(core: &ICoreWebView2, source: String, reload: bool) -> windows::core::Result<String> {
    let id = Rc::new(RefCell::new(String::new()));
    let output = id.clone();
    let register_core = core.clone();
    let core = core.clone();
    AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            let source = if source.is_empty() {
                "void 0;"
            } else {
                &source
            };
            register_core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(source), &handler)?;
            Ok(())
        }),
        Box::new(move |result, id| {
            result?;
            *output.borrow_mut() = id;
            if reload {
                unsafe { core.Reload()? };
            }
            Ok(())
        }),
    )
    .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))?;
    Ok(id.take())
}

pub(crate) fn register(
    core: &ICoreWebView2,
    profile: TabProfile,
    hooks: Rc<ContentHooks>,
) -> windows::core::Result<TabFingerprint> {
    let script_id = install(core, script((hooks.fingerprint)(), profile), false)?;
    Ok(TabFingerprint {
        script_id: RefCell::new(script_id),
        profile,
        hooks,
    })
}

impl TabView {
    /// Update the document-created script and reload once it is registered.
    pub fn refresh_fingerprint(&self) -> Result<()> {
        self.update_fingerprint(true)
    }

    /// Update the script for future navigations without necessarily reloading.
    pub fn update_fingerprint(&self, reload: bool) -> Result<()> {
        let state = &self.fingerprint;
        let mut id = state.script_id.borrow_mut();
        if !id.is_empty() {
            unsafe {
                self.core
                    .RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id.as_str()))
            }
            .map_err(engine_error)?;
            id.clear();
        }
        *id = install(
            &self.core,
            script((state.hooks.fingerprint)(), state.profile),
            reload,
        )
        .map_err(engine_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_is_noop() {
        assert!(script(FingerprintConfig::default(), TabProfile::default()).is_empty());
    }

    #[test]
    fn internal_origin_and_escaped_exceptions_are_embedded() {
        let source = script(
            FingerprintConfig {
                enabled: true,
                exempt_hosts: vec!["one.test".into(), "two\"\\\n.test".into()],
            },
            TabProfile::default(),
        );
        assert!(source.contains(r#"["one.test","two\"\\\n.test"]"#));
        assert!(source.contains(r#""https://manul.localhost""#));
        assert!(source.contains("location.origin === internalOrigin"));
    }
}
