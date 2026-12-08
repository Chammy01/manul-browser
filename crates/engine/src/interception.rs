//! Shields network blocking and top-level navigation rewriting.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use webview2_com::{
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        System::Com::{CreateUri, IUri, Uri_CREATE_CANONICALIZE},
        UI::Shell::SHCreateMemStream,
    },
    core::{BOOL, HSTRING, Interface, PWSTR, Result, w},
};

use crate::{
    ContentHooks, RequestInfo, RequestVerdict, TabEvent, docscript::DocScripts, is_internal_url,
};

/// Called once per tab right after the WebView is created.
pub(crate) fn register(
    core: &ICoreWebView2,
    environment: &ICoreWebView2Environment,
    hooks: Rc<ContentHooks>,
    emit: Rc<dyn Fn(TabEvent)>,
    doc_scripts: Rc<DocScripts>,
) -> Result<()> {
    let mut token = 0;
    let state = Rc::new(RefCell::new(NavigationState::default()));
    // Event tokens belong to the WebView. Using the sender avoids holding the
    // WebView alive through its own callbacks.
    unsafe {
        core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new({
                let environment = environment.clone();
                let check = hooks.check_request.clone();
                let hooks = hooks.clone();
                let doc_scripts = doc_scripts.clone();
                let emit = emit.clone();
                move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                    args.ResourceContext(&mut context)?;
                    let resource_type = resource_type(context);
                    let mut uri = PWSTR::null();
                    args.Request()?.Uri(&mut uri)?;
                    let url = take_pwstr(uri);
                    // The event context alone cannot distinguish frame documents;
                    // script registration matches the main document by URL.
                    if resource_type == "document" {
                        return doc_scripts.on_document_request(&sender, &args, &url, &hooks);
                    }
                    if is_internal_url(&url) {
                        return Ok(());
                    }
                    let mut source = PWSTR::null();
                    sender.Source(&mut source)?;
                    let info = RequestInfo {
                        url,
                        source_url: take_pwstr(source),
                        resource_type,
                    };
                    match check(&info) {
                        RequestVerdict::Allow => return Ok(()),
                        RequestVerdict::Block => {}
                        RequestVerdict::Redirect(data) => {
                            if let Some((body, content_type)) = decode_data_url(&data)
                                && let Some(stream) = SHCreateMemStream(Some(&body))
                            {
                                let headers =
                                    HSTRING::from(format!("Content-Type: {content_type}"));
                                let response = environment.CreateWebResourceResponse(
                                    &stream,
                                    200,
                                    w!("OK"),
                                    &headers,
                                )?;
                                args.SetResponse(&response)?;
                                return Ok(());
                            }
                        }
                    }
                    let response = environment.CreateWebResourceResponse(
                        None,
                        403,
                        w!("Blocked by Manul Shields"),
                        w!(""),
                    )?;
                    args.SetResponse(&response)?;
                    emit(TabEvent::RequestBlocked(info.url));
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new({
                let state = state.clone();
                move |sender, args| {
                    if let (Some(sender), Some(args)) = (sender, args) {
                        navigation_starting(&sender, &args, &state, &hooks, &*emit, &doc_scripts)?;
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                if let (Some(sender), Some(args)) = (sender, args) {
                    navigation_completed(&sender, &args, &state)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

fn resource_type(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match context {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "fetch",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        _ => "other",
    }
}

#[derive(Default)]
struct NavigationState {
    failed_hosts: HashSet<String>,
    active: Option<(u64, NavigationChain)>,
    pending: Option<(String, NavigationChain)>,
}

#[derive(Default)]
struct NavigationChain {
    rewritten_urls: HashSet<String>,
    fallback: Option<(String, String)>,
}

fn canonical_uri(url: &str) -> Result<IUri> {
    unsafe { CreateUri(&HSTRING::from(url), Uri_CREATE_CANONICALIZE, None) }
}

pub(crate) fn same_uri(first: &str, second: &str) -> bool {
    first == second
        || (|| unsafe { canonical_uri(first)?.IsEqual(&canonical_uri(second)?) })()
            .is_ok_and(|equal| equal.as_bool())
}

fn navigation_starting(
    sender: &ICoreWebView2,
    args: &ICoreWebView2NavigationStartingEventArgs,
    state: &RefCell<NavigationState>,
    hooks: &ContentHooks,
    emit: &dyn Fn(TabEvent),
    doc_scripts: &DocScripts,
) -> Result<()> {
    let mut id = 0;
    let mut uri = PWSTR::null();
    let mut redirected = BOOL::default();
    unsafe {
        args.NavigationId(&mut id)?;
        args.IsRedirected(&mut redirected)?;
        args.Uri(&mut uri)?;
    }
    let url = take_pwstr(uri);
    if is_internal_url(&url) {
        state.borrow_mut().active = None;
        doc_scripts.clear(sender);
        return Ok(());
    }
    doc_scripts.note_navigation(sender, &url);
    let mut chain = {
        let mut state = state.borrow_mut();
        if redirected.as_bool() {
            state
                .active
                .take()
                .filter(|(active_id, _)| *active_id == id)
                .map_or_else(NavigationChain::default, |(_, chain)| chain)
        } else {
            if let Some((target, chain)) = state.pending.take()
                && same_uri(&target, &url)
            {
                state.active = Some((id, chain));
                return Ok(());
            }
            state.active = None;
            NavigationChain::default()
        }
    };

    let host = if url
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        canonical_uri(&url)
            .and_then(|uri| unsafe { uri.GetHost() })
            .ok()
            .map(|host| host.to_string().trim_end_matches('.').to_ascii_lowercase())
    } else {
        None
    };
    let allow_upgrade = host
        .as_ref()
        .is_none_or(|host| !state.borrow().failed_hosts.contains(host));
    let rewrite = (hooks.rewrite_navigation)(&url, allow_upgrade);

    // Follow server redirects, but bound client rewrites in a redirect chain.
    if let Some(target) = rewrite.url
        && target != url
        && chain.rewritten_urls.len() < 16
        && !chain.rewritten_urls.contains(&url)
        && !chain.rewritten_urls.contains(&target)
    {
        unsafe { args.SetCancel(true)? };
        chain.rewritten_urls.insert(url.clone());
        chain.rewritten_urls.insert(target.clone());
        if rewrite.https_upgraded
            && chain.fallback.is_none()
            && let Some(host) = host
        {
            chain.fallback = Some((host, url.clone()));
        }
        let target_uri = HSTRING::from(&target);
        state.borrow_mut().pending = Some((target, chain));
        // Navigate schedules NavigationStarting for the replacement. Release the
        // state borrow before crossing into WebView2.
        if let Err(error) = unsafe { sender.Navigate(&target_uri) } {
            state.borrow_mut().pending = None;
            return Err(error);
        }
        if rewrite.https_upgraded {
            emit(TabEvent::HttpsUpgraded(url.clone()));
        }
        if rewrite.params_stripped {
            emit(TabEvent::TrackingParamsStripped(url));
        }
    } else {
        state.borrow_mut().active = Some((id, chain));
    }
    Ok(())
}

fn navigation_completed(
    sender: &ICoreWebView2,
    args: &ICoreWebView2NavigationCompletedEventArgs,
    state: &RefCell<NavigationState>,
) -> Result<()> {
    let mut id = 0;
    unsafe { args.NavigationId(&mut id)? };
    let fallback = {
        let mut state = state.borrow_mut();
        if !state
            .active
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == id)
        {
            return Ok(());
        }
        state.active.take().and_then(|(_, chain)| chain.fallback)
    };
    let Some((host, original)) = fallback else {
        return Ok(());
    };
    let mut success = BOOL::default();
    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
    unsafe { args.IsSuccess(&mut success)? };
    if !success.as_bool() {
        unsafe { args.WebErrorStatus(&mut status)? };
        let http_status = args
            .cast::<ICoreWebView2NavigationCompletedEventArgs2>()
            .ok()
            .and_then(|args| {
                let mut code = 0;
                unsafe { args.HttpStatusCode(&mut code) }
                    .ok()
                    .map(|()| code)
            });
        if can_fallback(status, http_status) {
            state.borrow_mut().failed_hosts.insert(host);
            unsafe { sender.Navigate(&HSTRING::from(original))? };
        }
    }
    Ok(())
}

fn can_fallback(status: COREWEBVIEW2_WEB_ERROR_STATUS, http_status: Option<i32>) -> bool {
    if http_status.is_some_and(|code| code != 0) {
        return false;
    }
    // WebView2 can report a TLS protocol mismatch as Unknown. The absence
    // of an HTTP response distinguishes it from page and HTTP errors.
    if status == COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN {
        return http_status == Some(0);
    }
    matches!(
        status,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
            | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
            | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE
            | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
            | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
            | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
    )
}

fn decode_data_url(url: &str) -> Option<(Vec<u8>, &str)> {
    let (metadata, payload) = url
        .strip_prefix("data:")?
        .split('#')
        .next()?
        .split_once(',')?;
    let (mime, base64) = metadata
        .strip_suffix(";base64")
        .map_or((metadata, false), |mime| (mime, true));
    if !mime
        .bytes()
        .all(|byte| byte == b' ' || byte.is_ascii_graphic())
    {
        return None;
    }
    let payload: Vec<u8> = percent_encoding::percent_decode_str(payload).collect();
    let body = if base64 {
        decode_base64(&payload)?
    } else {
        payload
    };
    let mime = if mime.is_empty() {
        "text/plain;charset=US-ASCII"
    } else {
        mime
    };
    Some((body, mime))
}

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() / 4 * 3);
    let mut buffer = 0u16;
    let mut bits = 0;
    let mut padding = 0;
    for byte in input
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
    {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            _ => return None,
        };
        if padding != 0 {
            return None;
        }
        buffer = (buffer << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
        }
    }
    if bits == 6 || (padding > 0 && padding * 2 != bits) {
        return None;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_body_and_mime() {
        assert_eq!(
            decode_data_url("data:text/plain;base64,aGk%3D"),
            Some((b"hi".to_vec(), "text/plain"))
        );
        assert_eq!(
            decode_data_url("data:,a%20b%23c#ignored"),
            Some((b"a b#c".to_vec(), "text/plain;charset=US-ASCII"))
        );
        assert!(decode_data_url("data:text/plain;base64,a===").is_none());
        assert!(decode_data_url("data:text/plain\r\nX-Evil:x,abc").is_none());
    }

    #[test]
    fn only_connection_errors_trigger_fallback() {
        assert!(can_fallback(COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, Some(0)));
        assert!(!can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
            Some(404)
        ));
        assert!(!can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
            Some(200)
        ));
        assert!(can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
            Some(0)
        ));
        assert!(can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
            Some(0)
        ));
        assert!(can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
            Some(0)
        ));
        assert!(!can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
            Some(0)
        ));
        assert!(!can_fallback(
            COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
            Some(0)
        ));
    }
}
