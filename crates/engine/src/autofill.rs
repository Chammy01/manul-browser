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

use crate::{
    Result, SecretString, SignupConstraints, SignupFillStatus, TabEvent, TabProfile, TabView,
    engine_error,
};

const SCRIPT: &str = include_str!("../scripts/autofill.js");
const MAX_MESSAGE_BYTES: usize = 32 * 1024;

enum PasswordMessage {
    Event(TabEvent),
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

/// Integer JSON numbers only: floats (including `1.0`) and negatives are
/// wrong types for the signup wire fields, even when they look integral.
fn strict_unsigned(value: &serde_json::Value) -> Option<u64> {
    let number = value.as_number()?;
    if number.is_f64() {
        return None;
    }
    number.as_u64()
}

/// A signup `min`/`max` field: JSON `null`, or an integer in 1..=1024.
/// Outer `None` rejects; inner `None` is a JSON null length.
fn signup_length(value: &serde_json::Value) -> Option<Option<u32>> {
    match value {
        serde_json::Value::Null => Some(None),
        serde_json::Value::Number(_) => {
            let length = u32::try_from(strict_unsigned(value)?).ok()?;
            (1..=1024).contains(&length).then_some(Some(length))
        }
        _ => None,
    }
}

/// Cheap pre-filter on the raw UTF-16 message: only `manul|...` messages
/// are copied into a Rust string (all autofill wire formats use it).
fn has_manul_prefix(wide: &[u16]) -> bool {
    let prefix: [u16; 6] = [
        u16::from(b'm'),
        u16::from(b'a'),
        u16::from(b'n'),
        u16::from(b'u'),
        u16::from(b'l'),
        u16::from(b'|'),
    ];
    wide.starts_with(&prefix)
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
    // Signup suggestions are allowed in private tabs too (only saving a
    // captured login stays gated), so these branches ignore `private`.
    if let Some(payload) = message.strip_prefix("manul|signup-result|") {
        let origin = login_origin(source)?;
        let value = serde_json::from_str::<serde_json::Value>(payload).ok()?;
        let object = value.as_object()?;
        if object.len() != 1 {
            return None;
        }
        let status = match object.get("s")?.as_str()? {
            "filled" => SignupFillStatus::Filled,
            "invalid" => SignupFillStatus::Invalid,
            "nofield" => SignupFillStatus::NoField,
            _ => return None,
        };
        return Some(PasswordMessage::Event(TabEvent::SignupFillResult {
            origin,
            status,
        }));
    }
    if let Some(payload) = message.strip_prefix("manul|signup|") {
        let origin = login_origin(source)?;
        let value = serde_json::from_str::<serde_json::Value>(payload).ok()?;
        let object = value.as_object()?;
        if object.len() != 3 {
            return None;
        }
        let fields = u8::try_from(strict_unsigned(object.get("f")?)?).ok()?;
        if !(1..=4).contains(&fields) {
            return None;
        }
        let min_length = signup_length(object.get("min")?)?;
        let max_length = signup_length(object.get("max")?)?;
        if let (Some(min), Some(max)) = (min_length, max_length)
            && min > max
        {
            return None;
        }
        return Some(PasswordMessage::Event(TabEvent::SignupFormSeen {
            origin,
            constraints: SignupConstraints {
                fields,
                min_length,
                max_length,
            },
        }));
    }
    let payload = message.strip_prefix("manul|login|")?;
    let origin = login_origin(source)?;
    if payload == "null" {
        return Some(PasswordMessage::Event(TabEvent::LoginFormSeen { origin }));
    }
    if private {
        return None;
    }
    // Parse directly into two fields and wrap the password before dispatch.
    let (username, password): (String, String) = serde_json::from_str(payload).ok()?;
    let password = SecretString::new(password);
    (!password.expose().is_empty()).then_some(PasswordMessage::Event(TabEvent::LoginSubmitted {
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
                    if wide.len() > MAX_MESSAGE_BYTES || !has_manul_prefix(wide) {
                        return None;
                    }
                    let text = Zeroizing::new(String::from_utf16_lossy(wide));
                    parse_message(profile.private, &source, &text)
                })
                .flatten();
                match message {
                    Some(PasswordMessage::Event(event)) => emit(event),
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
        if !is_exact_login_origin(expected_origin) {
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
        if !is_exact_login_origin(expected_origin) {
            return Err(engine_error("Invalid signup origin."));
        }
        let script = fill_new_password_script(expected_origin, password)?;
        self.run_password_script(&script)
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

/// The origin a fill may target: it must already be the exact normalized
/// origin `login_origin` produces (the same round-trip gate as `fill_login`).
fn is_exact_login_origin(expected_origin: &str) -> bool {
    login_origin(expected_origin).as_deref() == Some(expected_origin)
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

fn fill_new_password_script(origin: &str, password: &SecretString) -> Result<Zeroizing<Vec<u8>>> {
    let mut script =
        Zeroizing::new(b"(() => { if (window.top !== window || location.origin !== ".to_vec());
    serde_json::to_writer(&mut *script, origin).map_err(engine_error)?;
    script.extend_from_slice(b") return; window.__manulFillNewPassword?.(");
    serde_json::to_writer(&mut *script, password.expose()).map_err(engine_error)?;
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
    fn fill_new_password_script_encodes_every_secret_safely() {
        let secrets = [
            "\"\\\n",
            "</script><script>alert(1)</script>",
            "// \u{2028}\u{2029} separators",
            "pässwörd-\u{1f511}",
            "control\u{1}\u{1f}\tinside",
            "it's a \"test\" \\ slash/",
        ];
        for secret in secrets {
            let password = SecretString::new(secret.to_owned());
            let script = fill_new_password_script("https://example.com", &password).unwrap();
            let script = std::str::from_utf8(&script).unwrap();
            let payload = script
                .strip_prefix(
                    r#"(() => { if (window.top !== window || location.origin !== "https://example.com") return; window.__manulFillNewPassword?.("#,
                )
                .unwrap()
                .strip_suffix("); })()")
                .unwrap();
            let parsed: String = serde_json::from_str(payload).unwrap();
            assert_eq!(parsed, secret, "secret {secret:?} did not round-trip");
        }
    }

    #[test]
    fn fill_new_password_script_keeps_a_hostile_origin_inside_its_string() {
        let hostile = "https://example.com\");alert(1);//";
        let password = SecretString::new("pw".into());
        let script = fill_new_password_script(hostile, &password).unwrap();
        let script = std::str::from_utf8(&script).unwrap();
        let rest = script
            .strip_prefix("(() => { if (window.top !== window || location.origin !== ")
            .unwrap();
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let origin: String = stream.next().unwrap().unwrap();
        assert_eq!(origin, hostile);
        let tail = &rest[stream.byte_offset()..];
        assert!(tail.starts_with(r#") return; window.__manulFillNewPassword?.("pw"); })()"#));
    }

    #[test]
    fn fill_origins_must_round_trip_exactly() {
        for accepted in [
            "https://example.com",
            "https://a.example.com:8443",
            "http://localhost:3000",
        ] {
            assert!(is_exact_login_origin(accepted), "{accepted}");
        }
        for rejected in [
            "https://example.com:443",
            "HTTPS://EXAMPLE.COM",
            "https://example.com/path",
            "https://example.com\n",
            "https://example.com\");alert(1);//",
            "javascript:alert(1)",
            "http://example.com",
            "https://manul.localhost",
            "",
        ] {
            assert!(!is_exact_login_origin(rejected), "{rejected:?}");
        }
    }

    #[test]
    fn signup_fill_page_script_reports_and_never_stores_the_secret() {
        assert!(SCRIPT.contains("Object.defineProperty(window, '__manulFillNewPassword'"));
        assert!(SCRIPT.contains("manul|signup-result|"));
        assert!(SCRIPT.contains("manul|signup|"));
        assert!(SCRIPT.contains("checkValidity()"));
        // Retries replace only fields the script filled itself.
        assert!(SCRIPT.contains("filledByUs"));
        assert!(SCRIPT.contains("WeakSet"));
        // The secret is never written to an attribute or a page global.
        assert!(!SCRIPT.contains("setAttribute"));
        // The pure classifier block stays DOM-free (node suite checks this
        // too, from the same sliced block).
        let start = SCRIPT.find("/* PURE-START */").unwrap();
        let end = SCRIPT.find("/* PURE-END */").unwrap();
        let pure = &SCRIPT[start..end];
        assert!(!pure.contains("document"));
        assert!(!pure.contains("window"));
        assert!(!pure.contains("location"));
    }

    #[test]
    fn login_wire_strings_round_trip() {
        let source = "https://example.com/login";
        assert!(matches!(
            parse_message(false, source, r#"manul|login|["user","pw"]"#),
            Some(PasswordMessage::Event(TabEvent::LoginSubmitted { origin, username, password }))
                if origin == "https://example.com" && username == "user" && password.expose() == "pw"
        ));
        for private in [true, false] {
            assert!(matches!(
                parse_message(private, source, "manul|login|null"),
                Some(PasswordMessage::Event(TabEvent::LoginFormSeen { origin }))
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

    #[test]
    fn signup_wire_strings_round_trip_including_private_tabs() {
        let source = "https://example.com/signup";
        for private in [true, false] {
            assert!(matches!(
                parse_message(
                    private,
                    source,
                    r#"manul|signup|{"f":2,"min":8,"max":64}"#
                ),
                Some(PasswordMessage::Event(TabEvent::SignupFormSeen { origin, constraints }))
                    if origin == "https://example.com"
                        && constraints == SignupConstraints {
                            fields: 2,
                            min_length: Some(8),
                            max_length: Some(64),
                        }
            ));
            assert!(matches!(
                parse_message(
                    private,
                    source,
                    r#"manul|signup|{"f":1,"min":null,"max":null}"#
                ),
                Some(PasswordMessage::Event(TabEvent::SignupFormSeen { constraints, .. }))
                    if constraints.fields == 1
                        && constraints.min_length.is_none()
                        && constraints.max_length.is_none()
            ));
            for (wire, status) in [
                ("filled", SignupFillStatus::Filled),
                ("invalid", SignupFillStatus::Invalid),
                ("nofield", SignupFillStatus::NoField),
            ] {
                assert!(matches!(
                    parse_message(
                        private,
                        source,
                        &format!(r#"manul|signup-result|{{"s":"{wire}"}}"#)
                    ),
                    Some(PasswordMessage::Event(TabEvent::SignupFillResult { origin, status: got }))
                        if origin == "https://example.com" && got == status
                ));
            }
        }
        // Boundary lengths are accepted.
        for payload in [
            r#"manul|signup|{"f":4,"min":1,"max":1024}"#,
            r#"manul|signup|{"f":1,"min":1024,"max":null}"#,
            r#"manul|signup|{"f":1,"min":null,"max":1}"#,
        ] {
            assert!(parse_message(false, source, payload).is_some(), "{payload}");
        }
    }

    #[test]
    fn signup_wire_strings_reject_every_malformed_shape() {
        let source = "https://example.com/signup";
        for message in [
            // Unknown or missing keys.
            r#"manul|signup|{"f":1,"min":null,"max":null,"x":1}"#,
            r#"manul|signup|{"f":1,"min":null}"#,
            r#"manul|signup|{"min":null,"max":null}"#,
            r#"manul|signup|{"f":1,"min":null,"maximum":null}"#,
            r#"manul|signup-result|{"s":"filled","x":1}"#,
            r#"manul|signup-result|{}"#,
            // Wrong JSON types (floats and negatives are not integers here).
            r#"manul|signup|{"f":"1","min":null,"max":null}"#,
            r#"manul|signup|{"f":1.0,"min":null,"max":null}"#,
            r#"manul|signup|{"f":1.5,"min":null,"max":null}"#,
            r#"manul|signup|{"f":-1,"min":null,"max":null}"#,
            r#"manul|signup|{"f":true,"min":null,"max":null}"#,
            r#"manul|signup|{"f":1,"min":"8","max":null}"#,
            r#"manul|signup|{"f":1,"min":8.0,"max":null}"#,
            r#"manul|signup|{"f":1,"min":null,"max":false}"#,
            r#"manul|signup|[1,null,null]"#,
            r#"manul|signup|null"#,
            r#"manul|signup-result|"filled""#,
            r#"manul|signup-result|{"s":1}"#,
            r#"manul|signup-result|{"s":null}"#,
            // Range violations.
            r#"manul|signup|{"f":0,"min":null,"max":null}"#,
            r#"manul|signup|{"f":5,"min":null,"max":null}"#,
            r#"manul|signup|{"f":1,"min":0,"max":null}"#,
            r#"manul|signup|{"f":1,"min":null,"max":0}"#,
            r#"manul|signup|{"f":1,"min":1025,"max":null}"#,
            r#"manul|signup|{"f":1,"min":null,"max":2000}"#,
            r#"manul|signup|{"f":1,"min":-8,"max":null}"#,
            r#"manul|signup|{"f":1,"min":64,"max":8}"#,
            // Trailing garbage and truncated JSON.
            r#"manul|signup|{"f":1,"min":null,"max":null}xyz"#,
            r#"manul|signup|{"f":1,"min":null"#,
            // Bad status strings.
            r#"manul|signup-result|{"s":"ok"}"#,
            r#"manul|signup-result|{"s":"Filled"}"#,
            r#"manul|signup-result|{"s":""}"#,
            // Lookalike prefixes must not be accepted as signup messages.
            r#"manul|signupresult|{"s":"filled"}"#,
            r#"manul|signups|{"f":1,"min":null,"max":null}"#,
        ] {
            assert!(parse_message(false, source, message).is_none(), "{message}");
            assert!(
                parse_message(true, source, message).is_none(),
                "private: {message}"
            );
        }
    }

    #[test]
    fn signup_wire_strings_require_an_http_origin_and_fit_the_cap() {
        for source in [
            "http://example.com/signup",
            "https://manul.localhost/signup",
            "manul://signup",
            "not a url",
        ] {
            for message in [
                r#"manul|signup|{"f":1,"min":null,"max":null}"#,
                r#"manul|signup-result|{"s":"filled"}"#,
            ] {
                assert!(
                    parse_message(false, source, message).is_none(),
                    "{source} {message}"
                );
            }
        }
        // Localhost http is a valid login origin and is accepted.
        assert!(
            parse_message(
                false,
                "http://localhost:3000/signup",
                r#"manul|signup|{"f":1,"min":null,"max":null}"#
            )
            .is_some()
        );
        let oversized = format!(
            "manul|signup|{:<width$}",
            r#"{"f":1,"min":null,"max":null}"#,
            width = MAX_MESSAGE_BYTES + 1
        );
        assert!(oversized.len() > MAX_MESSAGE_BYTES);
        assert!(parse_message(false, "https://example.com/signup", &oversized).is_none());
        let oversized_result = format!(
            "manul|signup-result|{:<width$}",
            r#"{"s":"filled"}"#,
            width = MAX_MESSAGE_BYTES + 1
        );
        assert!(parse_message(false, "https://example.com/signup", &oversized_result).is_none());
    }

    #[test]
    fn manul_prefix_sniffing_matches_only_autofill_wire_prefixes() {
        let wide = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        for accepted in [
            "manul|login|null",
            "manul|signup|{}",
            "manul|signup-result|{}",
            "manul|password-edit|[1,\"r\",\"p\"]",
        ] {
            assert!(has_manul_prefix(&wide(accepted)), "{accepted}");
        }
        for rejected in [
            "",
            "m",
            "manul",
            "manu|login|",
            "xmanul|login|",
            "{\"type\":\"x\"}",
        ] {
            assert!(!has_manul_prefix(&wide(rejected)), "{rejected}");
        }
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
