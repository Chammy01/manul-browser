//! Tab strip commands and its owned context menu.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use manul_ui::{AppWindow, Motion, TabMenu};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PhysicalPosition, Timer, VecModel,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{event::WindowEvent, platform::windows::WindowExtWindows},
    },
};
use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW};

use super::{Action, AppResult, Browser, window_hwnd};
use crate::tabs::Residency;

type Geometry = HashMap<(i32, bool), (f32, f32)>;

#[derive(Default)]
pub(super) struct TabOpsState {
    geometry: Rc<RefCell<Geometry>>,
    width_motion: Rc<RefCell<HashMap<i32, WidthMotion>>>,
    popup: Option<TabMenu>,
    toast: Timer,
}

struct WidthMotion {
    started: Instant,
    closing_width: Option<f32>,
}

impl WidthMotion {
    fn duration(&self) -> Duration {
        Duration::from_millis(if self.closing_width.is_some() {
            120
        } else {
            140
        })
    }
}

fn ease(progress: f32) -> f32 {
    // Invert the x coordinate of cubic-bezier(0.16, 1, 0.3, 1) before
    // evaluating y. The x coordinate is strictly increasing on [0, 1].
    let (mut low, mut high) = (0.0, 1.0);
    let progress = progress.clamp(0.0, 1.0);
    if progress == 0.0 || progress == 1.0 {
        return progress;
    }
    for _ in 0..16 {
        let t = (low + high) / 2.0;
        let u = 1.0 - t;
        let x = 3.0 * u * u * t * 0.16 + 3.0 * u * t * t * 0.3 + t * t * t;
        if x < progress {
            low = t;
        } else {
            high = t;
        }
    }
    1.0 - (1.0_f32 - (low + high) / 2.0).powi(3)
}

fn publish_width_motion(window: &AppWindow, motions: &HashMap<i32, WidthMotion>) {
    window.set_closing_tabs(ModelRc::new(VecModel::from(
        motions
            .iter()
            .filter_map(|(&id, motion)| motion.closing_width.map(|_| id))
            .collect::<Vec<_>>(),
    )));
    window.set_width_motion(!motions.is_empty());
}

pub(super) enum TabsAction {
    SelectIndex(usize),
    SelectLast,
    ToggleMute(i32),
    Drop(i32, i32),
    Drag(i32, f32),
    Context(i32, f32, f32),
    Menu(i32, String),
}

fn reorder_target(rects: &[(f32, f32)], from: usize, center: f32) -> usize {
    let (left, width) = rects[from];
    let half_width = width / 2.0;
    let mut target = from;
    // Swap when the moving edge covers half the neighbour. Comparing
    // centers would leave equal-width tabs overlapping up to the clamp.
    if center < left + half_width {
        let edge = center - half_width;
        while target > 0 && edge < rects[target - 1].0 + rects[target - 1].1 / 2.0 {
            target -= 1;
        }
    } else {
        let edge = center + half_width;
        while target + 1 < rects.len() && edge > rects[target + 1].0 + rects[target + 1].1 / 2.0 {
            target += 1;
        }
    }
    target
}

impl Browser {
    pub(super) fn connect_tabops(&self, window: &AppWindow) {
        let dispatcher = self.dispatch.clone();
        window.on_toggle_mute(move |id| dispatcher.send(Action::Tabs(TabsAction::ToggleMute(id))));
        let dispatcher = self.dispatch.clone();
        window.on_tab_drop(move |id, index| {
            dispatcher.send(Action::Tabs(TabsAction::Drop(id, index)))
        });
        let dispatcher = self.dispatch.clone();
        window.on_tab_context(move |id, x, y| {
            dispatcher.send(Action::Tabs(TabsAction::Context(id, x, y)))
        });
        window.on_tab_compose_items(|items, previous, closing| {
            let mut items: Vec<_> = items.iter().collect();
            for (index, item) in previous.iter().enumerate() {
                if !item.chip
                    && closing.iter().any(|id| id == item.id)
                    && !items.iter().any(|row| !row.chip && row.id == item.id)
                {
                    items.insert(index.min(items.len()), item);
                }
            }
            ModelRc::new(VecModel::from(items))
        });
        let motions = self.tabops.width_motion.clone();
        window.on_tab_width_scale(move |id, _tick| {
            motions.borrow().get(&id).map_or(1.0, |motion| {
                let progress =
                    ease(motion.started.elapsed().as_secs_f32() / motion.duration().as_secs_f32());
                if motion.closing_width.is_some() {
                    1.0 - progress
                } else {
                    progress
                }
            })
        });
        let motions = self.tabops.width_motion.clone();
        window.on_tab_closing_width(move |id| {
            motions
                .borrow()
                .get(&id)
                .and_then(|motion| motion.closing_width)
                .unwrap_or(0.0)
        });
        window.on_tab_ease(ease);
        let browser = self.dispatch.browser.clone();
        let weak = window.as_weak();
        window.on_tab_drag_limit(move |id, offset| {
            let Some(browser) = browser.upgrade() else {
                return 0.0;
            };
            let Ok(browser) = browser.try_borrow() else {
                return 0.0;
            };
            weak.upgrade()
                .map_or(0.0, |window| browser.tab_drag_preview(&window, id, offset))
        });
        let dispatcher = self.dispatch.clone();
        window.on_tab_dragged(move |id, center| {
            dispatcher.send(Action::Tabs(TabsAction::Drag(id, center)))
        });
        let geometry = self.tabops.geometry.clone();
        window.on_tab_geometry(move |id, left, width, chip| {
            geometry.borrow_mut().insert((id, chip), (left, width));
        });
    }

    pub(super) fn tabs_action(&mut self, window: &AppWindow, action: TabsAction) -> AppResult {
        match action {
            TabsAction::SelectIndex(index) => {
                if let Some(id) = self.tabs.tabs.get(index).map(|tab| tab.id) {
                    self.select(window, id)?;
                }
            }
            TabsAction::SelectLast => {
                if let Some(id) = self.tabs.tabs.last().map(|tab| tab.id) {
                    self.select(window, id)?;
                }
            }
            TabsAction::ToggleMute(id) => self.toggle_tab_mute(window, id)?,
            TabsAction::Drop(id, index) => {
                if let Some(target) = self.tabs.tabs.get(index.max(0) as usize) {
                    let after = self.tabs.tabs[..=index.max(0) as usize]
                        .iter()
                        .any(|tab| tab.id == id);
                    self.move_tab(window, id, target.id, after);
                }
            }
            TabsAction::Drag(id, center) => {
                if let Some(&(_, width)) = self.tabops.geometry.borrow().get(&(id, false)) {
                    window.invoke_finish_tab_drag(id, center - width / 2.0);
                } else {
                    window.invoke_finish_tab_drag(-1, 0.0);
                }
                if let Some((target, after)) = self.tab_drag_target(id, center) {
                    self.move_tab(window, id, target, after);
                }
            }
            TabsAction::Context(id, x, y) => self.show_tab_menu(window, id, x, y)?,
            TabsAction::Menu(id, command) => self.tab_menu_action(window, id, &command)?,
        }
        Ok(())
    }

    fn move_tab(&mut self, window: &AppWindow, id: i32, anchor: i32, after: bool) {
        self.tabs.reorder(id, anchor, after);
        self.publish_models(window);
        self.schedule_save();
    }

    pub(super) fn animate_tab_open(&self, window: &AppWindow, id: i32) {
        self.animate_tab_width(window, id, None);
    }

    pub(super) fn stage_tab_close(&self, window: &AppWindow, id: i32) -> Option<f32> {
        let visible = self
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .is_some_and(|tab| {
                !self
                    .tabs
                    .groups
                    .iter()
                    .any(|group| group.collapsed && tab.record.group_id == Some(group.id))
            });
        if !window.global::<Motion>().get_reduced()
            && visible
            && let Some((_, width)) = self.tabops.geometry.borrow().get(&(id, false)).copied()
            && width > 0.0
        {
            window.invoke_snapshot_closing_tabs();
            Some(width)
        } else {
            None
        }
    }

    pub(super) fn animate_tab_close(&self, window: &AppWindow, id: i32, width: Option<f32>) {
        if let Some(width) = width {
            self.animate_tab_width(window, id, Some(width));
        }
    }

    fn animate_tab_width(&self, window: &AppWindow, id: i32, closing_width: Option<f32>) {
        if window.global::<Motion>().get_reduced() {
            return;
        }
        let motions = self.tabops.width_motion.clone();
        let started = Instant::now();
        let motion = WidthMotion {
            started,
            closing_width,
        };
        let duration = motion.duration();
        motions.borrow_mut().insert(id, motion);
        publish_width_motion(window, &motions.borrow());
        let weak = window.as_weak();
        Timer::single_shot(duration, move || {
            if let Some(window) = weak.upgrade() {
                let mut entries = motions.borrow_mut();
                if entries
                    .get(&id)
                    .is_some_and(|motion| motion.started == started)
                {
                    entries.remove(&id);
                }
                drop(entries);
                publish_width_motion(&window, &motions.borrow());
            }
        });
    }

    fn tab_drag_preview(&self, window: &AppWindow, id: i32, offset: f32) -> f32 {
        let Some(entries) = self.tab_drag_entries(id) else {
            return 0.0;
        };
        let Some(from) = entries.iter().position(|entry| entry.0 == id) else {
            return 0.0;
        };
        let rects: Vec<_> = entries.iter().map(|entry| entry.1).collect();
        let (left, width) = rects[from];
        let (last, last_width) = rects[rects.len() - 1];
        let offset = offset.clamp(rects[0].0 - left, last + last_width - left - width);
        let to = reorder_target(&rects, from, left + offset + width / 2.0);
        let (target, target_width) = rects[to];
        if to < from {
            window.invoke_preview_tab_drag(target, left, width + 4.0);
        } else if to > from {
            window.invoke_preview_tab_drag(left + width, target + target_width, -width - 4.0);
        } else {
            window.invoke_preview_tab_drag(0.0, 0.0, 0.0);
        }
        offset
    }

    fn tab_drag_entries(&self, id: i32) -> Option<Vec<(i32, (f32, f32))>> {
        let dragged = self.tabs.tabs.iter().find(|tab| tab.id == id)?;
        let geometry = self.tabops.geometry.borrow();
        let mut entries = Vec::new();
        let mut grouped: HashMap<u32, (i32, (f32, f32))> = HashMap::new();
        for tab in &self.tabs.tabs {
            if tab.record.pinned != dragged.record.pinned
                || dragged.record.group_id.is_some()
                    && tab.record.group_id != dragged.record.group_id
            {
                continue;
            }
            let own = geometry.get(&(tab.id, false)).copied();
            if dragged.record.group_id.is_none()
                && let Some(group) = tab.record.group_id
            {
                let Some(&chip) = geometry.get(&(group as i32, true)) else {
                    continue;
                };
                let (_, span) = grouped.entry(group).or_insert((tab.id, chip));
                if let Some((left, width)) = own
                    && self
                        .tabs
                        .groups
                        .iter()
                        .any(|g| g.id == group && !g.collapsed)
                {
                    span.1 = span.1.max(left + width - span.0);
                }
            } else if let Some(rect) = own.filter(|(_, width)| *width > 0.0) {
                entries.push((tab.id, rect));
            }
        }
        entries.extend(grouped.into_values());
        entries.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        Some(entries)
    }

    fn tab_drag_target(&self, id: i32, center: f32) -> Option<(i32, bool)> {
        let entries = self.tab_drag_entries(id)?;
        let from = entries.iter().position(|entry| entry.0 == id)?;
        let rects: Vec<_> = entries.iter().map(|entry| entry.1).collect();
        let to = reorder_target(&rects, from, center);
        (from != to).then(|| (entries[to].0, to > from))
    }

    fn toggle_tab_mute(&mut self, window: &AppWindow, id: i32) -> AppResult {
        let Some(tab) = self.tabs.find_mut(id) else {
            return Ok(());
        };
        if tab.crashed {
            return Ok(());
        }
        let muted = !tab.muted;
        // A discarded tab retains its session mute preference without waking up.
        if let Some(live) = self.views.get(&id) {
            live.view.set_muted(muted)?;
        }
        tab.muted = muted;
        self.publish_tab(id);
        if self.tabs.active().id == id {
            self.publish_active(window, false);
        }
        Ok(())
    }

    fn show_tab_menu(&mut self, window: &AppWindow, id: i32, x: f32, y: f32) -> AppResult {
        let Some(tab) = self.tabs.find_mut(id) else {
            return Ok(());
        };
        let (pinned, grouped) = (tab.record.pinned, tab.record.group_id.is_some());
        let Some((origin, scale, size)) = window
            .window()
            .with_winit_window(|native| {
                native
                    .inner_position()
                    .ok()
                    .map(|origin| (origin, native.scale_factor(), native.inner_size()))
            })
            .flatten()
        else {
            return Ok(());
        };
        if let Some(old) = self.tabops.popup.take() {
            old.hide()?;
        }
        let popup = TabMenu::new()?;
        manul_ui::themed(&popup);
        popup.set_private_window(self.kind.is_private());
        popup.set_pinned(tab.record.pinned);
        popup.set_grouped(tab.record.group_id.is_some());
        popup.set_muted(tab.muted);
        popup.set_can_sleep(tab.residency == Residency::Live && self.tabs.active().id != id);
        popup
            .global::<Motion>()
            .set_reduced(crate::window_frame::reduced_motion());
        let dispatch = self.dispatch.clone();
        popup.on_activated(move |command| {
            dispatch.send(Action::Tabs(TabsAction::Menu(id, command.into())))
        });
        let weak = popup.as_weak();
        popup.on_dismiss(move || {
            if let Some(popup) = weak.upgrade() {
                let _ = popup.hide();
            }
        });
        let weak = popup.as_weak();
        popup.window().on_close_requested(move || {
            if let Some(popup) = weak.upgrade() {
                let _ = popup.hide();
            }
            CloseRequestResponse::KeepWindowShown
        });
        let weak = popup.as_weak();
        popup.window().on_winit_window_event(move |_, event| {
            if matches!(event, WindowEvent::Focused(false)) {
                let weak = weak.clone();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(popup) = weak.upgrade() {
                        let _ = popup.hide();
                    }
                });
            }
            EventResult::Propagate
        });
        // Keep the menu on screen: from a low sidebar row it would
        // otherwise open below the window.
        let menu_height = if pinned {
            251.0
        } else if grouped {
            326.0
        } else {
            294.0
        };
        let menu_y = ((f64::from(y) * scale).round() as i32)
            .min((f64::from(size.height) - menu_height * scale).max(0.0) as i32);
        popup.window().set_position(PhysicalPosition::new(
            origin.x
                + ((f64::from(x) * scale).round() as i32)
                    .min(size.width as i32 - (236.0 * scale).round() as i32),
            origin.y + menu_y,
        ));
        popup.show()?;
        if let (Some(owner), Some(native)) =
            (window_hwnd(window.window()), window_hwnd(popup.window()))
        {
            unsafe { SetWindowLongPtrW(native, GWLP_HWNDPARENT, owner.0 as isize) };
        }
        popup.window().with_winit_window(|native| {
            native.set_skip_taskbar(true);
            native.focus_window();
        });
        popup.invoke_focus_menu();
        popup.set_open(true);
        self.tabops.popup = Some(popup);
        Ok(())
    }

    fn tab_menu_action(&mut self, window: &AppWindow, id: i32, command: &str) -> AppResult {
        if let Some(popup) = self.tabops.popup.take() {
            popup.hide()?;
        }
        let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id) else {
            return Ok(());
        };
        match command {
            "reload" => {
                if tab.crashed {
                    self.reload_crashed(window, id)?;
                } else if let Some(live) = self.views.get(&id) {
                    live.view.resume().ok();
                    live.view.reload()?;
                } else {
                    self.ensure_view(window, id)?;
                    if self.tabs.active().id != id {
                        self.views[&id].view.set_visible(false)?;
                    }
                }
            }
            "duplicate" => self.open_tab(window, tab.record.clone(), id)?,
            "pin" => {
                self.tabs.toggle_pin(id);
                self.publish_models(window);
                self.schedule_save();
            }
            "mute" => self.toggle_tab_mute(window, id)?,
            "sleep" => self.sleep_tab(id)?,
            "close" => self.close_tab(window, id)?,
            "group" => self.handle(Action::Group(id))?,
            "ungroup" => self.handle(Action::Ungroup(id))?,
            "close-others" => {
                let others: Vec<_> = self
                    .tabs
                    .tabs
                    .iter()
                    .filter(|tab| tab.id != id && !tab.record.pinned)
                    .map(|tab| tab.id)
                    .rev()
                    .collect();
                if others.contains(&self.tabs.active().id) {
                    self.select(window, id)?;
                }
                for &other in &others {
                    self.close_tab(window, other)?;
                }
                if !others.is_empty() {
                    self.tab_toast(
                        window,
                        format!("Closed {} tabs · Ctrl+Shift+T reopens them", others.len()),
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A toast that stays until `hold_toast(window, "")` (no auto-hide).
    pub(super) fn hold_toast(&self, window: &AppWindow, message: &str) {
        self.tabops.toast.stop();
        window.set_tab_toast(message.into());
    }

    pub(super) fn tab_toast(&self, window: &AppWindow, message: String) {
        window.set_tab_toast(message.into());
        let weak = window.as_weak();
        self.tabops.toast.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(4),
            move || {
                if let Some(window) = weak.upgrade() {
                    window.set_tab_toast("".into());
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::reorder_target;

    #[test]
    fn crosses_adjacent_midpoints_in_either_direction() {
        let rects = [(0.0, 40.0), (44.0, 100.0), (148.0, 80.0)];
        assert_eq!(reorder_target(&rects, 0, 74.0), 0);
        assert_eq!(reorder_target(&rects, 0, 75.0), 1);
        assert_eq!(reorder_target(&rects, 0, 190.0), 2);
        assert_eq!(reorder_target(&rects, 2, 19.0), 0);
        let equal = [(0.0, 240.0), (244.0, 240.0)];
        assert_eq!(reorder_target(&equal, 0, 300.0), 1);
        assert_eq!(reorder_target(&equal, 1, 230.0), 0);
        let narrower_at_end = [(0.0, 240.0), (244.0, 100.0)];
        assert_eq!(reorder_target(&narrower_at_end, 0, 224.0), 1);
    }
}
