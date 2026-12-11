//! v0.1.10 address bar suggestions: visited pages, recent searches and the
//! "search with" row, shown when the field is focused and as you type.
//!
//! The popup is a no-activate window (like the tab hover card): the address
//! field keeps the keyboard, so the arrows, Enter and Esc arrive from the main
//! window as `SuggestAction`s and the popup only draws the list.

use std::{rc::Rc, time::Duration};

use manul_engine::{display_url, is_search_query};
use manul_ui::{AddressSuggest, AppWindow, SuggestRow};
use slint::{
    ComponentHandle, LogicalSize, ModelRc, PhysicalPosition, Timer, TimerMode, VecModel,
    winit_030::WinitWindowAccessor,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE,
};

use super::{Action, AppResult, Browser, site::popup_geometry, unix_now, web_host, window_hwnd};

/// History pages, then recent searches, then the typed row: at most this many.
const HISTORY_ROWS: usize = 4;
const SEARCH_ROWS: usize = 3;
/// v0.2.0: open tabs, bookmarks and history share one ranked page list,
/// capped like history was, so the popup's total size is unchanged.
/// Fetches overshoot so dedupe and internal-URL filtering cannot starve it.
const PAGE_ROWS: usize = HISTORY_ROWS;
const FETCH_ROWS: usize = 8;
/// Matches the exit transition in `address-suggest.slint` (`Motion.quick`).
const CLOSE_DELAY: Duration = Duration::from_millis(120);
/// How long a focus/activation loss must persist before it hides the popup.
/// Showing the popup can itself blip the main window's activation; a loss
/// that is undone inside this grace (the usual case) never hides it, while a
/// real loss (page click, Alt-Tab, Esc moving focus) hides it on expiry.
const DEACTIVATION_GRACE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct SuggestState {
    popup: Option<AddressSuggest>,
    open: bool,
    entries: Vec<Entry>,
    selected: Option<usize>,
    /// What the user typed, restored when the highlight leaves the list.
    typed: String,
    /// v0.2.0: the inline completion currently shown after `typed`, if any.
    inline_completion: Option<String>,
    closing: Timer,
    visibility: SuggestVisibility,
}

/// Popup visibility as a pure function of explicit inputs, with hysteresis:
/// a focus/activation loss only hides the popup once it is confirmed by
/// `DeactivationExpired` for the epoch the loss began in. Restoring focus or
/// activation before expiry cancels the pending hide, so a transient blip
/// caused by showing the popup itself cannot toggle it closed (which would
/// restore focus, reopen it, and loop). Explicit dismissal (Esc, activating
/// a row) and an empty suggestion list hide immediately.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SuggestVisibility {
    address_focused: bool,
    window_active: bool,
    suggestion_count: usize,
    user_dismissed: bool,
    visible: bool,
    pending_epoch: Option<u64>,
    epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuggestVisibilityEvent {
    AddressFocus(bool),
    WindowActive(bool),
    Suggestions(usize),
    Edited,
    Dismiss,
    DeactivationExpired(u64),
}

impl SuggestVisibility {
    fn should_show(self) -> bool {
        self.address_focused
            && self.window_active
            && self.suggestion_count > 0
            && !self.user_dismissed
    }

    /// Applies one event. Returns the epoch to schedule a deactivation
    /// confirmation for when this event began a pending hide.
    fn apply(&mut self, event: SuggestVisibilityEvent) -> Option<u64> {
        match event {
            SuggestVisibilityEvent::AddressFocus(true) => {
                self.address_focused = true;
                self.window_active = true;
                self.user_dismissed = false;
                self.pending_epoch = None;
                self.visible = self.should_show();
            }
            SuggestVisibilityEvent::AddressFocus(false) => {
                self.address_focused = false;
                return self.begin_deactivation();
            }
            SuggestVisibilityEvent::WindowActive(true) => {
                self.window_active = true;
                if self.address_focused {
                    self.pending_epoch = None;
                    self.visible = self.should_show();
                }
            }
            SuggestVisibilityEvent::WindowActive(false) => {
                self.window_active = false;
                return self.begin_deactivation();
            }
            SuggestVisibilityEvent::Suggestions(count) => {
                self.suggestion_count = count;
                if count == 0 {
                    self.pending_epoch = None;
                    self.visible = false;
                } else if self.pending_epoch.is_none() {
                    self.visible = self.should_show();
                }
            }
            SuggestVisibilityEvent::Edited => {
                self.address_focused = true;
                self.window_active = true;
                self.user_dismissed = false;
                self.pending_epoch = None;
                self.visible = self.should_show();
            }
            SuggestVisibilityEvent::Dismiss => {
                self.user_dismissed = true;
                self.pending_epoch = None;
                self.visible = false;
            }
            SuggestVisibilityEvent::DeactivationExpired(epoch) => {
                if self.pending_epoch == Some(epoch) {
                    self.pending_epoch = None;
                    self.visible = self.should_show();
                }
            }
        }
        None
    }

    fn begin_deactivation(&mut self) -> Option<u64> {
        if self.visible && self.pending_epoch.is_none() {
            self.epoch = self.epoch.wrapping_add(1);
            self.pending_epoch = Some(self.epoch);
            return Some(self.epoch);
        }
        None
    }
}

/// What a row does, and what deleting it deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Page {
        url: String,
    },
    /// v0.2.0: a bookmark; opening it navigates like a history page.
    Bookmark {
        url: String,
    },
    /// v0.2.0: an open tab in this window; choosing it switches instead.
    SwitchTab {
        id: i32,
        url: String,
    },
    Search {
        id: i64,
        query: String,
    },
    /// The default match: exactly what Enter does with the typed text.
    Typed(String),
}

impl Entry {
    /// Text the address field previews while the row is highlighted.
    fn preview(&self) -> String {
        match self {
            Self::Page { url } | Self::Bookmark { url } | Self::SwitchTab { url, .. } => {
                display_url(url)
            }
            Self::Search { query, .. } | Self::Typed(query) => query.clone(),
        }
    }

    fn removable(&self) -> bool {
        matches!(self, Self::Page { .. } | Self::Search { .. })
    }
}

pub(super) enum SuggestAction {
    /// The address field gained or lost focus (its text is selected on gain).
    AddressFocus(bool),
    /// The main window gained or lost activation.
    WindowActive(bool),
    /// A deactivation grace period elapsed; carries the reducer epoch.
    DeactivationExpired(u64),
    Edited(String),
    Move(i32),
    Activate(Option<usize>),
    Remove(usize),
    /// Explicit dismissal (Esc in the field, choosing a row).
    Dismiss,
    /// The main window moved or resized: keep the popup aligned under it.
    Reposition,
    /// A press landed on the main window; `true` when it was inside the
    /// address box. Reconciles the physical popup with the reducer so a
    /// stranded HWND (visible but thought closed, or vice versa) heals on
    /// the next click instead of only on a fresh focus gain.
    Reconcile(bool),
}

/// The next highlight for an arrow key. The cycle is
/// `None -> 0 -> 1 -> ... -> n-1 -> None`; Up runs it backwards.
fn step(selected: Option<usize>, delta: i32, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    // Positions: None (the typed text), then each row.
    let slots = count as i32 + 1;
    let current = selected.map_or(-1, |index| index as i32);
    let shifted = (current + 1 + delta).rem_euclid(slots) - 1;
    usize::try_from(shifted).ok()
}

/// Split `title` into the part that matches `query` at its start (bold) and
/// the rest. No match gives an empty lead.
fn split_match(title: &str, query: &str) -> (String, String) {
    let length = query.chars().count();
    let head: String = title.chars().take(length).collect();
    if length > 0 && head.to_lowercase() == query.to_lowercase() {
        (head, title.chars().skip(length).collect())
    } else {
        (String::new(), title.to_owned())
    }
}

/// Where a page candidate came from. The bonus breaks (and, at equal match
/// score, decides) the order between sources; a tab also wins dedupe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Tab,
    Bookmark,
    History,
}

impl SourceKind {
    fn bonus(self) -> i64 {
        match self {
            Self::Tab => 25,
            Self::Bookmark => 12,
            Self::History => 0,
        }
    }

    /// Dedupe preference: lower wins.
    fn priority(self) -> u8 {
        match self {
            Self::Tab => 0,
            Self::Bookmark => 1,
            Self::History => 2,
        }
    }
}

/// One ranked page candidate (tab, bookmark or history row).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    source: SourceKind,
    /// Open-tab id for `SourceKind::Tab`, else -1.
    tab_id: i32,
    title: String,
    url: String,
    /// Palette match score (0..=4) against the typed query.
    score: u8,
    /// Input order; each source is fed most-relevant first, so this is the
    /// within-source recency/frecency tiebreak.
    seq: usize,
}

impl Candidate {
    fn total(&self) -> i64 {
        i64::from(self.score) * 10 + self.source.bonus()
    }
}

/// The URL with any scheme and a leading `www.` removed (case preserved):
/// the form inline completion matches and fills against.
fn strip_scheme_www(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    match rest.get(..4) {
        Some(prefix) if prefix.eq_ignore_ascii_case("www.") => &rest[4..],
        _ => rest,
    }
    .to_owned()
}

/// Dedupe key: scheme/`www.`-stripped, fragment and trailing slashes
/// dropped, lowercased — `https://www.Example.com/a/` and
/// `http://example.com/a#top` are the same page here.
fn normalize_url_key(url: &str) -> String {
    let stripped = strip_scheme_www(url);
    let no_fragment = stripped.split('#').next().unwrap_or(&stripped);
    no_fragment.trim_end_matches('/').to_lowercase()
}

/// Orders candidates by match then source, dedupes by normalized URL
/// (first = highest ranked wins), and caps the list. A private window
/// keeps only its own tabs: bookmarks and history never leak into it.
fn rank_candidates(candidates: Vec<Candidate>, private: bool, limit: usize) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = candidates
        .into_iter()
        .filter(|c| !private || c.source == SourceKind::Tab)
        .collect();
    // Dedupe first by source (tab > bookmark > history), so an open tab is
    // never hidden behind a better-matching bookmark or history row for the
    // same page; the kept row takes the best match score of its duplicates.
    candidates.sort_by_key(|c| (c.source.priority(), std::cmp::Reverse(c.score), c.seq));
    let mut kept: Vec<Candidate> = Vec::with_capacity(candidates.len());
    let mut index = std::collections::HashMap::new();
    for candidate in candidates {
        match index.entry(normalize_url_key(&candidate.url)) {
            std::collections::hash_map::Entry::Occupied(slot) => {
                let kept: &mut Candidate = &mut kept[*slot.get()];
                kept.score = kept.score.max(candidate.score);
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(kept.len());
                kept.push(candidate);
            }
        }
    }
    kept.sort_by(|a, b| b.total().cmp(&a.total()).then(a.seq.cmp(&b.seq)));
    kept.truncate(limit);
    kept
}

/// Whether this edit was a deletion: the text shrank, or it exactly removed
/// a shown inline completion (the field falls back to what was typed).
fn is_deleting(previous_typed: &str, raw: &str, had_completion: bool) -> bool {
    (had_completion && raw == previous_typed)
        || raw.chars().count() < previous_typed.chars().count()
}

/// A completion to show selected after the typed text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Completion {
    /// Full field text: the typed text (case kept) plus the candidate's rest.
    text: String,
    /// UTF-8 byte offset where the selected completion starts.
    select_from: usize,
}

/// Inline autocomplete: `typed` is a prefix of a ranked candidate's stripped
/// host/URL. Never while deleting, for empty/whitespace input, or for input
/// that reads as prose rather than an address prefix.
fn inline_completion(typed: &str, ranked_urls: &[String], deleting: bool) -> Option<Completion> {
    if deleting || typed.is_empty() || looks_like_search(typed) {
        return None;
    }
    let typed_lower = typed.to_lowercase();
    for url in ranked_urls {
        let stripped = strip_scheme_www(url);
        let stripped = stripped.split('#').next().unwrap_or(&stripped);
        if stripped.len() > typed.len() && stripped.to_lowercase().starts_with(&typed_lower) {
            let suffix: String = stripped.chars().skip(typed.chars().count()).collect();
            return Some(Completion {
                text: format!("{typed}{suffix}"),
                select_from: typed.len(),
            });
        }
    }
    None
}

/// A search, as opposed to an address prefix: whitespace/control text, or
/// prose punctuation outside the URL-safe set. A single host-safe token is
/// eligible even though Enter would search for it — completing it to a
/// known site is the point.
fn looks_like_search(typed: &str) -> bool {
    typed.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || !(c.is_alphanumeric()
                || matches!(
                    c,
                    '.' | '-'
                        | '/'
                        | ':'
                        | '?'
                        | '#'
                        | '@'
                        | '%'
                        | '~'
                        | '&'
                        | '='
                        | '+'
                        | '_'
                        | '['
                        | ']'
                ))
    })
}

/// Makes the popup owned by the main window and no-activate, so showing it
/// cannot take activation (and with it keyboard focus) from the address
/// field. Must run before `show()` and after any geometry change, because
/// winit rewrites the extended styles on geometry/visibility changes.
fn mark_noactivate(owner: &AppWindow, popup: &AddressSuggest) {
    if let (Some(owner), Some(card)) = (window_hwnd(owner.window()), window_hwnd(popup.window())) {
        unsafe {
            SetWindowLongPtrW(card, GWLP_HWNDPARENT, owner.0 as isize);
            let style = GetWindowLongPtrW(card, GWL_EXSTYLE);
            SetWindowLongPtrW(card, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        }
    }
}

/// Append-only trace of suggest events, enabled by setting
/// `MANUL_SUGGEST_LOG` to a file path. Off by default; exists so a
/// single-vs-double-click difference can be read off the exact event
/// sequence instead of guessed at.
fn suggest_debug_log(message: &str) {
    if let Ok(path) = std::env::var("MANUL_SUGGEST_LOG") {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let _ = writeln!(file, "{millis} {message}");
        }
    }
}

fn initial(text: &str) -> String {
    text.chars()
        .find(|character| character.is_alphanumeric())
        .unwrap_or('•')
        .to_uppercase()
        .collect()
}

impl Browser {
    pub(super) fn connect_suggest(&self, window: &AppWindow) {
        let dispatch = self.dispatch.clone();
        window.on_address_focus_changed(move |focused| {
            dispatch.send(Action::Suggest(SuggestAction::AddressFocus(focused)))
        });
        let dispatch = self.dispatch.clone();
        window.on_suggest_dismiss(move || dispatch.send(Action::Suggest(SuggestAction::Dismiss)));
        let dispatch = self.dispatch.clone();
        window.on_address_edited(move |text| {
            dispatch.send(Action::Suggest(SuggestAction::Edited(text.to_string())))
        });
        let dispatch = self.dispatch.clone();
        window.on_suggest_move(move |delta| {
            dispatch.send(Action::Suggest(SuggestAction::Move(delta)))
        });
        let dispatch = self.dispatch.clone();
        window.on_suggest_activate(move || {
            dispatch.send(Action::Suggest(SuggestAction::Activate(None)))
        });
    }

    /// Feeds the visibility reducer and reconciles the physical popup with
    /// it: schedules a deactivation confirmation when one begins, and hides
    /// the popup whenever the reducer says it should not be visible.
    fn apply_suggest_visibility(&mut self, window: &AppWindow, event: SuggestVisibilityEvent) {
        if let Some(epoch) = self.suggest.visibility.apply(event) {
            let dispatch = Rc::downgrade(&self.dispatch);
            Timer::single_shot(DEACTIVATION_GRACE, move || {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Suggest(SuggestAction::DeactivationExpired(epoch)));
                }
            });
        }
        if !self.suggest.visibility.visible {
            self.hide_suggest(window);
        }
    }

    pub(super) fn suggest_action(
        &mut self,
        window: &AppWindow,
        action: SuggestAction,
    ) -> AppResult {
        let name = match &action {
            SuggestAction::AddressFocus(focused) => format!("AddressFocus({focused})"),
            SuggestAction::WindowActive(active) => format!("WindowActive({active})"),
            SuggestAction::DeactivationExpired(epoch) => {
                format!("DeactivationExpired({epoch})")
            }
            SuggestAction::Edited(text) => format!("Edited({text:?})"),
            SuggestAction::Move(delta) => format!("Move({delta})"),
            SuggestAction::Activate(index) => format!("Activate({index:?})"),
            SuggestAction::Remove(index) => format!("Remove({index})"),
            SuggestAction::Dismiss => "Dismiss".into(),
            SuggestAction::Reposition => "Reposition".into(),
            SuggestAction::Reconcile(on_address) => format!("Reconcile({on_address})"),
        };
        suggest_debug_log(&format!(
            "action {name} state={:?} open={}",
            self.suggest.visibility, self.suggest.open
        ));
        match action {
            SuggestAction::AddressFocus(true) => {
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::AddressFocus(true));
                self.update_suggest(window, "")?;
            }
            SuggestAction::AddressFocus(false) => {
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::AddressFocus(false));
            }
            SuggestAction::WindowActive(active) => {
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::WindowActive(active));
            }
            SuggestAction::DeactivationExpired(epoch) => {
                self.apply_suggest_visibility(
                    window,
                    SuggestVisibilityEvent::DeactivationExpired(epoch),
                );
            }
            SuggestAction::Edited(text) => {
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::Edited);
                self.update_suggest(window, &text)?;
            }
            SuggestAction::Dismiss => {
                self.suggest.inline_completion = None;
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::Dismiss);
            }
            SuggestAction::Reposition => {
                // Follow the window even from a desynced state: the HWND may
                // be visible while `open` says otherwise.
                let shown = self.suggest.open
                    || self
                        .suggest
                        .popup
                        .as_ref()
                        .is_some_and(|popup| popup.get_open());
                if shown {
                    self.place_suggest(window);
                }
            }
            SuggestAction::Reconcile(on_address) => {
                if on_address {
                    // A press in the field is renewed intent even when the
                    // field never lost Slint focus (so no focus-gain event
                    // is coming to reopen a dismissed popup), and it cancels
                    // any pending deactivation hide from the show blip.
                    self.apply_suggest_visibility(
                        window,
                        SuggestVisibilityEvent::AddressFocus(true),
                    );
                } else {
                    // A press anywhere else on the chrome is an explicit
                    // background click: dismiss now, no grace wait.
                    self.apply_suggest_visibility(window, SuggestVisibilityEvent::Dismiss);
                }
                self.reconcile_suggest(window)?;
            }
            SuggestAction::Move(delta) if self.suggest.open => {
                let selected = step(self.suggest.selected, delta, self.suggest.entries.len());
                self.select_suggestion(window, selected);
            }
            SuggestAction::Activate(index) if self.suggest.open => {
                let Some(entry) = index
                    .or(self.suggest.selected)
                    .and_then(|index| self.suggest.entries.get(index))
                    .cloned()
                else {
                    return Ok(());
                };
                self.suggest.inline_completion = None;
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::Dismiss);
                // Back to the page: the same hand-off Enter in the field does.
                super::focus_chrome(window.window());
                match entry {
                    Entry::Page { url } | Entry::Bookmark { url } => {
                        self.dispatch.send(Action::OpenUrl(url))
                    }
                    Entry::SwitchTab { id, .. } => self.dispatch.send(Action::Select(id)),
                    Entry::Search { query, .. } | Entry::Typed(query) => {
                        self.dispatch.send(Action::Navigate(query))
                    }
                }
            }
            SuggestAction::Remove(index) if self.suggest.open => {
                let Some(entry) = self.suggest.entries.get(index).cloned() else {
                    return Ok(());
                };
                match entry {
                    Entry::Page { url } if !self.persist.is_private() => {
                        self.store.delete_history_url(&url)?;
                    }
                    Entry::Search { id, .. } if !self.persist.is_private() => {
                        self.store.delete_recent_search(id)?;
                    }
                    _ => return Ok(()),
                }
                let typed = self.suggest.typed.clone();
                self.update_suggest(window, &typed)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn select_suggestion(&mut self, window: &AppWindow, selected: Option<usize>) {
        self.suggest.selected = selected;
        // The preview replaces any inline completion in the field.
        self.suggest.inline_completion = None;
        if let Some(popup) = &self.suggest.popup {
            popup.set_selected(selected.map_or(-1, |index| index as i32));
        }
        window.set_suggest_has_selection(selected.is_some());
        // Preview the highlighted row in the field (Esc restores the page's
        // address through the existing `previous-address` hand-off).
        let text = match selected.and_then(|index| self.suggest.entries.get(index)) {
            Some(entry) => entry.preview(),
            None => self.suggest.typed.clone(),
        };
        window.set_address_text(text.into());
    }

    fn update_suggest(&mut self, window: &AppWindow, raw: &str) -> AppResult {
        let input = raw.trim();
        // A fresh focus selects the page's own address: treat that as empty.
        // Deletion is judged against the previous user text before it is
        // replaced; a shown completion removed by Backspace/Delete counts.
        let deleting = is_deleting(
            &self.suggest.typed,
            raw,
            self.suggest.inline_completion.is_some(),
        );
        self.suggest.inline_completion = None;
        self.suggest.typed = raw.to_owned();
        let now = unix_now();
        let mut entries = Vec::new();
        let mut rows = Vec::new();
        let private = self.persist.is_private();
        let push = |rows: &mut Vec<SuggestRow>,
                    entries: &mut Vec<Entry>,
                    entry: Entry,
                    mut row: SuggestRow| {
            row.removable = entry.removable() && !private;
            rows.push(row);
            entries.push(entry);
        };

        let query = input.to_lowercase();
        // Unified page candidates: this window's open tabs, bookmarks, then
        // history. Private windows offer only their own tabs — never
        // bookmarks or history. Each source is fed best-first (`seq`).
        let mut candidates: Vec<Candidate> = Vec::new();
        if input.is_empty() {
            if !private {
                for page in self
                    .store
                    .suggest_history("", now, HISTORY_ROWS + 1)?
                    .into_iter()
                    .filter(|page| !manul_engine::is_internal_url(&page.url))
                    .take(HISTORY_ROWS)
                {
                    let seq = candidates.len();
                    candidates.push(Candidate {
                        source: SourceKind::History,
                        tab_id: -1,
                        title: page.title,
                        url: page.url,
                        score: 0,
                        seq,
                    });
                }
            }
        } else {
            let active_id = self.tabs.active().id;
            let mut tabs: Vec<_> = self
                .tabs
                .tabs
                .iter()
                .filter(|tab| {
                    tab.id != active_id
                        && !tab.record.url.is_empty()
                        && !manul_engine::is_internal_url(&tab.record.url)
                })
                .collect();
            tabs.sort_by_key(|tab| std::cmp::Reverse(tab.last_active));
            for tab in tabs {
                if let Some(score) = super::palette::match_score(
                    &tab.record.title,
                    &display_url(&tab.record.url),
                    &query,
                ) {
                    let seq = candidates.len();
                    candidates.push(Candidate {
                        source: SourceKind::Tab,
                        tab_id: tab.id,
                        title: tab.record.title.clone(),
                        url: tab.record.url.clone(),
                        score,
                        seq,
                    });
                }
            }
            if !private {
                for bookmark in self.store.search_bookmarks(input, FETCH_ROWS)? {
                    if manul_engine::is_internal_url(&bookmark.url) {
                        continue;
                    }
                    let score = super::palette::match_score(
                        &bookmark.title,
                        &display_url(&bookmark.url),
                        &query,
                    )
                    .unwrap_or(1);
                    let seq = candidates.len();
                    candidates.push(Candidate {
                        source: SourceKind::Bookmark,
                        tab_id: -1,
                        title: bookmark.title,
                        url: bookmark.url,
                        score,
                        seq,
                    });
                }
                for page in self.store.suggest_history(input, now, FETCH_ROWS)? {
                    if manul_engine::is_internal_url(&page.url) {
                        continue;
                    }
                    let score =
                        super::palette::match_score(&page.title, &display_url(&page.url), &query)
                            .unwrap_or(1);
                    let seq = candidates.len();
                    candidates.push(Candidate {
                        source: SourceKind::History,
                        tab_id: -1,
                        title: page.title,
                        url: page.url,
                        score,
                        seq,
                    });
                }
            }
        }
        let ranked = rank_candidates(candidates, private, PAGE_ROWS);
        for candidate in &ranked {
            let host = web_host(&candidate.url)
                .map_or_else(|| display_url(&candidate.url), |host| host.into_owned());
            let title = if candidate.title.trim().is_empty() {
                host.clone()
            } else {
                candidate.title.clone()
            };
            let (lead, rest) = split_match(&title, &query);
            let favicon = self.palette_favicon(&candidate.url);
            let (entry, badge) = match candidate.source {
                SourceKind::Tab => (
                    Entry::SwitchTab {
                        id: candidate.tab_id,
                        url: candidate.url.clone(),
                    },
                    "Switch to tab",
                ),
                SourceKind::Bookmark => (
                    Entry::Bookmark {
                        url: candidate.url.clone(),
                    },
                    "Bookmark",
                ),
                SourceKind::History => (
                    Entry::Page {
                        url: candidate.url.clone(),
                    },
                    "",
                ),
            };
            let row = SuggestRow {
                lead: lead.into(),
                rest: rest.into(),
                host: host.into(),
                kind: 0,
                badge: badge.into(),
                initial: initial(&title).into(),
                has_favicon: favicon.is_some(),
                favicon: favicon.unwrap_or_default(),
                removable: false,
                divider: false,
            };
            push(&mut rows, &mut entries, entry, row);
        }

        let first_search = rows.len();
        // Recent searches are normal-window data: never in a private window.
        let searches = if private {
            Vec::new()
        } else {
            self.store.recent_searches(input, SEARCH_ROWS + 1)?
        };
        for search in searches
            .into_iter()
            .filter(|search| !search.query.eq_ignore_ascii_case(input))
            .take(SEARCH_ROWS)
        {
            let (lead, rest) = split_match(&search.query, &query);
            let row = SuggestRow {
                lead: lead.into(),
                rest: rest.into(),
                host: "".into(),
                kind: 1,
                divider: rows.len() == first_search,
                ..SuggestRow::default()
            };
            push(
                &mut rows,
                &mut entries,
                Entry::Search {
                    id: search.id,
                    query: search.query,
                },
                row,
            );
        }

        if !input.is_empty() {
            let search = is_search_query(input);
            let engine = self.settings.borrow().search.label();
            let row = SuggestRow {
                lead: input.to_owned().into(),
                rest: "".into(),
                host: if search { engine } else { "Go to address" }.into(),
                kind: if search { 2 } else { 0 },
                initial: initial(input).into(),
                divider: !rows.is_empty(),
                ..SuggestRow::default()
            };
            push(&mut rows, &mut entries, Entry::Typed(input.to_owned()), row);
        }

        let count = rows.len();
        self.suggest
            .visibility
            .apply(SuggestVisibilityEvent::Suggestions(count));
        if count == 0 || !self.suggest.visibility.visible {
            self.hide_suggest(window);
            return Ok(());
        }
        self.suggest.entries = entries;
        self.suggest.selected = None;
        window.set_suggest_has_selection(false);
        self.show_suggest(window, rows)?;
        // Inline completion: fill the rest of the top-ranked prefix match
        // as selected text. Enter accepts it (it is the field text); typing
        // replaces it and Backspace/Delete removes it first.
        if !deleting {
            let urls: Vec<String> = ranked.iter().map(|c| c.url.clone()).collect();
            if let Some(completion) = inline_completion(input, &urls, deleting) {
                let len = completion.text.len();
                self.suggest.inline_completion = Some(completion.text.clone());
                window.set_address_text(completion.text.into());
                window.invoke_set_address_selection(completion.select_from as i32, len as i32);
            }
        }
        Ok(())
    }

    /// Shows the popup window and undoes the activation theft that showing
    /// can still cause at the `ShowWindow` instant: winit rewrites the
    /// extended styles from its own flags during show, so the no-activate
    /// marking done in `place_suggest` may not be in effect at that exact
    /// moment, and re-marking afterwards is too late to prevent it. When
    /// the address field was focused, activation and Slint field focus are
    /// restored synchronously here (the resulting focus-gain event cancels
    /// the pending deactivation hide) instead of leaving the popup to die
    /// at grace expiry — which is why a second click, whose press found
    /// the popup already shown and skipped `show()` entirely, used to be
    /// the only click that kept it open.
    fn show_popup_hwnd(&self, window: &AppWindow) -> AppResult {
        let popup = self.suggest.popup.as_ref().expect("suggest popup created");
        popup.show()?;
        let popup = self.suggest.popup.as_ref().expect("suggest popup created");
        mark_noactivate(window, popup);
        popup.window().with_winit_window(|native| {
            use slint::winit_030::winit::platform::windows::WindowExtWindows;
            native.set_skip_taskbar(true);
        });
        suggest_debug_log("show_popup_hwnd: shown");
        if self.suggest.visibility.address_focused {
            super::focus_chrome(window.window());
            window.invoke_focus_address_bar();
        }
        Ok(())
    }

    fn show_suggest(&mut self, window: &AppWindow, rows: Vec<SuggestRow>) -> AppResult {
        if self.suggest.popup.is_none() {
            let popup = AddressSuggest::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            popup.on_activate(move |index| {
                dispatch.send(Action::Suggest(SuggestAction::Activate(
                    usize::try_from(index).ok(),
                )))
            });
            let dispatch = self.dispatch.clone();
            popup.on_remove(move |index| {
                if let Ok(index) = usize::try_from(index) {
                    dispatch.send(Action::Suggest(SuggestAction::Remove(index)));
                }
            });
            self.suggest.popup = Some(popup);
        }
        let popup = self.suggest.popup.as_ref().expect("suggest popup created");
        popup.set_row_count(rows.len() as i32);
        popup.set_rows(ModelRc::new(VecModel::from(rows)));
        popup.set_selected(-1);
        if !self.place_suggest(window) {
            // Placement failed (e.g. owner minimized): do not strand a
            // fading-out HWND by stopping its hide timer. Run the
            // idempotent hide instead so the window always ends hidden.
            suggest_debug_log("show_suggest: placement failed, hiding");
            self.hide_suggest(window);
            return Ok(());
        }
        self.suggest.closing.stop();
        if !self.suggest.open {
            self.show_popup_hwnd(window)?;
            self.suggest.open = true;
        }
        popup.set_open(true);
        window.set_suggest_open(true);
        Ok(())
    }

    /// Sizes and positions the popup under the address field. Geometry goes
    /// through winit, which rewrites the window's extended styles from its
    /// own flags on every change and so drops a manually added
    /// `WS_EX_NOACTIVATE`; the popup is therefore (re)marked no-activate
    /// after every placement, before any show that follows it.
    fn place_suggest(&self, window: &AppWindow) -> bool {
        let Some(popup) = &self.suggest.popup else {
            return false;
        };
        let Some((origin, _, scale)) = popup_geometry(window) else {
            return false;
        };
        let width = window.get_address_w().max(280.0);
        // Drive the Slint width binding too, or the next frame sync would
        // shrink the popup back to its default width instead of spanning
        // the full address field.
        popup.set_popup_width(width);
        popup.window().set_size(LogicalSize::new(
            width,
            popup.get_row_count() as f32 * 38.0 + 12.0,
        ));
        popup.window().set_position(PhysicalPosition::new(
            origin.x + (f64::from(window.get_address_x()) * scale).round() as i32,
            origin.y + (f64::from(window.get_chrome_height() - 3.0) * scale).round() as i32,
        ));
        mark_noactivate(window, popup);
        true
    }

    /// Forces the physical popup toward the reducer's hidden state. Safe to
    /// call any number of times: unlike a guarded hide it also drains a
    /// stranded HWND whose `open` flag was already cleared (visible window,
    /// opacity-0 content, no timer running), which would otherwise float
    /// on screen forever.
    pub(super) fn hide_suggest(&mut self, window: &AppWindow) {
        suggest_debug_log("hide_suggest");
        self.suggest.inline_completion = None;
        self.suggest.open = false;
        self.suggest.selected = None;
        window.set_suggest_open(false);
        window.set_suggest_has_selection(false);
        let Some(popup) = &self.suggest.popup else {
            return;
        };
        // Let the exit transition play, then hide (unless it reopened).
        self.start_exit_animation(popup);
    }

    /// Hides the popup window synchronously. Used before a window drag:
    /// the drag runs a modal OS loop that freezes this event loop, so the
    /// exit animation and timed hide would not run until the drag ends
    /// and the popup would hang frozen at its opening position meanwhile.
    pub(super) fn hide_suggest_now(&mut self, window: &AppWindow) {
        suggest_debug_log("hide_suggest_now");
        self.hide_suggest(window);
        self.suggest.closing.stop();
        if let Some(popup) = &self.suggest.popup {
            let _ = popup.hide();
        }
    }

    fn start_exit_animation(&self, popup: &AddressSuggest) {
        popup.set_open(false);
        let weak = popup.as_weak();
        self.suggest
            .closing
            .start(TimerMode::SingleShot, CLOSE_DELAY, move || {
                if let Some(popup) = weak.upgrade()
                    && !popup.get_open()
                {
                    let _ = popup.hide();
                }
            });
    }

    /// Drives the physical popup (placement, HWND visibility, content
    /// opacity) to match the reducer, repairing any desync between the
    /// `open` flag and the actual window. Called on every main-window
    /// press, so one click in the field re-shows/re-places a stranded
    /// popup and one click elsewhere drains it.
    fn reconcile_suggest(&mut self, window: &AppWindow) -> AppResult {
        if !self.suggest.visibility.visible {
            self.hide_suggest(window);
            return Ok(());
        }
        let Some(popup) = self.suggest.popup.as_ref() else {
            return Ok(());
        };
        if !self.place_suggest(window) {
            return Ok(());
        }
        self.suggest.closing.stop();
        if !self.suggest.open {
            self.show_popup_hwnd(window)?;
            self.suggest.open = true;
        }
        popup.set_open(true);
        window.set_suggest_open(true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highlight_cycles_through_the_rows_and_back_to_the_typed_text() {
        assert_eq!(step(None, 1, 3), Some(0));
        assert_eq!(step(Some(0), 1, 3), Some(1));
        assert_eq!(step(Some(2), 1, 3), None);
        assert_eq!(step(None, -1, 3), Some(2));
        assert_eq!(step(Some(0), -1, 3), None);
        assert_eq!(step(Some(1), -1, 3), Some(0));
        assert_eq!(step(None, 1, 0), None);
        assert_eq!(step(None, -1, 1), Some(0));
    }

    #[test]
    fn the_matched_start_of_a_title_is_split_off_case_insensitively() {
        assert_eq!(
            split_match("Speedtest by Ookla", "spee"),
            ("Spee".into(), "dtest by Ookla".into())
        );
        assert_eq!(split_match("Shopee", "s"), ("S".into(), "hopee".into()));
        assert_eq!(split_match("Shopee", "ope"), ("".into(), "Shopee".into()));
        assert_eq!(split_match("Shopee", ""), ("".into(), "Shopee".into()));
        // Longer than the title, and non-ASCII, never split a character.
        assert_eq!(split_match("é", "éé"), ("".into(), "é".into()));
        assert_eq!(split_match("Éclair", "é"), ("É".into(), "clair".into()));
    }

    fn focused_with(count: usize) -> SuggestVisibility {
        let mut visibility = SuggestVisibility::default();
        visibility.apply(SuggestVisibilityEvent::AddressFocus(true));
        visibility.apply(SuggestVisibilityEvent::Suggestions(count));
        visibility
    }

    #[test]
    fn repeated_refresh_and_focus_events_never_toggle_the_popup() {
        let mut visibility = focused_with(3);
        assert!(visibility.visible);
        for _ in 0..10 {
            assert_eq!(
                visibility.apply(SuggestVisibilityEvent::Suggestions(3)),
                None
            );
            assert!(visibility.visible);
            assert_eq!(
                visibility.apply(SuggestVisibilityEvent::AddressFocus(true)),
                None
            );
            assert!(visibility.visible);
            assert_eq!(
                visibility.apply(SuggestVisibilityEvent::WindowActive(true)),
                None
            );
            assert!(visibility.visible);
            assert_eq!(visibility.apply(SuggestVisibilityEvent::Edited), None);
            assert!(visibility.visible);
        }
    }

    #[test]
    fn a_transient_deactivation_blip_does_not_hide_the_popup() {
        let mut visibility = focused_with(3);
        let epoch = visibility
            .apply(SuggestVisibilityEvent::WindowActive(false))
            .expect("deactivation begins a pending hide");
        assert!(visibility.visible);
        // Activation comes straight back (the popup showing caused the blip).
        assert_eq!(
            visibility.apply(SuggestVisibilityEvent::WindowActive(true)),
            None
        );
        assert!(visibility.visible);
        // The now-stale confirmation must not hide it either.
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(epoch));
        assert!(visibility.visible);
    }

    #[test]
    fn a_real_focus_loss_hides_once_the_grace_expires() {
        let mut visibility = focused_with(3);
        let epoch = visibility
            .apply(SuggestVisibilityEvent::AddressFocus(false))
            .expect("focus loss begins a pending hide");
        assert!(visibility.visible);
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(epoch));
        assert!(!visibility.visible);
    }

    #[test]
    fn leaving_the_window_hides_after_the_grace() {
        let mut visibility = focused_with(3);
        let epoch = visibility
            .apply(SuggestVisibilityEvent::WindowActive(false))
            .expect("window deactivation begins a pending hide");
        let stale = epoch;
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(
            stale.wrapping_add(1),
        ));
        assert!(visibility.visible, "a foreign epoch must be ignored");
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(epoch));
        assert!(!visibility.visible);
    }

    #[test]
    fn dismiss_hides_immediately_and_a_refresh_does_not_resurrect_it() {
        let mut visibility = focused_with(3);
        visibility.apply(SuggestVisibilityEvent::Dismiss);
        assert!(!visibility.visible);
        visibility.apply(SuggestVisibilityEvent::Suggestions(3));
        assert!(!visibility.visible);
    }

    #[test]
    fn typing_after_a_dismiss_reopens_the_popup() {
        let mut visibility = focused_with(3);
        visibility.apply(SuggestVisibilityEvent::Dismiss);
        assert!(!visibility.visible);
        visibility.apply(SuggestVisibilityEvent::Edited);
        assert!(visibility.visible);
    }

    #[test]
    fn refocusing_after_a_dismiss_reopens_the_popup() {
        let mut visibility = focused_with(3);
        visibility.apply(SuggestVisibilityEvent::Dismiss);
        visibility.apply(SuggestVisibilityEvent::AddressFocus(false));
        visibility.apply(SuggestVisibilityEvent::AddressFocus(true));
        assert!(visibility.visible);
    }

    #[test]
    fn empty_suggestions_hide_it_and_fewer_rows_keep_it_open() {
        // The row count after an X delete is a smaller refresh while the
        // field stays focused: still visible, with the remaining rows.
        let mut visibility = focused_with(3);
        visibility.apply(SuggestVisibilityEvent::Suggestions(2));
        assert!(visibility.visible);
        visibility.apply(SuggestVisibilityEvent::Suggestions(1));
        assert!(visibility.visible);
        visibility.apply(SuggestVisibilityEvent::Suggestions(0));
        assert!(!visibility.visible);
    }

    #[test]
    fn a_refresh_while_a_hide_is_pending_still_hides_on_expiry() {
        // The X-click theft sequence in reducer terms: activation and field
        // focus are lost (pending hide), a Remove refresh arrives with
        // fewer rows, and the expiry must still hide. The physical fix
        // (no-activate integrity) keeps this sequence from starting; this
        // pins the reducer side so a refresh can never resurrect it.
        let mut visibility = focused_with(3);
        let epoch = visibility
            .apply(SuggestVisibilityEvent::WindowActive(false))
            .expect("deactivation begins a pending hide");
        visibility.apply(SuggestVisibilityEvent::AddressFocus(false));
        visibility.apply(SuggestVisibilityEvent::Suggestions(2));
        assert!(visibility.visible, "still visible during the grace");
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(epoch));
        assert!(!visibility.visible);
    }

    #[test]
    fn field_focus_loss_after_activation_loss_is_one_pending_hide() {
        // Show-blip order reversed (field loss reported after activation
        // loss) still collapses to a single grace-gated hide.
        let mut visibility = focused_with(2);
        let epoch = visibility
            .apply(SuggestVisibilityEvent::WindowActive(false))
            .expect("deactivation begins a pending hide");
        assert_eq!(
            visibility.apply(SuggestVisibilityEvent::AddressFocus(false)),
            None,
            "a second pending hide must not be scheduled"
        );
        visibility.apply(SuggestVisibilityEvent::DeactivationExpired(epoch));
        assert!(!visibility.visible);
    }

    #[test]
    fn removing_is_offered_for_history_and_searches_but_not_the_typed_row() {
        assert!(Entry::Page { url: "u".into() }.removable());
        assert!(
            Entry::Search {
                id: 1,
                query: "q".into()
            }
            .removable()
        );
        assert!(!Entry::Typed("q".into()).removable());
    }

    #[test]
    fn the_field_previews_the_highlighted_row() {
        assert_eq!(
            Entry::Page {
                url: "https://example.com/a".into()
            }
            .preview(),
            display_url("https://example.com/a")
        );
        assert_eq!(Entry::Typed("hello".into()).preview(), "hello");
        assert_eq!(
            Entry::SwitchTab {
                id: 3,
                url: "https://example.com/a".into()
            }
            .preview(),
            display_url("https://example.com/a")
        );
        assert!(
            !Entry::Bookmark {
                url: "https://example.com".into()
            }
            .removable()
        );
        assert!(
            !Entry::SwitchTab {
                id: 1,
                url: "https://example.com".into()
            }
            .removable()
        );
    }

    fn candidate(source: SourceKind, url: &str, score: u8, seq: usize) -> Candidate {
        Candidate {
            source,
            tab_id: if source == SourceKind::Tab { 7 } else { -1 },
            title: format!("T{seq}"),
            url: url.into(),
            score,
            seq,
        }
    }

    #[test]
    fn scheme_and_www_are_stripped_for_matching_and_keys() {
        assert_eq!(
            strip_scheme_www("https://www.example.com/a"),
            "example.com/a"
        );
        assert_eq!(strip_scheme_www("http://Example.com"), "Example.com");
        assert_eq!(strip_scheme_www("WWW.example.com"), "example.com");
        assert_eq!(strip_scheme_www("example.com"), "example.com");
        assert_eq!(
            normalize_url_key("https://www.Example.com/Path/"),
            "example.com/path"
        );
        assert_eq!(
            normalize_url_key("http://example.com/path#top"),
            "example.com/path"
        );
        assert_eq!(
            normalize_url_key("https://www.example.com/a/"),
            normalize_url_key("http://example.com/a")
        );
    }

    #[test]
    fn bookmarks_rank_above_history_at_equal_match_and_tabs_above_both() {
        let ranked = rank_candidates(
            vec![
                candidate(SourceKind::History, "https://h.test/", 2, 0),
                candidate(SourceKind::Bookmark, "https://b.test/", 2, 1),
                candidate(SourceKind::Tab, "https://t.test/", 2, 2),
            ],
            false,
            PAGE_ROWS,
        );
        assert_eq!(
            ranked.iter().map(|c| c.source).collect::<Vec<_>>(),
            [SourceKind::Tab, SourceKind::Bookmark, SourceKind::History]
        );
    }

    #[test]
    fn a_better_matching_history_row_never_hides_the_open_tab() {
        let ranked = rank_candidates(
            vec![
                candidate(SourceKind::Tab, "https://example.com/a", 1, 0),
                candidate(SourceKind::History, "https://www.example.com/a/", 4, 1),
            ],
            false,
            PAGE_ROWS,
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].source, SourceKind::Tab);
        assert_eq!(ranked[0].score, 4, "keeps the best match of its duplicates");
    }

    #[test]
    fn a_stronger_match_beats_the_source_bonus() {
        // History with an exact title (4*10) outranks a bookmark whose
        // title merely contains the query (1*10 + 12).
        let ranked = rank_candidates(
            vec![
                candidate(SourceKind::Bookmark, "https://b.test/", 1, 0),
                candidate(SourceKind::History, "https://h.test/", 4, 1),
            ],
            false,
            PAGE_ROWS,
        );
        assert_eq!(ranked[0].source, SourceKind::History);
    }

    #[test]
    fn dedupe_keeps_the_tab_over_the_bookmark_over_the_history_row() {
        let ranked = rank_candidates(
            vec![
                candidate(SourceKind::History, "http://example.com/a", 3, 0),
                candidate(SourceKind::Bookmark, "https://www.example.com/a", 3, 1),
                candidate(SourceKind::Tab, "https://EXAMPLE.com/a/", 3, 2),
                candidate(SourceKind::History, "https://other.test/", 1, 3),
            ],
            false,
            PAGE_ROWS,
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].source, SourceKind::Tab);
        assert_eq!(ranked[0].tab_id, 7);
    }

    #[test]
    fn ranking_caps_at_the_popup_page_row_limit() {
        let many: Vec<Candidate> = (0..12)
            .map(|i| candidate(SourceKind::History, &format!("https://h{i}.test/"), 2, i))
            .collect();
        assert_eq!(rank_candidates(many, false, PAGE_ROWS).len(), PAGE_ROWS);
    }

    #[test]
    fn a_private_window_keeps_only_its_own_tabs() {
        let ranked = rank_candidates(
            vec![
                candidate(SourceKind::History, "https://h.test/", 4, 0),
                candidate(SourceKind::Bookmark, "https://b.test/", 4, 1),
                candidate(SourceKind::Tab, "https://t.test/", 1, 2),
            ],
            true,
            PAGE_ROWS,
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].source, SourceKind::Tab);
    }

    #[test]
    fn inline_completion_fills_the_rest_of_a_ranked_prefix() {
        let urls = ["https://github.com/thepfy/t3".to_string()];
        assert_eq!(
            inline_completion("gith", &urls, false),
            Some(Completion {
                text: "github.com/thepfy/t3".into(),
                select_from: 4,
            })
        );
        // The typed case is kept; the rest takes the candidate's form.
        assert_eq!(
            inline_completion("GIT", &urls, false).unwrap().text,
            "GIT".to_owned() + "hub.com/thepfy/t3"
        );
        // Scheme and www. are stripped before matching.
        let www = ["https://www.example.com/path".to_string()];
        assert_eq!(
            inline_completion("example.com/p", &www, false)
                .unwrap()
                .text,
            "example.com/path"
        );
    }

    #[test]
    fn inline_completion_refuses_searches_space_and_deletion() {
        let urls = [
            "https://github.com/foo".to_string(),
            "https://example.com/x".to_string(),
        ];
        assert_eq!(inline_completion("hello world", &urls, false), None);
        assert_eq!(inline_completion("how do i…", &urls, false), None);
        assert_eq!(inline_completion("", &urls, false), None);
        assert_eq!(inline_completion("gith", &urls, true), None, "deleting");
        assert_eq!(
            inline_completion("github.com/foo", &urls, false),
            None,
            "exact"
        );
        assert_eq!(inline_completion("zzz", &urls, false), None, "no prefix");
        assert_eq!(inline_completion("  gith", &urls, false), None);
    }

    #[test]
    fn deletion_covers_shrinking_and_removing_a_completion() {
        assert!(is_deleting("github", "githu", false));
        assert!(
            is_deleting("gith", "gith", true),
            "Backspace over the completion"
        );
        assert!(!is_deleting("gith", "gith", false));
        assert!(
            !is_deleting("gith", "github", true),
            "typed over the selection"
        );
        assert!(!is_deleting("", "g", false));
    }
}
