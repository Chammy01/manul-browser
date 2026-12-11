//! M6: manul://settings IPC. Saves go to the store and replace
//! `self.settings` (shared by every window), so new values apply at once:
//! search template, sleep thresholds, downloads. Startup applies on the next
//! launch.

use std::{
    cell::RefCell,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, UNIX_EPOCH},
};

use manul_engine::{ContentHooks, DownloadTarget};
use manul_storage::{SearchEngine, Settings, Startup, ThemeId};
use manul_ui::AppWindow;
use serde::Deserialize;
use serde_json::{Value, json};
use slint::{ComponentHandle, Timer};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IBindCtx},
        UI::{
            Input::KeyboardAndMouse::GetActiveWindow,
            Shell::{
                Common::COMDLG_FILTERSPEC, FOLDERID_Downloads, FOS_FORCEFILESYSTEM,
                FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
                FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem, KF_FLAG_DEFAULT,
                SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
                ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, PWSTR, w},
};

use super::{Action, AppResult, Browser};
use crate::shields::list_age;

/// Poll interval while a filter-list update runs (the page shows a spinner).
const LIST_POLL: Duration = Duration::from_millis(400);
const SLEEP_CHOICES: [u64; 5] = [0, 5, 10, 15, 30];
const DISCARD_CHOICES: [u64; 4] = [0, 30, 60, 120];
/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`: the user dismissed a dialog.
const CANCELLED: HRESULT = HRESULT(0x800704c7_u32 as i32);

/// Install the settings-driven engine hooks (download target) for a window.
pub(super) fn extend_hooks(settings: &Rc<RefCell<Settings>>, hooks: &mut ContentHooks) {
    let settings = settings.clone();
    hooks.download_target = Rc::new(move |suggested| {
        // Copy out: the dialog below pumps messages, and settings may change.
        let (dir, ask) = {
            let settings = settings.borrow();
            (settings.download_dir.clone(), settings.ask_download)
        };
        if ask {
            return match ask_where(suggested, dir.as_deref()) {
                Ok(Some(path)) => DownloadTarget::Path(path),
                Ok(None) => DownloadTarget::Cancel,
                Err(error) => {
                    eprintln!("Manul: save dialog failed: {error}");
                    DownloadTarget::Default
                }
            };
        }
        match dir.and_then(|dir| target_in_dir(&dir, suggested)) {
            Some(path) => DownloadTarget::Path(path),
            None => DownloadTarget::Default,
        }
    });
}

/// `dir/<suggested file name>`, made unique with " (n)" when it exists.
/// `None` when the folder is unusable or the suggestion has no file name.
fn target_in_dir(dir: &Path, suggested: &Path) -> Option<PathBuf> {
    let name = suggested.file_name()?;
    std::fs::create_dir_all(dir).ok()?;
    let candidate = dir.join(name);
    if !candidate.exists() {
        return Some(candidate);
    }
    let stem = Path::new(name).file_stem()?.to_string_lossy().into_owned();
    let extension = Path::new(name)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    (1..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){extension}")))
        .find(|path| !path.exists())
}

fn shell_path(item: &IShellItem) -> windows::core::Result<PathBuf> {
    unsafe {
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(std::slice::from_raw_parts(raw.0, raw.len()));
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(PathBuf::from(path))
    }
}

fn shell_item(path: &Path) -> Option<IShellItem> {
    if !path.is_dir() {
        return None;
    }
    unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(
            &HSTRING::from(path.as_os_str()),
            None::<&IBindCtx>,
        )
    }
    .ok()
}

/// The Windows Downloads folder.
fn default_download_dir() -> Option<PathBuf> {
    unsafe {
        let raw: PWSTR = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Some(PathBuf::from(path))
    }
}

/// Modal save dialog prefilled with the suggested name. `Ok(None)` = cancelled.
fn ask_where(suggested: &Path, dir: Option<&Path>) -> windows::core::Result<Option<PathBuf>> {
    let name = suggested.file_name().unwrap_or_default();
    let start = dir
        .map(Path::to_path_buf)
        .or_else(|| suggested.parent().map(Path::to_path_buf))
        .and_then(|dir| shell_item(&dir));
    let extension = suggested
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .filter(|ext| !ext.is_empty());
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST,
        )?;
        dialog.SetTitle(w!("Save download"))?;
        if let Some(start) = &start {
            dialog.SetFolder(start)?;
        }
        dialog.SetFileName(&HSTRING::from(name))?;
        // Keep the strings alive until Show returns.
        let kind = extension
            .as_ref()
            .map(|ext| HSTRING::from(format!("{} file (*.{ext})", ext.to_uppercase())));
        let spec = extension
            .as_ref()
            .map(|ext| HSTRING::from(format!("*.{ext}")));
        if let (Some(kind), Some(spec), Some(ext)) = (&kind, &spec, &extension) {
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(kind.as_ptr()),
                    pszSpec: PCWSTR(spec.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("All files"),
                    pszSpec: w!("*.*"),
                },
            ];
            dialog.SetFileTypes(&filters)?;
            dialog.SetFileTypeIndex(1)?;
            dialog.SetDefaultExtension(&HSTRING::from(ext.as_str()))?;
        }
        let owner = GetActiveWindow();
        let owner = (!owner.0.is_null()).then_some(owner);
        match dialog.Show(owner) {
            Err(error) if error.code() == CANCELLED => return Ok(None),
            result => result?,
        }
        shell_path(&dialog.GetResult()?).map(Some)
    }
}

/// Native folder picker. `Ok(None)` = cancelled.
fn pick_folder(
    owner: Option<HWND>,
    start: Option<&Path>,
) -> windows::core::Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(w!("Choose download folder"))?;
        if let Some(start) = start.and_then(shell_item) {
            dialog.SetFolder(&start)?;
        }
        match dialog.Show(owner) {
            Err(error) if error.code() == CANCELLED => return Ok(None),
            result => result?,
        }
        shell_path(&dialog.GetResult()?).map(Some)
    }
}

fn open_folder(path: &Path) -> AppResult {
    std::fs::create_dir_all(path)?;
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(path.as_os_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err("Windows could not open the folder.".into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct SettingsState {
    /// A poll timer chain is running (it ends when the list update finishes).
    polling: bool,
}

pub(super) enum SettingsAction {
    /// Re-read settings into every open manul://settings tab.
    #[allow(dead_code)] // Sent by other windows' saves in a later change.
    Refresh,
    /// Check whether the filter-list update finished.
    PollLists,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum SettingsRequest {
    #[serde(rename = "settings.get")]
    Get,
    #[serde(rename = "settings.set")]
    Set(SetRequest),
    /// v0.1.7 Appearance picker: applies at once, separate from Save.
    #[serde(rename = "settings.setTheme")]
    SetTheme { theme: String },
    /// v0.1.8 Animated new tab: applies at once, separate from Save.
    #[serde(rename = "settings.setNewtabMotion")]
    SetNewtabMotion { on: bool },
    /// v0.2.0 Vertical tabs: applies at once, separate from Save.
    #[serde(rename = "settings.setVerticalTabs")]
    SetVerticalTabs { on: bool },
    #[serde(rename = "settings.validateSearch")]
    ValidateSearch { template: String },
    /// v0.1.10: delete every remembered address-bar search.
    #[serde(rename = "settings.clearSearches")]
    ClearSearches,
    #[serde(rename = "settings.updateLists")]
    UpdateLists,
    /// Manual "Check for updates": ignores the daily throttle and the
    /// automatic-check toggle; auto-installs when a newer release is
    /// installable here.
    #[serde(rename = "settings.checkForUpdates")]
    CheckForUpdates,
    #[serde(rename = "settings.openRelease")]
    OpenRelease,
    #[serde(rename = "settings.installUpdate")]
    InstallUpdate,
    #[serde(rename = "settings.cancelUpdate")]
    CancelUpdate,
    #[serde(rename = "settings.pickFolder")]
    PickFolder,
    #[serde(rename = "settings.openProfile")]
    OpenProfile,
}

/// The page always sends every field.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetRequest {
    startup: String,
    search: String,
    custom: String,
    /// Minutes; 0 = never.
    sleep: u64,
    discard: u64,
    download_dir: Option<String>,
    ask_download: bool,
    /// Older pages do not send it; keep the safe default (on, as before).
    #[serde(default = "enabled")]
    trusted_scriptlets: bool,
    #[serde(default = "enabled")]
    update_check: bool,
    #[serde(default = "enabled")]
    smartscreen: bool,
    #[serde(default = "enabled")]
    remember_searches: bool,
}

fn enabled() -> bool {
    true
}

fn minutes(value: u64) -> Option<Duration> {
    (value != 0).then(|| Duration::from_secs(value * 60))
}

fn minutes_of(after: Option<Duration>) -> u64 {
    after.map_or(0, |after| after.as_secs() / 60)
}

impl SetRequest {
    /// `theme`, `newtab_motion` and `vertical_tabs` are kept from the
    /// current settings: the page sets them on their own.
    fn into_settings(
        self,
        theme: ThemeId,
        newtab_motion: bool,
        vertical_tabs: bool,
    ) -> Result<Settings, String> {
        let startup = match self.startup.as_str() {
            "restore" => Startup::RestoreSession,
            "new-tab" => Startup::NewTab,
            _ => return Err("Choose what Manul opens on startup.".into()),
        };
        let search = match self.search.as_str() {
            "brave" => SearchEngine::Brave,
            "duckduckgo" => SearchEngine::DuckDuckGo,
            "startpage" => SearchEngine::Startpage,
            "google" => SearchEngine::Google,
            "custom" => SearchEngine::Custom(self.custom.trim().to_owned()),
            _ => return Err("Choose a search engine.".into()),
        };
        if !SLEEP_CHOICES.contains(&self.sleep) || !DISCARD_CHOICES.contains(&self.discard) {
            return Err("Choose one of the listed times.".into());
        }
        let download_dir = match self.download_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                if !dir.is_absolute() || !dir.is_dir() {
                    return Err("That download folder does not exist.".into());
                }
                Some(dir)
            }
            None => None,
        };
        let settings = Settings {
            startup,
            search,
            suspend_after: minutes(self.sleep),
            discard_after: minutes(self.discard),
            download_dir,
            ask_download: self.ask_download,
            trusted_scriptlets: self.trusted_scriptlets,
            update_check: self.update_check,
            smartscreen: self.smartscreen,
            remember_searches: self.remember_searches,
            theme,
            newtab_motion,
            vertical_tabs,
        };
        settings.validate()?;
        Ok(settings)
    }
}

fn engine_id(search: &SearchEngine) -> &'static str {
    match search {
        SearchEngine::Brave => "brave",
        SearchEngine::DuckDuckGo => "duckduckgo",
        SearchEngine::Startpage => "startpage",
        SearchEngine::Google => "google",
        SearchEngine::Custom(_) => "custom",
    }
}

fn settings_json(settings: &Settings) -> Value {
    json!({
        "startup": match settings.startup {
            Startup::RestoreSession => "restore",
            Startup::NewTab => "new-tab",
        },
        "search": engine_id(&settings.search),
        "custom": match &settings.search {
            SearchEngine::Custom(template) => template.as_str(),
            _ => "",
        },
        "sleep": minutes_of(settings.suspend_after),
        "discard": minutes_of(settings.discard_after),
        "downloadDir": settings.download_dir.as_ref().map(|dir| dir.to_string_lossy()),
        "defaultDownloadDir": default_download_dir().map(|dir| dir.to_string_lossy().into_owned()),
        "askDownload": settings.ask_download,
        "trustedScriptlets": settings.trusted_scriptlets,
        "updateCheck": settings.update_check,
        "smartscreen": settings.smartscreen,
        "rememberSearches": settings.remember_searches,
        "theme": settings.theme.key(),
        "newtabMotion": settings.newtab_motion,
        "verticalTabs": settings.vertical_tabs,
    })
}

impl Browser {
    /// `settings.*` requests (already verified to come from manul://settings).
    pub(super) fn settings_request(
        &mut self,
        window: &AppWindow,
        _tab: i32,
        _generation: u64,
        _request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        let result = match serde_json::from_value(request)? {
            SettingsRequest::Get => {
                if self.refresh.in_flight.get() {
                    self.poll_lists();
                }
                self.settings_view()
            }
            SettingsRequest::Set(request) => {
                let (theme, motion, vertical) = {
                    let current = self.settings.borrow();
                    (current.theme, current.newtab_motion, current.vertical_tabs)
                };
                let settings = request.into_settings(theme, motion, vertical)?;
                self.store.set_settings(&settings)?;
                // New pages use it at once; open pages keep what they already run.
                self.shields
                    .borrow_mut()
                    .engine
                    .set_trusted_scriptlets(settings.trusted_scriptlets);
                *self.settings.borrow_mut() = settings;
                self.broadcast_pages(super::pages::PageData::Settings);
                self.settings_view()
            }
            SettingsRequest::SetTheme { theme } => {
                let theme = ThemeId::from_key(&theme)
                    .filter(|id| id.key() == theme)
                    .ok_or("Choose one of the listed themes.")?;
                let settings = Settings {
                    theme,
                    ..self.settings.borrow().clone()
                };
                self.store.set_settings(&settings)?;
                *self.settings.borrow_mut() = settings;
                self.broadcast(|| Action::ApplyTheme);
                json!({ "theme": theme.key() })
            }
            SettingsRequest::SetNewtabMotion { on } => {
                let settings = Settings {
                    newtab_motion: on,
                    ..self.settings.borrow().clone()
                };
                self.store.set_settings(&settings)?;
                *self.settings.borrow_mut() = settings;
                manul_engine::theme::set_motion(on);
                self.broadcast(|| Action::ApplyTheme);
                json!({ "newtabMotion": on })
            }
            SettingsRequest::SetVerticalTabs { on } => {
                let settings = Settings {
                    vertical_tabs: on,
                    ..self.settings.borrow().clone()
                };
                self.store.set_settings(&settings)?;
                *self.settings.borrow_mut() = settings;
                // ApplyTheme re-renders every window's chrome and re-lays
                // out its WebViews for the new strip orientation.
                self.broadcast(|| Action::ApplyTheme);
                json!({ "verticalTabs": on })
            }
            SettingsRequest::ClearSearches => {
                if self.persist.is_private() {
                    return Err("Clear recent searches in a regular window.".into());
                }
                self.store.clear_recent_searches(None)?;
                Value::Null
            }
            SettingsRequest::ValidateSearch { template } => {
                json!({ "error": SearchEngine::validate_custom(template.trim()).err() })
            }
            SettingsRequest::UpdateLists => {
                self.start_list_update();
                self.poll_lists();
                json!({ "updating": self.refresh.in_flight.get() })
            }
            SettingsRequest::CheckForUpdates => {
                self.start_manual_update_check()?;
                self.settings_view()
            }
            SettingsRequest::OpenRelease => {
                self.open_release_page();
                Value::Null
            }
            SettingsRequest::InstallUpdate => {
                if !self.can_install_update() {
                    return Err(
                        "This copy of Manul cannot update itself. Use the release page.".into(),
                    );
                }
                self.start_update_install()?;
                self.settings_view()
            }
            SettingsRequest::CancelUpdate => {
                self.cancel_update_install();
                Value::Null
            }
            SettingsRequest::PickFolder => {
                let current = self.settings.borrow().download_dir.clone();
                let owner = super::window_hwnd(window.window());
                json!({ "path": pick_folder(owner, current.as_deref())?.map(|path| path.to_string_lossy().into_owned()) })
            }
            SettingsRequest::OpenProfile => {
                open_folder(&self.engine.profile_folder())?;
                Value::Null
            }
        };
        Ok(Some(result))
    }

    pub(super) fn settings_action(
        &mut self,
        window: &AppWindow,
        action: SettingsAction,
    ) -> AppResult {
        match action {
            SettingsAction::Refresh => self.notify_pages(window, super::pages::PageData::Settings),
            SettingsAction::PollLists => {
                self.settings_ui.polling = false;
                if self.refresh.in_flight.get() {
                    self.poll_lists();
                    Ok(())
                } else {
                    // Finished: tell the page to re-read (rules, age, failure).
                    self.notify_pages(window, super::pages::PageData::Settings)
                }
            }
        }
    }

    /// Keep polling until the running list update installs.
    fn poll_lists(&mut self) {
        if self.settings_ui.polling {
            return;
        }
        self.settings_ui.polling = true;
        let dispatch = std::rc::Rc::downgrade(&self.dispatch);
        Timer::single_shot(LIST_POLL, move || {
            if let Some(dispatch) = dispatch.upgrade() {
                dispatch.send(Action::Settings(SettingsAction::PollLists));
            }
        });
    }

    fn settings_view(&self) -> Value {
        let mut view = settings_json(&self.settings.borrow());
        let shields = self.shields.borrow();
        view["lists"] = json!({
            "rules": shields.status.rule_count,
            "perList": shields.status.per_list.iter()
                .map(|list| json!({
                    "name": list.name,
                    "rules": list.rules,
                    "trusted": manul_shields::is_trusted_list(&list.name),
                }))
                .collect::<Vec<_>>(),
            "updatedAt": shields.status.last_updated
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|age| age.as_secs()),
            "label": list_age(shields.status.last_updated),
            "updating": self.refresh.in_flight.get(),
            "failed": self.refresh.error.borrow().is_some(),
            "error": self.refresh.error.borrow().clone(),
            "scriptlets": match manul_shields::library::status(
                &shields.config,
                &crate::update::manifest_verifier(),
            ) {
                manul_shields::library::LibraryStatus::Ready => "ready",
                manul_shields::library::LibraryStatus::Failed => "failed",
                manul_shields::library::LibraryStatus::Missing => "missing",
            },
            "scriptletVersion": shields.engine.library_version_label(&shields.config),
        });
        view["update"] = self.update_json();
        view["about"] = json!({
            "version": format!(
                "{}{}",
                env!("CARGO_PKG_VERSION"),
                if cfg!(debug_assertions) { " (debug)" } else { "" }
            ),
            "runtime": self.engine.runtime_version(),
            "profile": self.engine.profile_folder().to_string_lossy(),
        });
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(search: &str, custom: &str, sleep: u64, discard: u64) -> SetRequest {
        SetRequest {
            startup: "restore".into(),
            search: search.into(),
            custom: custom.into(),
            sleep,
            discard,
            download_dir: None,
            ask_download: false,
            trusted_scriptlets: true,
            update_check: true,
            smartscreen: true,
            remember_searches: true,
        }
    }

    #[test]
    fn set_request_maps_and_validates() {
        let settings = request("duckduckgo", "", 10, 60)
            .into_settings(ThemeId::Manul, true, false)
            .unwrap();
        assert_eq!(settings.search, SearchEngine::DuckDuckGo);
        assert_eq!(settings.suspend_after, minutes(10));
        assert_eq!(settings.discard_after, minutes(60));
        let never = request("brave", "", 0, 0)
            .into_settings(ThemeId::Manul, true, false)
            .unwrap();
        assert_eq!((never.suspend_after, never.discard_after), (None, None));
        assert_eq!(
            request("custom", " https://a.test/?q={} ", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .search,
            SearchEngine::Custom("https://a.test/?q={}".into())
        );
    }

    #[test]
    fn set_request_rejects_bad_input() {
        assert!(
            request("custom", "http://a.test/?q={}", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .is_err()
        );
        assert!(
            request("bing", "", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .is_err()
        );
        // Discard must come after sleep.
        assert!(
            request("brave", "", 30, 30)
                .into_settings(ThemeId::Manul, true, false)
                .is_err()
        );
        // Not one of the listed choices.
        assert!(
            request("brave", "", 7, 30)
                .into_settings(ThemeId::Manul, true, false)
                .is_err()
        );
        let mut bad_dir = request("brave", "", 5, 30);
        bad_dir.download_dir = Some("Z:\\no\\such\\folder".into());
        assert!(bad_dir.into_settings(ThemeId::Manul, true, false).is_err());
    }

    #[test]
    fn download_target_is_unique_in_the_chosen_folder() {
        let dir = tempfile::tempdir().unwrap();
        let suggested = Path::new("C:\\Users\\x\\Downloads\\report.pdf");
        let first = target_in_dir(dir.path(), suggested).unwrap();
        assert_eq!(first, dir.path().join("report.pdf"));
        std::fs::write(&first, b"x").unwrap();
        let second = target_in_dir(dir.path(), suggested).unwrap();
        assert_eq!(second, dir.path().join("report (1).pdf"));
        assert!(target_in_dir(dir.path(), Path::new("")).is_none());
    }

    #[test]
    fn update_check_toggle_maps_and_defaults_on() {
        let mut off = request("google", "", 5, 30);
        off.update_check = false;
        assert!(
            !off.into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .update_check
        );
        assert!(
            request("google", "", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .update_check
        );
        // An older page that does not send the field keeps checks on.
        let set: SetRequest = serde_json::from_value(json!({
            "startup": "restore", "search": "google", "custom": "", "sleep": 5,
            "discard": 30, "downloadDir": null, "askDownload": false
        }))
        .unwrap();
        assert!(set.update_check);
    }

    #[test]
    fn remember_searches_maps_defaults_on_and_clear_request_parses() {
        let mut off = request("google", "", 5, 30);
        off.remember_searches = false;
        assert!(
            !off.into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .remember_searches
        );
        let set: SetRequest = serde_json::from_value(json!({
            "startup": "restore", "search": "google", "custom": "", "sleep": 5,
            "discard": 30, "downloadDir": null, "askDownload": false
        }))
        .unwrap();
        assert!(set.remember_searches, "an older page keeps it on");
        assert_eq!(
            settings_json(&Settings::default())["rememberSearches"],
            true
        );
        let clear: SettingsRequest =
            serde_json::from_value(json!({ "type": "settings.clearSearches" })).unwrap();
        assert!(matches!(clear, SettingsRequest::ClearSearches));
    }

    #[test]
    fn smartscreen_toggle_maps_and_defaults_on() {
        let mut off = request("google", "", 5, 30);
        off.smartscreen = false;
        assert!(
            !off.into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .smartscreen
        );
        assert!(
            request("google", "", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .smartscreen
        );
        let set: SetRequest = serde_json::from_value(json!({
            "startup": "restore", "search": "google", "custom": "", "sleep": 5,
            "discard": 30, "downloadDir": null, "askDownload": false
        }))
        .unwrap();
        assert!(set.smartscreen, "an older page keeps SmartScreen on");
        assert_eq!(settings_json(&Settings::default())["smartscreen"], true);
    }

    #[test]
    fn trusted_scriptlets_toggle_maps() {
        let mut strict = request("google", "", 5, 30);
        strict.trusted_scriptlets = false;
        assert!(
            !strict
                .into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .trusted_scriptlets
        );
        assert!(
            request("google", "", 5, 30)
                .into_settings(ThemeId::Manul, true, false)
                .unwrap()
                .trusted_scriptlets
        );
        // A payload without the field (an older page) keeps them on.
        let set: SetRequest = serde_json::from_value(json!({
            "startup": "restore", "search": "google", "custom": "", "sleep": 5,
            "discard": 30, "downloadDir": null, "askDownload": false
        }))
        .unwrap();
        assert!(set.trusted_scriptlets);
    }

    #[test]
    fn requests_parse() {
        let get: SettingsRequest =
            serde_json::from_value(json!({ "type": "settings.get" })).unwrap();
        assert!(matches!(get, SettingsRequest::Get));
        let set: SettingsRequest = serde_json::from_value(json!({
            "type": "settings.set",
            "payload": { "startup": "new-tab", "search": "brave", "custom": "", "sleep": 5,
                "discard": 30, "downloadDir": null, "askDownload": true }
        }))
        .unwrap();
        assert!(matches!(set, SettingsRequest::Set(_)));
    }

    #[test]
    fn newtab_motion_request_and_json() {
        let request: SettingsRequest = serde_json::from_value(
            json!({ "type": "settings.setNewtabMotion", "payload": { "on": false } }),
        )
        .unwrap();
        assert!(matches!(
            request,
            SettingsRequest::SetNewtabMotion { on: false }
        ));
        assert_eq!(settings_json(&Settings::default())["newtabMotion"], true);
        // `settings.set` keeps the current value.
        let set: SetRequest = serde_json::from_value(json!({
            "startup": "restore", "search": "google", "custom": "", "sleep": 5,
            "discard": 30, "downloadDir": null, "askDownload": false
        }))
        .unwrap();
        let kept = set.into_settings(ThemeId::Manul, false, true).unwrap();
        assert!(!kept.newtab_motion, "the page-set value is kept");
        assert!(kept.vertical_tabs, "the page-set value is kept");
    }

    #[test]
    fn vertical_tabs_request_and_json() {
        let request: SettingsRequest = serde_json::from_value(
            json!({ "type": "settings.setVerticalTabs", "payload": { "on": true } }),
        )
        .unwrap();
        assert!(matches!(
            request,
            SettingsRequest::SetVerticalTabs { on: true }
        ));
        assert_eq!(settings_json(&Settings::default())["verticalTabs"], false);
    }
}
