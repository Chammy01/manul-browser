//! History-ranked top sites and persistent host exclusions for the new tab.

use std::collections::{HashMap, HashSet};

use manul_storage::SessionStore;
use manul_ui::AppWindow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AppResult, Browser, unix_now, web_host};

const HIDDEN: &str = "ntp.hidden";
const SITE_LIMIT: usize = 14;

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum NewTabRequest {
    #[serde(rename = "newtab.sites")]
    Sites,
    #[serde(rename = "newtab.hide")]
    Hide { host: String },
}

#[derive(Serialize)]
struct Site {
    host: String,
    url: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

fn hidden_hosts(store: &SessionStore) -> AppResult<Vec<String>> {
    store
        .pref(HIDDEN)?
        .map_or_else(|| Ok(Vec::new()), |value| Ok(serde_json::from_str(&value)?))
}

fn top_sites(store: &SessionStore, hidden: &[String], now: i64) -> AppResult<Vec<Site>> {
    let hidden: HashSet<_> = hidden.iter().map(String::as_str).collect();
    let mut limit = 128;
    loop {
        let history = store.suggest_history("", now, limit)?;
        let exhausted = history.len() < limit;
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut sites: Vec<Site> = Vec::new();
        for visit in history {
            let Some(host) = web_host(&visit.url) else {
                continue;
            };
            if hidden.contains(host.as_ref()) {
                continue;
            }
            if let Some(&index) = positions.get(host.as_ref()) {
                if sites[index].title.is_empty() && !visit.title.trim().is_empty() {
                    sites[index].title = visit.title;
                }
            } else if sites.len() < SITE_LIMIT {
                let host = host.into_owned();
                positions.insert(host.clone(), sites.len());
                sites.push(Site {
                    host,
                    url: visit.url,
                    title: visit.title.trim().to_owned(),
                    icon: None,
                });
            }
        }
        if exhausted || sites.len() == SITE_LIMIT {
            return Ok(sites);
        }
        limit *= 2;
    }
}

impl Browser {
    pub(super) fn newtab_request(
        &mut self,
        window: &AppWindow,
        _tab: i32,
        _generation: u64,
        _request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        let request = serde_json::from_value(request)?;
        if self.persist.is_private() {
            return Ok(Some(match request {
                NewTabRequest::Sites => json!([]),
                NewTabRequest::Hide { .. } => Value::Null,
            }));
        }
        let mut hidden = hidden_hosts(&self.store)?;
        if let NewTabRequest::Hide { host } = request {
            if !hidden.contains(&host)
                && top_sites(&self.store, &hidden, unix_now())?
                    .iter()
                    .any(|site| site.host == host)
            {
                hidden.push(host);
                self.store
                    .set_pref(HIDDEN, &serde_json::to_string(&hidden)?)?;
            }
            self.notify_pages(window, super::pages::PageData::NewTab)?;
            return Ok(Some(Value::Null));
        }
        let mut sites = top_sites(&self.store, &hidden, unix_now())?;
        for site in &mut sites {
            site.icon = self.tile_icon(&site.host)?;
        }
        Ok(Some(serde_json::to_value(sites)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_sites_group_history_and_skip_hidden_hosts() {
        let store = SessionStore::open_in_memory().unwrap();
        for (url, title, time) in [
            ("https://a.example/first", "", 50),
            ("https://a.example/first", "", 60),
            ("https://a.example/second", "A", 30),
            ("https://b.example/", "B", 20),
            ("https://hidden.example/", "Hidden", 70),
        ] {
            store.record_visit(url, title, time).unwrap();
        }
        store.set_pref(HIDDEN, r#"["hidden.example"]"#).unwrap();
        let sites = top_sites(&store, &hidden_hosts(&store).unwrap(), 70).unwrap();
        assert_eq!(
            sites
                .iter()
                .map(|site| site.host.as_str())
                .collect::<Vec<_>>(),
            ["a.example", "b.example"]
        );
        assert_eq!(sites[0].url, "https://a.example/first");
        assert_eq!(sites[0].title, "A");
    }
}
