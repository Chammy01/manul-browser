//! v0.1.10 address bar suggestions: visited pages, recent searches and the
//! "search with" row, shown when the field is focused and as you type.
//!
//! The popup is a no-activate window (like the tab hover card): the address
//! field keeps the keyboard, so the arrows, Enter and Esc arrive from the main
//! window as `SuggestAction`s and the popup only draws the list.

use std::time::Duration;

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

#[derive(Default)]
pub(super) struct SuggestState {
    popup: Option<AddressSuggest>,
    open: bool,
    entries: Vec<Entry>,
    selected: Option<usize>,
    /// What the user typed, restored when the highlight leaves the list.
    typed: String,
    closing: Timer,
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
    /// The address field got focus (its text is selected).
    Focus,
    Edited(String),
    Move(i32),
    Activate(Option<usize>),
    Remove(usize),
    Dismiss,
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
            dispatch.send(Action::Suggest(if focused {
                SuggestAction::Focus
            } else {
                SuggestAction::Dismiss
            }))
        });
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

    pub(super) fn suggest_action(
        &mut self,
        window: &AppWindow,
        action: SuggestAction,
    ) -> AppResult {
        match action {
            SuggestAction::Focus => self.update_suggest(window, "")?,
            SuggestAction::Edited(text) => self.update_suggest(window, &text)?,
            SuggestAction::Dismiss => self.hide_suggest(window),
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
                self.hide_suggest(window);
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

        if rows.is_empty() {
            self.hide_suggest(window);
            return Ok(());
        }
        self.suggest.entries = entries;
        self.suggest.selected = None;
        window.set_suggest_has_selection(false);
        self.show_suggest(window, rows)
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
        self.suggest.closing.stop();
        popup.set_row_count(rows.len() as i32);
        popup.set_rows(ModelRc::new(VecModel::from(rows)));
        popup.set_selected(-1);
        let Some((origin, _, scale)) = popup_geometry(window) else {
            return Ok(());
        };
        let width = window.get_address_w().max(280.0);
        popup.window().set_size(LogicalSize::new(
            width,
            popup.get_row_count() as f32 * 38.0 + 12.0,
        ));
        popup.window().set_position(PhysicalPosition::new(
            origin.x + (f64::from(window.get_address_x()) * scale).round() as i32,
            origin.y + (f64::from(window.get_chrome_height() - 3.0) * scale).round() as i32,
        ));
        if !self.suggest.open {
            popup.show()?;
            // No-activate and owned by the main window: the address field
            // keeps the keyboard and the popup stays above the page.
            if let (Some(owner), Some(card)) =
                (window_hwnd(window.window()), window_hwnd(popup.window()))
            {
                unsafe {
                    SetWindowLongPtrW(card, GWLP_HWNDPARENT, owner.0 as isize);
                    let style = GetWindowLongPtrW(card, GWL_EXSTYLE);
                    SetWindowLongPtrW(card, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
                }
            }
            popup.window().with_winit_window(|native| {
                use slint::winit_030::winit::platform::windows::WindowExtWindows;
                native.set_skip_taskbar(true);
            });
            self.suggest.open = true;
        }
        popup.set_open(true);
        window.set_suggest_open(true);
        Ok(())
    }

    pub(super) fn hide_suggest(&mut self, window: &AppWindow) {
        if !self.suggest.open {
            return;
        }
        self.suggest.open = false;
        self.suggest.selected = None;
        window.set_suggest_open(false);
        window.set_suggest_has_selection(false);
        let Some(popup) = &self.suggest.popup else {
            return;
        };
        // Let the exit transition play, then hide (unless it reopened).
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
