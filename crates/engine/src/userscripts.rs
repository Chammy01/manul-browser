//! M5 W2: user scripts and styles.
//!
//! CONTRACT (Lead): register, TabUserScripts, TabView::refresh_user_scripts
//! and parse_user_script are frozen. The public types live in lib.rs.

use std::{cell::RefCell, net::Ipv6Addr, rc::Rc};

use serde_json::{Value, json};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2,
};
use windows::{Win32::Foundation::E_FAIL, core::HSTRING};

use crate::{
    ContentHooks, Result, RunAt, TabView, UserScript, UserScriptError, UserScriptKind,
    UserScriptMeta, engine_error,
};

pub(crate) struct TabUserScripts {
    ids: Rc<RefCell<Vec<String>>>,
    hooks: Rc<ContentHooks>,
}

pub(crate) fn register(
    core: &ICoreWebView2,
    hooks: Rc<ContentHooks>,
) -> windows::core::Result<TabUserScripts> {
    let state = TabUserScripts {
        ids: Rc::default(),
        hooks,
    };
    if let Err(error) = state.install(core) {
        let _ = state.remove(core);
        return Err(error);
    }
    Ok(state)
}

impl TabUserScripts {
    fn install(&self, core: &ICoreWebView2) -> windows::core::Result<()> {
        let mut first_error = None;
        for script in (self.hooks.user_scripts)() {
            // A stale or externally edited database row cannot stop other scripts.
            let Ok(source) = wrapper(&script) else {
                continue;
            };
            let core = core.clone();
            let ids = self.ids.clone();
            let result =
                AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
                    Box::new(move |handler| unsafe {
                        core.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(source), &handler)?;
                        Ok(())
                    }),
                    Box::new(move |result, id| {
                        result?;
                        ids.borrow_mut().push(id);
                        Ok(())
                    }),
                );
            if let Err(error) = result {
                first_error
                    .get_or_insert_with(|| windows::core::Error::new(E_FAIL, error.to_string()));
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn remove(&self, core: &ICoreWebView2) -> windows::core::Result<()> {
        let mut ids = self.ids.borrow_mut();
        while let Some(id) = ids.last() {
            unsafe { core.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id.as_str()))? };
            ids.pop();
        }
        Ok(())
    }
}

impl TabView {
    /// Refresh the registrations for future document loads.
    pub fn refresh_user_scripts(&self) -> Result<()> {
        self.user_scripts.remove(&self.core).map_err(engine_error)?;
        self.user_scripts.install(&self.core).map_err(engine_error)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MatchPattern {
    scheme: &'static str,
    host: String,
    port: Option<u16>,
    path: String,
}

impl MatchPattern {
    fn parse(pattern: &str) -> Option<Self> {
        if pattern == "<all_urls>" {
            return Some(Self {
                scheme: "all",
                host: "*".into(),
                port: None,
                path: "/*".into(),
            });
        }
        if pattern
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '#'))
        {
            return None;
        }
        let (scheme, rest) = pattern.split_once("://")?;
        let scheme = match scheme {
            "http" => "http",
            "https" => "https",
            "file" => "file",
            "*" => "*",
            _ => return None,
        };
        let (authority, path) = rest.split_at(rest.find('/')?);
        let (host, port) = if scheme == "file" {
            if !authority.is_empty() {
                return None;
            }
            (String::new(), None)
        } else {
            parse_authority(authority)?
        };
        Some(Self {
            scheme,
            host,
            port,
            path: path.into(),
        })
    }

    fn compile(self) -> Value {
        json!([self.scheme, self.host, self.port, glob_regex(&self.path)])
    }
}

fn parse_authority(authority: &str) -> Option<(String, Option<u16>)> {
    let (host, port) = if let Some(ip) = authority.strip_prefix('[') {
        let (ip, tail) = ip.split_once(']')?;
        let host = format!("[{}]", ip.parse::<Ipv6Addr>().ok()?);
        let port = if tail.is_empty() {
            "*"
        } else {
            tail.strip_prefix(':')?
        };
        (host, port)
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, "*"));
        let domain = host.strip_prefix("*.").unwrap_or(host);
        if host != "*"
            && !domain
                .strip_suffix('.')
                .unwrap_or(domain)
                .split('.')
                .all(|label| {
                    !label.is_empty()
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                })
        {
            return None;
        }
        (host.to_ascii_lowercase(), port)
    };
    let port = match port {
        "*" => None,
        digits if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) => {
            Some(digits.parse().ok()?)
        }
        _ => return None,
    };
    Some((host, port))
}

fn glob_regex(glob: &str) -> String {
    let mut regex = String::from("^");
    let mut wildcard = false;
    for c in glob.chars() {
        if c == '*' {
            if !wildcard {
                regex.push_str(".*");
            }
        } else {
            if "^$\\".contains(c) || ".+?()[]{}|".contains(c) {
                regex.push('\\');
            }
            regex.push(c);
        }
        wildcard = c == '*';
    }
    regex.push('$');
    regex
}

pub fn parse_user_script(
    kind: UserScriptKind,
    source: &str,
) -> std::result::Result<UserScriptMeta, UserScriptError> {
    let error = |line, message: &str| UserScriptError {
        line,
        message: message.into(),
    };
    let (open, close) = match kind {
        UserScriptKind::Js => ("==UserScript==", "==/UserScript=="),
        UserScriptKind::Css => ("==UserStyle==", "==/UserStyle=="),
    };
    let mut meta = UserScriptMeta {
        run_at: if kind == UserScriptKind::Css {
            RunAt::DocumentStart
        } else {
            RunAt::default()
        },
        ..Default::default()
    };
    let mut start = None;
    let mut css_block = false;
    for (index, raw) in source.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = index + 1;
        let raw = raw.trim();
        let text = match kind {
            UserScriptKind::Js => raw.strip_prefix("//"),
            UserScriptKind::Css => {
                if let Some(text) = raw.strip_prefix("/*") {
                    if let Some(text) = text.strip_suffix("*/") {
                        Some(text)
                    } else {
                        css_block = true;
                        Some(text)
                    }
                } else if css_block {
                    let text = if let Some(text) = raw.strip_suffix("*/") {
                        css_block = false;
                        text
                    } else {
                        raw
                    };
                    Some(text.trim().trim_start_matches('*'))
                } else {
                    None
                }
            }
        };
        let Some(text) = text.map(str::trim) else {
            continue;
        };
        let Some(first) = start else {
            if text == open {
                start = Some(line);
            }
            continue;
        };
        if text == close {
            return if meta.name.is_empty() {
                Err(error(first, "Add an @name to the metadata header."))
            } else {
                Ok(meta)
            };
        }
        let Some(directive) = text.strip_prefix('@') else {
            continue;
        };
        let (key, value) = directive
            .split_once(char::is_whitespace)
            .unwrap_or((directive, ""));
        let value = value.trim();
        match key {
            "name" => {
                if value.is_empty() {
                    return Err(error(line, "@name needs a value."));
                }
                meta.name = value.into();
            }
            "match" | "exclude-match" | "exclude" => {
                if MatchPattern::parse(value).is_none() {
                    return Err(error(
                        line,
                        "Invalid match pattern. Use a scheme, host and path, such as *://example.com/*.",
                    ));
                }
                if key == "match" {
                    meta.matches.push(value.into());
                } else {
                    meta.excludes.push(value.into());
                }
            }
            "include" => {
                if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(error(
                        line,
                        "@include needs a URL glob. Use * as the wildcard.",
                    ));
                }
                meta.includes.push(value.into());
            }
            "run-at" if kind == UserScriptKind::Js => {
                meta.run_at = match value {
                    "document-start" => RunAt::DocumentStart,
                    "document-end" => RunAt::DocumentEnd,
                    "document-idle" => RunAt::DocumentIdle,
                    _ => {
                        return Err(error(
                            line,
                            "Use document-start, document-end or document-idle.",
                        ));
                    }
                };
            }
            _ => {}
        }
    }
    Err(match start {
        Some(line) => error(line, "Close the metadata header."),
        None => error(1, "Add a metadata header."),
    })
}

/// One browser-injected registration per script. Injected scripts are not
/// subject to the page's CSP, so a strict `script-src` cannot block them.
///
/// Layout: `(WRAPPER)(<guard JSON>, function () {\n<user code>\n});`. The guard
/// metadata is a JSON literal that never contains user code, and the user code
/// is only a function body that runs after the match guard passed. A syntax
/// error in it fails this one script's registration at parse time. No `eval`
/// or `Function` is involved. CSS sources stay JSON strings (no code).
fn wrapper(script: &UserScript) -> std::result::Result<String, UserScriptError> {
    let meta = parse_user_script(script.kind, &script.source)?;
    let compile = |patterns: &[String]| -> Vec<Value> {
        patterns
            .iter()
            .filter_map(|pattern| MatchPattern::parse(pattern))
            .map(MatchPattern::compile)
            .collect()
    };
    let css = script.kind == UserScriptKind::Css;
    let mut config = json!({
        "matches": compile(&meta.matches),
        "excludes": compile(&meta.excludes),
        "includes": meta.includes.iter().map(|glob| glob_regex(glob)).collect::<Vec<_>>(),
        "kind": if css { "css" } else { "js" },
        "runAt": match meta.run_at {
            RunAt::DocumentStart => "start",
            RunAt::DocumentEnd => "end",
            RunAt::DocumentIdle => "idle",
        },
    });
    if css {
        config["source"] = json!(script.source);
        Ok(format!("({WRAPPER})({config}, null);"))
    } else {
        // The newline keeps a trailing `//` comment from eating the closing.
        Ok(format!(
            "({WRAPPER})({config}, function () {{\n{}\n}});",
            script.source
        ))
    }
}

const WRAPPER: &str = r#"
(config, main) => {
    if (window !== window.top) return;
    const { protocol, hostname, port, pathname, search, href } = location;
    if (hostname.replace(/\.$/, '') === 'manul.localhost') return;
    const scheme = protocol.slice(0, -1);
    const web = scheme === 'http' || scheme === 'https';
    if (!web && scheme !== 'file') return;
    const effectivePort = port ? Number(port) : scheme === 'https' ? 443 : 80;
    const path = pathname + search;
    const matches = ([ruleScheme, host, rulePort, glob]) =>
        ruleScheme === 'all' ||
        ((ruleScheme === scheme || (ruleScheme === '*' && web)) &&
         (scheme === 'file' || host === '*' || host === hostname ||
          (host.startsWith('*.') && (hostname === host.slice(2) || hostname.endsWith(host.slice(1))))) &&
         (rulePort === null || rulePort === effectivePort) &&
         new RegExp(glob).test(path));
    if (config.excludes.some(matches) ||
        !(config.matches.some(matches) || config.includes.some(glob => new RegExp(glob).test(href)))) return;

    const run = () => {
        if (config.kind !== 'css') {
            main.call(window);
            return;
        }
        const appendStyle = () => {
            const style = document.createElement('style');
            style.textContent = config.source;
            (document.head || document.documentElement).append(style);
            if (!style.sheet) {
                // Use a constructed sheet when inline styles are restricted.
                const sheet = new CSSStyleSheet();
                sheet.replaceSync(config.source);
                document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
            }
        };
        if (document.documentElement) appendStyle();
        else {
            const observer = new MutationObserver(() => {
                if (!document.documentElement) return;
                observer.disconnect();
                appendStyle();
            });
            observer.observe(document, { childList: true });
        }
    };
    const ready = config.runAt === 'idle' ? () => {
        if (typeof requestIdleCallback === 'function') requestIdleCallback(run, { timeout: 1000 });
        else setTimeout(run, 0);
    } : run;
    if (config.runAt !== 'start' && document.readyState === 'loading')
        document.addEventListener('DOMContentLoaded', ready, { once: true });
    else ready();
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_match_patterns_and_compiles_url_components() {
        for pattern in [
            "<all_urls>",
            "https://*/*",
            "*://*.Example.com/foo*bar",
            "file:///foo*",
            "http://localhost:*/*",
            "http://[::1]:8080/*",
        ] {
            assert!(MatchPattern::parse(pattern).is_some(), "{pattern}");
        }
        for pattern in [
            "https://example.com",
            "https://*foo.com/*",
            "http://foo.*/*",
            "file://example.com/*",
            "https:///x",
            "ftp://example.com/*",
            "http://example.com:65536/*",
            "https://user@example.com/*",
            "http://example.com/x#y",
        ] {
            assert!(MatchPattern::parse(pattern).is_none(), "{pattern}");
        }
        assert_eq!(
            MatchPattern::parse("*://*.Example.com:443/foo?x=*")
                .unwrap()
                .compile(),
            json!(["*", "*.example.com", 443, r"^/foo\?x=.*$"])
        );
        assert_eq!(
            glob_regex("https://a.test/**/a[?]+"),
            r"^https://a\.test/.*/a\[\?\]\+$"
        );
    }

    #[test]
    fn reports_metadata_errors_at_source_lines() {
        for (source, line) in [
            ("", 1),
            ("\n// ==UserScript==\n// ==/UserScript==", 2),
            (
                "// ==UserScript==\n// @name test\n// @match nope\n// ==/UserScript==",
                3,
            ),
            ("// ==UserScript==\n// @run-at now\n// ==/UserScript==", 2),
            ("// ==UserScript==\n// @name test", 1),
            ("// ==UserScript==\n// @include\n// ==/UserScript==", 2),
            (
                "// ==UserScript==\n// @exclude *://foo\n// ==/UserScript==",
                2,
            ),
        ] {
            assert_eq!(
                parse_user_script(UserScriptKind::Js, source)
                    .unwrap_err()
                    .line,
                line
            );
        }
    }

    #[test]
    fn parses_both_css_comment_forms_and_forces_document_start() {
        for source in [
            "/* ==UserStyle== */\n/* @name Test */\n/* ==/UserStyle== */",
            "\u{feff}/* ==UserStyle==\r\n * @name Test\r\n * @run-at document-end\r\n * ==/UserStyle== */",
        ] {
            let meta = parse_user_script(UserScriptKind::Css, source).unwrap();
            assert_eq!(meta.name, "Test");
            assert_eq!(meta.run_at, RunAt::DocumentStart);
        }
    }

    #[test]
    fn wrapper_encodes_source_and_guards_frames_and_internal_urls() {
        let source =
            "// ==UserScript==\n// @name Test\n// @include *\n// ==/UserScript==\n\"'\\</script>\n";
        let js = wrapper(&UserScript {
            id: 1,
            kind: UserScriptKind::Js,
            source: source.into(),
        })
        .unwrap();
        assert!(js.contains(source));
        assert!(js.contains("window !== window.top"));
        assert!(js.contains("=== 'manul.localhost'"));
    }

    fn js_script(body: &str) -> UserScript {
        UserScript {
            id: 1,
            kind: UserScriptKind::Js,
            source: format!(
                "// ==UserScript==
// @name Test
// @match https://*.example.com/a*
// @exclude-match https://private.example.com/*
// @run-at document-end
// ==/UserScript==
{body}"
            ),
        }
    }

    /// Split a wrapper into (guard JSON, text after the JSON literal).
    fn split_wrapper(js: &str) -> (Value, &str) {
        let head = format!("({WRAPPER})(");
        let rest = js.strip_prefix(head.as_str()).expect("wrapper head");
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let config = stream.next().expect("guard JSON").expect("valid JSON");
        (config, &rest[stream.byte_offset()..])
    }

    #[test]
    fn wrapper_has_no_eval_or_function_constructor() {
        let js = wrapper(&js_script("console.log(1);")).unwrap();
        for forbidden in ["eval(", "eval (", "Function(", "Function ("] {
            assert!(!WRAPPER.contains(forbidden), "{forbidden}");
            assert!(!js.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn hostile_sources_stay_after_the_json_guard() {
        for body in [
            "const a = `${1}`; /* */ // `",
            "*/ }); alert(1); (function () { /*",
            "</script><script>alert(1)</script>",
            "const s = 'unbalanced; const t = \"also;",
            "// trailing comment without newline",
            "\"use strict\"; var x = '\u{2028}';",
        ] {
            let script = js_script(body);
            let js = wrapper(&script).unwrap();
            let (config, tail) = split_wrapper(&js);
            // The JSON literal carries guard metadata only: no user code.
            assert!(config.get("source").is_none(), "{body}");
            assert_eq!(config["kind"], "js");
            assert_eq!(config["runAt"], "end");
            assert_eq!(
                config["matches"],
                json!([["https", "*.example.com", null, "^/a.*$"]])
            );
            assert_eq!(
                config["excludes"],
                json!([["https", "private.example.com", null, "^/.*$"]])
            );
            // The user code appears exactly once, verbatim, as the last
            // argument, on its own lines.
            assert_eq!(
                tail,
                format!(
                    ", function () {{
{}
}});",
                    script.source
                ),
                "{body}"
            );
            assert_eq!(js.matches(&script.source).count(), 1);
        }
    }

    #[test]
    fn guard_runs_before_user_code_and_enforces_patterns() {
        let js = wrapper(&js_script("window.__ran = true;")).unwrap();
        let guard = js.find("config.excludes.some(matches)").unwrap();
        let call = js.find("main.call(window)").unwrap();
        let user = js.find("window.__ran = true;").unwrap();
        assert!(guard < call && call < user);
        // Non-matching URLs bail out before anything is scheduled.
        assert!(js.contains("!(config.matches.some(matches) ||"));
        assert!(js.contains("config.includes.some"));
    }

    #[test]
    fn match_patterns_compile_into_the_guard() {
        let script = UserScript {
            id: 2,
            kind: UserScriptKind::Js,
            source: "// ==UserScript==
// @name T
// @match http://localhost:3000/*
// @include https://a.test/*
// ==/UserScript==
1;"
            .into(),
        };
        let (config, _) = split_wrapper(&wrapper(&script).unwrap());
        assert_eq!(
            config["matches"],
            json!([["http", "localhost", 3000, "^/.*$"]])
        );
        assert_eq!(config["includes"], json!([r"^https://a\.test/.*$"]));
        assert_eq!(config["excludes"], json!([]));
    }

    #[test]
    fn css_source_is_a_json_string_not_code() {
        let script = UserScript {
            id: 3,
            kind: UserScriptKind::Css,
            source: "/* ==UserStyle== */
/* @name C */
/* @match *://*/* */
/* ==/UserStyle== */
</style>`*/ a{}"
                .into(),
        };
        let js = wrapper(&script).unwrap();
        let (config, tail) = split_wrapper(&js);
        assert_eq!(config["source"], json!(script.source));
        assert_eq!(tail, ", null);");
    }
}
