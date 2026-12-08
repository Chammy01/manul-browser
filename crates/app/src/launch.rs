//! Command-line / forwarded-launch parsing (default-browser support).
//!
//! Strict by design: this never goes through the omnibox resolver, so nothing
//! typed on a command line can become a search, a `manul:` page, `about:`,
//! `view-source:` or any other internal scheme.

use std::{ffi::OsString, path::Path};

use url::Url;

const MAX_ARG_CHARS: usize = 8192;
const MAX_URLS: usize = 10;
const MAX_REJECTED_ECHO: usize = 120;

/// What the process was asked to open.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Launch {
    pub urls: Vec<String>,
    pub private: bool,
    /// Rejected arguments (truncated, for stderr logging only).
    pub rejected: Vec<String>,
}

/// Parse the arguments after the program name.
pub fn parse_args(args: &[OsString]) -> Launch {
    let mut launch = Launch::default();
    let mut flags = true;
    for arg in args {
        if flags && arg == "--" {
            flags = false;
            continue;
        }
        if flags && arg.to_str().is_some_and(|text| text.starts_with('-')) {
            if arg == "--private" {
                launch.private = true;
            }
            continue;
        }
        if launch.urls.len() >= MAX_URLS {
            continue;
        }
        match accept(arg) {
            Some(url) => launch.urls.push(url),
            None => launch.rejected.push(echo(arg)),
        }
    }
    launch
}

fn echo(arg: &OsString) -> String {
    arg.to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_REJECTED_ECHO)
        .collect()
}

fn accept(arg: &OsString) -> Option<String> {
    let text = arg.to_str()?;
    if text.is_empty() || text.chars().count() > MAX_ARG_CHARS || text.chars().any(char::is_control)
    {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return accept_web(text);
    }
    if lower.starts_with("file:") {
        let path = Url::parse(text).ok()?.to_file_path().ok()?;
        return accept_file(&path);
    }
    // Everything else must be a plain path to an existing .html/.htm file
    // (drive-letter or UNC); other schemes and bare words fail the extension or
    // existence check.
    accept_file(Path::new(text))
}

fn accept_web(text: &str) -> Option<String> {
    let url = Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.into())
}

fn accept_file(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext != "html" && ext != "htm" {
        return None;
    }
    let absolute = std::path::absolute(path).ok()?;
    if !absolute.is_file() {
        return None;
    }
    Url::from_file_path(&absolute).ok().map(Into::into)
}

/// One window as seen by launch routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSlot {
    pub private: bool,
    /// False once the user closed it (the entry stays, hidden, WebViews gone).
    /// A window still attaching counts as open.
    pub open: bool,
    /// Larger = focused more recently; 0 = never focused yet.
    pub focus_stamp: u64,
}

/// Where a launch's URLs go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchTarget {
    /// An open Normal window (index into the window list).
    Existing(usize),
    /// No open Normal window: open one (it follows the Startup setting).
    OpenNormal,
    /// `--private`: always a new Private window.
    OpenPrivate,
}

/// Pick the window for a launch: the most recently focused open Normal window
/// (ties: the earliest), else a new Normal window. Private windows never
/// receive non-private launches, even an empty one (icon click).
pub fn launch_target(windows: &[WindowSlot], private: bool) -> LaunchTarget {
    if private {
        return LaunchTarget::OpenPrivate;
    }
    windows
        .iter()
        .enumerate()
        .filter(|(_, slot)| !slot.private && slot.open)
        .max_by_key(|(index, slot)| (slot.focus_stamp, std::cmp::Reverse(*index)))
        .map_or(LaunchTarget::OpenNormal, |(index, _)| {
            LaunchTarget::Existing(index)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(private: bool, open: bool, focus_stamp: u64) -> WindowSlot {
        WindowSlot {
            private,
            open,
            focus_stamp,
        }
    }

    #[test]
    fn launch_target_opens_a_normal_window_when_none_is_open() {
        assert_eq!(launch_target(&[], false), LaunchTarget::OpenNormal);
        // Only a Private window (the Normal one was never there).
        assert_eq!(
            launch_target(&[slot(true, true, 9)], false),
            LaunchTarget::OpenNormal
        );
        // Normal closed, Private still open: the closed window must not be used.
        assert_eq!(
            launch_target(&[slot(false, false, 5), slot(true, true, 9)], false),
            LaunchTarget::OpenNormal
        );
    }

    #[test]
    fn launch_target_prefers_the_most_recently_focused_open_normal_window() {
        let windows = [
            slot(false, true, 3),
            slot(true, true, 99),
            slot(false, true, 7),
            slot(false, false, 50),
        ];
        assert_eq!(launch_target(&windows, false), LaunchTarget::Existing(2));
        // Closed first Normal, reopened one later in the list.
        let windows = [
            slot(false, false, 8),
            slot(true, true, 9),
            slot(false, true, 0),
        ];
        assert_eq!(launch_target(&windows, false), LaunchTarget::Existing(2));
    }

    #[test]
    fn launch_target_uses_a_window_that_is_still_attaching() {
        // Startup: the first Normal window exists but has no browser yet.
        assert_eq!(
            launch_target(&[slot(false, true, 0)], false),
            LaunchTarget::Existing(0)
        );
        // Equal stamps: the earliest window wins.
        assert_eq!(
            launch_target(&[slot(false, true, 0), slot(false, true, 0)], false),
            LaunchTarget::Existing(0)
        );
    }

    #[test]
    fn launch_target_private_always_opens_a_private_window() {
        assert_eq!(
            launch_target(&[slot(false, true, 1)], true),
            LaunchTarget::OpenPrivate
        );
        assert_eq!(launch_target(&[], true), LaunchTarget::OpenPrivate);
    }

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn parse(list: &[&str]) -> Launch {
        parse_args(&args(list))
    }

    fn page(dir: &Path, name: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, "<html></html>").unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn accepts_http_and_https_case_insensitive_and_normalizes() {
        let launch = parse(&[
            "http://example.com",
            "HTTPS://Example.COM/a b?x=1&y=2",
            "https://example.com/path",
        ]);
        assert_eq!(
            launch.urls,
            [
                "http://example.com/",
                "https://example.com/a%20b?x=1&y=2",
                "https://example.com/path"
            ]
        );
        assert!(launch.rejected.is_empty());
        assert!(!launch.private);
    }

    #[test]
    fn rejects_userinfo_and_missing_host() {
        let launch = parse(&[
            "https://user@example.com/",
            "https://user:pw@example.com/",
            "http://:8080/",
            "https://",
            "http:/one-slash.example",
        ]);
        assert!(launch.urls.is_empty(), "{:?}", launch.urls);
        assert_eq!(launch.rejected.len(), 5);
    }

    #[test]
    fn rejects_every_other_scheme_and_bare_words() {
        let launch = parse(&[
            "manul://settings",
            "manul:newtab",
            "about:blank",
            "view-source:https://example.com",
            "javascript:alert(1)",
            "data:text/html,hi",
            "blob:https://example.com/x",
            "ftp://example.com/f",
            "example.com",
            "rust language",
            "",
        ]);
        assert!(launch.urls.is_empty(), "{:?}", launch.urls);
        assert_eq!(launch.rejected.len(), 11);
    }

    #[test]
    fn rejects_control_characters_and_oversized_arguments() {
        let long = format!("https://example.com/{}", "a".repeat(8192));
        let exact = format!("https://example.com/{}", "a".repeat(8192 - 20));
        assert_eq!(exact.chars().count(), 8192);
        assert_eq!(long.chars().count(), 8192 + 20);
        let launch = parse(&[
            "https://example.com/\u{1}x",
            "https://exa\tmple.com/",
            "https://example.com/\nfoo",
            &long,
            &exact,
        ]);
        assert_eq!(launch.urls.len(), 1);
        assert!(launch.urls[0].starts_with("https://example.com/aaaa"));
        assert_eq!(launch.rejected.len(), 4);
        assert!(launch.rejected.iter().all(|r| r.chars().count() <= 120));
    }

    #[test]
    fn accepts_existing_html_files_by_path_including_spaces_ampersand_and_casing() {
        let dir = tempfile::tempdir().unwrap();
        let plain = page(dir.path(), "a.html");
        let spaced = page(dir.path(), "my page & more.HTM");
        let upper = page(dir.path(), "UP.HTML");
        let launch = parse(&[&plain, &spaced, &upper]);
        assert_eq!(launch.urls.len(), 3, "{:?}", launch.rejected);
        assert!(launch.urls.iter().all(|u| u.starts_with("file:///")));
        assert!(launch.urls[1].contains("my%20page%20&%20more.HTM"));
        assert!(launch.rejected.is_empty());
    }

    #[test]
    fn accepts_file_url_for_existing_html_and_rejects_others() {
        let dir = tempfile::tempdir().unwrap();
        let file = page(dir.path(), "f.html");
        let file_url = Url::from_file_path(&file).unwrap().to_string();
        let text = page(dir.path(), "notes.txt");
        let text_url = Url::from_file_path(&text).unwrap().to_string();
        let missing_url = Url::from_file_path(dir.path().join("none.html"))
            .unwrap()
            .to_string();
        let remote = "file://server/share/x.html";
        let launch = parse(&[&file_url, &text_url, &missing_url, remote]);
        assert_eq!(launch.urls, [file_url]);
        assert_eq!(launch.rejected.len(), 3);
    }

    #[test]
    fn rejects_directories_missing_files_and_other_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("dir.html");
        std::fs::create_dir(&folder).unwrap();
        let txt = page(dir.path(), "x.txt");
        let pdf = page(dir.path(), "x.pdf");
        let missing = dir.path().join("missing.html");
        let noext = page(dir.path(), "noext");
        let launch = parse(&[
            folder.to_str().unwrap(),
            &txt,
            &pdf,
            missing.to_str().unwrap(),
            &noext,
            dir.path().to_str().unwrap(),
        ]);
        assert!(launch.urls.is_empty(), "{:?}", launch.urls);
        assert_eq!(launch.rejected.len(), 6);
    }

    #[test]
    fn unc_paths_are_handled_as_files_not_urls() {
        // Nonexistent share: rejected by the existence check, never parsed as web.
        let launch = parse(&[r"\\nonexistent-host-manul\share\x.html"]);
        assert!(launch.urls.is_empty());
        assert_eq!(launch.rejected.len(), 1);
    }

    #[test]
    fn private_flag_unknown_flags_and_double_dash() {
        let launch = parse(&["--private", "--weird", "-x", "https://example.com"]);
        assert!(launch.private);
        assert_eq!(launch.urls, ["https://example.com/"]);
        assert!(launch.rejected.is_empty());

        let launch = parse(&["--", "--private", "https://example.com"]);
        assert!(!launch.private);
        assert_eq!(launch.urls, ["https://example.com/"]);
        assert_eq!(launch.rejected, ["--private"]);
    }

    #[test]
    fn caps_at_ten_urls() {
        let list: Vec<String> = (0..11)
            .map(|i| format!("https://example.com/{i}"))
            .collect();
        let refs: Vec<&str> = list.iter().map(String::as_str).collect();
        let launch = parse(&refs);
        assert_eq!(launch.urls.len(), 10);
        assert_eq!(launch.urls[9], "https://example.com/9");
    }

    #[test]
    fn no_arguments_is_an_empty_launch() {
        assert_eq!(parse(&[]), Launch::default());
    }

    #[test]
    fn mixed_arguments_keep_order_and_skip_rejects() {
        let launch = parse(&["https://a.example", "about:blank", "http://b.example"]);
        assert_eq!(launch.urls, ["https://a.example/", "http://b.example/"]);
        assert_eq!(launch.rejected, ["about:blank"]);
    }

    #[test]
    fn non_unicode_argument_is_rejected() {
        use std::os::windows::ffi::OsStringExt;
        let bad = OsString::from_wide(&[0x68, 0xD800, 0x2E, 0x68, 0x74, 0x6D, 0x6C]);
        let launch = parse_args(&[bad]);
        assert!(launch.urls.is_empty());
        assert_eq!(launch.rejected.len(), 1);
    }
}
