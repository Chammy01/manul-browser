//! Runtime information for manul://settings "About".

use std::path::PathBuf;

use webview2_com::{Microsoft::Web::WebView2::Win32::*, take_pwstr};
use windows::core::{PCWSTR, PWSTR};

use crate::Engine;

impl Engine {
    /// Installed WebView2 Runtime version (e.g. "131.0.2903.70"), if known.
    pub fn runtime_version(&self) -> Option<String> {
        let mut version = PWSTR::null();
        unsafe {
            GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version).ok()?;
        }
        let version = take_pwstr(version);
        (!version.is_empty()).then_some(version)
    }

    /// The profile folder (holds `manul.db` and the WebView2 data).
    pub fn profile_folder(&self) -> PathBuf {
        self.data_dir
            .parent()
            .map_or_else(|| self.data_dir.clone(), PathBuf::from)
    }
}
