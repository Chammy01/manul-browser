//! M6: browser settings for manul://settings, stored in the M4 `prefs`
//! key/value table (no schema change).
//!
//! Keys live under `settings.`; a missing or invalid value falls back per
//! field to `Settings::default()`.

use std::{path::PathBuf, time::Duration};

pub use manul_theme::ThemeId;

use crate::{Result, SessionStore};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Startup {
    #[default]
    RestoreSession,
    NewTab,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SearchEngine {
    Brave,
    DuckDuckGo,
    Startpage,
    #[default]
    Google,
    /// A validated `https://` template containing exactly one `{}`.
    Custom(String),
}

impl SearchEngine {
    /// Search URL template; `{}` is replaced by the percent-encoded terms.
    pub fn template(&self) -> &str {
        match self {
            Self::Brave => "https://search.brave.com/search?q={}",
            Self::DuckDuckGo => "https://duckduckgo.com/?q={}",
            Self::Startpage => "https://www.startpage.com/do/search?q={}",
            Self::Google => "https://www.google.com/search?q={}",
            Self::Custom(template) => template,
        }
    }

    /// Name shown in the address bar's "search with" row.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Brave => "Brave Search",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Startpage => "Startpage",
            Self::Google => "Google Search",
            Self::Custom(_) => "your search engine",
        }
    }

    /// Check a custom template: `https://`, a host, exactly one `{}` outside
    /// the host, no whitespace or control characters, at most 2048 characters.
    /// `Err` is a user-facing message.
    pub fn validate_custom(template: &str) -> std::result::Result<(), String> {
        const SCHEME: &str = "https://";
        if template.chars().count() > MAX_TEMPLATE_CHARS {
            return Err(format!(
                "Keep the address under {MAX_TEMPLATE_CHARS} characters."
            ));
        }
        if template
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("The address can't contain spaces or control characters.".into());
        }
        let Some(rest) = template
            .get(..SCHEME.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(SCHEME))
            .map(|_| &template[SCHEME.len()..])
        else {
            return Err("The address must start with https://".into());
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.is_empty() {
            return Err("Add a website name after https://".into());
        }
        if authority.contains(['{', '}']) {
            return Err("Put {} in the path or query, not in the website name.".into());
        }
        if authority.contains('@') {
            return Err("The address can't contain a username or password.".into());
        }
        match template.matches("{}").count() {
            1 => Ok(()),
            0 => Err("Add {} where the search terms go.".into()),
            _ => Err("Use {} only once.".into()),
        }
    }
}

const MAX_TEMPLATE_CHARS: usize = 2048;
/// One week; anything longer is treated as invalid.
const MAX_MINUTES: u64 = 7 * 24 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub startup: Startup,
    pub search: SearchEngine,
    /// Suspend inactive tabs after this long (`None` = never).
    pub suspend_after: Option<Duration>,
    /// Discard inactive tabs after this long (`None` = never). When both are
    /// set, `discard_after` is greater than `suspend_after`.
    pub discard_after: Option<Duration>,
    /// Download folder (`None` = the Windows Downloads folder).
    pub download_dir: Option<PathBuf>,
    /// Show a save dialog for every download.
    pub ask_download: bool,
    /// Allow trusted scriptlets from the first-party uBlock Origin lists
    /// (needed for YouTube ads). Off = strict mode.
    pub trusted_scriptlets: bool,
    /// Ask GitHub (at most once a day) whether a newer release exists.
    pub update_check: bool,
    /// v0.1.7 appearance; Manul Dark for fresh profiles and upgraders.
    pub theme: ThemeId,
    /// v0.1.8 Animated new tab; on unless the user turns it off.
    pub newtab_motion: bool,
    /// v0.1.9: let WebView2 check sites and downloads with Microsoft
    /// SmartScreen (sends URLs and download hashes to Microsoft). Applies
    /// after a restart.
    pub smartscreen: bool,
    /// v0.1.10: remember what you search for in the address bar (never in a
    /// private window). On unless the user turns it off.
    pub remember_searches: bool,
    /// v0.2.0: tabs in a left sidebar instead of the top strip. Off unless
    /// the user turns it on.
    pub vertical_tabs: bool,
}

/// What the last update check found. Kept apart from `Settings`: the user
/// does not edit it, so saving settings never overwrites it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateNotice {
    /// Unix seconds of the last successful check.
    pub last_check: Option<u64>,
    /// Newest release tag seen (for example `v0.1.4`), if it was newer.
    pub available: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            startup: Startup::RestoreSession,
            search: SearchEngine::Google,
            suspend_after: Some(Duration::from_secs(5 * 60)),
            discard_after: Some(Duration::from_secs(30 * 60)),
            download_dir: None,
            ask_download: false,
            trusted_scriptlets: true,
            update_check: true,
            theme: ThemeId::Manul,
            newtab_motion: true,
            smartscreen: true,
            remember_searches: true,
            vertical_tabs: false,
        }
    }
}

impl Settings {
    /// Check the values a user can set. `Err` is a user-facing message.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if let SearchEngine::Custom(template) = &self.search {
            SearchEngine::validate_custom(template)?;
        }
        for after in [self.suspend_after, self.discard_after]
            .into_iter()
            .flatten()
        {
            if after.is_zero() || after.as_secs() > MAX_MINUTES * 60 {
                return Err("Choose a time between 1 minute and 1 week.".into());
            }
        }
        if let (Some(suspend), Some(discard)) = (self.suspend_after, self.discard_after)
            && discard <= suspend
        {
            return Err("Discard tabs later than you put them to sleep.".into());
        }
        Ok(())
    }
}

const KEY_STARTUP: &str = "settings.startup";
const KEY_SEARCH: &str = "settings.search";
const KEY_SEARCH_CUSTOM: &str = "settings.search_custom";
const KEY_SUSPEND: &str = "settings.suspend_minutes";
const KEY_DISCARD: &str = "settings.discard_minutes";
const KEY_DOWNLOAD_DIR: &str = "settings.download_dir";
const KEY_ASK_DOWNLOAD: &str = "settings.ask_download";
const KEY_TRUSTED_SCRIPTLETS: &str = "settings.trusted_scriptlets";
const KEY_UPDATE_CHECK: &str = "settings.update_check";
const KEY_THEME: &str = "settings.theme";
const KEY_NEWTAB_MOTION: &str = "settings.newtab_motion";
const KEY_SMARTSCREEN: &str = "settings.smartscreen";
const KEY_REMEMBER_SEARCHES: &str = "settings.remember_searches";
const KEY_VERTICAL_TABS: &str = "settings.vertical_tabs";
const KEY_UPDATE_LAST: &str = "update.last_check";
const KEY_UPDATE_AVAILABLE: &str = "update.available";
const KEY_RESTORE_ONCE: &str = "update.restore_once";
const NEVER: &str = "never";

fn minutes_value(after: Option<Duration>) -> String {
    after.map_or_else(|| NEVER.into(), |after| (after.as_secs() / 60).to_string())
}

/// `Some(None)` = never, `Some(Some(_))` = a duration, `None` = missing/invalid.
fn parse_minutes(value: Option<String>) -> Option<Option<Duration>> {
    let value = value?;
    if value == NEVER {
        return Some(None);
    }
    let minutes: u64 = value
        .parse()
        .ok()
        .filter(|m| (1..=MAX_MINUTES).contains(m))?;
    Some(Some(Duration::from_secs(minutes * 60)))
}

impl SessionStore {
    /// Saved settings; missing or invalid values fall back to the defaults.
    pub fn settings(&self) -> Result<Settings> {
        let mut settings = Settings::default();
        if self.pref(KEY_STARTUP)?.as_deref() == Some("new-tab") {
            settings.startup = Startup::NewTab;
        }
        settings.search = match self.pref(KEY_SEARCH)?.as_deref() {
            Some("brave") => SearchEngine::Brave,
            Some("duckduckgo") => SearchEngine::DuckDuckGo,
            Some("startpage") => SearchEngine::Startpage,
            Some("google") => SearchEngine::Google,
            Some("custom") => self
                .pref(KEY_SEARCH_CUSTOM)?
                .filter(|template| SearchEngine::validate_custom(template).is_ok())
                .map_or_else(SearchEngine::default, SearchEngine::Custom),
            _ => SearchEngine::default(),
        };
        // A saved threshold counts only if the resulting pair is valid.
        let suspend = parse_minutes(self.pref(KEY_SUSPEND)?);
        let discard = parse_minutes(self.pref(KEY_DISCARD)?);
        let candidate = Settings {
            suspend_after: suspend.unwrap_or(settings.suspend_after),
            discard_after: discard.unwrap_or(settings.discard_after),
            ..Settings::default()
        };
        if candidate.validate().is_ok() {
            settings.suspend_after = candidate.suspend_after;
            settings.discard_after = candidate.discard_after;
        }
        settings.download_dir = self
            .pref(KEY_DOWNLOAD_DIR)?
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        settings.ask_download = self.pref(KEY_ASK_DOWNLOAD)?.as_deref() == Some("1");
        settings.trusted_scriptlets = self.pref(KEY_TRUSTED_SCRIPTLETS)?.as_deref() != Some("0");
        settings.update_check = self.pref(KEY_UPDATE_CHECK)?.as_deref() != Some("0");
        // Unknown keys (a newer build's theme, a hand edit) read as the
        // default without rewriting the stored value.
        settings.theme = self
            .pref(KEY_THEME)?
            .and_then(|key| ThemeId::from_key(&key))
            .unwrap_or_default();
        settings.newtab_motion = self.pref(KEY_NEWTAB_MOTION)?.as_deref() != Some("0");
        settings.smartscreen = self.pref(KEY_SMARTSCREEN)?.as_deref() != Some("0");
        settings.remember_searches = self.pref(KEY_REMEMBER_SEARCHES)?.as_deref() != Some("0");
        settings.vertical_tabs = self.pref(KEY_VERTICAL_TABS)?.as_deref() == Some("1");
        Ok(settings)
    }

    pub fn update_notice(&self) -> Result<UpdateNotice> {
        Ok(UpdateNotice {
            last_check: self
                .pref(KEY_UPDATE_LAST)?
                .and_then(|value| value.parse().ok()),
            available: self
                .pref(KEY_UPDATE_AVAILABLE)?
                .filter(|tag| !tag.is_empty()),
        })
    }

    pub fn set_update_notice(&self, notice: &UpdateNotice) -> Result<()> {
        self.set_pref(
            KEY_UPDATE_LAST,
            &notice
                .last_check
                .map_or_else(String::new, |time| time.to_string()),
        )?;
        self.set_pref(
            KEY_UPDATE_AVAILABLE,
            notice.available.as_deref().unwrap_or(""),
        )
    }

    /// Restore the session on the next launch even when Startup is "New tab"
    /// (set just before Manul exits to install an update; v0.1.6 D3).
    pub fn set_restore_once(&self, on: bool) -> Result<()> {
        self.set_pref(KEY_RESTORE_ONCE, if on { "1" } else { "" })
    }

    /// Read and clear the one-shot restore flag.
    pub fn take_restore_once(&self) -> Result<bool> {
        let on = self.pref(KEY_RESTORE_ONCE)?.as_deref() == Some("1");
        if on {
            self.set_restore_once(false)?;
        }
        Ok(on)
    }

    /// Save settings. Invalid values are rejected before anything is written;
    /// callers show `Settings::validate`'s message first.
    pub fn set_settings(&self, settings: &Settings) -> Result<()> {
        use serde::de::Error as _;
        settings
            .validate()
            .map_err(|message| crate::StorageError::Json(serde_json::Error::custom(message)))?;
        self.set_pref(
            KEY_STARTUP,
            match settings.startup {
                Startup::RestoreSession => "restore",
                Startup::NewTab => "new-tab",
            },
        )?;
        let (engine, custom) = match &settings.search {
            SearchEngine::Brave => ("brave", None),
            SearchEngine::DuckDuckGo => ("duckduckgo", None),
            SearchEngine::Startpage => ("startpage", None),
            SearchEngine::Google => ("google", None),
            SearchEngine::Custom(template) => ("custom", Some(template.as_str())),
        };
        self.set_pref(KEY_SEARCH, engine)?;
        if let Some(template) = custom {
            self.set_pref(KEY_SEARCH_CUSTOM, template)?;
        }
        self.set_pref(KEY_SUSPEND, &minutes_value(settings.suspend_after))?;
        self.set_pref(KEY_DISCARD, &minutes_value(settings.discard_after))?;
        self.set_pref(
            KEY_DOWNLOAD_DIR,
            &settings
                .download_dir
                .as_ref()
                .map_or_else(String::new, |dir| dir.to_string_lossy().into_owned()),
        )?;
        self.set_pref(
            KEY_ASK_DOWNLOAD,
            if settings.ask_download { "1" } else { "0" },
        )?;
        self.set_pref(
            KEY_TRUSTED_SCRIPTLETS,
            if settings.trusted_scriptlets {
                "1"
            } else {
                "0"
            },
        )?;
        self.set_pref(
            KEY_UPDATE_CHECK,
            if settings.update_check { "1" } else { "0" },
        )?;
        self.set_pref(KEY_THEME, settings.theme.key())?;
        self.set_pref(
            KEY_NEWTAB_MOTION,
            if settings.newtab_motion { "1" } else { "0" },
        )?;
        self.set_pref(
            KEY_SMARTSCREEN,
            if settings.smartscreen { "1" } else { "0" },
        )?;
        self.set_pref(
            KEY_REMEMBER_SEARCHES,
            if settings.remember_searches { "1" } else { "0" },
        )?;
        self.set_pref(
            KEY_VERTICAL_TABS,
            if settings.vertical_tabs { "1" } else { "0" },
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SessionStore {
        SessionStore::open_in_memory().unwrap()
    }

    fn minutes(m: u64) -> Option<Duration> {
        Some(Duration::from_secs(m * 60))
    }

    #[test]
    fn update_check_defaults_on_and_notice_round_trips() {
        let store = store();
        assert!(Settings::default().update_check);
        assert!(store.settings().unwrap().update_check);
        assert_eq!(store.update_notice().unwrap(), UpdateNotice::default());
        let notice = UpdateNotice {
            last_check: Some(1_800_000_000),
            available: Some("v0.1.4".into()),
        };
        store.set_update_notice(&notice).unwrap();
        assert_eq!(store.update_notice().unwrap(), notice);
        // Saving settings neither touches nor depends on the notice.
        store.set_settings(&Settings::default()).unwrap();
        assert_eq!(store.update_notice().unwrap(), notice);
        store
            .set_update_notice(&UpdateNotice {
                last_check: Some(1),
                available: None,
            })
            .unwrap();
        assert_eq!(store.update_notice().unwrap().available, None);
    }

    #[test]
    fn restore_once_is_one_shot_and_leaves_settings_alone() {
        let store = store();
        assert!(!store.take_restore_once().unwrap());
        store.set_restore_once(true).unwrap();
        assert_eq!(store.settings().unwrap(), Settings::default());
        assert!(store.take_restore_once().unwrap());
        assert!(!store.take_restore_once().unwrap(), "cleared after reading");
    }

    #[test]
    fn defaults_on_empty_db() {
        assert_eq!(store().settings().unwrap(), Settings::default());
    }

    #[test]
    fn round_trip() {
        let store = store();
        let settings = Settings {
            startup: Startup::NewTab,
            search: SearchEngine::Custom("https://example.com/s?q={}&x=1".into()),
            suspend_after: minutes(10),
            discard_after: minutes(120),
            download_dir: Some(PathBuf::from("D:\\Downloads")),
            ask_download: true,
            trusted_scriptlets: false,
            update_check: false,
            theme: ThemeId::Retro,
            newtab_motion: false,
            smartscreen: false,
            remember_searches: false,
            vertical_tabs: true,
        };
        store.set_settings(&settings).unwrap();
        assert_eq!(store.settings().unwrap(), settings);
        for search in [
            SearchEngine::Brave,
            SearchEngine::DuckDuckGo,
            SearchEngine::Startpage,
            SearchEngine::Google,
        ] {
            let settings = Settings {
                search,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(store.settings().unwrap(), settings);
        }
    }

    #[test]
    fn never_values_round_trip() {
        let store = store();
        for (suspend_after, discard_after) in
            [(None, None), (None, minutes(30)), (minutes(5), None)]
        {
            let settings = Settings {
                suspend_after,
                discard_after,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(store.settings().unwrap(), settings);
        }
    }

    #[test]
    fn valid_templates() {
        for template in [
            "https://example.com/search?q={}",
            "https://example.com/{}",
            "https://example.com?q={}",
            "HTTPS://example.com/?q={}",
        ] {
            assert_eq!(
                SearchEngine::validate_custom(template),
                Ok(()),
                "{template}"
            );
        }
    }

    #[test]
    fn invalid_templates() {
        let too_long = format!("https://example.com/?q={{}}{}", "a".repeat(2048));
        for template in [
            "javascript:alert({})",
            "http://example.com/?q={}",
            "https://",
            "https:///?q={}",
            "https://example.com/?q=",
            "https://example.com/?q={}&r={}",
            "https://{}.example.com/",
            "https://example.com{}/",
            "https://example.com/?q={} x",
            "https://exa mple.com/?q={}",
            "https://example.com/?q={}\n",
            "https://example.com/\u{7}?q={}",
            "https://user@example.com/?q={}",
            "example.com/?q={}",
            "",
            too_long.as_str(),
        ] {
            assert!(
                SearchEngine::validate_custom(template).is_err(),
                "{template:?}"
            );
        }
    }

    #[test]
    fn rejects_before_writing() {
        let store = store();
        let bad = Settings {
            search: SearchEngine::Custom("http://example.com/?q={}".into()),
            ..Settings::default()
        };
        assert!(store.set_settings(&bad).is_err());
        assert_eq!(store.pref(KEY_SEARCH).unwrap(), None);
    }

    #[test]
    fn threshold_ordering() {
        let ok = Settings {
            suspend_after: minutes(10),
            discard_after: minutes(30),
            ..Settings::default()
        };
        assert!(ok.validate().is_ok());
        for (suspend, discard) in [(30, 30), (30, 10)] {
            let bad = Settings {
                suspend_after: minutes(suspend),
                discard_after: minutes(discard),
                ..Settings::default()
            };
            assert!(bad.validate().is_err());
            assert!(store().set_settings(&bad).is_err());
        }
    }

    #[test]
    fn invalid_stored_values_fall_back_per_field() {
        let store = store();
        store.set_pref(KEY_STARTUP, "bogus").unwrap();
        store.set_pref(KEY_SEARCH, "custom").unwrap();
        store.set_pref(KEY_SEARCH_CUSTOM, "javascript:{}").unwrap();
        store.set_pref(KEY_SUSPEND, "abc").unwrap();
        store.set_pref(KEY_DISCARD, "0").unwrap();
        store.set_pref(KEY_ASK_DOWNLOAD, "1").unwrap();
        store.set_pref(KEY_DOWNLOAD_DIR, "D:\\Saved").unwrap();
        let settings = store.settings().unwrap();
        let defaults = Settings::default();
        assert_eq!(settings.startup, defaults.startup);
        assert_eq!(settings.search, defaults.search);
        assert_eq!(settings.suspend_after, defaults.suspend_after);
        assert_eq!(settings.discard_after, defaults.discard_after);
        // Valid fields are kept.
        assert!(settings.ask_download);
        assert_eq!(settings.download_dir, Some(PathBuf::from("D:\\Saved")));
    }

    #[test]
    fn theme_defaults_to_manul_and_round_trips_every_theme() {
        let store = store();
        assert_eq!(store.settings().unwrap().theme, ThemeId::Manul);
        for theme in ThemeId::ALL {
            let settings = Settings {
                theme,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(store.pref(KEY_THEME).unwrap().as_deref(), Some(theme.key()));
            assert_eq!(store.settings().unwrap(), settings);
        }
    }

    #[test]
    fn unknown_stored_theme_reads_as_default_without_rewriting() {
        let store = store();
        store.set_pref(KEY_THEME, "aurora").unwrap();
        assert_eq!(store.settings().unwrap().theme, ThemeId::Manul);
        assert_eq!(store.pref(KEY_THEME).unwrap().as_deref(), Some("aurora"));
    }

    #[test]
    fn newtab_motion_defaults_on_and_round_trips() {
        let store = store();
        assert!(Settings::default().newtab_motion);
        assert!(store.settings().unwrap().newtab_motion);
        for on in [false, true] {
            let settings = Settings {
                newtab_motion: on,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(
                store.pref(KEY_NEWTAB_MOTION).unwrap().as_deref(),
                Some(if on { "1" } else { "0" })
            );
            assert_eq!(store.settings().unwrap().newtab_motion, on);
        }
    }

    #[test]
    fn garbage_newtab_motion_reads_on_without_rewriting() {
        let store = store();
        store.set_pref(KEY_NEWTAB_MOTION, "maybe").unwrap();
        assert!(store.settings().unwrap().newtab_motion);
        assert_eq!(
            store.pref(KEY_NEWTAB_MOTION).unwrap().as_deref(),
            Some("maybe")
        );
    }

    #[test]
    fn remember_searches_defaults_on_and_round_trips() {
        let store = store();
        assert!(Settings::default().remember_searches);
        assert!(store.settings().unwrap().remember_searches);
        for on in [false, true] {
            let settings = Settings {
                remember_searches: on,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(store.settings().unwrap().remember_searches, on);
        }
        store.set_pref(KEY_REMEMBER_SEARCHES, "maybe").unwrap();
        assert!(store.settings().unwrap().remember_searches);
    }

    #[test]
    fn smartscreen_defaults_on_and_round_trips() {
        let store = store();
        assert!(Settings::default().smartscreen);
        assert!(store.settings().unwrap().smartscreen);
        for on in [false, true] {
            let settings = Settings {
                smartscreen: on,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(
                store.pref(KEY_SMARTSCREEN).unwrap().as_deref(),
                Some(if on { "1" } else { "0" })
            );
            assert_eq!(store.settings().unwrap().smartscreen, on);
        }
        store.set_pref(KEY_SMARTSCREEN, "maybe").unwrap();
        assert!(store.settings().unwrap().smartscreen, "garbage reads as on");
    }

    #[test]
    fn vertical_tabs_defaults_off_and_round_trips() {
        let store = store();
        assert!(!Settings::default().vertical_tabs);
        assert!(!store.settings().unwrap().vertical_tabs);
        for on in [true, false] {
            let settings = Settings {
                vertical_tabs: on,
                ..Settings::default()
            };
            store.set_settings(&settings).unwrap();
            assert_eq!(
                store.pref(KEY_VERTICAL_TABS).unwrap().as_deref(),
                Some(if on { "1" } else { "0" })
            );
            assert_eq!(store.settings().unwrap().vertical_tabs, on);
        }
        // Garbage reads as off without rewriting the stored value.
        store.set_pref(KEY_VERTICAL_TABS, "maybe").unwrap();
        assert!(!store.settings().unwrap().vertical_tabs);
        assert_eq!(
            store.pref(KEY_VERTICAL_TABS).unwrap().as_deref(),
            Some("maybe")
        );
    }

    #[test]
    fn invalid_stored_pair_falls_back() {
        let store = store();
        store.set_pref(KEY_SUSPEND, "60").unwrap();
        store.set_pref(KEY_DISCARD, "30").unwrap();
        let settings = store.settings().unwrap();
        assert_eq!(settings.suspend_after, Settings::default().suspend_after);
        assert_eq!(settings.discard_after, Settings::default().discard_after);
    }
}
