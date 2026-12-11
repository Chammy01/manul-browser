//! The manul:// custom protocol, per-tab navigation guard, and profile data.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    fs,
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use webview2_com::{
    ClearBrowsingDataCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::core::{BOOL, HSTRING, Interface, PWSTR};
use wry::{
    WebViewBuilder, WebViewBuilderExtWindows,
    http::{Method, Request, Response, StatusCode},
};

use crate::{
    INTERNAL_ORIGIN, Result, TabEvent, TabView, autofill::with_web_message, engine_error,
    is_internal_url, reader,
};

/// Which profile-wide data `TabView::clear_browsing_data` removes.
/// History and download records live in manul-storage and are cleared there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearData {
    pub cookies_and_site_data: bool,
    pub cache: bool,
}

/// A permit applies to the next top-level navigation only. The reader
/// image flag is per-tab state shared with this tab's protocol handler.
pub(crate) struct TabInternal {
    permit: Rc<RefCell<Option<String>>>,
    reader_images_allowed: Arc<AtomicBool>,
}

impl TabInternal {
    pub(crate) fn allow_navigation(&self, url: &str) {
        *self.permit.borrow_mut() = is_internal_url(url).then(|| url.to_owned());
    }

    pub(crate) fn set_reader_images_allowed(&self, allowed: bool) {
        self.reader_images_allowed.store(allowed, Ordering::Relaxed);
    }
}

pub(crate) fn configure<'a>(
    builder: WebViewBuilder<'a>,
    _emit: Rc<dyn Fn(TabEvent)>,
    reader_images_allowed: Arc<AtomicBool>,
) -> WebViewBuilder<'a> {
    // On Windows wry installs its protocol filter on each WebView, even
    // when every controller shares the same WebContext and environment.
    // wry's IPC handler fails on non-string messages and prevents later
    // WebView2 handlers from receiving them. Manul registers its own below.
    builder
        .with_https_scheme(true)
        .with_custom_protocol("manul".into(), move |_, request| {
            respond_with(request, reader_images_allowed.load(Ordering::Relaxed))
        })
}

/// HTML pages get `data-theme` stamped on `<html>` so the first paint already
/// uses the active theme (v0.1.7); v0.1.8 adds `data-motion` (Animated new tab).
fn themed(mime: &'static str, body: &'static [u8]) -> Cow<'static, [u8]> {
    const OPEN: &str = "<html lang=\"en\">";
    let Ok(text) = std::str::from_utf8(body) else {
        return Cow::Borrowed(body);
    };
    if !mime.starts_with("text/html") || !text.contains(OPEN) {
        return Cow::Borrowed(body);
    }
    let tag = format!(
        "<html lang=\"en\" data-theme=\"{}\" data-motion=\"{}\">",
        crate::theme::active().key(),
        if crate::theme::motion() { "on" } else { "off" }
    );
    Cow::Owned(text.replacen(OPEN, &tag, 1).into_bytes())
}

#[cfg(test)]
fn respond(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    respond_with(request, false)
}

fn respond_with(
    request: Request<Vec<u8>>,
    reader_images_allowed: bool,
) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    // wry converts the Windows HTTPS mapping back to manul://localhost.
    let (asset_path, asset) = if uri.scheme_str() == Some("manul")
        && uri
            .authority()
            .is_some_and(|host| host.as_str() == "localhost")
        && matches!(*request.method(), Method::GET | Method::HEAD)
    {
        (Some(uri.path().to_owned()), asset(uri.path()))
    } else {
        (None, None)
    };
    let (status, mime, body) = asset.map_or(
        (
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            b"Not found".as_slice(),
        ),
        |(mime, body)| (StatusCode::OK, mime, body),
    );
    let body = if request.method() == Method::HEAD {
        Cow::Borrowed(&[][..])
    } else {
        themed(mime, body)
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert("Content-Type", mime.parse().expect("static MIME type"));
    headers.insert("Cache-Control", "no-store".parse().unwrap());
    headers.insert("X-Content-Type-Options", "nosniff".parse().unwrap());
    headers.insert(
        "Content-Security-Policy",
        reader::csp_for_path(
            asset_path.as_deref().unwrap_or_default(),
            reader_images_allowed,
        )
        .parse()
        .expect("static CSP"),
    );
    response
}

fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let html = "text/html; charset=utf-8";
    let css = "text/css; charset=utf-8";
    let js = "text/javascript; charset=utf-8";
    let font = "font/ttf";
    let svg = "image/svg+xml";
    if let Some(key) = path
        .strip_prefix("/marks/")
        .and_then(|name| name.strip_suffix(".svg"))
    {
        return manul_theme::ThemeId::from_key(key)
            .filter(|id| id.key() == key)
            .map(|id| (svg, id.tokens().mark));
    }
    Some(match path {
        "/theme.css" => (css, crate::theme::stylesheet().as_bytes()),
        "/theme-extras.css" => (css, manul_theme::structural_css().as_bytes()),
        "/mark.svg" => (svg, crate::theme::active().tokens().mark),
        "/bookmarks" => (html, include_str!("../pages/bookmarks.html").as_bytes()),
        "/history" => (html, include_str!("../pages/history.html").as_bytes()),
        "/downloads" => (html, include_str!("../pages/downloads.html").as_bytes()),
        "/bookmarks.css" => (css, include_str!("../pages/bookmarks.css").as_bytes()),
        "/history.css" => (css, include_str!("../pages/history.css").as_bytes()),
        "/pages.css" => (css, include_str!("../pages/pages.css").as_bytes()),
        "/bookmarks.js" => (js, include_str!("../pages/bookmarks.js").as_bytes()),
        "/history.js" => (js, include_str!("../pages/history.js").as_bytes()),
        "/downloads.js" => (js, include_str!("../pages/downloads.js").as_bytes()),
        "/pages.js" => (js, include_str!("../pages/pages.js").as_bytes()),
        // M4: manul://privacy (W1) and the private new-tab page (W2).
        "/privacy" => (html, include_str!("../pages/privacy.html").as_bytes()),
        "/privacy.css" => (css, include_str!("../pages/privacy.css").as_bytes()),
        "/privacy.js" => (js, include_str!("../pages/privacy.js").as_bytes()),
        "/private" => (html, include_str!("../pages/private.html").as_bytes()),
        "/private.css" => (css, include_str!("../pages/private.css").as_bytes()),
        // M5: manul://passwords (W1) and manul://scripts (W2).
        "/passwords" => (html, include_str!("../pages/passwords.html").as_bytes()),
        "/passwords.css" => (css, include_str!("../pages/passwords.css").as_bytes()),
        "/passwords.js" => (js, include_str!("../pages/passwords.js").as_bytes()),
        "/scripts" => (html, include_str!("../pages/scripts.html").as_bytes()),
        "/scripts.css" => (css, include_str!("../pages/scripts.css").as_bytes()),
        "/scripts.js" => (js, include_str!("../pages/scripts.js").as_bytes()),
        // M6: manul://dashboard + manul://newtab (W1), manul://settings (W2).
        "/dashboard" => (html, include_str!("../pages/dashboard.html").as_bytes()),
        "/dashboard.css" => (css, include_str!("../pages/dashboard.css").as_bytes()),
        "/dashboard.js" => (js, include_str!("../pages/dashboard.js").as_bytes()),
        "/newtab" => (html, include_str!("../pages/newtab.html").as_bytes()),
        "/newtab.css" => (css, include_str!("../pages/newtab.css").as_bytes()),
        "/newtab.js" => (js, include_str!("../pages/newtab.js").as_bytes()),
        "/newtab-drag.js" => (js, include_str!("../pages/newtab-drag.js").as_bytes()),
        // v0.1.8: per-theme new-tab presentation and motion (newtab only).
        "/newtab-themes.css" => (css, include_str!("../pages/newtab-themes.css").as_bytes()),
        "/settings" => (html, include_str!("../pages/settings.html").as_bytes()),
        "/settings.css" => (css, include_str!("../pages/settings.css").as_bytes()),
        "/settings.js" => (js, include_str!("../pages/settings.js").as_bytes()),
        // v0.2.0 Reader view: Mozilla Readability.js v0.6.0 (Apache-2.0),
        // vendored unmodified; see reader.rs and docs/reader-mode.md.
        "/vendor/readability.js" => (js, reader::READABILITY_JS),
        "/reader" => (html, include_str!("../pages/reader.html").as_bytes()),
        "/reader.css" => (css, include_str!("../pages/reader.css").as_bytes()),
        "/reader.js" => (js, include_str!("../pages/reader.js").as_bytes()),
        "/Inter-Regular.ttf" => (
            font,
            include_bytes!("../../ui/assets/fonts/Inter-Regular.ttf"),
        ),
        "/Inter-Medium.ttf" => (
            font,
            include_bytes!("../../ui/assets/fonts/Inter-Medium.ttf"),
        ),
        "/Inter-SemiBold.ttf" => (
            font,
            include_bytes!("../../ui/assets/fonts/Inter-SemiBold.ttf"),
        ),
        "/Inter-Bold.ttf" => (font, include_bytes!("../../ui/assets/fonts/Inter-Bold.ttf")),
        _ => return None,
    })
}

fn source(core: &ICoreWebView2) -> windows::core::Result<String> {
    let mut url = PWSTR::null();
    unsafe { core.Source(&mut url)? };
    Ok(take_pwstr(url))
}

fn permits_navigation(source: &str, target: &str, permit: Option<&str>, redirected: bool) -> bool {
    !is_internal_url(target)
        || is_internal_url(source)
        || (!redirected
            && permit.is_some_and(|url| {
                is_internal_url(url)
                    && url[INTERNAL_ORIGIN.len()..].split('#').next()
                        == target[INTERNAL_ORIGIN.len()..].split('#').next()
            }))
}

fn forwards_internal_ipc(source: &str, message: &[u16]) -> bool {
    is_internal_url(source) && message.first() == Some(&u16::from(b'{'))
}

pub(crate) fn register(
    core: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
    reader_images_allowed: Arc<AtomicBool>,
) -> windows::core::Result<TabInternal> {
    let permit = Rc::new(RefCell::new(None::<String>));
    let handler_permit = permit.clone();
    let handler_images = reader_images_allowed.clone();
    let mut token = 0;
    unsafe {
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                let (Some(sender), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                let permit = handler_permit.borrow_mut().take();
                let mut uri = PWSTR::null();
                let mut redirected = BOOL::default();
                args.IsRedirected(&mut redirected)?;
                args.Uri(&mut uri)?;
                let target = take_pwstr(uri);
                // Leaving the reader (any navigation whose target is not
                // the reader page) ends the tab's image opt-in.
                if !crate::is_reader_url(&target) {
                    handler_images.store(false, Ordering::Relaxed);
                }
                if is_internal_url(&target)
                    && !permits_navigation(
                        &source(&sender).unwrap_or_default(),
                        &target,
                        permit.as_deref(),
                        redirected.as_bool(),
                    )
                {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut source = PWSTR::null();
                if args.Source(&mut source).is_err() {
                    return Ok(());
                }
                let source = take_pwstr(source);
                if is_internal_url(&source) {
                    with_web_message(&args, |message| {
                        if forwards_internal_ipc(&source, message) {
                            emit(TabEvent::IpcMessage(String::from_utf16_lossy(message)));
                        }
                    });
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(TabInternal {
        permit,
        reader_images_allowed,
    })
}

/// WebView2 stores Chromium's disk HTTP cache inside its Default profile.
/// Other profile caches (GPU, service worker, generated code) are separate.
pub(crate) fn cache_size(data_dir: &Path) -> u64 {
    directory_size(&data_dir.join("EBWebView").join("Default").join("Cache"))
}

pub(crate) fn directory_size(path: &Path) -> u64 {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return 0;
    }
    let mut pending = vec![path.to_owned()];
    let mut size = 0_u64;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                continue; // Windows reparse point
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                size = size.saturating_add(metadata.len());
            }
        }
    }
    size
}

impl TabView {
    /// Send a JSON message to an internal page (no-op for web pages).
    pub fn post_message(&self, json: &str) -> Result<()> {
        if is_internal_url(&source(&self.core).map_err(engine_error)?) {
            unsafe { self.core.PostWebMessageAsJson(&HSTRING::from(json)) }
                .map_err(engine_error)?;
        }
        Ok(())
    }

    /// Clear profile-wide browsing data modified at/after `since` (all time when `None`).
    /// `done` runs on the UI thread when WebView2 finishes.
    pub fn clear_browsing_data(
        &self,
        data: ClearData,
        since: Option<SystemTime>,
        done: Box<dyn FnOnce(Result<()>)>,
    ) -> Result<()> {
        clear_profile_data(&self.core, data, since, done)
    }
}

pub(crate) fn clear_profile_data(
    core: &ICoreWebView2,
    data: ClearData,
    since: Option<SystemTime>,
    done: Box<dyn FnOnce(Result<()>)>,
) -> Result<()> {
    let mut kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(0);
    if data.cookies_and_site_data {
        kinds.0 |= COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0;
    }
    if data.cache {
        kinds.0 |= COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0;
    }
    if kinds.0 == 0 {
        done(Ok(()));
        return Ok(());
    }
    let completion = Rc::new(Cell::new(Some(done)));
    let callback = ClearBrowsingDataCompletedHandler::create(Box::new({
        let completion = completion.clone();
        move |result| {
            if let Some(done) = completion.take() {
                done(result.map_err(engine_error));
            }
            Ok(())
        }
    }));
    let result = (|| unsafe {
        let profile = core
            .cast::<ICoreWebView2_13>()?
            .Profile()?
            .cast::<ICoreWebView2Profile2>()?;
        if let Some(since) = since {
            let seconds = |time: SystemTime| {
                time.duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64()
            };
            profile.ClearBrowsingDataInTimeRange(
                kinds,
                seconds(since),
                seconds(SystemTime::now()),
                &callback,
            )
        } else {
            // ClearBrowsingDataAll also clears kinds the user did not select.
            profile.ClearBrowsingData(kinds, &callback)
        }
    })();
    if let Err(error) = result
        && let Some(done) = completion.take()
    {
        done(Err(engine_error(error)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn ipc_only_forwards_internal_envelopes() {
        let internal = "https://manul.localhost/passwords";
        let envelope = r#"{"type":"passwords.unlock"}"#.encode_utf16().collect::<Vec<_>>();
        let edit = r#"manul|password-edit|[1,"req","pw"]"#.encode_utf16().collect::<Vec<_>>();
        assert!(forwards_internal_ipc(internal, &envelope));
        assert!(!forwards_internal_ipc("https://example.com", &envelope));
        assert!(!forwards_internal_ipc(internal, &edit));
    }

    #[test]
    fn ipc_requires_exact_origin() {
        assert!(is_internal_url(INTERNAL_ORIGIN));
        assert!(is_internal_url("https://MANUL.localhost/history"));
        for url in [
            "http://manul.localhost/history",
            "https://manul.localhost:443/history",
            "https://manul.localhost.example/history",
            "https://manul.localhost@example.com/history",
            "https://example.com/https://manul.localhost/history",
            "manul://localhost/history",
        ] {
            assert!(!is_internal_url(url), "{url}");
        }
    }

    #[test]
    fn internal_navigation_needs_current_document_or_matching_permit() {
        let external = "https://example.com";
        let history = "https://manul.localhost/history";
        let bookmarks = "https://manul.localhost/bookmarks";
        assert!(!permits_navigation(external, history, None, false));
        assert!(!permits_navigation(
            external,
            history,
            Some(bookmarks),
            false
        ));
        assert!(!permits_navigation(external, history, Some(history), true));
        assert!(permits_navigation(external, history, Some(history), false));
        assert!(permits_navigation(
            external,
            history,
            Some("https://MANUL.localhost/history#today"),
            false
        ));
        assert!(permits_navigation(bookmarks, history, None, false));
        assert!(permits_navigation(history, external, None, false));
    }

    #[test]
    fn protocol_only_serves_exact_host_and_known_paths() {
        for (url, status) in [
            ("manul://localhost/history", 200),
            ("manul://localhost/unknown", 404),
            ("manul://localhost.example/history", 404),
            ("manul://localhost:443/history", 404),
        ] {
            let response = respond(Request::get(url).body(Vec::new()).unwrap());
            assert_eq!(response.status(), status);
            assert!(
                response.headers()["Content-Security-Policy"]
                    .to_str()
                    .unwrap()
                    .contains("frame-ancestors 'none'")
            );
        }
    }

    #[test]
    fn reader_csp_depends_only_on_the_tab_flag_and_path() {
        let get = |path: &str, images: bool| {
            let url = format!("manul://localhost{path}");
            let response =
                respond_with(Request::get(url.as_str()).body(Vec::new()).unwrap(), images);
            response.headers()["Content-Security-Policy"]
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert!(!get("/vendor/readability.js", true).contains("data: https:"));
        let blocked = get("/reader", false);
        assert!(blocked.contains("img-src 'self' data:;"));
        assert!(blocked.contains("frame-ancestors 'none'"));
        let allowed = get("/reader", true);
        assert!(allowed.contains("img-src 'self' data: https:;"));
        assert!(allowed.contains("frame-ancestors 'none'"));
        // No other internal page ever relaxes, flag or not.
        assert!(!get("/settings", true).contains("data: https:"));
    }

    /// v0.1.7: theme assets, marks and the `data-theme` stamp. The only test
    /// that changes the process-wide theme.
    #[test]
    fn serves_theme_assets_and_stamps_the_active_theme() {
        let get = |path: &str| {
            let url = format!("manul://localhost{path}");
            respond(Request::get(url.as_str()).body(Vec::new()).unwrap())
        };
        for path in ["/theme.css", "/theme-extras.css", "/mark.svg"] {
            assert_eq!(get(path).status(), 200, "{path}");
        }
        for id in manul_theme::ThemeId::ALL {
            let mark = get(&format!("/marks/{}.svg", id.key()));
            assert_eq!(mark.status(), 200);
            assert_eq!(mark.body().as_ref(), id.tokens().mark);
        }
        for bad in [
            "/marks/SciFi.svg",
            "/marks/dark.svg",
            "/marks/.svg",
            "/marks/glass",
        ] {
            assert_eq!(get(bad).status(), 404, "{bad}");
        }
        crate::theme::set(manul_theme::ThemeId::Cottage);
        let page = get("/settings");
        let html = std::str::from_utf8(page.body()).unwrap();
        assert!(html.contains("<html lang=\"en\" data-theme=\"cottage\" data-motion=\"on\">"));
        assert_eq!(
            get("/mark.svg").body().as_ref(),
            manul_theme::ThemeId::Cottage.tokens().mark
        );
        crate::theme::set(manul_theme::ThemeId::Manul);
        assert!(
            std::str::from_utf8(get("/newtab").body())
                .unwrap()
                .contains("data-theme=\"manul\" data-motion=\"on\"")
        );
        // v0.1.8: the Animated new tab flag. Same test: it owns the process-wide state.
        assert!(crate::theme::motion());
        crate::theme::set_motion(false);
        for path in ["/newtab", "/settings"] {
            assert!(
                std::str::from_utf8(get(path).body())
                    .unwrap()
                    .contains("data-theme=\"manul\" data-motion=\"off\""),
                "{path}"
            );
        }
        crate::theme::set_motion(true);
        assert!(
            std::str::from_utf8(get("/newtab").body())
                .unwrap()
                .contains("data-motion=\"on\"")
        );
    }

    /// v0.1.7: page CSS takes every color from theme.css. A hex or rgb()
    /// literal would stay the same in all six themes.
    #[test]
    fn page_css_has_no_color_literals() {
        for name in [
            "bookmarks",
            "history",
            "pages",
            "privacy",
            "private",
            "passwords",
            "scripts",
            "dashboard",
            "newtab",
            "settings",
        ] {
            let path = format!("/{name}.css");
            let (_, body) = asset(&path).expect("page stylesheet");
            let text = std::str::from_utf8(body).unwrap();
            for (index, line) in text.lines().enumerate() {
                let bytes = line.as_bytes();
                let hex = bytes
                    .windows(4)
                    .any(|w| w[0] == b'#' && w[1..].iter().all(u8::is_ascii_hexdigit));
                let rgb = line.contains("rgb(") || line.contains("rgba(");
                assert!(
                    !hex && !rgb,
                    "{path}:{} has a color literal: {line}",
                    index + 1
                );
            }
        }
    }

    // ---- v0.1.8 new-tab motion and literal guards (hand-rolled CSS scan) ----

    fn css_text(path: &str) -> String {
        let (_, body) = asset(path).unwrap_or_else(|| panic!("{path} is not served"));
        strip_comments(std::str::from_utf8(body).unwrap())
    }

    fn strip_comments(css: &str) -> String {
        let mut out = String::with_capacity(css.len());
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            rest = rest[start..]
                .find("*/")
                .map_or("", |end| &rest[start + end + 2..]);
        }
        out.push_str(rest);
        out
    }

    /// Splits at top-level `sep` (outside parentheses and quotes).
    fn split_top(text: &str, sep: impl Fn(char) -> bool) -> Vec<&str> {
        let (mut parts, mut depth, mut quote, mut from) = (Vec::new(), 0usize, None, 0);
        for (i, ch) in text.char_indices() {
            match (quote, ch) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(ch),
                (None, '(') => depth += 1,
                (None, ')') => depth = depth.saturating_sub(1),
                (None, c) if depth == 0 && sep(c) => {
                    parts.push(&text[from..i]);
                    from = i + c.len_utf8();
                }
                _ => {}
            }
        }
        parts.push(&text[from..]);
        parts
    }

    /// Every `(property, value, enclosing @keyframes prelude)` declaration.
    /// A segment ending in `{` is a selector or at-rule prelude, not a
    /// declaration. `!important` is dropped from values.
    fn declarations(css: &str) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let mut stack: Vec<String> = Vec::new();
        let (mut depth, mut quote, mut from) = (0usize, None, 0);
        for (i, ch) in css.char_indices() {
            match (quote, ch) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(ch),
                (None, '(') => depth += 1,
                (None, ')') => depth = depth.saturating_sub(1),
                (None, '{') if depth == 0 => {
                    stack.push(css[from..i].trim().to_owned());
                    from = i + 1;
                }
                (None, ';' | '}') if depth == 0 => {
                    if let Some((prop, value)) = css[from..i].split_once(':') {
                        let inside = stack
                            .iter()
                            .find(|s| s.starts_with("@keyframes"))
                            .cloned()
                            .unwrap_or_default();
                        out.push((
                            prop.trim().to_ascii_lowercase(),
                            value.replace("!important", "").trim().to_ascii_lowercase(),
                            inside,
                        ));
                    }
                    if ch == '}' {
                        stack.pop();
                    }
                    from = i + 1;
                }
                _ => {}
            }
        }
        out
    }

    fn duration_ms(token: &str) -> Option<f64> {
        let scaled =
            |unit: &str, k: f64| token.strip_suffix(unit)?.parse::<f64>().ok().map(|v| v * k);
        scaled("ms", 1.0).or_else(|| scaled("s", 1000.0))
    }

    const TRANSITION_PROPS: [&str; 8] = [
        "transform",
        "translate",
        "rotate",
        "scale",
        "opacity",
        "color",
        "background-color",
        "border-color",
    ];

    fn check_motion(path: &str, css: &str) -> Vec<String> {
        let mut fails = Vec::new();
        for (prop, value, inside) in declarations(css) {
            if inside.starts_with("@keyframes") {
                if !["transform", "translate", "rotate", "scale", "opacity"]
                    .contains(&prop.as_str())
                {
                    fails.push(format!("{path}: {inside} animates {prop}"));
                }
                continue;
            }
            match prop.as_str() {
                "transition" => {
                    for item in split_top(&value, |c| c == ',') {
                        let tokens = split_top(item.trim(), char::is_whitespace);
                        if tokens.first() == Some(&"none") {
                            continue;
                        }
                        match tokens.first() {
                            Some(name) if TRANSITION_PROPS.contains(name) => {}
                            other => fails.push(format!("{path}: transition property {other:?}")),
                        }
                        // The first time is the duration; a second one is a delay.
                        match tokens.iter().find_map(|t| duration_ms(t)) {
                            Some(ms) if ms <= 450.0 => {}
                            other => {
                                fails.push(format!(
                                    "{path}: transition duration {other:?}: {value}"
                                ));
                            }
                        }
                    }
                }
                "transition-property" => {
                    for name in split_top(&value, |c| c == ',').iter().map(|n| n.trim()) {
                        if name != "none" && !TRANSITION_PROPS.contains(&name) {
                            fails.push(format!("{path}: transition-property {name}"));
                        }
                    }
                }
                "transition-duration" => {
                    for time in split_top(&value, |c| c == ',').iter().map(|n| n.trim()) {
                        match duration_ms(time) {
                            Some(ms) if ms <= 450.0 => {}
                            other => fails.push(format!("{path}: transition-duration {other:?}")),
                        }
                    }
                }
                _ => {}
            }
        }
        fails
    }

    /// v0.1.8 spec section 5: keyframes move only transform/opacity, transitions
    /// fade only a short whitelist, and endless loops live on the new tab only.
    #[test]
    fn newtab_motion_is_confined_to_cheap_properties() {
        let mut fails = Vec::new();
        for path in ["/newtab.css", "/newtab-themes.css"] {
            fails.extend(check_motion(path, &css_text(path)));
        }
        // The checker itself rejects what it should.
        assert_eq!(
            check_motion(
                "t",
                "@keyframes a { from { width: 1px } to { transform: none } } \
                 .x { transition: all 100ms } .y { transition: opacity 500ms } \
                 .z { transition: transform 100ms, filter 100ms } \
                 .w { transition: none !important; transition-property: opacity, color }"
            )
            .len(),
            4
        );

        let sheets = [
            "/theme.css",
            "/theme-extras.css",
            "/pages.css",
            "/bookmarks.css",
            "/history.css",
            "/privacy.css",
            "/private.css",
            "/passwords.css",
            "/scripts.css",
            "/dashboard.css",
            "/newtab.css",
            "/newtab-themes.css",
            "/settings.css",
        ];
        for path in sheets {
            let css = css_text(path);
            for (index, line) in css.lines().enumerate() {
                if !line.contains("infinite") {
                    continue;
                }
                let allowed = matches!(path, "/newtab.css" | "/newtab-themes.css")
                    || (path == "/settings.css" && line.contains(".spin"));
                if !allowed {
                    fails.push(format!("{path}:{} has an endless loop: {line}", index + 1));
                }
            }
        }

        let themes = css_text("/newtab-themes.css");
        if !themes.contains("prefers-reduced-motion") {
            fails.push("/newtab-themes.css has no prefers-reduced-motion block".into());
        }
        let compact: String = themes
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '"')
            .collect();
        if !compact.contains("data-motion=off") {
            fails.push("/newtab-themes.css has no data-motion=off rule".into());
        }
        assert!(fails.is_empty(), "{fails:#?}");
    }

    /// Hex colors in `css` (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, and `%23`
    /// in data URIs) as lowercase `rrggbb`.
    fn hex_colors(css: &str) -> Vec<String> {
        let css = css.to_ascii_lowercase();
        let mut out = Vec::new();
        for (marker, width) in [("#", 1), ("%23", 3)] {
            for (at, _) in css.match_indices(marker) {
                let run: String = css[at + width..]
                    .chars()
                    .take_while(char::is_ascii_hexdigit)
                    .collect();
                match run.len() {
                    3 | 4 => out.push(run.chars().take(3).flat_map(|c| [c, c]).collect()),
                    6 | 8 => out.push(run[..6].to_owned()),
                    _ => {}
                }
            }
        }
        out
    }

    /// v0.1.8: the new-tab theme sheet may use a literal only if a token or
    /// the structural sheet already carries it, or it is in the reviewed list
    /// (Old-School desktop, Sci-Fi cyan, Cottage scene).
    #[test]
    fn newtab_themes_literals_are_allowlisted() {
        const EXTRA: [&str; 16] = [
            "008080", "ffffff", "000000", "00e5ff", "28406e", "b9c79f", "a3b585", "8a9a72",
            "c0603c", "f1c18e", "fbf6e9", "f3e9d2", "e8dabb", "f9d3df", "ead9ff", "6a49c8",
        ];
        let mut known: HashSet<String> = hex_colors(&manul_theme::css()).into_iter().collect();
        known.extend(hex_colors(manul_theme::structural_css()));
        known.extend(EXTRA.iter().map(|c| (*c).to_owned()));
        assert_eq!(hex_colors("a#abc b%23AABBCC"), ["aabbcc", "aabbcc"]);
        let unknown: Vec<_> = hex_colors(&css_text("/newtab-themes.css"))
            .into_iter()
            .filter(|color| !known.contains(color))
            .collect();
        assert!(unknown.is_empty(), "unlisted literals: {unknown:?}");
    }

    /// The coverflow drag decisions in pages/newtab-drag.js have a node suite
    /// (newtab-drag.test.cjs). It runs here when node is on PATH and skips
    /// when it is not, mirroring the reader sanitizer suite so the cargo
    /// gate never depends on a JS runtime.
    #[test]
    fn node_newtab_drag_suite_passes_when_node_is_available() {
        assert!(asset("/newtab-drag.js").is_some());
        let html = std::str::from_utf8(asset("/newtab").unwrap().1).unwrap();
        let drag_at = html.find("/newtab-drag.js").expect("drag script wired");
        let main_at = html.find("/newtab.js").expect("newtab script wired");
        assert!(drag_at < main_at, "drag helpers must load before newtab.js");
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("pages/newtab-drag.test.cjs");
        match std::process::Command::new("node").arg(&script).output() {
            Ok(output) => assert!(
                output.status.success(),
                "node newtab drag suite failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not run node for the newtab drag suite: {error}"),
        }
    }

    #[test]
    fn counts_only_http_cache_files() {
        let root = std::env::temp_dir().join(format!(
            "manul-cache-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let profile = root.join("EBWebView").join("Default");
        let cache = profile.join("Cache");
        assert_eq!(cache_size(&root), 0);
        fs::create_dir_all(cache.join("Cache_Data")).unwrap();
        fs::write(cache.join("Cache_Data").join("index"), [0; 7]).unwrap();
        fs::write(cache.join("metadata"), [0; 3]).unwrap();
        fs::write(profile.join("Cookies"), [0; 99]).unwrap();
        assert_eq!(cache_size(&root), 10);
        fs::remove_dir_all(root).unwrap();
    }
}
