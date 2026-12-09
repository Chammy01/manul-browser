//! The manul:// custom protocol, per-tab navigation guard, and profile data.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    fs,
    path::Path,
    rc::Rc,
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
    is_internal_url,
};

/// Which profile-wide data `TabView::clear_browsing_data` removes.
/// History and download records live in manul-storage and are cleared there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearData {
    pub cookies_and_site_data: bool,
    pub cache: bool,
}

/// A permit applies to the next top-level navigation only.
pub(crate) struct TabInternal(Rc<RefCell<Option<String>>>);

impl TabInternal {
    pub(crate) fn allow_navigation(&self, url: &str) {
        *self.0.borrow_mut() = is_internal_url(url).then(|| url.to_owned());
    }
}

pub(crate) fn configure<'a>(
    builder: WebViewBuilder<'a>,
    _emit: Rc<dyn Fn(TabEvent)>,
) -> WebViewBuilder<'a> {
    // On Windows wry installs its protocol filter on each WebView, even
    // when every controller shares the same WebContext and environment.
    // wry's IPC handler fails on non-string messages and prevents later
    // WebView2 handlers from receiving them. Manul registers its own below.
    builder
        .with_https_scheme(true)
        .with_custom_protocol("manul".into(), |_, request| respond(request))
}

/// HTML pages get `data-theme` stamped on `<html>` so the first paint already
/// uses the active theme (v0.1.7).
fn themed(mime: &'static str, body: &'static [u8]) -> Cow<'static, [u8]> {
    const OPEN: &str = "<html lang=\"en\">";
    let Ok(text) = std::str::from_utf8(body) else {
        return Cow::Borrowed(body);
    };
    if !mime.starts_with("text/html") || !text.contains(OPEN) {
        return Cow::Borrowed(body);
    }
    let tag = format!(
        "<html lang=\"en\" data-theme=\"{}\">",
        crate::theme::active().key()
    );
    Cow::Owned(text.replacen(OPEN, &tag, 1).into_bytes())
}

fn respond(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    // wry converts the Windows HTTPS mapping back to manul://localhost.
    let asset = if uri.scheme_str() == Some("manul")
        && uri
            .authority()
            .is_some_and(|host| host.as_str() == "localhost")
        && matches!(*request.method(), Method::GET | Method::HEAD)
    {
        asset(uri.path())
    } else {
        None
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
        concat!(
            "default-src 'none'; script-src 'self'; style-src 'self'; ",
            "style-src-attr 'unsafe-inline'; font-src 'self'; img-src 'self' data:; ",
            "frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
        )
        .parse()
        .unwrap(),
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
        // v0.1.8: per-theme new-tab presentation and motion (newtab only).
        "/newtab-themes.css" => (css, include_str!("../pages/newtab-themes.css").as_bytes()),
        "/settings" => (html, include_str!("../pages/settings.html").as_bytes()),
        "/settings.css" => (css, include_str!("../pages/settings.css").as_bytes()),
        "/settings.js" => (js, include_str!("../pages/settings.js").as_bytes()),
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
) -> windows::core::Result<TabInternal> {
    let permit = Rc::new(RefCell::new(None::<String>));
    let handler_permit = permit.clone();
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
    Ok(TabInternal(permit))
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
        assert!(html.contains("<html lang=\"en\" data-theme=\"cottage\">"));
        assert_eq!(
            get("/mark.svg").body().as_ref(),
            manul_theme::ThemeId::Cottage.tokens().mark
        );
        crate::theme::set(manul_theme::ThemeId::Manul);
        assert!(
            std::str::from_utf8(get("/newtab").body())
                .unwrap()
                .contains("data-theme=\"manul\"")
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
