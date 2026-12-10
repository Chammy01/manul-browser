//! Manul browser chrome (Slint). The public interface of AppWindow is the
//! contract between the UI and the app crate.

use std::collections::{HashMap, HashSet};

use slint::{Color, ComponentHandle, Model, ModelExt, ModelRc, VecModel};

mod generated {
    slint::include_modules!();
}
mod theme;

pub use generated::{
    AccountRow, AddressSuggest, AppWindow, ChromeStrip, CommandPalette, ContainerMenuRow,
    DownloadsPopover, FindState, GroupData, MainMenu, Motion, NewTabMenu, PaletteRow,
    PasswordFillPopup, PasswordSavePrompt, PermissionPrompt, PermissionRow, RecoveryState,
    ShieldsPanel, SuggestRow, TabData, TabHoverCard, TabMenu, Theme,
};
use generated::{ChromeData, StripItem};
pub use manul_theme::{self, ThemeId};
pub use slint;
pub use theme::{apply as apply_theme, current_theme, set_theme, themed};

/// Create the browser window with its Rust-side helpers installed.
/// Always use this instead of `AppWindow::new()`, which leaves the tab strip empty.
pub fn create_window() -> Result<AppWindow, slint::PlatformError> {
    let window = AppWindow::new()?;
    themed(&window);
    let chrome = window.global::<ChromeData>();
    chrome.on_strip_items(strip_items);
    chrome.on_active_tab_id(|tabs| tabs.iter().find(|tab| tab.active).map_or(-1, |tab| tab.id));
    Ok(window)
}

fn strip_items(tabs: ModelRc<TabData>, groups: ModelRc<GroupData>) -> ModelRc<StripItem> {
    tabs.model_tracker().track_row_count_changes();
    groups.model_tracker().track_row_count_changes();
    let mut emitted = HashSet::new();
    let mut members = HashMap::<_, Vec<_>>::new();
    let groups_by_id: HashMap<_, _> = (0..groups.row_count())
        .filter_map(|row| groups.row_data_tracked(row))
        .map(|group| (group.id, group))
        .collect();
    for tab in (0..tabs.row_count()).filter_map(|row| tabs.row_data_tracked(row)) {
        if groups_by_id.contains_key(&tab.group_id) {
            members.entry(tab.group_id).or_default().push(tab);
        }
    }

    let mut items = Vec::with_capacity(tabs.row_count() + groups.row_count());
    for tab in tabs.iter() {
        if let Some(group) = groups_by_id.get(&tab.group_id) {
            if let Some(group_tabs) = members.remove(&group.id) {
                emitted.insert(group.id);
                items.push(chip(group, !group.collapsed));
                if !group.collapsed {
                    let mut group_tabs = group_tabs.into_iter().peekable();
                    while let Some(tab) = group_tabs.next() {
                        items.push(tab_item(tab, Some(group), group_tabs.peek().is_some()));
                    }
                }
            }
        } else {
            items.push(tab_item(tab, None, false));
        }
    }
    for group in groups.iter() {
        if !emitted.contains(&group.id) {
            items.push(chip(&group, false));
        }
    }
    ModelRc::new(VecModel::from(items))
}

fn chip(group: &GroupData, joins_next: bool) -> StripItem {
    StripItem {
        id: group.id,
        label: group.name.clone(),
        accent: group.color,
        chip: true,
        joins_next,
        ..StripItem::default()
    }
}

/// Mirrors `manul_engine::is_internal_url` (the ui crate does not depend on the engine).
fn is_internal_url(url: &str) -> bool {
    const ORIGIN: &str = "https://manul.localhost";
    url.get(..ORIGIN.len())
        .is_some_and(|origin| origin.eq_ignore_ascii_case(ORIGIN))
        && matches!(
            url.as_bytes().get(ORIGIN.len()),
            None | Some(b'/' | b'?' | b'#')
        )
}

fn tab_item(tab: TabData, group: Option<&GroupData>, joins_next: bool) -> StripItem {
    let internal = is_internal_url(&tab.url);
    let label = if tab.title.trim().is_empty() {
        if tab.url.is_empty() {
            "New Tab".into()
        } else {
            tab.url
        }
    } else {
        tab.title
    };
    let initial = label.trim_start().chars().next().unwrap_or('•').to_string();
    StripItem {
        id: tab.id,
        label,
        initial: initial.into(),
        internal,
        accent: group.map_or(Color::from_rgb_u8(0x34, 0xc7, 0xb6), |group| group.color),
        chip: false,
        grouped: group.is_some(),
        active: tab.active,
        loading: tab.loading,
        sleeping: tab.sleeping,
        joins_next,
        has_container: tab.has_container,
        container_color: tab.container_color,
        favicon: tab.favicon,
        has_favicon: tab.has_favicon,
        pinned: tab.pinned,
        audio: tab.audio,
        crashed: tab.crashed,
    }
}
