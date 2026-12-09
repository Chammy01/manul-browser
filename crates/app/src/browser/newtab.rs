//! New-tab sites: pinned Favorites first, then history-ranked Recent minus
//! pinned and hidden hosts (v0.1.8).

use std::collections::{HashMap, HashSet};

use manul_storage::SessionStore;
use manul_ui::AppWindow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AppResult, Browser, unix_now, web_host};

const HIDDEN: &str = "ntp.hidden";
const PINNED: &str = "ntp.pinned";
/// The Favorite removed by the last hide, so Undo (`newtab.unhide`) can put it back.
const UNDO: &str = "ntp.undo";
const SITE_LIMIT: usize = 14;

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum NewTabRequest {
    #[serde(rename = "newtab.sites")]
    Sites,
    #[serde(rename = "newtab.hide")]
    Hide { host: String },
    #[serde(rename = "newtab.pin")]
    Pin { host: String },
    #[serde(rename = "newtab.unpin")]
    Unpin { host: String },
    #[serde(rename = "newtab.unhide")]
    Unhide { host: String },
}

#[derive(Serialize)]
struct Site {
    host: String,
    url: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    pinned: bool,
}

/// A Favorite as stored in `ntp.pinned`.
#[derive(Clone, Serialize, Deserialize)]
struct Pinned {
    host: String,
    url: String,
    title: String,
}

fn hidden_hosts(store: &SessionStore) -> AppResult<Vec<String>> {
    store
        .pref(HIDDEN)?
        .map_or_else(|| Ok(Vec::new()), |value| Ok(serde_json::from_str(&value)?))
}

fn pinned_sites(store: &SessionStore) -> AppResult<Vec<Pinned>> {
    store
        .pref(PINNED)?
        .map_or_else(|| Ok(Vec::new()), |value| Ok(serde_json::from_str(&value)?))
}

fn save<T: Serialize>(store: &SessionStore, key: &str, list: &[T]) -> AppResult {
    store.set_pref(key, &serde_json::to_string(list)?)?;
    Ok(())
}

/// History-ranked sites, at most `limit`, skipping `excluded` hosts.
fn top_sites(
    store: &SessionStore,
    excluded: &[String],
    limit: usize,
    now: i64,
) -> AppResult<Vec<Site>> {
    let excluded: HashSet<_> = excluded.iter().map(String::as_str).collect();
    let mut query = 128;
    loop {
        let history = store.suggest_history("", now, query)?;
        let exhausted = history.len() < query;
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut sites: Vec<Site> = Vec::new();
        for visit in history {
            let Some(host) = web_host(&visit.url) else {
                continue;
            };
            if excluded.contains(host.as_ref()) {
                continue;
            }
            if let Some(&index) = positions.get(host.as_ref()) {
                if sites[index].title.is_empty() && !visit.title.trim().is_empty() {
                    sites[index].title = visit.title;
                }
            } else if sites.len() < limit {
                let host = host.into_owned();
                positions.insert(host.clone(), sites.len());
                sites.push(Site {
                    host,
                    url: visit.url,
                    title: visit.title.trim().to_owned(),
                    icon: None,
                    pinned: false,
                });
            }
        }
        if exhausted || sites.len() == limit {
            return Ok(sites);
        }
        query *= 2;
    }
}

/// The page's one ordered set: Favorites in pin order, then Recent; 14 total.
/// Favorites show even when history no longer has them.
fn sites(store: &SessionStore, now: i64) -> AppResult<Vec<Site>> {
    let mut excluded = hidden_hosts(store)?;
    let mut sites: Vec<Site> = pinned_sites(store)?
        .into_iter()
        .take(SITE_LIMIT)
        .map(|pin| Site {
            host: pin.host,
            url: pin.url,
            title: pin.title,
            icon: None,
            pinned: true,
        })
        .collect();
    excluded.extend(sites.iter().map(|site| site.host.clone()));
    sites.extend(top_sites(store, &excluded, SITE_LIMIT - sites.len(), now)?);
    Ok(sites)
}

fn pin_site(store: &SessionStore, host: &str, now: i64) -> AppResult {
    let mut pinned = pinned_sites(store)?;
    if !pinned.iter().any(|pin| pin.host == host) {
        if pinned.len() >= SITE_LIMIT {
            return Err("You can pin up to 14 sites.".into());
        }
        let Some(site) = sites(store, now)?
            .into_iter()
            .find(|site| site.host == host)
        else {
            return Ok(());
        };
        pinned.push(Pinned {
            host: site.host,
            url: site.url,
            title: site.title,
        });
        save(store, PINNED, &pinned)?;
    }
    unhide_site(store, host)
}

fn unpin_site(store: &SessionStore, host: &str) -> AppResult {
    let mut pinned = pinned_sites(store)?;
    let before = pinned.len();
    pinned.retain(|pin| pin.host != host);
    if pinned.len() != before {
        save(store, PINNED, &pinned)?;
    }
    Ok(())
}

/// A hidden Favorite and the slot it had.
#[derive(Serialize, Deserialize)]
struct Undo {
    index: usize,
    pin: Pinned,
}

fn last_hidden_pin(store: &SessionStore) -> AppResult<Option<Undo>> {
    Ok(match store.pref(UNDO)? {
        Some(value) => serde_json::from_str(&value).unwrap_or(None),
        None => None,
    })
}

fn unhide_site(store: &SessionStore, host: &str) -> AppResult {
    let mut hidden = hidden_hosts(store)?;
    let before = hidden.len();
    hidden.retain(|entry| entry != host);
    if hidden.len() != before {
        save(store, HIDDEN, &hidden)?;
    }
    // Undo of a hidden Favorite restores it to its old slot.
    if let Some(undo) = last_hidden_pin(store)?.filter(|undo| undo.pin.host == host) {
        let mut pinned = pinned_sites(store)?;
        if pinned.len() < SITE_LIMIT && !pinned.iter().any(|pin| pin.host == host) {
            pinned.insert(undo.index.min(pinned.len()), undo.pin);
            save(store, PINNED, &pinned)?;
        }
        store.set_pref(UNDO, "null")?;
    }
    Ok(())
}

fn hide_site(store: &SessionStore, host: &str, now: i64) -> AppResult {
    if sites(store, now)?.iter().any(|site| site.host == host) {
        let mut hidden = hidden_hosts(store)?;
        if !hidden.iter().any(|entry| entry == host) {
            hidden.push(host.to_owned());
            save(store, HIDDEN, &hidden)?;
        }
        let pinned = pinned_sites(store)?;
        let undo = pinned
            .iter()
            .position(|pin| pin.host == host)
            .map(|index| Undo {
                index,
                pin: pinned[index].clone(),
            });
        store.set_pref(UNDO, &serde_json::to_string(&undo)?)?;
        unpin_site(store, host)?;
    }
    Ok(())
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
                _ => Value::Null,
            }));
        }
        let now = unix_now();
        match request {
            NewTabRequest::Sites => {
                let mut sites = sites(&self.store, now)?;
                for site in &mut sites {
                    site.icon = self.tile_icon(&site.host)?;
                }
                return Ok(Some(serde_json::to_value(sites)?));
            }
            NewTabRequest::Hide { host } => hide_site(&self.store, &host, now)?,
            NewTabRequest::Pin { host } => pin_site(&self.store, &host, now)?,
            NewTabRequest::Unpin { host } => unpin_site(&self.store, &host)?,
            NewTabRequest::Unhide { host } => unhide_site(&self.store, &host)?,
        }
        self.notify_pages(window, super::pages::PageData::NewTab)?;
        Ok(Some(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(sites: &[Site]) -> Vec<&str> {
        sites.iter().map(|site| site.host.as_str()).collect()
    }

    fn visit(store: &SessionStore, host: &str, time: i64) {
        store
            .record_visit(&format!("https://{host}/"), host, time)
            .unwrap();
    }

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
        let sites = top_sites(&store, &hidden_hosts(&store).unwrap(), SITE_LIMIT, 70).unwrap();
        assert_eq!(hosts(&sites), ["a.example", "b.example"]);
        assert_eq!(sites[0].url, "https://a.example/first");
        assert_eq!(sites[0].title, "A");
        assert!(sites.iter().all(|site| !site.pinned));
    }

    #[test]
    fn favorites_come_first_in_pin_order_then_recent() {
        let store = SessionStore::open_in_memory().unwrap();
        for (i, host) in ["a.example", "b.example", "c.example", "d.example"]
            .into_iter()
            .enumerate()
        {
            visit(&store, host, 10 + i as i64);
        }
        let before = sites(&store, 100).unwrap();
        assert_eq!(before.len(), 4);
        pin_site(&store, "b.example", 100).unwrap();
        pin_site(&store, "d.example", 100).unwrap();
        let list = sites(&store, 100).unwrap();
        assert_eq!(&hosts(&list)[..2], ["b.example", "d.example"]);
        assert_eq!(list.len(), 4);
        assert_eq!(
            list.iter().map(|site| site.pinned).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        // Pinning twice keeps one entry in place.
        pin_site(&store, "b.example", 100).unwrap();
        assert_eq!(pinned_sites(&store).unwrap().len(), 2);
    }

    #[test]
    fn the_set_is_capped_at_fourteen_with_favorites_first() {
        let store = SessionStore::open_in_memory().unwrap();
        for i in 0..20 {
            visit(&store, &format!("s{i}.example"), 10 + i);
        }
        assert_eq!(sites(&store, 100).unwrap().len(), SITE_LIMIT);
        let listed = sites(&store, 100).unwrap();
        let picks: Vec<String> = listed[6..13].iter().map(|s| s.host.clone()).collect();
        for host in &picks {
            pin_site(&store, host, 100).unwrap();
        }
        let list = sites(&store, 100).unwrap();
        assert_eq!(list.len(), SITE_LIMIT);
        assert_eq!(list.iter().filter(|site| site.pinned).count(), 7);
        assert!(list[..7].iter().all(|site| site.pinned));
        assert_eq!(list[0].host, picks[0]);
    }

    #[test]
    fn the_fifteenth_pin_is_an_error() {
        let store = SessionStore::open_in_memory().unwrap();
        for i in 0..16 {
            visit(&store, &format!("s{i}.example"), 10 + i);
        }
        let mut pinned = 0;
        while pinned < SITE_LIMIT {
            // Always pin from what the page currently shows.
            let next = sites(&store, 100)
                .unwrap()
                .into_iter()
                .find(|site| !site.pinned)
                .unwrap();
            pin_site(&store, &next.host, 100).unwrap();
            pinned += 1;
        }
        assert_eq!(pinned_sites(&store).unwrap().len(), SITE_LIMIT);
        let error = pin_site(&store, "s0.example", 100).unwrap_err();
        assert_eq!(error.to_string(), "You can pin up to 14 sites.");
        assert_eq!(pinned_sites(&store).unwrap().len(), SITE_LIMIT);
        // Re-pinning an existing favorite is fine.
        let first = pinned_sites(&store).unwrap().remove(0).host;
        pin_site(&store, &first, 100).unwrap();
    }

    #[test]
    fn pin_un_hides_and_hide_unpins_and_unhide_restores() {
        let store = SessionStore::open_in_memory().unwrap();
        visit(&store, "a.example", 10);
        visit(&store, "b.example", 20);
        pin_site(&store, "a.example", 100).unwrap();
        // Hide a favorite: gone from the page and from the favorites.
        hide_site(&store, "a.example", 100).unwrap();
        assert_eq!(hosts(&sites(&store, 100).unwrap()), ["b.example"]);
        assert!(pinned_sites(&store).unwrap().is_empty());
        assert_eq!(hidden_hosts(&store).unwrap(), ["a.example"]);
        // Hiding again does not duplicate.
        hide_site(&store, "a.example", 100).unwrap();
        assert_eq!(hidden_hosts(&store).unwrap().len(), 1);
        // Undo restores the Favorite, not just the site.
        unhide_site(&store, "a.example").unwrap();
        let after = sites(&store, 100).unwrap();
        assert_eq!(hosts(&after), ["a.example", "b.example"]);
        assert!(after[0].pinned);
        // Undo of a plain Recent site does not pin it.
        hide_site(&store, "b.example", 100).unwrap();
        unhide_site(&store, "b.example").unwrap();
        assert!(!sites(&store, 100).unwrap()[1].pinned);
        unpin_site(&store, "a.example").unwrap();
        // Pinning clears a leftover hidden entry (a hand-edited pref).
        store.set_pref(HIDDEN, r#"["a.example"]"#).unwrap();
        store
            .set_pref(
                PINNED,
                r#"[{"host":"a.example","url":"https://a.example/","title":"a"}]"#,
            )
            .unwrap();
        pin_site(&store, "a.example", 100).unwrap();
        assert!(hidden_hosts(&store).unwrap().is_empty());
        // Unpin and unhide are idempotent.
        unpin_site(&store, "nope.example").unwrap();
        ununhide(&store);
    }

    #[test]
    fn undo_puts_a_hidden_favorite_back_in_its_slot() {
        let store = SessionStore::open_in_memory().unwrap();
        for (host, time) in [("a.example", 10), ("b.example", 20), ("c.example", 30)] {
            visit(&store, host, time);
            pin_site(&store, host, 100).unwrap();
        }
        hide_site(&store, "b.example", 100).unwrap();
        assert_eq!(
            hosts(&sites(&store, 100).unwrap()),
            ["a.example", "c.example"]
        );
        unhide_site(&store, "b.example").unwrap();
        let pins: Vec<_> = pinned_sites(&store)
            .unwrap()
            .into_iter()
            .map(|pin| pin.host)
            .collect();
        assert_eq!(pins, ["a.example", "b.example", "c.example"]);
        // The record is consumed: a second unhide changes nothing.
        unpin_site(&store, "b.example").unwrap();
        unhide_site(&store, "b.example").unwrap();
        assert_eq!(pinned_sites(&store).unwrap().len(), 2);
    }

    fn ununhide(store: &SessionStore) {
        unhide_site(store, "nope.example").unwrap();
        unpin_site(store, "a.example").unwrap();
        unpin_site(store, "a.example").unwrap();
        assert!(pinned_sites(store).unwrap().is_empty());
    }

    #[test]
    fn pinning_an_unknown_host_is_a_no_op() {
        let store = SessionStore::open_in_memory().unwrap();
        visit(&store, "a.example", 10);
        pin_site(&store, "nope.example", 100).unwrap();
        hide_site(&store, "nope.example", 100).unwrap();
        assert!(pinned_sites(&store).unwrap().is_empty());
        assert!(hidden_hosts(&store).unwrap().is_empty());
        assert_eq!(store.pref(PINNED).unwrap(), None);
    }

    #[test]
    fn favorites_survive_cleared_history() {
        let store = SessionStore::open_in_memory().unwrap();
        store
            .record_visit("https://a.example/page", "Site A", 10)
            .unwrap();
        visit(&store, "b.example", 20);
        pin_site(&store, "a.example", 100).unwrap();
        store.clear_history(None).unwrap();
        let list = sites(&store, 100).unwrap();
        assert_eq!(hosts(&list), ["a.example"]);
        assert_eq!(list[0].url, "https://a.example/page");
        assert_eq!(list[0].title, "Site A");
        assert!(list[0].pinned);
    }
}
