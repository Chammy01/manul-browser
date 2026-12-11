use std::time::{Duration, Instant};

use manul_storage::{GroupColor, GroupRecord, Session, TabRecord};

pub const BLANK_URL: &str = "about:blank";
pub const SLEEP_CHECK_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Residency {
    Live,
    Suspended,
    Discarded,
}

/// M6: thresholds come from `Settings` (`None` = never).
pub fn sleeping_policy(
    inactive: Duration,
    playing_audio: bool,
    suspend_after: Option<Duration>,
    discard_after: Option<Duration>,
) -> Residency {
    if playing_audio {
        Residency::Live
    } else if discard_after.is_some_and(|limit| inactive > limit) {
        Residency::Discarded
    } else if suspend_after.is_some_and(|limit| inactive > limit) {
        Residency::Suspended
    } else {
        Residency::Live
    }
}

pub fn new_record(url: String) -> TabRecord {
    let title = if url == BLANK_URL || manul_engine::is_new_tab_url(&url) {
        "New Tab"
    } else {
        &url
    };
    TabRecord {
        title: title.into(),
        url,
        group_id: None,
        container: None,
        pinned: false,
    }
}

#[derive(Default)]
pub struct PageCounters {
    pub blocked: i32,
    pub upgraded: i32,
    pub stripped: i32,
}

#[derive(Default)]
pub struct TabFindState {
    pub open: bool,
    pub text: String,
    pub match_case: bool,
    pub result: Option<(i32, i32)>,
}

pub struct Tab {
    pub id: i32,
    pub record: TabRecord,
    pub residency: Residency,
    pub last_active: Instant,
    pub loading: bool,
    pub counters: PageCounters,
    pub navigation_start: bool,
    pub rewrite_origin: Option<String>,
    pub next_upgrade: bool,
    pub next_strip: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    // ---- M8 ----
    pub audio_playing: bool,
    pub muted: bool,
    /// The renderer died; cleared when the tab loads again (W1).
    pub crashed: bool,
    pub find: TabFindState,
    pub load_progress: f32,
}

impl Tab {
    fn new(id: i32, record: TabRecord, now: Instant) -> Self {
        Self {
            id,
            record,
            residency: Residency::Discarded,
            last_active: now,
            loading: false,
            counters: PageCounters::default(),
            navigation_start: false,
            rewrite_origin: None,
            next_upgrade: false,
            next_strip: false,
            can_go_back: false,
            can_go_forward: false,
            audio_playing: false,
            muted: false,
            crashed: false,
            find: TabFindState::default(),
            load_progress: 0.0,
        }
    }

    /// Forget live-WebView state after its view was dropped (sleep/discard).
    pub fn forget_view(&mut self) {
        self.loading = false;
        self.navigation_start = false;
        self.rewrite_origin = None;
        self.next_upgrade = false;
        self.next_strip = false;
        self.can_go_back = false;
        self.can_go_forward = false;
        self.audio_playing = false;
        self.load_progress = 0.0;
        self.find.result = None;
    }
}

pub struct TabManager {
    pub tabs: Vec<Tab>,
    pub groups: Vec<GroupRecord>,
    active: usize,
    next_tab_id: i32,
    next_group_id: u32,
    /// URL of the replacement tab when the last one closes (M4: private NTP).
    blank_url: String,
}

impl TabManager {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn restore(session: Session, now: Instant) -> Self {
        Self::restore_with_blank(session, now, BLANK_URL)
    }

    /// Like `restore`, with a custom new-tab URL (private windows).
    pub fn restore_with_blank(mut session: Session, now: Instant, blank_url: &str) -> Self {
        // M8: pinned tabs first (also repairs hand-edited or older data).
        session.normalize_pins();
        let mut groups = session.groups;
        let next_group_id = groups.iter().map(|group| group.id).max().unwrap_or(0) + 1;
        let mut records = session.tabs;
        if records.is_empty() {
            records.push(new_record(blank_url.into()));
        }
        for record in &mut records {
            if !groups.iter().any(|group| Some(group.id) == record.group_id) {
                record.group_id = None;
            }
            // v0.2.0: a persisted reader URL (hand-edited or older data)
            // restores as its source page, never as the reader.
            if manul_engine::is_reader_url(&record.url) {
                record.url = manul_engine::reader_source_url(&record.url)
                    .unwrap_or_else(|| blank_url.to_string());
            }
        }
        groups.retain(|group| records.iter().any(|tab| tab.group_id == Some(group.id)));
        let tabs: Vec<_> = records
            .into_iter()
            .enumerate()
            .map(|(index, record)| Tab::new(index as i32, record, now))
            .collect();
        let active = session.active.min(tabs.len() - 1);
        let next_tab_id = tabs.len() as i32;
        Self {
            tabs,
            groups,
            active,
            next_tab_id,
            next_group_id,
            blank_url: blank_url.into(),
        }
    }

    pub fn session(&self) -> Session {
        Session {
            // v0.2.0: manul://reader URLs are never persisted; the source
            // page (or the blank page when it no longer parses) stands in.
            tabs: self
                .tabs
                .iter()
                .map(|tab| {
                    let mut record = tab.record.clone();
                    if manul_engine::is_reader_url(&record.url) {
                        record.url = manul_engine::reader_source_url(&record.url)
                            .unwrap_or_else(|| self.blank_url.clone());
                    }
                    record
                })
                .collect(),
            groups: self.groups.clone(),
            active: self.active,
        }
    }

    pub fn active(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn find_mut(&mut self, id: i32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn add(&mut self, mut record: TabRecord, after: i32, now: Instant) -> i32 {
        if !self
            .groups
            .iter()
            .any(|group| Some(group.id) == record.group_id)
        {
            record.group_id = None;
        }
        let pinned = self.tabs.iter().take_while(|tab| tab.record.pinned).count();
        let after = self.index(after).map_or(self.tabs.len(), |index| {
            let group = self.tabs[index].record.group_id;
            if group.is_some() && group != record.group_id {
                self.tabs
                    .iter()
                    .rposition(|tab| tab.record.group_id == group)
                    .unwrap_or(index)
                    + 1
            } else {
                index + 1
            }
        });
        let index = if record.pinned {
            record.group_id = None;
            after.min(pinned)
        } else {
            after.max(pinned)
        };
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(index, Tab::new(id, record, now));
        if index <= self.active {
            self.active += 1;
        }
        id
    }

    pub fn select(&mut self, id: i32, now: Instant) -> bool {
        let Some(index) = self.index(id) else {
            return false;
        };
        self.tabs[self.active].last_active = now;
        self.active = index;
        self.tabs[index].last_active = now;
        true
    }

    pub fn adjacent(&self, forward: bool) -> i32 {
        let len = self.tabs.len();
        let offset = if forward { 1 } else { len - 1 };
        self.tabs[(self.active + offset) % len].id
    }

    pub fn close(&mut self, id: i32, now: Instant) -> Option<TabRecord> {
        let index = self.index(id)?;
        let closed = self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(
                self.next_tab_id,
                new_record(self.blank_url.clone()),
                now,
            ));
            self.next_tab_id += 1;
        }
        if index < self.active {
            self.active -= 1;
        }
        if index == self.active {
            self.active = self.active.min(self.tabs.len() - 1);
            self.tabs[self.active].last_active = now;
        }
        self.remove_empty_groups();
        Some(closed.record)
    }

    pub fn toggle_pin(&mut self, id: i32) {
        let Some(index) = self.index(id) else { return };
        let active = self.active().id;
        let mut tab = self.tabs.remove(index);
        tab.record.pinned = !tab.record.pinned;
        tab.record.group_id = None;
        let boundary = self.tabs.iter().take_while(|tab| tab.record.pinned).count();
        self.tabs.insert(boundary, tab);
        self.active = self.index(active).expect("active tab still exists");
        self.remove_empty_groups();
    }

    pub fn reorder(&mut self, id: i32, anchor: i32, after: bool) {
        let (Some(from), Some(to)) = (self.index(id), self.index(anchor)) else {
            return;
        };
        let source = &self.tabs[from].record;
        let target = &self.tabs[to].record;
        if from == to
            || source.pinned != target.pinned
            || (source.group_id.is_some() && source.group_id != target.group_id)
        {
            return;
        }
        let boundary = if source.group_id.is_none() && target.group_id.is_some() {
            if after {
                self.tabs
                    .iter()
                    .rposition(|tab| tab.record.group_id == target.group_id)
                    .unwrap_or(to)
                    + 1
            } else {
                self.tabs
                    .iter()
                    .position(|tab| tab.record.group_id == target.group_id)
                    .unwrap_or(to)
            }
        } else {
            to + usize::from(after)
        };
        let active = self.active().id;
        let tab = self.tabs.remove(from);
        self.tabs
            .insert(boundary - usize::from(from < boundary), tab);
        self.active = self.index(active).expect("active tab still exists");
    }

    pub fn create_group(&mut self, tab_id: i32) -> bool {
        let Some(index) = self.index(tab_id) else {
            return false;
        };
        if self.tabs[index].record.pinned {
            return false;
        }
        const COLORS: [GroupColor; 4] = [
            GroupColor::Teal,
            GroupColor::Blue,
            GroupColor::Lavender,
            GroupColor::Primary,
        ];
        let id = self.next_group_id;
        self.next_group_id += 1;
        self.tabs[index].record.group_id = Some(id);
        self.groups.push(GroupRecord {
            id,
            name: format!("Group {id}"),
            color: COLORS[((id - 1) as usize) % COLORS.len()],
            collapsed: false,
        });
        self.remove_empty_groups();
        true
    }

    pub fn ungroup(&mut self, id: i32) -> bool {
        let changed = self
            .find_mut(id)
            .is_some_and(|tab| tab.record.group_id.take().is_some());
        if changed {
            self.remove_empty_groups();
        }
        changed
    }

    pub fn toggle_collapsed(&mut self, id: u32) -> bool {
        let Some(group) = self.groups.iter_mut().find(|group| group.id == id) else {
            return false;
        };
        group.collapsed = !group.collapsed;
        true
    }

    fn index(&self, id: i32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn remove_empty_groups(&mut self) {
        self.groups.retain(|group| {
            self.tabs
                .iter()
                .any(|tab| tab.record.group_id == Some(group.id))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(manager: &mut TabManager, now: Instant) -> i32 {
        manager.add(
            new_record("https://example.org".into()),
            manager.active().id,
            now,
        )
    }

    #[test]
    fn add_select_and_close() {
        let now = Instant::now();
        let mut tabs = TabManager::restore(Session::default(), now);
        let initial = tabs.active().id;
        let second = add(&mut tabs, now);
        assert_eq!(tabs.active().id, initial);
        assert!(tabs.select(second, now));
        assert_eq!(tabs.session().active, 1);
        assert_eq!(tabs.close(initial, now).unwrap().url, BLANK_URL);
        assert_eq!(tabs.active().id, second);
        assert!(tabs.close(second, now).is_some());
        assert_eq!(tabs.active().record.url, BLANK_URL);
        assert_ne!(tabs.active().id, second);
    }

    #[test]
    fn pinning_moves_to_prefix_and_keeps_active_identity() {
        let now = Instant::now();
        let mut manager = TabManager::restore(Session::default(), now);
        let first = manager.active().id;
        let second = add(&mut manager, now);
        assert!(manager.create_group(second));
        manager.select(second, now);
        manager.toggle_pin(second);
        assert_eq!(manager.active().id, second);
        assert_eq!(manager.tabs[0].id, second);
        assert!(manager.tabs[0].record.pinned);
        assert!(manager.groups.is_empty());
        let third = add(&mut manager, now);
        manager.reorder(third, second, false);
        assert_eq!(manager.tabs[0].id, second);
        assert_eq!(manager.tabs.last().unwrap().id, first);
        manager.toggle_pin(second);
        assert!(!manager.tabs[0].record.pinned);
    }

    #[test]
    fn find_state_follows_the_tab_across_selection_and_discard() {
        let now = Instant::now();
        let mut manager = TabManager::restore(Session::default(), now);
        let first = manager.active().id;
        let second = add(&mut manager, now);
        let tab = manager.find_mut(first).unwrap();
        tab.find.open = true;
        tab.find.text = "ferry".into();
        tab.find.match_case = true;
        tab.find.result = Some((0, 3));
        tab.forget_view();
        manager.select(second, now);
        assert!(!manager.active().find.open);
        manager.select(first, now);
        assert_eq!(manager.active().find.text, "ferry");
        assert!(manager.active().find.open && manager.active().find.match_case);
        assert_eq!(manager.active().find.result, None);
    }

    #[test]
    fn adjacent_wraps_around() {
        let now = Instant::now();
        let mut tabs = TabManager::restore(Session::default(), now);
        let first = tabs.active().id;
        let last = add(&mut tabs, now);
        assert_eq!(tabs.adjacent(false), last);
        assert!(tabs.select(last, now));
        assert_eq!(tabs.adjacent(true), first);
    }

    #[test]
    fn closing_the_active_tab_prefers_the_right_neighbour_then_left() {
        let now = Instant::now();
        let mut tabs = TabManager::restore(Session::default(), now);
        let first = tabs.active().id;
        let middle = add(&mut tabs, now);
        tabs.select(middle, now);
        let last = add(&mut tabs, now);
        tabs.close(middle, now);
        assert_eq!(tabs.active().id, last);
        tabs.close(last, now);
        assert_eq!(tabs.active().id, first);
    }

    #[test]
    fn group_creation_collapse_and_empty_group_removal() {
        let now = Instant::now();
        let mut tabs = TabManager::restore(Session::default(), now);
        let first = tabs.active().id;
        let second = add(&mut tabs, now);
        assert!(tabs.create_group(first));
        let group = tabs.groups[0].id;
        assert_eq!(tabs.groups[0].name, "Group 1");
        assert_eq!(tabs.groups[0].color, GroupColor::Teal);
        assert!(tabs.toggle_collapsed(group));
        assert!(tabs.groups[0].collapsed);
        assert!(tabs.create_group(second));
        assert_eq!(tabs.groups[1].color, GroupColor::Blue);
        assert!(tabs.ungroup(first));
        assert_eq!(tabs.groups.len(), 1);
        tabs.close(second, now);
        assert!(tabs.groups.is_empty());
    }

    #[test]
    fn reader_urls_are_never_persisted_or_restored() {
        let source = "https://example.org/story";
        let reader = manul_engine::reader_url_for(source);
        let mut manager = TabManager::restore(
            Session {
                tabs: vec![new_record(reader.clone())],
                ..Session::default()
            },
            Instant::now(),
        );
        // Restore maps it back to the source page…
        assert_eq!(manager.active().record.url, source);
        // …and saving a live reader tab writes the source, not the reader.
        manager.tabs[0].record.url = reader;
        assert_eq!(manager.session().tabs[0].url, source);
        // An undecodable carried source falls back to the blank page.
        manager.tabs[0].record.url =
            "https://manul.localhost/reader?src=javascript%3Aalert(1)".into();
        assert_eq!(manager.session().tabs[0].url, BLANK_URL);
    }

    #[test]
    fn restored_tabs_start_discarded() {
        let session = Session {
            tabs: vec![
                new_record(BLANK_URL.into()),
                new_record("https://example.org".into()),
            ],
            active: 1,
            ..Session::default()
        };
        let tabs = TabManager::restore(session.clone(), Instant::now());
        assert_eq!(tabs.session(), session);
        assert!(
            tabs.tabs
                .iter()
                .all(|tab| tab.residency == Residency::Discarded)
        );
    }

    #[test]
    fn sleeping_policy_observes_thresholds_and_audio() {
        const SUSPEND_AFTER: Duration = Duration::from_secs(5 * 60);
        const DISCARD_AFTER: Duration = Duration::from_secs(30 * 60);
        let policy = |inactive, audio| {
            sleeping_policy(inactive, audio, Some(SUSPEND_AFTER), Some(DISCARD_AFTER))
        };
        let second = Duration::from_secs(1);
        assert_eq!(policy(SUSPEND_AFTER, false), Residency::Live);
        assert_eq!(policy(SUSPEND_AFTER + second, false), Residency::Suspended);
        assert_eq!(policy(DISCARD_AFTER, false), Residency::Suspended);
        assert_eq!(policy(DISCARD_AFTER + second, false), Residency::Discarded);
        assert_eq!(policy(DISCARD_AFTER + second, true), Residency::Live);
        let hour = Duration::from_secs(3600);
        assert_eq!(sleeping_policy(hour, false, None, None), Residency::Live);
        assert_eq!(
            sleeping_policy(hour, false, None, Some(DISCARD_AFTER)),
            Residency::Discarded
        );
    }
}
