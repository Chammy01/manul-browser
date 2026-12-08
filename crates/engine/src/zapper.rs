//! Top-document Element Zapper bridge.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use webview2_com::{
    CoTaskMemPWSTR, Microsoft::Web::WebView2::Win32::ICoreWebView2, NavigationStartingEventHandler,
    WebMessageReceivedEventHandler, take_pwstr,
};
use windows::core::{HSTRING, PWSTR};

use crate::{Result, TabEvent, TabView, cosmetic::starts_with_utf16, engine_error};

pub const ZAP_MESSAGE_PREFIX: &str = "manul-zap:";

#[derive(Default)]
pub(crate) struct TabZapper(Rc<RefCell<Option<(String, Instant)>>>);

pub(crate) fn register(
    core: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
) -> windows::core::Result<TabZapper> {
    let zapper = TabZapper::default();
    let armed = zapper.0.clone();
    let navigating = armed.clone();
    let mut token = 0;
    unsafe {
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, _| {
                navigating.borrow_mut().take();
                Ok(())
            })),
            &mut token,
        )?;
        core.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
                let (Some(sender), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                if armed.borrow().is_none() {
                    return Ok(());
                }
                let mut raw = PWSTR::null();
                if args.TryGetWebMessageAsString(&mut raw).is_err() {
                    return Ok(());
                }
                let _guard = CoTaskMemPWSTR::from(raw);
                if raw.is_null() {
                    return Ok(());
                }
                let units = raw.as_wide();
                if units.len() > ZAP_MESSAGE_PREFIX.len() + 33 + 256
                    || !starts_with_utf16(units, ZAP_MESSAGE_PREFIX)
                {
                    return Ok(());
                }
                let Ok(message) = String::from_utf16(units) else {
                    return Ok(());
                };
                let Some((nonce, selector)) = message[ZAP_MESSAGE_PREFIX.len()..].split_once(':')
                else {
                    return Ok(());
                };
                if !armed.borrow().as_ref().is_some_and(|(expected, at)| {
                    nonce == expected && at.elapsed() < Duration::from_secs(120)
                }) {
                    return Ok(());
                }
                let mut source = PWSTR::null();
                args.Source(&mut source)?;
                let source = take_pwstr(source);
                let mut current = PWSTR::null();
                sender.Source(&mut current)?;
                if take_pwstr(current) != source {
                    return Ok(());
                }
                armed.borrow_mut().take();
                emit(TabEvent::ZapPicked {
                    nonce: nonce.to_owned(),
                    selector: selector.to_owned(),
                    source,
                });
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(zapper)
}

impl TabView {
    pub fn zap_arm(&self, nonce: &str) -> Result<()> {
        if nonce.len() != 32 || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(crate::EngineError("Invalid picker nonce".into()));
        }
        self.zapper
            .0
            .replace(Some((nonce.to_owned(), Instant::now())));
        let script = format!("({})({nonce:?})", include_str!("../pages/zapper.js"));
        let result =
            unsafe { self.core.ExecuteScript(&HSTRING::from(script), None) }.map_err(engine_error);
        if result.is_err() {
            self.zapper.0.borrow_mut().take();
        }
        result
    }

    pub fn zap_disarm(&self) -> Result<()> {
        self.zapper.0.borrow_mut().take();
        unsafe {
            self.core
                .ExecuteScript(&HSTRING::from("window.__manulZapStop?.()"), None)
        }
        .map_err(engine_error)
    }

    pub fn zap_preview(&self, css: &str) -> Result<()> {
        let css = serde_json::to_string(css).map_err(|e| crate::EngineError(e.to_string()))?;
        let script = format!(
            r#"(() => {{
                const text = {css};
                const split = text.indexOf('\n');
                const scope = text.slice(0, split);
                const host = location.hostname.replace(/\.+$/, '');
                const normal = scope === '/* manul-zap-normal:' + host + ' */';
                if (!normal && scope !== '/* manul-zap-private:' + host + ' */') return;
                if (normal) {{
                    const title = ' * @name Zapped · ' + host;
                    for (const style of document.querySelectorAll('style')) {{
                        if (style.textContent.startsWith('/* ==UserStyle==\n' + title + '\n')) style.remove();
                    }}
                }}
                const old = window.__manulZapSheet;
                document.adoptedStyleSheets = document.adoptedStyleSheets.filter(sheet => sheet !== old);
                const rules = text.slice(split + 1);
                if (!rules) return;
                const sheet = new CSSStyleSheet();
                sheet.replaceSync(rules);
                document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
                window.__manulZapSheet = sheet;
            }})()"#
        );
        unsafe { self.core.ExecuteScript(&HSTRING::from(script), None) }.map_err(engine_error)
    }
}
