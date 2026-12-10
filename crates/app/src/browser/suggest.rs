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
            Self::Page { url } => display_url(url),
            Self::Search { query, .. } | Self::Typed(query) => query.clone(),
        }
    }

    fn removable(&self) -> bool {
        !matches!(self, Self::Typed(_))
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
                self.apply_suggest_visibility(window, SuggestVisibilityEvent::Dismiss);
                // Back to the page: the same hand-off Enter in the field does.
                super::focus_chrome(window.window());
                match entry {
                    Entry::Page { url } => self.dispatch.send(Action::OpenUrl(url)),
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
        let history = if input.is_empty() {
            self.store.suggest_history("", now, HISTORY_ROWS + 1)?
        } else {
            self.store.suggest_history(input, now, HISTORY_ROWS)?
        };
        for page in history
            .into_iter()
            .filter(|page| !manul_engine::is_internal_url(&page.url))
            .take(HISTORY_ROWS)
        {
            let host = web_host(&page.url)
                .map_or_else(|| display_url(&page.url), |host| host.into_owned());
            let title = if page.title.trim().is_empty() {
                host.clone()
            } else {
                page.title.clone()
            };
            let (lead, rest) = split_match(&title, &query);
            let favicon = self.palette_favicon(&page.url);
            let row = SuggestRow {
                lead: lead.into(),
                rest: rest.into(),
                host: host.into(),
                kind: 0,
                initial: initial(&title).into(),
                has_favicon: favicon.is_some(),
                favicon: favicon.unwrap_or_default(),
                removable: false,
                divider: false,
            };
            push(&mut rows, &mut entries, Entry::Page { url: page.url }, row);
        }

        let first_search = rows.len();
        for search in self
            .store
            .recent_searches(input, SEARCH_ROWS + 1)?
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
        self.show_suggest(window, rows)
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
    }
}
