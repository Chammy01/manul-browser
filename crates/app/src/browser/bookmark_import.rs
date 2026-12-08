//! M7 (W2): "Import" on manul://bookmarks.
//!
//! CONTRACT (Lead): `bookmarks.import` (no payload) from manul://bookmarks
//! calls `import_bookmarks`. W2: Win32 FileOpenDialog (pattern:
//! `passwords/import.rs`) filtered to *.html/*.htm, `IMPORT_MAX_BYTES` cap,
//! `parse_bookmarks_html`, then `store.import_bookmarks("Imported YYYY-MM-DD",
//! ..)` (local date), notify bookmark pages. Reply:
//! `{ cancelled: bool, added, skipped, folder: Option<id> }`; a file that is not
//! an export is an error reply with a plain-language message. Private windows
//! import into the shared store like any other bookmark edit.

use std::{ffi::OsString, fs::File, io::Read, os::windows::ffi::OsStringExt, path::PathBuf};

use manul_storage::{IMPORT_MAX_BYTES, parse_bookmarks_html};
use manul_ui::AppWindow;
use serde_json::{Value, json};
use slint::ComponentHandle;
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            SystemInformation::GetLocalTime,
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog,
            IFileOpenDialog, SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, w},
};

use super::{AppResult, Browser, pages::PageData, unix_now, window_hwnd};

impl Browser {
    pub(super) fn import_bookmarks(&mut self, window: &AppWindow) -> AppResult<Value> {
        let owner = window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
        let Some(path) =
            pick_export(owner).map_err(|_| "Couldn't open the bookmark file picker.")?
        else {
            return Ok(json!({ "cancelled": true, "added": 0, "skipped": 0, "folder": null }));
        };
        let mut input = Vec::new();
        File::open(path)
            .and_then(|file| {
                file.take(IMPORT_MAX_BYTES as u64 + 1)
                    .read_to_end(&mut input)
            })
            .map_err(|_| "Couldn't read that file. Check that it still exists and try again.")?;
        if input.len() > IMPORT_MAX_BYTES {
            return Err("Choose a bookmarks export of 5 MB or less.".into());
        }
        let items = parse_bookmarks_html(&String::from_utf8_lossy(&input)).map_err(|_| {
            "That file isn't a bookmarks export. Export one from your other browser's bookmark manager."
        })?;
        let date = unsafe { GetLocalTime() };
        let name = format!(
            "Imported {:04}-{:02}-{:02}",
            date.wYear, date.wMonth, date.wDay
        );
        let (folder, summary) = self
            .store
            .import_bookmarks_with_folder(&name, &items, unix_now())
            .map_err(|_| "Couldn't save the imported bookmarks. Try again.")?;
        self.broadcast_pages(PageData::Bookmarks);
        Ok(
            json!({ "cancelled": false, "added": summary.added, "skipped": summary.skipped, "folder": folder }),
        )
    }
}

fn pick_export(owner: HWND) -> AppResult<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Bookmark exports (*.html, *.htm)"),
            pszSpec: w!("*.html;*.htm"),
        }])?;
        match dialog.Show(Some(owner)) {
            Err(error) if error.code() == HRESULT(0x800704c7_u32 as i32) => return Ok(None),
            result => result?,
        }
        let file = dialog.GetResult()?;
        let raw = file.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(PathBuf::from(path)))
    }
}
