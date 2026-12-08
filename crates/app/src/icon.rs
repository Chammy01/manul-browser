//! Window icons and taskbar identity. Everything here is best-effort: a
//! failure is logged and never stops the browser from running.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, PROPERTYKEY, WPARAM},
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
            PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
        },
        System::{Com::StructuredStorage::PROPVARIANT, LibraryLoader::GetModuleHandleW},
        UI::{
            Shell::{
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                SetCurrentProcessExplicitAppUserModelID,
            },
            WindowsAndMessaging::{
                GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW,
                SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
            },
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Resource ids written by `build.rs`.
const ICON_NORMAL: usize = 1;
const ICON_PRIVATE: usize = 2;

const APP_ID: &str = "Manul.Browser";
const APP_ID_PRIVATE: &str = "Manul.Browser.Private";

/// Must run before any window is created so the taskbar groups by identity.
pub fn set_process_app_id() {
    if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) } {
        eprintln!("Manul: could not set the app id: {error}");
    }
}

/// Apply the title-bar/taskbar icon (and, for private windows, a separate
/// taskbar identity) to a freshly created top-level window.
pub fn apply_to_window(window: &slint::Window, private: bool) {
    let Some(hwnd) = hwnd_of(window) else {
        eprintln!("Manul: icon skipped, native window unavailable");
        return;
    };
    apply(hwnd, private);
}

pub fn apply(hwnd: HWND, private: bool) {
    let id = if private { ICON_PRIVATE } else { ICON_NORMAL };
    for (kind, cx, cy) in [
        (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
        (ICON_BIG, SM_CXICON, SM_CYICON),
    ] {
        if let Err(error) = set_icon(hwnd, id, kind, cx, cy) {
            eprintln!("Manul: window icon failed: {error}");
        }
    }
    if private && let Err(error) = set_private_identity(hwnd) {
        eprintln!("Manul: private taskbar identity failed: {error}");
    }
}

fn set_icon(
    hwnd: HWND,
    id: usize,
    kind: u32,
    cx: windows::Win32::UI::WindowsAndMessaging::SYSTEM_METRICS_INDEX,
    cy: windows::Win32::UI::WindowsAndMessaging::SYSTEM_METRICS_INDEX,
) -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        let icon = LoadImageW(
            Some(module.into()),
            PCWSTR(id as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(cx),
            GetSystemMetrics(cy),
            LR_DEFAULTCOLOR,
        )?;
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(kind as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
    }
    Ok(())
}

fn set_private_identity(hwnd: HWND) -> windows::core::Result<()> {
    let exe = std::env::current_exe()
        .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))?;
    let exe = exe.display().to_string();
    let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd)? };
    let set = |key: &PROPERTYKEY, value: String| unsafe {
        store.SetValue(key, &PROPVARIANT::from(value.as_str()))
    };
    set(&PKEY_AppUserModel_ID, APP_ID_PRIVATE.into())?;
    set(&PKEY_AppUserModel_RelaunchCommand, format!("\"{exe}\""))?;
    set(
        &PKEY_AppUserModel_RelaunchIconResource,
        format!("{exe},-{ICON_PRIVATE}"),
    )?;
    set(
        &PKEY_AppUserModel_RelaunchDisplayNameResource,
        "Manul Private".into(),
    )?;
    unsafe { store.Commit() }
}

fn hwnd_of(window: &slint::Window) -> Option<HWND> {
    let native = window.window_handle();
    let RawWindowHandle::Win32(handle) = native.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as *mut _))
}
