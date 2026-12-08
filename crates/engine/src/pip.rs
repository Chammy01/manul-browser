//! M5 W2: picture-in-picture. WebView2 requires a DevTools user gesture.
//!
//! CONTRACT (Lead): register and TabView::toggle_pip are frozen.

use std::{cell::RefCell, rc::Rc};

use serde_json::{Value, json};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2,
    SourceChangedEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{HSTRING, PWSTR},
};

use crate::{Result, TabEvent, TabView, cosmetic::take_message_with_prefix, engine_error};

const MEDIA_PREFIX: &str = "manul|media|";
const MEDIA: &str = include_str!("../scripts/media.js");
const TOGGLE: &str = r#"
(() => {
    if (window !== window.top || location.hostname.replace(/\.$/, '') === 'manul.localhost') return;
    if (document.pictureInPictureElement) return document.exitPictureInPicture();
    const video = [...document.querySelectorAll('video')].sort((a, b) => {
        const playing = (v) => Number(!v.paused && !v.ended);
        const area = (v) => {
            const rect = v.getBoundingClientRect();
            return rect.width * rect.height;
        };
        return playing(b) - playing(a) || area(b) - area(a);
    })[0];
    return video?.requestPictureInPicture();
})()
"#;

pub(crate) fn register(
    core: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
) -> windows::core::Result<()> {
    let mut token = 0;
    let on_navigation = emit.clone();
    unsafe {
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut new_document = false.into();
                    args.IsNewDocument(&mut new_document)?;
                    if new_document.as_bool() {
                        on_navigation(TabEvent::MediaChanged {
                            has_video: false,
                            in_pip: false,
                        });
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        // Core-level WebMessageReceived is for the top document. Frame
        // messages have a separate event on ICoreWebView2Frame2.
        core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
                let (Some(sender), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                let mut message = PWSTR::null();
                if args.TryGetWebMessageAsString(&mut message).is_err() {
                    return Ok(());
                }
                // Convert only `manul|media|…`; other messages (e.g. password
                // wire strings) are freed without being copied.
                let Some(message) = take_message_with_prefix(message, MEDIA_PREFIX) else {
                    return Ok(());
                };
                let Some((has_video, in_pip)) = parse_media(&message) else {
                    return Ok(());
                };
                let mut source = PWSTR::null();
                args.Source(&mut source)?;
                let source = take_pwstr(source);
                if !is_media_url(&source) {
                    return Ok(());
                }
                let mut current = PWSTR::null();
                sender.Source(&mut current)?;
                if take_pwstr(current) == source {
                    emit(TabEvent::MediaChanged { has_video, in_pip });
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    let core = core.clone();
    AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(MEDIA), &handler)?;
            Ok(())
        }),
        Box::new(|result, _| result),
    )
    .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))
}

fn is_media_url(source: &str) -> bool {
    let Some((scheme, rest)) = source.split_once("://") else {
        return false;
    };
    if scheme == "file" {
        return true;
    }
    if !matches!(scheme, "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    !host
        .trim_end_matches('.')
        .eq_ignore_ascii_case("manul.localhost")
}

fn parse_media(message: &str) -> Option<(bool, bool)> {
    match message {
        "manul|media|true|true" => Some((true, true)),
        "manul|media|true|false" => Some((true, false)),
        "manul|media|false|false" => Some((false, false)),
        _ => None,
    }
}

impl TabView {
    /// Enter or exit picture-in-picture for this tab's video.
    pub fn toggle_pip(&self) -> Result<()> {
        let core = self.core.clone();
        let response = Rc::new(RefCell::new(String::new()));
        let output = response.clone();
        let params = json!({ "expression": TOGGLE, "userGesture": true, "awaitPromise": true });
        CallDevToolsProtocolMethodCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                core.CallDevToolsProtocolMethod(
                    &HSTRING::from("Runtime.evaluate"),
                    &HSTRING::from(params.to_string()),
                    &handler,
                )?;
                Ok(())
            }),
            Box::new(move |result, json| {
                result?;
                output.replace(json);
                Ok(())
            }),
        )
        .map_err(engine_error)?;
        let value: Value = serde_json::from_str(&response.borrow()).map_err(engine_error)?;
        if let Some(error) = value.get("exceptionDetails") {
            return Err(engine_error(
                error["exception"]["description"]
                    .as_str()
                    .or_else(|| error["text"].as_str())
                    .unwrap_or("Picture-in-picture failed."),
            ));
        }
        Ok(())
    }
}
