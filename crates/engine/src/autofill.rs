//! M5 W1 login capture and explicit filling.
//! CONTRACT: register, TabAutofill and TabView::fill_login are frozen.

use std::{
    cell::{Cell, RefCell},
    net::Ipv6Addr,
    rc::Rc,
};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ContentLoadingEventHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2WebMessageReceivedEventArgs},
    WebMessageReceivedEventHandler, take_pwstr,
};
use windows::{
    Win32::System::Com::CoTaskMemFree,
    core::{PCWSTR, PWSTR},
};
use zeroize::{Zeroize, Zeroizing};

use crate::{Result, SecretString, TabEvent, TabProfile, TabView, engine_error};

const SCRIPT: &str = include_str!("../scripts/autofill.js");
const MAX_MESSAGE_BYTES: usize = 32 * 1024;

enum PasswordMessage {
    Login(TabEvent),
    Edit { id: i64, edit: PasswordEdit },
}

/// Per-tab registration. The handlers live with the WebView2 controller.
pub(crate) struct TabAutofill {
    edit: Rc<RefCell<Option<PasswordEdit>>>,
    document: Rc<Cell<u64>>,
}

struct PasswordEdit {
    request: String,
    password: SecretString,
}

/// Normalize an HTTP(S) login URL to its exact browser origin.
fn login_origin(source: &str) -> Option<String> {
    let (scheme, rest) = source.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "https" | "http") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('\\') {
        return None;
    }
    let authority: wry::http::uri::Authority = authority.parse().ok()?;
    let host = authority.host();
    let host_port = authority.as_str().rsplit('@').next()?;
    let suffix = host_port.strip_prefix(host)?;
    let host = if let Some(ip) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        format!("[{}]", ip.parse::<Ipv6Addr>().ok()?)
    } else {
        let host = host.to_ascii_lowercase();
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return None;
        }
        host
    };
    let hostname = host.trim_end_matches('.');
    if hostname == "manul.localhost"
        || (scheme == "http" && !matches!(hostname, "localhost" | "127.0.0.1" | "[::1]"))
    {
        return None;
    }
    let mut origin = format!("{scheme}://{host}");
    if !suffix.is_empty() {
        let port = suffix.strip_prefix(':')?.parse::<u16>().ok()?;
        if (scheme == "https" && port != 443) || (scheme == "http" && port != 80) {
            origin.push(':');
            origin.push_str(&port.to_string());
        }
    }
    Some(origin)
}

fn parse_message(private: bool, source: &str, message: &str) -> Option<PasswordMessage> {
    if message.len() > MAX_MESSAGE_BYTES {
        return None;
    }
    if let Some(payload) = message.strip_prefix("manul|password-edit|") {
        if private || source.split(['?', '#']).next() != Some("https://manul.localhost/passwords") {
            return None;
        }
        let (id, request, password) =
            serde_json::from_str::<(i64, String, String)>(payload).ok()?;
        return Some(PasswordMessage::Edit {
            id,
            edit: PasswordEdit {
                request,
                password: SecretString::new(password),
            },
        });
    }
    let payload = message.strip_prefix("manul|login|")?;
    let origin = login_origin(source)?;
    if payload == "null" {
        return Some(PasswordMessage::Login(TabEvent::LoginFormSeen { origin }));
    }
    if private {
        return None;
    }
    // Parse directly into two fields and wrap the password before dispatch.
    let (username, password): (String, String) = serde_json::from_str(payload).ok()?;
    let password = SecretString::new(password);
    (!password.expose().is_empty()).then_some(PasswordMessage::Login(TabEvent::LoginSubmitted {
        origin,
        username,
        password,
    }))
}

/// Inspect a WebView2 string without copying unrelated messages into Rust strings.
pub(crate) fn with_web_message<T>(
    args: &ICoreWebView2WebMessageReceivedEventArgs,
    read: impl FnOnce(&[u16]) -> T,
) -> Option<T> {
    let mut raw = PWSTR::null();
    unsafe {
        if args.TryGetWebMessageAsString(&mut raw).is_err() || raw.is_null() {
            return None;
        }
        let wide = std::slice::from_raw_parts_mut(raw.0, raw.len());
        let value = read(wide);
        wide.zeroize();
        CoTaskMemFree(Some(raw.0.cast()));
        Some(value)
    }
}

pub(crate) fn register(
    core: &ICoreWebView2,
    profile: TabProfile,
    emit: Rc<dyn Fn(TabEvent)>,
) -> windows::core::Result<TabAutofill> {
    let edit = Rc::new(RefCell::new(None));
    let pending = edit.clone();
    let document = Rc::new(Cell::new(0_u64));
    let epoch = document.clone();
    let edit_on_navigation = edit.clone();
    let mut token = 0;
    unsafe {
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, _| {
                epoch.set(epoch.get().wrapping_add(1));
                edit_on_navigation.take();
                Ok(())
            })),
            &mut token,
        )?;
        // Core-level messages come from the top document. Frames have a separate event.
        core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut source = PWSTR::null();
                if args.Source(&mut source).is_err() {
                    return Ok(());
                }
                let source = take_pwstr(source);
                let message = with_web_message(&args, |wide| {
                    if wide.len() > MAX_MESSAGE_BYTES || wide.first() != Some(&u16::from(b'v')) {
                        return None;
                    }
                    let text = Zeroizing::new(String::from_utf16_lossy(wide));
                    parse_message(profile.private, &source, &text)
                })
                .flatten();
                match message {
                    Some(PasswordMessage::Login(event)) => emit(event),
                    Some(PasswordMessage::Edit { id, edit }) => {
                        let request = edit.request.clone();
                        pending.replace(Some(edit));
                        emit(TabEvent::IpcMessage(
                            serde_json::json!({
                                "id": request,
                                "type": "passwords.edit",
                                "payload": { "id": id },
                            })
                            .to_string(),
                        ));
                    }
                    None => {}
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    let core = core.clone();
    let capture = if profile.private { "false" } else { "true" };
    let script = SCRIPT.replace("CAPTURE_LOGINS", capture);
    AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            let wide = script.encode_utf16().chain([0]).collect::<Vec<_>>();
            core.AddScriptToExecuteOnDocumentCreated(PCWSTR(wide.as_ptr()), &handler)?;
            Ok(())
        }),
        Box::new(|result, _| result),
    )
    .map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x80004005_u32 as i32),
            error.to_string(),
        )
    })?;
    Ok(TabAutofill { edit, document })
}

impl TabView {
    /// Normalize a login URL to the exact origin used by autofill.
    pub fn login_origin(source: &str) -> Option<String> {
        login_origin(source)
    }

    /// Changes when the top-level document is replaced, including reloads.
    pub fn password_document_epoch(&self) -> u64 {
        self.autofill.document.get()
    }

    /// Fill only the top-frame login form at the requested origin.
    pub fn fill_login(
        &self,
        expected_origin: &str,
        username: &str,
        password: &SecretString,
    ) -> Result<()> {
        if login_origin(expected_origin).as_deref() != Some(expected_origin) {
            return Err(engine_error("Invalid login origin."));
        }
        let script = fill_script(expected_origin, username, password)?;
        self.run_password_script(&script)
    }

    /// v0.2.2 CONTRACT: fill the new-password fields of the top-frame signup
    /// or change-password form at `expected_origin` with `password`.
    /// Skips fields that already hold text typed by the user (fields this
    /// function filled earlier may be replaced, which makes a retry work),
    /// never touches `current-password` fields, and reports the outcome
    /// asynchronously as `TabEvent::SignupFillResult`.
    pub fn fill_new_password(&self, expected_origin: &str, password: &SecretString) -> Result<()> {
        let _ = (expected_origin, password);
        Err(engine_error("Signup password fill is not implemented yet."))
    }

    /// Consume a password submitted by the internal passwords document.
    pub fn take_password_edit(&self, request: &str) -> Option<SecretString> {
        let mut edit = self.autofill.edit.borrow_mut();
        if edit.as_ref().is_some_and(|edit| edit.request == request) {
            edit.take().map(|edit| edit.password)
        } else {
            None
        }
    }

    /// Reply only in the passwords document that requested this secret.
    pub fn reveal_password(&self, request: &str, document: &str, password: &str) -> Result<()> {
        let mut script = Zeroizing::new(
            b"(() => { if (window.top !== window || location.origin !== 'https://manul.localhost' || location.pathname !== '/passwords' || typeof documentId === 'undefined' || documentId !== ".to_vec(),
        );
        serde_json::to_writer(&mut *script, document).map_err(engine_error)?;
        script.extend_from_slice(b") return; window.manulPasswordReply?.(...");
        serde_json::to_writer(&mut *script, &(request, password)).map_err(engine_error)?;
        script.extend_from_slice(b"); })()");
        self.run_password_script(&script)
    }

    fn run_password_script(&self, bytes: &[u8]) -> Result<()> {
        let text = std::str::from_utf8(bytes).map_err(engine_error)?;
        let wide = Zeroizing::new(text.encode_utf16().chain([0]).collect::<Vec<_>>());
        unsafe { self.core.ExecuteScript(PCWSTR(wide.as_ptr()), None) }.map_err(engine_error)
    }
}

fn fill_script(
    origin: &str,
    username: &str,
    password: &SecretString,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut script =
        Zeroizing::new(b"(() => { if (window.top !== window || location.origin !== ".to_vec());
    serde_json::to_writer(&mut *script, origin).map_err(engine_error)?;
    script.extend_from_slice(b") return; window.__manulFillLogin?.(...");
    serde_json::to_writer(&mut *script, &(username, password.expose())).map_err(engine_error)?;
    script.extend_from_slice(b"); })()");
    Ok(script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_keep_exact_scheme_host_and_port() {
        for (input, expected) in [
            ("HTTPS://Example.COM:443/path", Some("https://example.com")),
            (
                "https://a.example.com:8443/login",
                Some("https://a.example.com:8443"),
            ),
            ("http://localhost:3000", Some("http://localhost:3000")),
            ("http://[0:0:0:0:0:0:0:1]:80", Some("http://[::1]")),
            ("http://example.com", None),
            ("https://manul.localhost:443/passwords", None),
            ("https://example.com:bogus/login", None),
            ("manul://passwords", None),
        ] {
            assert_eq!(login_origin(input).as_deref(), expected);
        }
    }

    #[test]
    fn fill_guards_origin_and_top_frame_and_encodes_values() {
        let password = SecretString::new("\"\\\n".into());
        let script = fill_script("https://example.com", "user", &password).unwrap();
        let script = std::str::from_utf8(&script).unwrap();
        let payload = script.strip_prefix(
            r#"(() => { if (window.top !== window || location.origin !== "https://example.com") return; window.__manulFillLogin?.(..."#,
        ).unwrap().strip_suffix("); })()").unwrap();
        let (user, secret): (&str, String) = serde_json::from_str(payload).unwrap();
        assert_eq!(user, "user");
        assert_eq!(SecretString::new(secret).expose(), password.expose());
    }

    #[test]
    fn login_wire_strings_round_trip() {
        let source = "https://example.com/login";
        assert!(matches!(
            parse_message(false, source, r#"manul|login|["user","pw"]"#),
            Some(PasswordMessage::Login(TabEvent::LoginSubmitted { origin, username, password }))
                if origin == "https://example.com" && username == "user" && password.expose() == "pw"
        ));
        for private in [true, false] {
            assert!(matches!(
                parse_message(private, source, "manul|login|null"),
                Some(PasswordMessage::Login(TabEvent::LoginFormSeen { origin }))
                    if origin == "https://example.com"
            ));
        }
        assert!(parse_message(true, source, r#"manul|login|["user","pw"]"#).is_none());
    }

    #[test]
    fn password_edit_wire_string_requires_the_passwords_page() {
        let message = r#"manul|password-edit|[1,"req","pw"]"#;
        let source = "https://manul.localhost/passwords";
        assert!(matches!(
            parse_message(false, source, message),
            Some(PasswordMessage::Edit { id: 1, edit })
                if edit.request == "req" && edit.password.expose() == "pw"
        ));
        assert!(parse_message(true, source, message).is_none());
        assert!(parse_message(false, "https://manul.localhost/history", message).is_none());
        assert!(parse_message(false, "https://example.com/passwords", message).is_none());
        assert!(parse_message(false, source, "manul|login|null").is_none());
    }

    #[test]
    fn malformed_oversized_and_unrelated_messages_are_rejected() {
        let source = "https://example.com/login";
        for message in [
            r#"["manul|login",["user","pw"]]"#,
            r#"manul|other|["user","pw"]"#,
            r#"manul|login|["user"]"#,
            r#"manul|login|["user","pw"] trailing"#,
            r#"manul|login|["user",""]"#,
        ] {
            assert!(parse_message(false, source, message).is_none());
        }
        let big = "x".repeat(MAX_MESSAGE_BYTES);
        assert!(
            parse_message(false, source, &format!(r#"manul|login|["user","{big}"]"#)).is_none()
        );
        let source = "https://manul.localhost/passwords";
        assert!(parse_message(false, source, r#"manul|password-edit|[1,"req"]"#).is_none());
        assert!(
            parse_message(
                false,
                source,
                &format!(r#"manul|password-edit|[1,"req","{big}"]"#)
            )
            .is_none()
        );
    }

    /// The pure signup classifier in scripts/autofill.js (between the PURE
    /// markers) has a node suite (autofill.test.cjs). It runs here when
    /// node is on PATH and skips when it is not, mirroring reader.rs.
    #[test]
    fn node_autofill_signup_suite_passes_when_node_is_available() {
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/autofill.test.cjs");
        match std::process::Command::new("node").arg(&script).output() {
            Ok(output) => assert!(
                output.status.success(),
                "node autofill signup suite failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not run node for the autofill signup suite: {error}"),
        }
    }

    #[test]
    fn password_scripts_post_strings() {
        assert!(!SCRIPT.contains("postMessage(["));
        assert!(!include_str!("../pages/passwords.js").contains("postMessage(["));
    }
}
