//! Native Command Palette and its result model.

use std::{cmp::Reverse, rc::Rc};

use manul_engine::{can_use_reader, display_url, is_reader_url, resolve_input};
use manul_ui::{AppWindow, CommandPalette, PaletteRow};
use slint::{
    CloseRequestResponse, Color, ComponentHandle, Model, PhysicalPosition, VecModel,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};

use super::{
    Action, AppResult, Browser, GroupColor,
    containers::ContainersAction,
    focus_chrome,
    passwords::PasswordsAction,
    site::{SiteAction, own_popup, popup_geometry},
    unix_now,
    userscripts::ScriptsAction,
    web_host,
};

const GROUP_LIMIT: usize = 5;

#[derive(Default)]
pub(super) struct PaletteState {
    popup: Option<CommandPalette>,
    open: bool,
    actions: Vec<Action>,
}

pub(super) enum PaletteAction {
    Open,
    Dismiss(bool),
    Query(String),
    Activate(i32),
}

struct Match {
    title: String,
    url: Option<String>,
    detail: String,
    icon: String,
    hint: &'static str,
    badge: Option<(String, Color)>,
    action: Action,
}

impl Match {
    fn page(title: String, url: String, action: Action) -> Self {
        let detail = display_url(&url);
        let title = if title.trim().is_empty() {
            detail.clone()
        } else {
            title
        };
        let icon = title
            .chars()
            .find(|character| character.is_alphanumeric())
            .unwrap_or('•')
            .to_uppercase()
            .collect();
        Self {
            title,
            url: Some(url),
            detail,
            icon,
            hint: "Open",
            badge: None,
            action,
        }
    }

    fn command(title: &str, detail: &str, hint: &'static str, action: Action) -> Self {
        Self {
            title: title.into(),
            url: None,
            detail: detail.into(),
            icon: "⌘".into(),
            hint,
            badge: None,
            action,
        }
    }
}

/// Match quality 0..=4 (`None` = no match). `query` must be lowercase.
/// Shared with the address-bar suggestions (`suggest.rs`).
pub(super) fn match_score(title: &str, detail: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let title = title.to_lowercase();
    let detail = detail.to_lowercase();
    if title == query {
        Some(4)
    } else if title.starts_with(query) {
        Some(3)
    } else if query.split_whitespace().all(|word| title.contains(word)) {
        Some(2)
    } else if query
        .split_whitespace()
        .all(|word| title.contains(word) || detail.contains(word))
    {
        Some(1)
    } else {
        None
    }
}

fn ranked(items: impl IntoIterator<Item = Match>, query: &str) -> Vec<Match> {
    let mut matches: Vec<_> = items
        .into_iter()
        .filter_map(|item| Some((match_score(&item.title, &item.detail, query)?, item)))
        .collect();
    matches.sort_by_key(|(score, _)| Reverse(*score));
    matches
        .into_iter()
        .take(GROUP_LIMIT)
        .map(|(_, item)| item)
        .collect()
}

#[derive(Default)]
struct Results {
    rows: Vec<PaletteRow>,
    actions: Vec<Action>,
    y: i32,
}

impl Results {
    fn group(&mut self, browser: &Browser, label: &str, items: Vec<Match>) {
        if items.is_empty() {
            return;
        }
        if self.y != 0 {
            self.y += 8;
        }
        self.rows.push(PaletteRow {
            title: label.into(),
            index: -1,
            top: self.y as f32,
            ..PaletteRow::default()
        });
        self.y += 23;
        for item in items {
            let (badge, badge_color) = item.badge.unwrap_or_default();
            let favicon = item
                .url
                .as_deref()
                .and_then(|url| browser.palette_favicon(url));
            let row = PaletteRow {
                has_favicon: favicon.is_some(),
                favicon: favicon.unwrap_or_default(),
                title: item.title.into(),
                detail: item.detail.into(),
                icon: item.icon.into(),
                hint: item.hint.into(),
                badge: badge.into(),
                badge_color,
                index: self.actions.len() as i32,
                top: self.y as f32,
            };
            self.y += 49;
            self.rows.push(row);
            self.actions.push(item.action);
        }
    }
}

impl Browser {
    pub(super) fn connect_palette(&self, window: &AppWindow) {
        let dispatch = self.dispatch.clone();
        window.on_palette_clicked(move || dispatch.send(Action::Palette(PaletteAction::Open)));
    }

    pub(super) fn palette_action(
        &mut self,
        window: &AppWindow,
        action: PaletteAction,
    ) -> AppResult {
        match action {
            PaletteAction::Open => {
                if self.palette.open {
                    return self.hide_palette(window, true);
                }
                self.hide_panel()?;
                self.open_palette(window)?;
            }
            PaletteAction::Dismiss(refocus) => self.hide_palette(window, refocus)?,
            PaletteAction::Query(query) if self.palette.open => self.update_palette(&query)?,
            PaletteAction::Activate(index) if self.palette.open => {
                if let Ok(index) = usize::try_from(index)
                    && index < self.palette.actions.len()
                {
                    let action = self.palette.actions.remove(index);
                    self.hide_palette(window, true)?;
                    self.dispatch.send(action);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn open_palette(&mut self, window: &AppWindow) -> AppResult {
        if self.palette.popup.is_none() {
            let popup = CommandPalette::new()?;
            manul_ui::themed(&popup);
            let dispatch = self.dispatch.clone();
            popup.on_search(move |query| {
                dispatch.send(Action::Palette(PaletteAction::Query(query.to_string())))
            });
            let dispatch = self.dispatch.clone();
            popup.on_activate(move |index| {
                dispatch.send(Action::Palette(PaletteAction::Activate(index)))
            });
            let dispatch = self.dispatch.clone();
            popup.on_dismiss(move || dispatch.send(Action::Palette(PaletteAction::Dismiss(true))));
            let dispatch = self.dispatch.clone();
            popup.window().on_close_requested(move || {
                dispatch.send(Action::Palette(PaletteAction::Dismiss(true)));
                CloseRequestResponse::KeepWindowShown
            });
            let dispatch = self.dispatch.clone();
            popup.window().on_winit_window_event(move |_, event| {
                if matches!(event, WindowEvent::Focused(false)) {
                    dispatch.send(Action::Palette(PaletteAction::Dismiss(false)));
                }
                EventResult::Propagate
            });
            self.palette.popup = Some(popup);
        }

        self.update_palette("")?;
        let popup = self.palette.popup.as_ref().expect("palette initialized");
        popup.set_query("".into());
        if let Some((origin, width, scale)) = popup_geometry(window) {
            let px = |length: f32| (f64::from(length) * scale).round() as i32;
            let available = window.window().size().height as f64 / scale;
            popup.set_result_limit(
                (available as f32 - window.get_chrome_height() - 108.0).clamp(100.0, 430.0),
            );
            popup.window().set_position(PhysicalPosition::new(
                origin.x + (width as i32 - px(popup.get_panel_width())) / 2,
                origin.y + px(window.get_chrome_height() + 4.0),
            ));
        }
        popup.show()?;
        self.palette.open = true;
        own_popup(window, popup.window());
        popup.invoke_focus_query();
        Ok(())
    }

    fn hide_palette(&mut self, window: &AppWindow, refocus: bool) -> AppResult {
        if self.palette.open
            && let Some(popup) = &self.palette.popup
        {
            popup.hide()?;
            self.palette.open = false;
            self.palette.actions.clear();
            if refocus {
                focus_chrome(window.window());
            }
        }
        Ok(())
    }

    pub(super) fn refresh_palette_favicons(&self) {
        let Some(popup) = self.palette.popup.as_ref().filter(|_| self.palette.open) else {
            return;
        };
        let rows = popup.get_rows();
        for (index, mut row) in rows.iter().enumerate() {
            let Ok(action) = usize::try_from(row.index) else {
                continue;
            };
            let url = match self.palette.actions.get(action) {
                Some(Action::Select(id)) => self
                    .tabs
                    .tabs
                    .iter()
                    .find(|tab| tab.id == *id)
                    .map(|tab| tab.record.url.as_str()),
                Some(Action::OpenUrl(url)) => Some(url.as_str()),
                _ => None,
            };
            if let Some(url) = url {
                let favicon = self.palette_favicon(url);
                let has_favicon = favicon.is_some();
                let favicon = favicon.unwrap_or_default();
                if row.has_favicon != has_favicon || row.favicon != favicon {
                    row.has_favicon = has_favicon;
                    row.favicon = favicon;
                    rows.set_row_data(index, row);
                }
            }
        }
    }

    pub(super) fn palette_favicon(&self, url: &str) -> Option<slint::Image> {
        self.favicons
            .image_for(url)
            .or_else(|| self.stored_favicon_image(url))
    }

    fn update_palette(&mut self, raw: &str) -> AppResult {
        let input = raw.trim();
        let query = input.to_lowercase();
        let active = self.tabs.active();
        // v0.2.0: reader tabs stay out of the palette (their URLs carry the
        // source as a query parameter and must never surface as results).
        let mut tabs: Vec<_> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| !is_reader_url(&tab.record.url))
            .collect();
        tabs.sort_by_key(|tab| Reverse(tab.last_active));
        let mut results = Results::default();
        results.group(
            self,
            "OPEN TABS",
            ranked(
                tabs.into_iter().map(|tab| {
                    let mut item = Match::page(
                        tab.record.title.clone(),
                        tab.record.url.clone(),
                        Action::Select(tab.id),
                    );
                    item.hint = "Switch";
                    if let Some(group) = self
                        .tabs
                        .groups
                        .iter()
                        .find(|group| Some(group.id) == tab.record.group_id)
                    {
                        let color = match group.color {
                            GroupColor::Teal => Color::from_rgb_u8(0x34, 0xc7, 0xb6),
                            GroupColor::Lavender => Color::from_rgb_u8(0xbd, 0xa0, 0xff),
                            GroupColor::Blue | GroupColor::Primary => {
                                Color::from_rgb_u8(0x7c, 0xb7, 0xff)
                            }
                        };
                        item.badge = Some((group.name.clone(), color));
                    }
                    item
                }),
                &query,
            ),
        );
        results.group(
            self,
            "BOOKMARKS",
            self.store
                .search_bookmarks(input, GROUP_LIMIT)?
                .into_iter()
                .map(|entry| {
                    let action = Action::OpenUrl(entry.url.clone());
                    Match::page(entry.title, entry.url, action)
                })
                .collect(),
        );
        results.group(
            self,
            "HISTORY",
            self.store
                .suggest_history(input, unix_now(), GROUP_LIMIT)?
                .into_iter()
                .map(|entry| {
                    let action = Action::OpenUrl(entry.url.clone());
                    Match::page(entry.title, entry.url, action)
                })
                .collect(),
        );
        let command = Match::command;
        let mut commands = vec![
            command("New tab", "Open an empty tab", "Ctrl+T", Action::NewTab),
            command(
                "New private window",
                "Open a private browsing window",
                "Ctrl+Shift+N",
                Action::NewPrivateWindow,
            ),
            command(
                "Reopen closed tab",
                "Restore the most recently closed tab",
                "Ctrl+Shift+T",
                Action::Reopen,
            ),
            command(
                "Zoom in",
                "Increase page zoom",
                "Ctrl++",
                Action::Site(SiteAction::ZoomIn),
            ),
            command(
                "Zoom out",
                "Decrease page zoom",
                "Ctrl+−",
                Action::Site(SiteAction::ZoomOut),
            ),
            command(
                "Reset zoom",
                "Set page zoom to 100%",
                "Ctrl+0",
                Action::Site(SiteAction::ZoomReset),
            ),
            command(
                "Open History",
                "Browse your history",
                "Ctrl+H",
                Action::OpenInternal("history"),
            ),
            command(
                "Open Bookmarks",
                "Manage saved pages",
                "Ctrl+Shift+O",
                Action::OpenInternal("bookmarks"),
            ),
            command(
                "Open Downloads",
                "View download activity",
                "Ctrl+J",
                Action::OpenInternal("downloads"),
            ),
        ];
        if !self.kind.is_private() {
            commands.extend(self.containers.iter().map(|container| {
                command(
                    &format!("New {} container tab", container.name),
                    "Open an empty tab in this container",
                    "",
                    Action::Containers(ContainersAction::Open(container.id)),
                )
            }));
            commands.push(command(
                "Manage containers",
                "Open Privacy settings",
                "",
                Action::OpenInternal("privacy"),
            ));
        }
        if can_use_reader(&active.record.url) {
            commands.push(command(
                "Reader view",
                "Read this page without clutter",
                "Ctrl+Alt+R",
                Action::Reader(super::reader::ReaderAction::Enter),
            ));
        }
        if web_host(&active.record.url).is_some() {
            commands.splice(
                2..2,
                [
                    command(
                        "Toggle Shields for this site",
                        "Change protection for this site",
                        "",
                        Action::ToggleSiteShields,
                    ),
                    command(
                        "Force dark for this site",
                        "Toggle dark styling for this site",
                        "",
                        Action::Site(SiteAction::ToggleForceDark),
                    ),
                    command(
                        "Bookmark this page",
                        "Toggle the active page's bookmark",
                        "Ctrl+D",
                        Action::Site(SiteAction::ToggleBookmark),
                    ),
                ],
            );
        }
        // ---- M5 ----
        commands.extend([
            command(
                "Manage passwords",
                "Open saved passwords",
                "",
                Action::OpenInternal("passwords"),
            ),
            command(
                "Manage user scripts",
                "Open user scripts and styles",
                "",
                Action::OpenInternal("scripts"),
            ),
            // ---- M6 ----
            command(
                "Open dashboard",
                "Shields statistics and memory",
                "",
                Action::OpenInternal("dashboard"),
            ),
            command(
                "Open settings",
                "Startup, search, tabs, lists, downloads",
                "",
                Action::OpenInternal("settings"),
            ),
        ]);
        if let Some(host) = web_host(&active.record.url) {
            commands.push(command(
                "Hide an element on this page",
                "Element Zapper",
                "Alt+Shift+Z",
                Action::Zapper(super::zapper::ZapperAction::Toggle),
            ));
            commands.extend([
                command(
                    "Fill password",
                    "Choose a saved login for this site",
                    "Ctrl+Shift+L",
                    Action::Passwords(PasswordsAction::Fill),
                ),
                command(
                    "Picture-in-picture",
                    "Float this page's video",
                    "Ctrl+Shift+P",
                    Action::Pip,
                ),
                command(
                    &format!("New user script for {host}"),
                    "Write a script or style for this site",
                    "",
                    Action::Scripts(ScriptsAction::NewForSite(host.to_string())),
                ),
            ]);
        }
        let mut matches = ranked(commands, &query);
        if !input.is_empty() {
            matches.push(Match::command(
                &format!("Go to {input}"),
                "Open in the current tab",
                "",
                Action::Navigate(input.to_owned()),
            ));
            // Action::Navigate uses the same resolver as the address bar.
            matches.last_mut().expect("fallback added").detail =
                resolve_input(input, self.settings.borrow().search.template());
        }
        results.group(self, "COMMANDS", matches);

        if let Some(popup) = &self.palette.popup {
            popup.set_result_count(results.actions.len() as i32);
            popup.set_content_height(results.y as f32);
            popup.set_rows(Rc::new(VecModel::from(results.rows)).into());
            popup.invoke_reset_selection();
        }
        self.palette.actions = results.actions;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_prefers_titles_and_keeps_ties_in_source_order() {
        let make = |title| Match::command(title, "open settings history", "", Action::NewTab);
        let matches = ranked(
            ["Recent", "History guide", "History", "History settings"].map(make),
            "history",
        );
        assert_eq!(
            matches
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["History", "History guide", "History settings", "Recent"]
        );
        assert_eq!(
            match_score("Shields", "for this site", "shields site"),
            Some(1)
        );
        assert_eq!(match_score("History", "recent pages", "other"), None);
        assert_eq!(
            ranked((0..10).map(|_| make("History")), "his").len(),
            GROUP_LIMIT
        );
    }
}
