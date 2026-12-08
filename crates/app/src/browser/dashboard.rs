//! IPC for the Shields dashboard and its on-demand memory meter.

use std::{collections::BTreeMap, rc::Rc, time::Duration};

use manul_engine::ProcessUsage;
use manul_storage::StatsRange;
use manul_ui::AppWindow;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{AppResult, Browser, Residency, unix_now};

#[derive(Deserialize)]
#[serde(tag = "type", content = "payload")]
enum DashboardRequest {
    #[serde(rename = "dashboard.summary")]
    Summary {
        range: Range,
        #[serde(rename = "utcOffset")]
        utc_offset: i32,
    },
    #[serde(rename = "dashboard.status")]
    Status,
    #[serde(rename = "dashboard.memory")]
    Memory,
    #[serde(rename = "dashboard.tabs")]
    Tabs,
    /// Heaviest tabs "Sleep": discard that tab's WebView now.
    #[serde(rename = "dashboard.sleep")]
    Sleep {
        #[serde(default)]
        id: Option<i32>,
        #[serde(default)]
        tab_ids: Vec<i32>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Range {
    Today,
    Week,
    Month,
    All,
}

impl Browser {
    pub(super) fn dashboard_request(
        &mut self,
        _window: &AppWindow,
        tab: i32,
        generation: u64,
        request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        let response = match serde_json::from_value(request)? {
            DashboardRequest::Summary { range, utc_offset } => {
                if !(-86400..=86400).contains(&utc_offset) {
                    return Err("Invalid UTC offset.".into());
                }
                let range = match range {
                    Range::Today => StatsRange::Today,
                    Range::Week => StatsRange::Week,
                    Range::Month => StatsRange::Month,
                    Range::All => StatsRange::All,
                };
                serde_json::to_value(self.store.stats_summary(range, unix_now(), utc_offset)?)?
            }
            DashboardRequest::Status => {
                let shields = self.shields.borrow();
                let privacy = self.privacy.prefs();
                json!({
                    "shields": shields.prefs.block_ads_trackers,
                    "shieldsOff": shields.disabled_hosts.len(),
                    "upgradeHttps": shields.prefs.upgrade_https,
                    "fingerprint": privacy.fingerprint_protection,
                    "fingerprintOff": self.store.fingerprint_off_hosts()?.len(),
                    "cookieAutodelete": privacy.cookie_autodelete,
                    "doh": "Windows system",
                    "webrtc": "Public interface only",
                })
            }
            DashboardRequest::Sleep { id, tab_ids } => {
                for id in id.into_iter().chain(tab_ids) {
                    self.sleep_tab(id)?;
                }
                Value::Null
            }
            DashboardRequest::Tabs => {
                if self.tabs.active().id != tab {
                    return Ok(Some(json!([])));
                }
                let tabs = self.memory_tabs();
                let owner = self.engine.generation();
                let request_id = request_id.to_owned();
                let dispatch = Rc::downgrade(&self.dispatch);
                self.engine.page_memory(Box::new(move |result| {
                    slint::Timer::single_shot(Duration::ZERO, move || {
                        let Some(browser) = dispatch
                            .upgrade()
                            .and_then(|dispatch| dispatch.browser.upgrade())
                        else {
                            return;
                        };
                        let Ok(browser) = browser.try_borrow() else {
                            return;
                        };
                        if browser.engine.generation() == owner {
                            let response = result
                                .map(|processes| json!(attribute(&processes, &tabs)))
                                .map_err(Into::into);
                            let _ = browser.page_reply(tab, generation, &request_id, response);
                        }
                    });
                }));
                return Ok(None);
            }
            DashboardRequest::Memory => {
                let memory = self.engine.process_memory()?;
                let (mut live, mut suspended, mut discarded) = (0, 0, 0);
                for tab in &self.tabs.tabs {
                    match tab.residency {
                        Residency::Live => live += 1,
                        Residency::Suspended => suspended += 1,
                        Residency::Discarded => discarded += 1,
                    }
                }
                json!({
                    "total": memory.total(),
                    "browser": memory.browser,
                    "renderers": memory.renderers,
                    "gpu": memory.gpu,
                    "other": memory.other,
                    "live": live,
                    "suspended": suspended,
                    "discarded": discarded,
                })
            }
        };
        Ok(Some(response))
    }
}

#[derive(Clone)]
pub(super) struct MemoryTab {
    pub(super) frame: Option<u32>,
    id: i32,
    title: String,
    host: String,
    private: bool,
    active: bool,
    sleeping: bool,
    current_window: bool,
}

impl Browser {
    pub(super) fn memory_tabs(&self) -> Vec<MemoryTab> {
        let mut tabs = self.window_memory_tabs(true);
        for dispatch in self
            .windows
            .borrow()
            .iter()
            .filter_map(std::rc::Weak::upgrade)
        {
            if Rc::ptr_eq(&dispatch, &self.dispatch) {
                continue;
            }
            if let Some(browser) = dispatch.browser.upgrade()
                && let Ok(browser) = browser.try_borrow()
                && !browser.closed
            {
                tabs.extend(browser.window_memory_tabs(false));
            }
        }
        tabs
    }

    fn window_memory_tabs(&self, current_window: bool) -> Vec<MemoryTab> {
        self.tabs
            .tabs
            .iter()
            .map(|tab| MemoryTab {
                frame: self
                    .views
                    .get(&tab.id)
                    .and_then(|view| view.view.main_frame_id()),
                id: tab.id,
                title: if self.kind.is_private() {
                    String::new()
                } else {
                    tab.record.title.clone()
                },
                host: if self.kind.is_private() {
                    String::new()
                } else {
                    crate::shields::web_host(&tab.record.url)
                        .map(|host| host.into_owned())
                        .unwrap_or_default()
                },
                private: self.kind.is_private(),
                active: tab.id == self.tabs.active().id,
                // "Sleeping" is what Sleep tab does (discard); suspended tabs keep a process.
                sleeping: tab.residency == Residency::Discarded,
                current_window,
            })
            .collect()
    }
}

#[derive(serde::Serialize, Default)]
struct ProcessRow {
    /// "tab", "shared", "private", "other" or "sleeping" (no live process).
    kind: &'static str,
    label: String,
    /// Host of a single-tab row; empty otherwise.
    host: String,
    /// Titles of the tabs sharing a process ("shared" rows only).
    tabs: Vec<String>,
    /// The row holds the tab showing this dashboard.
    this_page: bool,
    bytes: u64,
    processes: usize,
    sleeping: bool,
    tab_ids: Vec<i32>,
}

fn tab_title(tab: &MemoryTab) -> String {
    if tab.title.is_empty() {
        "Untitled tab".into()
    } else {
        tab.title.clone()
    }
}

fn attribute(processes: &[ProcessUsage], tabs: &[MemoryTab]) -> Vec<ProcessRow> {
    let mut unique: BTreeMap<u32, (u64, Vec<u32>)> = BTreeMap::new();
    for process in processes {
        let (bytes, frames) = unique.entry(process.pid).or_default();
        *bytes = (*bytes).max(process.private_bytes);
        frames.extend_from_slice(&process.main_frame_ids);
    }
    let mut rows = Vec::new();
    let private_tabs = tabs.iter().filter(|tab| tab.private).count();
    let mut private = ProcessRow {
        kind: "private",
        label: format!(
            "Private windows · {private_tabs} {}",
            if private_tabs == 1 { "tab" } else { "tabs" }
        ),
        ..ProcessRow::default()
    };
    let mut orphan = ProcessRow {
        kind: "other",
        label: "Not tied to a tab".into(),
        ..ProcessRow::default()
    };
    let mut seen = std::collections::HashSet::new();
    for (bytes, frames) in unique.into_values() {
        let mut associated: Vec<_> = tabs
            .iter()
            .filter(|tab| tab.frame.is_some_and(|frame| frames.contains(&frame)))
            .collect();
        if associated.is_empty() {
            orphan.bytes += bytes;
            orphan.processes += 1;
            continue;
        }
        associated.retain(|tab| !tab.private);
        if associated.is_empty() {
            private.bytes += bytes;
            private.processes += 1;
            continue;
        }
        seen.extend(associated.iter().filter_map(|tab| tab.frame));
        let shared = associated.len() > 1;
        rows.push(ProcessRow {
            kind: if shared { "shared" } else { "tab" },
            label: if shared {
                format!("{} tabs share this process", associated.len())
            } else {
                tab_title(associated[0])
            },
            host: if shared {
                String::new()
            } else {
                associated[0].host.clone()
            },
            tabs: if shared {
                associated.iter().map(|tab| tab_title(tab)).collect()
            } else {
                Vec::new()
            },
            this_page: associated
                .iter()
                .any(|tab| tab.current_window && tab.active),
            bytes,
            processes: 1,
            sleeping: associated.iter().all(|tab| tab.sleeping),
            tab_ids: associated
                .iter()
                .filter(|tab| tab.current_window && !tab.active && !tab.sleeping)
                .map(|tab| tab.id)
                .collect(),
        });
    }
    if tabs.iter().any(|tab| tab.private) {
        rows.push(private);
    }
    if orphan.processes != 0 {
        rows.push(orphan);
    }
    rows.extend(
        tabs.iter()
            .filter(|tab| {
                !tab.private
                    && tab.sleeping
                    && !tab.frame.is_some_and(|frame| seen.contains(&frame))
            })
            .map(|tab| ProcessRow {
                kind: "sleeping",
                label: tab_title(tab),
                host: tab.host.clone(),
                sleeping: true,
                ..ProcessRow::default()
            }),
    );
    rows.sort_by_key(|row| std::cmp::Reverse(row.bytes));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_attribution_counts_shared_pids_once_and_redacts_private_tabs() {
        let a = ProcessUsage {
            pid: 1,
            private_bytes: 10,
            main_frame_ids: vec![1, 2],
        };
        let b = ProcessUsage {
            pid: 2,
            private_bytes: 20,
            main_frame_ids: vec![3],
        };
        let tabs = (1..=3)
            .map(|id| MemoryTab {
                frame: Some(id as u32),
                id,
                title: format!("Title {id}"),
                host: String::new(),
                private: id == 3,
                active: id == 1,
                sleeping: false,
                current_window: true,
            })
            .collect::<Vec<_>>();
        let rows = attribute(&[a.clone(), a, b], &tabs);
        assert_eq!(rows.iter().map(|row| row.bytes).sum::<u64>(), 30);
        assert_eq!(rows[0].label, "Private windows · 1 tab");
        assert_eq!(rows[1].label, "2 tabs share this process");
        assert_eq!(rows[1].kind, "shared");
        assert_eq!(rows[1].tabs, ["Title 1", "Title 2"]);
        assert!(rows[1].this_page);
        assert_eq!(rows[1].tab_ids, [2]);
    }
}
