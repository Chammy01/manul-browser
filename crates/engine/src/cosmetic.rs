use std::{cell::RefCell, rc::Rc};

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    Microsoft::Web::WebView2::Win32::ICoreWebView2, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::core::{HSTRING, PWSTR};

use crate::{ContentHooks, TabEvent, docscript::DocScripts};

const MAX_NAMES: usize = 500;
/// Both cosmetic kinds (`cosmetic-page`, `cosmetic-nodes`) start with this.
const MESSAGE_PREFIX: &str = "manul|cosmetic-";

/// Whether the UTF-16 `units` start with `prefix`, compared without converting
/// the (possibly secret) message to a `String`.
pub(crate) fn starts_with_utf16(units: &[u16], prefix: &str) -> bool {
    let mut units = units.iter();
    prefix
        .encode_utf16()
        .all(|expected| units.next() == Some(&expected))
}

/// Take ownership of a WebView2 string message: the buffer is always freed,
/// but it is copied into a `String` only when it starts with `prefix`.
pub(crate) fn take_message_with_prefix(message: PWSTR, prefix: &str) -> Option<String> {
    // Frees the buffer on every path, including a null message.
    let _guard = CoTaskMemPWSTR::from(message);
    if message.is_null() {
        return None;
    }
    // SAFETY: `message` is a valid NUL-terminated buffer owned by `_guard`.
    let units = unsafe { message.as_wide() };
    starts_with_utf16(units, prefix).then(|| String::from_utf16_lossy(units))
}

// Use a tagged string over the shared WebView2 channel. Each variable field
// is URI-encoded, so delimiters in page URLs or DOM names cannot alter framing.
const BOOTSTRAP: &str = r#"
(() => {
    try {
        if (window !== window.top || !/^https?:$/.test(location.protocol)) return;
        const bridge = window.chrome.webview;
        const token = String(Math.floor(Math.random() * Number.MAX_SAFE_INTEGER));
        const encode = encodeURIComponent;
        const post = bridge.postMessage.bind(bridge);
        let initialized = false;
        let observer;
        let style;
        let timer;
        let queued = [];
        const seen = new Set();
        const send = (kind, payload = '') =>
            post(['manul', kind, token, encode(location.href), payload].join('|'));

        function enqueue(element, subtree) {
            if (element.nodeType === 1 && queued.length < 500)
                queued.push(subtree ? document.createTreeWalker(element, 1) : element);
        }

        function flush() {
            timer = undefined;
            try {
                const names = [];
                function add(prefix, name) {
                    if (!name || name.length > 256 || names.length === 500 ||
                        seen.size === 8192) return;
                    const key = prefix + name;
                    if (seen.has(key)) return;
                    try {
                        names.push(prefix + encode(name));
                        seen.add(key);
                    } catch {}
                }

                let walked = 0;
                while (queued.length && walked++ < 500 && names.length < 500) {
                    const entry = queued[0];
                    const walker = entry instanceof TreeWalker ? entry : null;
                    const element = walker ? walker.currentNode : entry;
                    if (element.isConnected) {
                        add('i', element.id);
                        for (const name of element.classList) {
                            add('c', name);
                            if (names.length === 500) break;
                        }
                    }
                    if (!walker || !walker.nextNode()) queued.shift();
                }
                if (names.length) send('cosmetic-nodes', names.join('|'));
                if (seen.size === 8192) {
                    observer.disconnect();
                    queued = [];
                }
                if (queued.length) debounce();
            } catch {}
        }

        function debounce() {
            if (timer === undefined) timer = setTimeout(flush, 100);
        }

        function appendCss(css) {
            if (!document.documentElement) {
                document.addEventListener('DOMContentLoaded', () => {
                    try { appendCss(css); } catch {}
                }, {once: true});
                return;
            }
            if (!style) {
                style = document.createElement('style');
                style.id = 'manul-cosmetic';
            }
            if (!style.isConnected) (document.head || document.documentElement).append(style);
            style.append(document.createTextNode(css));
        }

        // Called by ExecuteScript in the page's main world. The token prevents
        // a late reply from applying to a replacement document.
        window.__manulApplyCosmetics = (id, page, skipNodes, css) => {
            try {
                if (id !== token || (!page && !initialized)) return false;
                if (css) appendCss(css);
                if (page && !initialized) {
                    initialized = true;
                    if (!skipNodes) {
                        observer = new MutationObserver(records => {
                            try {
                                for (const record of records) {
                                    if (record.type === 'attributes') enqueue(record.target, false);
                                    else for (const node of record.addedNodes) enqueue(node, true);
                                    if (queued.length >= 500) break;
                                }
                                if (queued.length) debounce();
                            } catch {}
                        });
                        observer.observe(document, {
                            subtree: true, childList: true, attributes: true,
                            attributeFilter: ['id', 'class'],
                        });
                        if (document.documentElement) enqueue(document.documentElement, true);
                        debounce();
                    }
                }
                return true;
            } catch { return false; }
        };
        send('cosmetic-page');
    } catch {}
})();
"#;

pub(crate) fn register(
    core: &ICoreWebView2,
    hooks: Rc<ContentHooks>,
    _emit: Rc<dyn Fn(TabEvent)>,
    doc_scripts: Rc<DocScripts>,
) -> windows::core::Result<()> {
    let mut token = 0;
    let document = RefCell::new(None);
    unsafe {
        core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
                if let (Some(sender), Some(args)) = (sender, args) {
                    let mut message = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut message).is_ok() {
                        // Only this module's own messages are copied out of the
                        // WebView2 buffer; password wire strings never are.
                        if let Some(message) = take_message_with_prefix(message, MESSAGE_PREFIX) {
                            let mut source = PWSTR::null();
                            args.Source(&mut source)?;
                            handle_message(
                                &sender,
                                &hooks,
                                &doc_scripts,
                                &document,
                                &take_pwstr(source),
                                &message,
                            );
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }

    let core = core.clone();
    AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(BOOTSTRAP), &handler)
                .map_err(Into::into)
        }),
        Box::new(|result, _| result),
    )
    .map_err(|error| match error {
        webview2_com::Error::WindowsError(error) => error,
        error => windows::core::Error::new(
            windows::core::HRESULT(0x80004005_u32 as i32),
            error.to_string(),
        ),
    })
}

struct CosmeticDocument {
    token: u64,
    generichide: bool,
}

fn handle_message(
    core: &ICoreWebView2,
    hooks: &ContentHooks,
    doc_scripts: &DocScripts,
    document: &RefCell<Option<CosmeticDocument>>,
    source: &str,
    message: &str,
) {
    if message.len() > 1_600_000 {
        return;
    }
    let mut fields = message.split('|');
    let (Some("manul"), Some(kind), Some(token), Some(url)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return;
    };
    let Ok(token) = token.parse::<u64>() else {
        return;
    };
    let Ok(url) = percent_decode_str(url).decode_utf8() else {
        return;
    };
    if url != source || !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let (css, script, page, skip_nodes) = match kind {
        "cosmetic-page" => {
            let data = (hooks.cosmetic_page)(&url);
            document.replace(Some(CosmeticDocument {
                token,
                generichide: data.generichide,
            }));
            (data.css, data.script, true, data.generichide)
        }
        "cosmetic-nodes" => {
            if !document
                .borrow()
                .as_ref()
                .is_some_and(|page| page.token == token && !page.generichide)
            {
                return;
            }
            let mut classes = Vec::new();
            let mut ids = Vec::new();
            for field in fields.take(MAX_NAMES) {
                let list = match field.as_bytes().first() {
                    Some(b'c') => &mut classes,
                    Some(b'i') => &mut ids,
                    _ => continue,
                };
                if field.len() <= 3073
                    && let Ok(name) = percent_decode_str(&field[1..]).decode_utf8()
                    && !name.is_empty()
                {
                    list.push(name.into_owned());
                }
            }
            let css = (hooks.cosmetic_nodes)(&url, &classes, &ids);
            if css.is_empty() {
                return;
            }
            (css, None, false, false)
        }
        _ => return,
    };
    let css = utf8_percent_encode(&css, NON_ALPHANUMERIC);
    let js = format!(
        "try {{ window.__manulApplyCosmetics?.('{token}', {page}, {skip_nodes}, decodeURIComponent('{css}')); }} catch {{}}"
    );
    // ExecuteScript is asynchronous. The token check prevents late replies
    // from affecting a replacement document.
    let _ = unsafe { core.ExecuteScript(&HSTRING::from(js), None) };
    // A document-start script that completed before this document was created
    // already ran these scriptlets; running them again after load would only
    // double-wrap the page's APIs. (One that lost that race has not run in
    // this document, so `covers` is false and the late injection runs.)
    if let Some(script) = script.filter(|_| !doc_scripts.covers(&url)) {
        // A scriptlet parse error must not suppress the style or observer.
        let js = format!(
            "(() => {{ try {{ if (window.__manulApplyCosmetics?.('{token}', false, false, '')) {{\n{script}\n}} }} catch {{}} }})();"
        );
        let _ = unsafe { core.ExecuteScript(&HSTRING::from(js), None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn prefix_matches_only_its_own_kind() {
        assert!(starts_with_utf16(
            &utf16("manul|cosmetic-page|1|x|"),
            MESSAGE_PREFIX
        ));
        assert!(starts_with_utf16(
            &utf16("manul|cosmetic-nodes|1|x|ci"),
            MESSAGE_PREFIX
        ));
        assert!(starts_with_utf16(
            &utf16("manul|media|true|true"),
            "manul|media|"
        ));
    }

    #[test]
    fn password_messages_are_rejected_without_conversion() {
        for secret in [
            "manul|login|token|https%3A%2F%2Fa.test|user|hunter2",
            "manul|password-edit|token|https%3A%2F%2Fa.test|user|hunter2",
        ] {
            let units = utf16(secret);
            assert!(!starts_with_utf16(&units, MESSAGE_PREFIX));
            assert!(!starts_with_utf16(&units, "manul|media|"));
        }
        // Foreign, short and empty messages are rejected too.
        assert!(!starts_with_utf16(&utf16("manul|"), MESSAGE_PREFIX));
        assert!(!starts_with_utf16(&[], MESSAGE_PREFIX));
        assert!(!starts_with_utf16(
            &utf16("Manul|cosmetic-page"),
            MESSAGE_PREFIX
        ));
        assert!(!starts_with_utf16(
            &utf16("\u{1F600}manul|cosmetic-"),
            MESSAGE_PREFIX
        ));
    }

    #[test]
    fn null_message_is_none() {
        assert_eq!(
            take_message_with_prefix(PWSTR::null(), MESSAGE_PREFIX),
            None
        );
    }
}
