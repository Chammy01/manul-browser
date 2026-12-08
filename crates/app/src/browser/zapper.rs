//! Per-window Element Zapper state and selector validation.

use std::{
    collections::HashMap,
    fmt::Write,
    rc::Rc,
    time::{Duration, Instant},
};

use manul_engine::LoadStage;
use manul_ui::{AppWindow, ChromeStrip};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

use super::{Action, AppResult, Browser, unix_now, web_host};

const LIFETIME: Duration = Duration::from_secs(120);
const RULE_SUFFIX: &str = " { display: none !important; }";

#[derive(Default)]
pub(super) struct ZapperState {
    armed: Option<Arm>,
    last: Option<Pick>,
    private: HashMap<String, Vec<String>>,
}

struct Arm {
    tab: i32,
    generation: u64,
    host: String,
    nonce: String,
    at: Instant,
}

struct Pick {
    tab: i32,
    host: String,
    selector: String,
    inserted: bool,
}

impl ZapperState {
    fn accept(
        &mut self,
        tab: i32,
        generation: u64,
        nonce: &str,
        source: &str,
        now: Instant,
    ) -> Option<Arm> {
        let arm = self.armed.as_ref()?;
        if tab != arm.tab
            || generation != arm.generation
            || nonce != arm.nonce
            || zap_host(source).as_deref() != Some(arm.host.as_str())
            || now.duration_since(arm.at) >= LIFETIME
        {
            return None;
        }
        self.armed.take()
    }
}

fn zap_host(url: &str) -> Option<std::borrow::Cow<'_, str>> {
    if manul_engine::is_internal_url(url) {
        return None;
    }
    web_host(url).filter(|host| {
        host.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            || host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .is_some_and(|host| host.parse::<std::net::Ipv6Addr>().is_ok())
    })
}

fn ident(input: &mut &str) -> Option<()> {
    let start = |b: u8| b.is_ascii_alphabetic() || matches!(b, b'_' | b'-');
    if !input.bytes().next().is_some_and(start) {
        return None;
    }
    let end = input
        .bytes()
        .take_while(|&b| start(b) || b.is_ascii_digit())
        .count();
    *input = &input[end..];
    Some(())
}

fn step(mut input: &str) -> Option<()> {
    if !input.starts_with(['.', '#']) {
        let full = input;
        ident(&mut input)?;
        let tag = &full[..full.len() - input.len()];
        if tag.eq_ignore_ascii_case("html") || tag.eq_ignore_ascii_case("body") {
            return None;
        }
    }
    while let Some(rest) = input.strip_prefix(['.', '#']) {
        input = rest;
        ident(&mut input)?;
    }
    if input.is_empty() {
        return Some(());
    }
    let number = input.strip_prefix(":nth-of-type(")?.strip_suffix(')')?;
    (number.bytes().all(|b| b.is_ascii_digit()) && number.parse::<u32>().ok()? > 0).then_some(())
}

fn valid_selector(selector: &str) -> bool {
    let mut steps = selector.split(" > ");
    selector.len() <= 256 && steps.clone().count() <= 6 && steps.all(|s| step(s).is_some())
}

impl Browser {
    pub(super) fn zapper_action(&mut self, window: &AppWindow, action: ZapperAction) -> AppResult {
        if let ZapperAction::Expired(nonce) = action {
            if self
                .zapper
                .armed
                .as_ref()
                .is_some_and(|arm| arm.nonce == nonce)
            {
                self.cancel_zapper();
                self.publish_strip(window)?;
            }
            return Ok(());
        }
        let tab = self.tabs.active();
        let id = tab.id;
        // manul:// pages run no page scripts, so there is nothing to arm.
        let internal = manul_engine::is_internal_url(&tab.record.url);
        let already_armed = self
            .zapper
            .armed
            .as_ref()
            .is_some_and(|arm| arm.tab == id && arm.at.elapsed() < LIFETIME);
        self.cancel_zapper();
        self.zapper.last = None;
        if !already_armed && internal {
            self.tab_toast(window, "Element Zapper works on web pages only".into());
        } else if !already_armed
            && let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id)
            && let Some(host) = zap_host(&tab.record.url)
            && let Some(view) = self.views.get(&id)
        {
            let mut random = [0; 16];
            unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
            let mut nonce = String::with_capacity(32);
            for byte in random {
                write!(nonce, "{byte:02x}")?;
            }
            view.view.zap_arm(&nonce)?;
            self.zapper.armed = Some(Arm {
                tab: id,
                generation: view.generation,
                host: host.into_owned(),
                nonce: nonce.clone(),
                at: Instant::now(),
            });
            let dispatch = Rc::downgrade(&self.dispatch);
            slint::Timer::single_shot(LIFETIME, move || {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Zapper(ZapperAction::Expired(nonce)));
                }
            });
        }
        self.publish_strip(window)
    }

    pub(super) fn zapper_navigation(
        &mut self,
        window: &AppWindow,
        id: i32,
        stage: LoadStage,
    ) -> AppResult {
        if stage == LoadStage::Started {
            let armed = self.zapper.armed.as_ref().is_some_and(|arm| arm.tab == id);
            let picked = self.zapper.last.as_ref().is_some_and(|pick| pick.tab == id);
            if armed {
                self.cancel_zapper();
            }
            if picked {
                self.zapper.last = None;
            }
            if armed || picked {
                self.publish_strip(window)?;
            }
        }
        if stage == LoadStage::Completed {
            self.apply_private_zaps(id)?;
        }
        Ok(())
    }

    pub(super) fn zapper_selected(&mut self, window: &AppWindow) -> AppResult {
        if self
            .zapper
            .armed
            .as_ref()
            .is_some_and(|arm| arm.tab != self.tabs.active().id)
        {
            self.cancel_zapper();
            return self.publish_strip(window);
        }
        if self.zapper.last.is_some() {
            self.publish_strip(window)?;
        }
        Ok(())
    }

    fn cancel_zapper(&mut self) {
        if let Some(arm) = self.zapper.armed.take()
            && let Some(view) = self.views.get(&arm.tab)
            && view.generation == arm.generation
        {
            let _ = view.view.zap_disarm();
        }
    }

    pub(super) fn zapper_event(
        &mut self,
        window: &AppWindow,
        id: i32,
        nonce: String,
        selector: String,
        source: String,
    ) -> AppResult {
        let Some(view) = self.views.get(&id) else {
            return Ok(());
        };
        if self.tabs.active().id != id {
            return Ok(());
        }
        let Some(arm) = self
            .zapper
            .accept(id, view.generation, &nonce, &source, Instant::now())
        else {
            return Ok(());
        };
        view.view.zap_disarm()?;
        if !valid_selector(&selector) {
            return self.publish_strip(window);
        }
        let inserted = if self.kind.is_private() {
            let rules = self.zapper.private.entry(arm.host.clone()).or_default();
            if rules.contains(&selector) || rules.len() >= 200 {
                false
            } else {
                rules.push(selector.clone());
                true
            }
        } else {
            self.store
                .append_zap_rule(&arm.host, &selector, unix_now())?
        };
        self.refresh_zaps(&arm.host)?;
        self.zapper.last = Some(Pick {
            tab: id,
            host: arm.host,
            selector,
            inserted,
        });
        self.publish_strip(window)
    }

    fn apply_private_zaps(&self, id: i32) -> AppResult {
        if self.kind.is_private()
            && let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id)
            && let Some(host) = zap_host(&tab.record.url)
            && let Some(rules) = self.zapper.private.get(host.as_ref())
            && let Some(view) = self.views.get(&id)
        {
            let mut css = zap_scope(&host, true);
            for rule in rules {
                writeln!(css, "{rule}{RULE_SUFFIX}")?;
            }
            view.view.zap_preview(&css)?;
        }
        Ok(())
    }

    fn refresh_zaps(&self, host: &str) -> AppResult {
        let body: String = if self.kind.is_private() {
            self.zapper
                .private
                .get(host)
                .into_iter()
                .flatten()
                .map(|selector| format!("{selector}{RULE_SUFFIX}\n"))
                .collect()
        } else {
            self.refresh_scripts()?;
            self.store
                .zapped_style(host)?
                .filter(|row| row.enabled)
                .map(|row| row.source)
                .unwrap_or_default()
        };
        let css = zap_scope(host, self.kind.is_private()) + &body;
        let container = self.tabs.active().record.container;
        for (&id, view) in &self.views {
            if self
                .tabs
                .tabs
                .iter()
                .find(|tab| tab.id == id && tab.record.container == container)
                .and_then(|tab| zap_host(&tab.record.url))
                .as_deref()
                == Some(host)
            {
                view.view.zap_preview(&css)?;
            }
        }
        Ok(())
    }

    pub(super) fn zapper_strip_action(&mut self, window: &AppWindow, action: &str) -> AppResult {
        self.cancel_zapper();
        if let Some(pick) = self.zapper.last.take() {
            match action {
                "undo" if pick.inserted => {
                    if self.kind.is_private() {
                        if let Some(rules) = self.zapper.private.get_mut(&pick.host) {
                            rules.retain(|selector| *selector != pick.selector);
                        }
                    } else {
                        self.store
                            .remove_zap_rule(&pick.host, &pick.selector, unix_now())?;
                    }
                    self.refresh_zaps(&pick.host)?;
                }
                "manage" if !self.kind.is_private() => {
                    self.publish_strip(window)?;
                    if let Some(row) = self.store.zapped_style(&pick.host)? {
                        return self.open_zapped_style(window, row.id);
                    }
                    return self.handle(Action::OpenInternal("scripts"));
                }
                _ => {}
            }
        }
        self.publish_strip(window)
    }

    pub(super) fn zapper_strip(&self) -> Option<ChromeStrip> {
        let active = self.tabs.active();
        if self.zapper.armed.as_ref().is_some_and(|arm| {
            arm.tab == active.id
                && zap_host(&active.record.url).as_deref() == Some(arm.host.as_str())
                && arm.at.elapsed() < LIFETIME
        }) {
            return Some(ChromeStrip {
                kind: 3,
                message: "Select an element to hide".into(),
                detail: Default::default(),
            });
        }
        let pick = self.zapper.last.as_ref().filter(|pick| {
            pick.tab == active.id
                && zap_host(&active.record.url).as_deref() == Some(pick.host.as_str())
        })?;
        Some(ChromeStrip {
            // A pick that could not be saved uses the error strip (Pick again + close).
            kind: if pick.inserted { 3 } else { 4 },
            message: if pick.inserted {
                "Element hidden"
            } else {
                "Rule already saved or site limit reached"
            }
            .into(),
            detail: pick.selector.as_str().into(),
        })
    }
}

fn zap_scope(host: &str, private: bool) -> String {
    let mode = if private { "private" } else { "normal" };
    format!("/* manul-zap-{mode}:{host} */\n")
}

pub(super) enum ZapperAction {
    Toggle,
    Expired(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_allowlist() {
        for selector in [
            "div",
            ".banner",
            "#ad",
            "div.ad#box > span.label:nth-of-type(2)",
            "a > b > c > d > e > f",
            ".-foo_42",
        ] {
            assert!(valid_selector(selector), "{selector}");
        }
        for selector in [
            "",
            "html.foo",
            "Body",
            ":root",
            "*",
            "a > *",
            "a b",
            "a>b",
            "a > b > c > d > e > f > g",
            "a{b",
            "a}b",
            "a;b",
            "a@b",
            "a<b",
            "a\\b",
            "a'b",
            "a\"b",
            "a/*b",
            "a\nb",
            "a\t",
            "a\0",
            "a,b",
            ".1",
            "a+z",
            "[x]",
            "Ã©",
            ":hover",
            "a:nth-of-type(0)",
            "a:nth-of-type(-1)",
            "a:nth-of-type(2n)",
            "a:nth-of-type()",
        ] {
            assert!(!valid_selector(selector), "{selector:?}");
        }
        assert!(!valid_selector(&"a".repeat(257)));
    }

    #[test]
    fn armed_gate_checks_source_identity_expiry_and_one_shot() {
        let at = Instant::now();
        let nonce = "0123456789abcdef0123456789abcdef";
        let mut state = ZapperState {
            armed: Some(Arm {
                tab: 1,
                generation: 2,
                host: "example.com".into(),
                nonce: nonce.into(),
                at,
            }),
            ..Default::default()
        };
        let source = "https://example.com/page";
        assert!(state.accept(2, 2, nonce, source, at).is_none());
        assert!(state.accept(1, 3, nonce, source, at).is_none());
        assert!(state.accept(1, 2, "wrong", source, at).is_none());
        assert!(
            state
                .accept(1, 2, nonce, "https://evil.example", at)
                .is_none()
        );
        assert!(state.accept(1, 2, nonce, source, at + LIFETIME).is_none());
        assert!(state.accept(1, 2, nonce, source, at).is_some());
        assert!(state.accept(1, 2, nonce, source, at).is_none());
    }
}
