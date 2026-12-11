//! v0.2.0 Reader view: the trigger, the capture handoff, and the
//! `manul://reader` IPC. Article HTML lives only in this in-memory map,
//! keyed by tab id, and is dropped the moment a tab leaves the reader,
//! closes, or the window goes away. Only reader preferences are stored.

use std::{collections::HashMap, rc::Rc};

use manul_engine::{
    ReaderCapture, can_use_reader, is_reader_url, reader_source_url, reader_url_for,
};
use manul_storage::{ReaderPrefs, TabRecord};
use manul_ui::AppWindow;
use serde_json::{Value, json};

use super::{Action, AppResult, Browser};

pub(super) enum ReaderAction {
    /// Open Reader view for the active tab (menu / palette / Ctrl+Alt+R).
    Enter,
    /// The engine finished capturing the source page's HTML as data.
    Captured {
        tab: i32,
        source: String,
        capture: ReaderCapture,
    },
}

pub(super) struct ReaderEntry {
    source: String,
    html: Option<String>,
    /// "ready" | "too_large" | "unavailable" (the reader page's states).
    status: &'static str,
    images_allowed: bool,
}

#[derive(Default)]
pub(super) struct ReaderState {
    pub(super) entries: HashMap<i32, ReaderEntry>,
}

fn prefs_json(prefs: &ReaderPrefs) -> Value {
    json!({
        "font_step": prefs.font_step,
        "width": prefs.width.key(),
        "font": prefs.font.key(),
        "theme": prefs.theme.key(),
    })
}

/// The record a reader tab may persist (session / closed tabs): the reader
/// URL itself is never written; its source page stands in for it, or the
/// blank page when the carried source no longer parses.
pub(super) fn persisted_record(record: &TabRecord, blank: &str) -> TabRecord {
    if is_reader_url(&record.url) {
        TabRecord {
            url: reader_source_url(&record.url).unwrap_or_else(|| blank.to_owned()),
            ..record.clone()
        }
    } else {
        record.clone()
    }
}

impl Browser {
    pub(super) fn reader_action(&mut self, window: &AppWindow, action: ReaderAction) -> AppResult {
        match action {
            ReaderAction::Enter => self.enter_reader(window),
            ReaderAction::Captured {
                tab,
                source,
                capture,
            } => self.reader_captured(tab, source, capture),
        }
    }

    fn enter_reader(&mut self, window: &AppWindow) -> AppResult {
        let active = self.tabs.active();
        let (id, url) = (active.id, active.record.url.clone());
        if !can_use_reader(&url) {
            return Ok(());
        }
        self.ensure_view(window, id)?;
        let dispatch = Rc::downgrade(&self.dispatch);
        let reply_source = url.clone();
        self.views[&id]
            .view
            .capture_reader_html(&url, move |capture| {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Reader(ReaderAction::Captured {
                        tab: id,
                        source: reply_source,
                        capture,
                    }));
                }
            })?;
        Ok(())
    }

    fn reader_captured(&mut self, tab: i32, source: String, capture: ReaderCapture) -> AppResult {
        // Drop stale replies: the tab must still be showing the source page
        // the capture was taken from.
        let current = self
            .tabs
            .tabs
            .iter()
            .any(|entry| entry.id == tab && entry.record.url == source);
        if !current || !can_use_reader(&source) {
            return Ok(());
        }
        let (html, status) = match capture {
            ReaderCapture::Html(html) => (Some(html), "ready"),
            ReaderCapture::TooLarge => (None, "too_large"),
            ReaderCapture::Unavailable => (None, "unavailable"),
        };
        self.reader.entries.insert(
            tab,
            ReaderEntry {
                source: source.clone(),
                html,
                status,
                images_allowed: false,
            },
        );
        if let Some(view) = self.views.get(&tab) {
            view.view.set_reader_images_allowed(false);
            view.view.navigate(&reader_url_for(&source))?;
        }
        Ok(())
    }

    /// After a (re)created view for a reader tab: restore the tab's image
    /// flag into its new protocol handler, reloading when images were on
    /// (the first load ran under the default CSP).
    pub(super) fn sync_reader_view(&self, id: i32) -> AppResult {
        let Some(entry) = self.reader.entries.get(&id) else {
            return Ok(());
        };
        let Some(view) = self.views.get(&id) else {
            return Ok(());
        };
        view.view.set_reader_images_allowed(entry.images_allowed);
        if entry.images_allowed {
            view.view.reload()?;
        }
        Ok(())
    }

    pub(super) fn reader_request(
        &mut self,
        _window: &AppWindow,
        tab: i32,
        _generation: u64,
        _request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        let kind = request
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "reader.get" => {
                let prefs = self.store.reader_prefs()?;
                let tab_url = self
                    .tabs
                    .tabs
                    .iter()
                    .find(|entry| entry.id == tab)
                    .map(|entry| entry.record.url.clone());
                let carried = tab_url
                    .as_deref()
                    .and_then(reader_source_url)
                    .unwrap_or_default();
                let ready = self.reader.entries.get(&tab).filter(|entry| {
                    tab_url
                        .as_deref()
                        .and_then(reader_source_url)
                        .is_some_and(|source| source == entry.source)
                });
                Ok(Some(match ready {
                    Some(entry) => json!({
                        "status": entry.status,
                        "html": entry.html,
                        "sourceUrl": entry.source,
                        "imagesAllowed": entry.images_allowed,
                        "prefs": prefs_json(&prefs),
                    }),
                    None => json!({
                        "status": "unavailable",
                        "html": null,
                        "sourceUrl": carried,
                        "imagesAllowed": false,
                        "prefs": prefs_json(&prefs),
                    }),
                }))
            }
            "reader.exit" => {
                let source = self
                    .reader
                    .entries
                    .get(&tab)
                    .map(|entry| entry.source.clone())
                    .or_else(|| {
                        self.tabs
                            .tabs
                            .iter()
                            .find(|entry| entry.id == tab)
                            .and_then(|entry| reader_source_url(&entry.record.url))
                    })
                    .filter(|source| can_use_reader(source))
                    .ok_or("This reader page has no original page to return to.")?;
                self.reader.entries.remove(&tab);
                if let Some(view) = self.views.get(&tab) {
                    view.view.set_reader_images_allowed(false);
                    view.view.navigate(&source)?;
                }
                Ok(Some(Value::Null))
            }
            "reader.loadImages" => {
                let Some(entry) = self.reader.entries.get_mut(&tab) else {
                    return Err("No reader article is open in this tab.".into());
                };
                entry.images_allowed = true;
                if let Some(view) = self.views.get(&tab) {
                    view.view.set_reader_images_allowed(true);
                    view.view.reload()?;
                }
                Ok(Some(Value::Null))
            }
            "reader.setPrefs" => {
                let wire = &request["payload"]["prefs"];
                let invalid =
                    || -> Box<dyn std::error::Error> { "Invalid reader preferences.".into() };
                let font_step = wire
                    .get("font_step")
                    .and_then(Value::as_u64)
                    .and_then(|step| u8::try_from(step).ok())
                    .ok_or_else(invalid)?;
                let prefs = ReaderPrefs::from_parts(
                    font_step,
                    wire.get("width")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid)?,
                    wire.get("font")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid)?,
                    wire.get("theme")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid)?,
                )
                .ok_or_else(invalid)?;
                self.store.set_reader_prefs(&prefs)?;
                Ok(Some(prefs_json(&prefs)))
            }
            _ => Err("Unknown reader request.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(url: &str) -> TabRecord {
        TabRecord {
            url: url.into(),
            title: "T".into(),
            group_id: None,
            container: None,
            pinned: false,
        }
    }

    #[test]
    fn persisted_records_never_carry_reader_urls() {
        let source = "https://example.com/story";
        let reader = record(&reader_url_for(source));
        assert_eq!(persisted_record(&reader, "about:blank").url, source);
        let broken = record("https://manul.localhost/reader?src=javascript%3Aalert(1)");
        assert_eq!(persisted_record(&broken, "about:blank").url, "about:blank");
        let plain = record(source);
        assert_eq!(persisted_record(&plain, "about:blank"), plain);
    }

    #[test]
    fn prefs_wire_round_trips() {
        let prefs = ReaderPrefs::from_parts(3, "wide", "sans", "sepia").unwrap();
        let wire = prefs_json(&prefs);
        assert_eq!(wire["font_step"], 3);
        assert_eq!(wire["width"], "wide");
        assert_eq!(wire["font"], "sans");
        assert_eq!(wire["theme"], "sepia");
    }
}
