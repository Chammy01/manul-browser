//! "Export bookmarks" on manul://bookmarks: write the standard Netscape
//! bookmark file (the format Brave/Chrome/Edge/Firefox read and write).
//!
//! `bookmarks.export` (no payload) opens a native save dialog
//! (`IFileSaveDialog`, mirroring `bookmark_import.rs`'s picker) defaulting
//! to `manul-bookmarks-YYYY-MM-DD.html`, then writes
//! `render_bookmarks_html(..)`. Reply: `{ cancelled, count }`.

use std::{ffi::OsString, fmt::Write as _, fs, os::windows::ffi::OsStringExt, path::PathBuf};

use manul_storage::{Bookmark, BookmarkFolder};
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
            Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FileSaveDialog, IFileSaveDialog,
            SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, HSTRING, w},
};

use super::{AppResult, Browser, window_hwnd};

impl Browser {
    pub(super) fn export_bookmarks(&mut self, window: &AppWindow) -> AppResult<Value> {
        let owner = window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
        let (folders, bookmarks) = (self.store.bookmark_folders()?, self.store.bookmarks()?);
        let html = render_bookmarks_html(&folders, &bookmarks);
        let Some(path) = pick_save_path(owner).map_err(|_| "Couldn't open the save dialog.")?
        else {
            return Ok(json!({ "cancelled": true, "count": 0 }));
        };
        fs::write(&path, html).map_err(
            |_| "Couldn't save the bookmarks file. Choose another folder and try again.",
        )?;
        Ok(json!({ "cancelled": false, "count": bookmarks.len() }))
    }
}

fn pick_save_path(owner: HWND) -> AppResult<Option<PathBuf>> {
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Bookmark exports (*.html)"),
            pszSpec: w!("*.html"),
        }])?;
        let date = GetLocalTime();
        let default_name = format!(
            "manul-bookmarks-{:04}-{:02}-{:02}.html",
            date.wYear, date.wMonth, date.wDay
        );
        dialog.SetFileName(&HSTRING::from(default_name))?;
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

/// Escape a title or URL for the Netscape file. Every HTML-special
/// character is escaped, `javascript:` URLs included: they are kept,
/// escaped, because that is what other browsers write (and importers
/// decide what to do with them).
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn write_bookmark(out: &mut String, bookmark: &Bookmark) {
    let _ = writeln!(
        out,
        "        <DT><A HREF=\"{}\" ADD_DATE=\"{}\">{}</A>",
        escape_html(&bookmark.url),
        bookmark.added_at,
        escape_html(&bookmark.title),
    );
}

/// Render all bookmarks as a Netscape bookmark file: top-level entries
/// first, then one nested `<DL>` per folder (folders are one level deep).
pub(super) fn render_bookmarks_html(folders: &[BookmarkFolder], bookmarks: &[Bookmark]) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <!-- This is an automatically generated file. -->\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n\
         <H1>Bookmarks</H1>\n\
         <DL><p>\n",
    );
    for bookmark in bookmarks.iter().filter(|b| b.folder_id.is_none()) {
        write_bookmark(&mut out, bookmark);
    }
    for folder in folders {
        let _ = writeln!(
            out,
            "    <DT><H3>{}</H3>\n    <DL><p>",
            escape_html(&folder.name)
        );
        for bookmark in bookmarks.iter().filter(|b| b.folder_id == Some(folder.id)) {
            write_bookmark(&mut out, bookmark);
        }
        out.push_str("    </DL><p>\n");
    }
    out.push_str("</DL><p>\n");
    out
}

#[cfg(test)]
mod tests {
    use manul_storage::parse_bookmarks_html;

    use super::*;

    fn folder(id: i64, name: &str) -> BookmarkFolder {
        BookmarkFolder {
            id,
            name: name.into(),
            position: id,
        }
    }

    fn bookmark(folder_id: Option<i64>, title: &str, url: &str, added_at: i64) -> Bookmark {
        Bookmark {
            id: 0,
            folder_id,
            title: title.into(),
            url: url.into(),
            position: 0,
            added_at,
        }
    }

    #[test]
    fn escaping_covers_every_html_special_character() {
        assert_eq!(
            escape_html("A & B <C> \"q\" 'a'"),
            "A &amp; B &lt;C&gt; &quot;q&quot; &#39;a&#39;"
        );
        // Kept (escaped), not neutralised: standard Netscape behaviour.
        assert!(escape_html("javascript:alert(1)").contains("javascript:"));
    }

    #[test]
    fn generated_file_reimports_to_the_same_bookmarks() {
        let folders = vec![folder(7, "Research & <Dev>")];
        let bookmarks = vec![
            bookmark(
                None,
                "Top & Co",
                "https://top.test/?a=1&b=\"2\"",
                1_700_000_100,
            ),
            bookmark(
                Some(7),
                "Tea <time> \"now\" 'yes'",
                "https://nested.test/?q=<x>&r='y'",
                1_700_000_200,
            ),
            bookmark(Some(7), "Plain", "http://plain.test/", 42),
        ];
        let html = render_bookmarks_html(&folders, &bookmarks);
        assert!(html.starts_with("<!DOCTYPE NETSCAPE-Bookmark-file-1>"));
        assert!(html.contains("<DT><H3>Research &amp; &lt;Dev&gt;</H3>"));
        assert!(html.contains("<DL><p>"));
        assert!(html.contains("ADD_DATE=\"1700000100\""));
        // Round trip through the existing importer (which flattens
        // folders, in document order).
        let imported = parse_bookmarks_html(&html).unwrap();
        assert_eq!(
            imported
                .iter()
                .map(|item| (item.title.as_str(), item.url.as_str(), item.added_at))
                .collect::<Vec<_>>(),
            bookmarks
                .iter()
                .map(|b| (b.title.as_str(), b.url.as_str(), Some(b.added_at)))
                .collect::<Vec<_>>()
        );
    }
}
