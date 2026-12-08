//! M5 W2: user scripts and styles management.
//!
//! CONTRACT (Lead): ScriptsShared feeds ContentHooks::user_scripts, and
//! the management action and page-checked request signatures are frozen.

use std::{cell::RefCell, fmt::Write, rc::Rc};

use manul_engine::{
    ContentHooks, RunAt, UserScript, UserScriptKind, UserScriptMeta, internal_url,
    parse_user_script,
};
use manul_storage::{ScriptKind, SessionStore, UserScriptRecord};
use manul_ui::AppWindow;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Action, AppResult, Browser, unix_now};

/// The cache is shared across windows. Other windows read the new list on
/// their next registration refresh or when they create a tab.
#[derive(Clone, Default)]
pub(crate) struct ScriptsShared(Rc<RefCell<Vec<UserScript>>>);

impl ScriptsShared {
    pub(crate) fn new(store: &SessionStore) -> AppResult<Self> {
        let scripts = Self::default();
        scripts.reload(store)?;
        Ok(scripts)
    }

    fn reload(&self, store: &SessionStore) -> AppResult {
        self.0.replace(
            store
                .user_scripts()?
                .into_iter()
                .filter(|row| row.enabled)
                .map(|row| UserScript {
                    id: row.id,
                    kind: engine_kind(row.kind),
                    source: row.source,
                })
                .collect(),
        );
        Ok(())
    }

    pub(crate) fn extend_hooks(&self, hooks: &mut ContentHooks) {
        let scripts = self.0.clone();
        hooks.user_scripts = Rc::new(move || scripts.borrow().clone());
    }
}

pub(super) enum ScriptsAction {
    /// Palette: "New user script for <host>".
    NewForSite(String),
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum ScriptsRequest {
    #[serde(rename = "scripts.list")]
    List,
    #[serde(rename = "scripts.get")]
    Get { id: i64 },
    #[serde(rename = "scripts.export")]
    Export { id: i64 },
    #[serde(rename = "scripts.validate")]
    Validate { kind: String, source: String },
    #[serde(rename = "scripts.create")]
    Create { kind: String, source: String },
    #[serde(rename = "scripts.save")]
    Save { id: i64, source: String },
    #[serde(rename = "scripts.enable")]
    Enable { id: i64, enabled: bool },
    #[serde(rename = "scripts.delete")]
    Delete { id: i64 },
}

fn engine_kind(kind: ScriptKind) -> UserScriptKind {
    match kind {
        ScriptKind::Js => UserScriptKind::Js,
        ScriptKind::Css => UserScriptKind::Css,
    }
}

/// `scripts?new=<host>` with the host percent-encoded.
fn new_script_page(host: &str) -> String {
    let mut page = String::from("scripts?new=");
    for byte in host.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            page.push(char::from(byte));
        } else {
            write!(page, "%{byte:02X}").expect("writing to a string succeeds");
        }
    }
    page
}

fn kind_from_request(kind: &str) -> AppResult<ScriptKind> {
    match kind {
        "js" => Ok(ScriptKind::Js),
        "css" => Ok(ScriptKind::Css),
        _ => Err("Choose a script or style.".into()),
    }
}

fn metadata(meta: UserScriptMeta) -> Value {
    json!({
        "name": meta.name,
        "matches": meta.matches,
        "includes": meta.includes,
        "excludes": meta.excludes,
        "run_at": match meta.run_at {
            RunAt::DocumentStart => "document-start",
            RunAt::DocumentEnd => "document-end",
            RunAt::DocumentIdle => "document-idle",
        },
    })
}

fn validate(kind: ScriptKind, source: &str) -> Value {
    match parse_user_script(engine_kind(kind), source) {
        Ok(meta) => json!({ "meta": metadata(meta) }),
        Err(error) => json!({ "error": { "line": error.line, "message": error.message } }),
    }
}

fn summary(row: &UserScriptRecord) -> Value {
    json!({
        "id": row.id.to_string(),
        "kind": row.kind.as_str(),
        "name": row.name,
        "enabled": row.enabled,
        "updated_at": row.updated_at,
        "meta": parse_user_script(engine_kind(row.kind), &row.source).ok().map(metadata),
    })
}

impl Browser {
    pub(super) fn scripts_action(
        &mut self,
        window: &AppWindow,
        action: ScriptsAction,
    ) -> AppResult {
        let ScriptsAction::NewForSite(host) = action;
        self.open_scripts_page(window, &new_script_page(&host))
    }

    pub(super) fn open_zapped_style(&mut self, window: &AppWindow, id: i64) -> AppResult {
        self.open_scripts_page(window, &format!("scripts?select={id}"))
    }

    fn open_scripts_page(&mut self, window: &AppWindow, page: &str) -> AppResult {
        let url = internal_url(page);
        // Reuse a manul://scripts tab when there is one.
        let scripts = internal_url("scripts");
        let existing = self
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.record.url.split(['?', '#']).next() == Some(scripts.as_str()))
            .map(|tab| tab.id);
        let Some(id) = existing else {
            return self.handle(Action::OpenUrl(url));
        };
        self.select(window, id)?;
        if let Some(view) = self.views.get(&id) {
            view.view.navigate(&url)?;
        }
        Ok(())
    }

    fn script_record(&self, id: i64) -> AppResult<UserScriptRecord> {
        self.store
            .user_script(id)?
            .ok_or_else(|| "This script was deleted.".into())
    }

    pub(super) fn refresh_scripts(&self) -> AppResult<Option<String>> {
        self.scripts.reload(&self.store)?;
        let mut warning = None;
        for view in self.views.values() {
            if let Err(error) = view.view.refresh_user_scripts() {
                warning
                    .get_or_insert_with(|| format!("Open a new tab to apply the change. {error}"));
            }
        }
        Ok(warning)
    }

    fn write_script(&self, id: Option<i64>, kind: ScriptKind, source: &str) -> AppResult<Value> {
        let meta = match parse_user_script(engine_kind(kind), source) {
            Ok(meta) => meta,
            Err(error) => {
                return Ok(json!({ "error": { "line": error.line, "message": error.message } }));
            }
        };
        let now = unix_now();
        let id = if let Some(id) = id {
            self.store.update_user_script(id, &meta.name, source, now)?;
            id
        } else {
            self.store.add_user_script(kind, &meta.name, source, now)?
        };
        Ok(
            json!({ "id": id.to_string(), "meta": metadata(meta), "warning": self.refresh_scripts()? }),
        )
    }

    /// The caller has verified the page and owns the response envelope.
    pub(super) fn scripts_request(
        &mut self,
        _window: &AppWindow,
        _tab: i32,
        _generation: u64,
        _request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        // IDs are strings on the wire so SQLite's full integer range survives JS.
        let mut request = request;
        if let Some(id) = request.pointer_mut("/payload/id")
            && let Some(value) = id.as_str()
        {
            *id = json!(value.parse::<i64>()?);
        }
        let result = match serde_json::from_value(request)? {
            ScriptsRequest::List => json!(
                self.store
                    .user_scripts()?
                    .iter()
                    .map(summary)
                    .collect::<Vec<_>>()
            ),
            ScriptsRequest::Get { id } | ScriptsRequest::Export { id } => {
                let row = self.script_record(id)?;
                let mut value = summary(&row);
                value["source"] = json!(row.source);
                value
            }
            ScriptsRequest::Validate { kind, source } => {
                validate(kind_from_request(&kind)?, &source)
            }
            ScriptsRequest::Create { kind, source } => {
                self.write_script(None, kind_from_request(&kind)?, &source)?
            }
            ScriptsRequest::Save { id, source } => {
                self.write_script(Some(id), self.script_record(id)?.kind, &source)?
            }
            ScriptsRequest::Enable { id, enabled } => {
                self.script_record(id)?;
                self.store.set_user_script_enabled(id, enabled)?;
                json!({ "warning": self.refresh_scripts()? })
            }
            ScriptsRequest::Delete { id } => {
                self.store.delete_user_script(id)?;
                json!({ "warning": self.refresh_scripts()? })
            }
        };
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_script_page_encodes_the_host() {
        assert_eq!(new_script_page("github.com"), "scripts?new=github.com");
        assert_eq!(
            new_script_page("a b&c=d/é"),
            "scripts?new=a%20b%26c%3Dd%2F%C3%A9"
        );
    }
}
