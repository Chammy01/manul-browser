//! v0.2.0 Reader view: eligibility, the `manul://reader` URL shape, the
//! per-tab image policy, and HTML capture from the source page.
//!
//! Extraction never runs in the source page's context: the engine reads the
//! current document HTML as plain data here, and the reader page parses it
//! inertly with `DOMParser` under the internal origin.
//!
//! Vendored Readability: Mozilla's Readability.js v0.6.0 (tag `0.6.0`,
//! commit `b81a8d97bfd5c6cc6dc2ba7c88eca9e696e62354`), Apache-2.0, kept
//! unmodified at `pages/vendor/readability.js`. Its SHA-256 is pinned in
//! the tests below; see `docs/reader-mode.md` for the update procedure.

use webview2_com::ExecuteScriptCompletedHandler;
use windows::core::{HSTRING, PWSTR};

use crate::{
    QUERY_ESCAPE, Result, TabView, engine_error, internal_url, is_internal_url, take_pwstr,
};
use percent_encoding::{percent_decode_str, utf8_percent_encode};

/// Source HTML larger than this (in bytes) is rejected, never truncated.
pub const MAX_READER_HTML_BYTES: usize = 2 * 1024 * 1024;
/// Cap on the JSON returned by `ExecuteScript` (escaping can expand the
/// HTML); anything past this is treated as too large, not parsed.
const MAX_CAPTURE_JSON_BYTES: usize = 8 * 1024 * 1024;
/// Returned by the capture script when the HTML alone busts the cap. The
/// leading control character cannot appear in serialized HTML.
const TOO_LARGE_SENTINEL: &str = "\u{1}manul-reader-too-large";

/// Mozilla Readability.js v0.6.0, vendored unmodified (see module doc).
pub(crate) const READABILITY_JS: &[u8] = include_bytes!("../pages/vendor/readability.js");

/// The result of one capture attempt from a source page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderCapture {
    Html(String),
    TooLarge,
    Unavailable,
}

/// Whether `url` is the reader page itself (internal origin, path `/reader`).
/// The source URL rides along as the `src` query parameter.
pub fn is_reader_url(url: &str) -> bool {
    is_internal_url(url)
        && url[crate::INTERNAL_ORIGIN.len()..]
            .split(['?', '#'])
            .next()
            .is_some_and(|path| path == "/reader")
}

/// Reader view is offered only for real http(s) pages: never for internal
/// pages (which includes an already-open reader tab) and never for other
/// schemes.
pub fn can_use_reader(url: &str) -> bool {
    if is_internal_url(url) || url.len() > 8192 {
        return false;
    }
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.get(..7) == Some("http://") {
        &url[7..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty()
        && !authority.contains('\\')
        && !authority
            .rsplit('@')
            .next()
            .is_none_or(|host| host.is_empty())
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The internal URL a source page is read through.
pub fn reader_url_for(source: &str) -> String {
    format!(
        "{}?src={}",
        internal_url("reader"),
        utf8_percent_encode(source, QUERY_ESCAPE)
    )
}

/// The source URL carried by a reader URL, if it is still an eligible
/// http(s) page. Anything else (missing, undecodable, non-http) is `None`.
pub fn reader_source_url(url: &str) -> Option<String> {
    if !is_reader_url(url) {
        return None;
    }
    let query = url.split_once('?')?.1.split('#').next()?;
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("src=") {
            let decoded = percent_decode_str(value).decode_utf8().ok()?.into_owned();
            return can_use_reader(&decoded).then_some(decoded);
        }
    }
    None
}

pub(crate) const DEFAULT_CSP: &str = concat!(
    "default-src 'none'; script-src 'self'; style-src 'self'; ",
    "style-src-attr 'unsafe-inline'; font-src 'self'; img-src 'self' data:; ",
    "frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
);

/// CSP for the reader page. Images stay blocked (the default internal
/// policy) until Rust records the per-tab opt-in for this tab only; the
/// relaxed policy still allows only https images.
pub fn reader_csp(images_allowed: bool) -> &'static str {
    if images_allowed {
        concat!(
            "default-src 'none'; script-src 'self'; style-src 'self'; ",
            "style-src-attr 'unsafe-inline'; font-src 'self'; ",
            "img-src 'self' data: https:; ",
            "frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
        )
    } else {
        DEFAULT_CSP
    }
}

/// The CSP for one internal response path. Only `/reader` can ever relax,
/// and only from the tab's own flag (decided in Rust, never page input).
pub(crate) fn csp_for_path(path: &str, images_allowed: bool) -> &'static str {
    if path == "/reader" {
        reader_csp(images_allowed)
    } else {
        DEFAULT_CSP
    }
}

fn capture_script(expected: &str) -> Result<String> {
    let page = serde_json::to_string(expected).map_err(engine_error)?;
    let sentinel = serde_json::to_string(TOO_LARGE_SENTINEL).map_err(engine_error)?;
    Ok(format!(
        "(() => {{ if (self !== top || location.href !== {page}) return ''; \
         const html = document.documentElement ? document.documentElement.outerHTML : ''; \
         if (html.length > {cap}) return {sentinel}; return html; }})()",
        cap = MAX_READER_HTML_BYTES,
    ))
}

fn parse_capture_json(json: &str) -> ReaderCapture {
    if json.len() > MAX_CAPTURE_JSON_BYTES {
        return ReaderCapture::TooLarge;
    }
    let Ok(html) = serde_json::from_str::<String>(json) else {
        return ReaderCapture::Unavailable;
    };
    if html == TOO_LARGE_SENTINEL || html.len() > MAX_READER_HTML_BYTES {
        return ReaderCapture::TooLarge;
    }
    if html.is_empty() {
        ReaderCapture::Unavailable
    } else {
        ReaderCapture::Html(html)
    }
}

impl TabView {
    /// Read the top document's HTML as plain data for Reader view. The
    /// script re-checks the exact URL and top frame, so a stale reply from
    /// a previous navigation reads as empty and is dropped. The HTML is
    /// never executed: it is handed to the reader page to parse inertly.
    pub fn capture_reader_html(
        &self,
        expected: &str,
        done: impl FnOnce(ReaderCapture) + 'static,
    ) -> Result<()> {
        if !can_use_reader(expected) {
            done(ReaderCapture::Unavailable);
            return Ok(());
        }
        let mut source = PWSTR::null();
        unsafe { self.core.Source(&mut source) }.map_err(engine_error)?;
        if take_pwstr(source) != expected {
            done(ReaderCapture::Unavailable);
            return Ok(());
        }
        let script = HSTRING::from(capture_script(expected)?);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            done(if result.is_ok() {
                parse_capture_json(&json)
            } else {
                ReaderCapture::Unavailable
            });
            Ok(())
        }));
        unsafe { self.core.ExecuteScript(&script, &handler) }.map_err(engine_error)
    }

    /// Record this tab's reader image opt-in (see `reader_csp`). The flag
    /// lives with the tab's protocol handler, is cleared by navigation away
    /// from the reader, and is never taken from page input.
    pub fn set_reader_images_allowed(&self, allowed: bool) {
        self.internal.set_reader_images_allowed(allowed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_is_http_only_and_never_internal() {
        for url in [
            "https://example.com/article",
            "http://example.com/a?b=1#c",
            "https://sub.example.co.uk:8443/x",
        ] {
            assert!(can_use_reader(url), "{url}");
        }
        for url in [
            "https://manul.localhost/reader?src=https%3A%2F%2Fexample.com%2F",
            "https://manul.localhost/history",
            "HTTPS://MANUL.localhost/settings",
            "about:blank",
            "file:///C:/page.html",
            "ftp://example.com/x",
            "javascript:alert(1)",
            "data:text/html,hi",
            "https://",
            "https:///path",
            "https://exa mple.com/",
            "",
            "example.com/page",
        ] {
            assert!(!can_use_reader(url), "{url}");
        }
    }

    #[test]
    fn reader_urls_round_trip_the_source() {
        let source = "https://example.com/a%20b?x=1&y=%C3%A4#frag";
        let url = reader_url_for(source);
        assert!(is_reader_url(&url));
        assert_eq!(reader_source_url(&url).as_deref(), Some(source));
        // The address-bar / internal checks see a plain internal page.
        assert!(is_internal_url(&url));
        for bad in [
            "https://manul.localhost/reader",
            "https://manul.localhost/reader?other=https%3A%2F%2Fexample.com%2F",
            "https://manul.localhost/reader?src=javascript%3Aalert(1)",
            "https://manul.localhost/reader?src=https%3A%2F%2Fmanul.localhost%2Fhistory",
            "https://manul.localhost/reader?src=%FF",
            "https://manul.localhost/readerx?src=https%3A%2F%2Fexample.com%2F",
            "https://example.com/reader?src=https%3A%2F%2Fexample.com%2F",
        ] {
            assert_eq!(reader_source_url(bad), None, "{bad}");
        }
        assert!(!is_reader_url("https://manul.localhost/readers"));
        assert!(!is_reader_url("https://example.com/reader"));
    }

    #[test]
    fn csp_relaxes_only_for_the_reader_with_the_flag() {
        assert_eq!(csp_for_path("/reader", false), DEFAULT_CSP);
        let allowed = csp_for_path("/reader", true);
        assert!(allowed.contains("img-src 'self' data: https:"));
        assert!(allowed.contains("frame-ancestors 'none'"));
        for path in ["/settings", "/passwords", "/history", "/readability.js", ""] {
            assert_eq!(csp_for_path(path, true), DEFAULT_CSP, "{path}");
            assert_eq!(csp_for_path(path, false), DEFAULT_CSP, "{path}");
        }
        assert!(!reader_csp(false).contains("https:;"));
    }

    #[test]
    fn capture_script_guards_the_exact_page_and_caps_in_js() {
        let script = capture_script("https://example.com/a\"b").unwrap();
        assert!(script.contains("self !== top"));
        assert!(script.contains("location.href !== \"https://example.com/a\\\"b\""));
        assert!(script.contains(&MAX_READER_HTML_BYTES.to_string()));
        assert!(script.contains("outerHTML"));
    }

    #[test]
    fn capture_replies_are_capped_and_typed() {
        assert_eq!(
            parse_capture_json("\"<html>ok</html>\""),
            ReaderCapture::Html("<html>ok</html>".into())
        );
        let sentinel = serde_json::to_string(TOO_LARGE_SENTINEL).unwrap();
        assert_eq!(parse_capture_json(&sentinel), ReaderCapture::TooLarge);
        let oversized = serde_json::to_string(&"x".repeat(MAX_READER_HTML_BYTES + 1)).unwrap();
        assert_eq!(parse_capture_json(&oversized), ReaderCapture::TooLarge);
        let huge_json = format!("\"{}\"", "x".repeat(MAX_CAPTURE_JSON_BYTES + 1));
        assert_eq!(parse_capture_json(&huge_json), ReaderCapture::TooLarge);
        for bad in ["\"\"", "null", "42", "{oops", ""] {
            assert_eq!(parse_capture_json(bad), ReaderCapture::Unavailable, "{bad}");
        }
    }

    /// Minimal SHA-256 (FIPS 180-4) for the vendoring pin only.
    fn sha256(data: &[u8]) -> [u8; 32] {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let bit_len = (data.len() as u64).wrapping_mul(8);
        let mut msg = data.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());
        for chunk in msg.as_chunks::<64>().0 {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([
                    chunk[i * 4],
                    chunk[i * 4 + 1],
                    chunk[i * 4 + 2],
                    chunk[i * 4 + 3],
                ]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
                (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ (!e & g);
                let t1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            h[0] = h[0].wrapping_add(a);
            h[1] = h[1].wrapping_add(b);
            h[2] = h[2].wrapping_add(c);
            h[3] = h[3].wrapping_add(d);
            h[4] = h[4].wrapping_add(e);
            h[5] = h[5].wrapping_add(f);
            h[6] = h[6].wrapping_add(g);
            h[7] = h[7].wrapping_add(hh);
        }
        let mut out = [0u8; 32];
        for (i, word) in h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The sanitizer in pages/reader.js has a node suite (reader.test.cjs)
    /// with a shim DOM. It runs here when node is on PATH and skips when it
    /// is not, so the cargo gate never depends on a JS runtime.
    #[test]
    fn node_sanitizer_suite_passes_when_node_is_available() {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("pages/reader.test.cjs");
        match std::process::Command::new("node").arg(&script).output() {
            Ok(output) => assert!(
                output.status.success(),
                "node sanitizer suite failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not run node for the sanitizer suite: {error}"),
        }
    }

    #[test]
    fn vendored_readability_matches_the_pinned_sha256() {
        // The test-local SHA-256 against the FIPS "abc" vector first.
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Mozilla Readability.js v0.6.0 (tag commit
        // b81a8d97bfd5c6cc6dc2ba7c88eca9e696e62354), Apache-2.0, vendored
        // unmodified at pages/vendor/readability.js. Update procedure:
        // docs/reader-mode.md.
        assert_eq!(
            hex(&sha256(READABILITY_JS)),
            "34dcab3d0832d0019f02990eed6b6124e029e8c32b9f0c6f2550544ff8dff174"
        );
    }
}
