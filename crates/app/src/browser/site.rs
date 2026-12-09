//! Per-host settings and the native permission prompt.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

use manul_engine::{ContentHooks, PermissionKind, TabEvent};
use manul_storage::SessionStore;
use manul_ui::{AppWindow, PermissionPrompt, PermissionRow, ShieldsPanel};
use slint::{
    CloseRequestResponse, ComponentHandle, PhysicalPosition, VecModel,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{event::WindowEvent, platform::windows::WindowExtWindows},
    },
};

use super::{
    Action, AppResult, Browser, GWLP_HWNDPARENT, SetWindowLongPtrW, focus_chrome, pages::PageData,
    unix_now, web_host, window_hwnd,
};

const ZOOM_STEPS: [i32; 16] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400,
];
const MAX_ZOOM: i32 = 500;
const KINDS: [PermissionKind; 6] = [
    PermissionKind::Camera,
    PermissionKind::Microphone,
    PermissionKind::Geolocation,
    PermissionKind::Notifications,
    PermissionKind::ClipboardRead,
    PermissionKind::MultipleDownloads,
];

fn percent(zoom: f64) -> i32 {
    (zoom * 100.0).round() as i32
}

fn step_zoom(zoom: f64, up: bool) -> f64 {
    let current = (zoom * 100.0).clamp(25.0, 500.0);
    let next = if up {
        ZOOM_STEPS
            .into_iter()
            .find(|step| f64::from(*step) > current + 0.001)
            .unwrap_or(MAX_ZOOM)
    } else {
        ZOOM_STEPS
            .into_iter()
            .rev()
            .find(|step| f64::from(*step) < current - 0.001)
            .unwrap_or(ZOOM_STEPS[0])
    };
    f64::from(next) / 100.0
}

#[derive(Default)]
struct SiteCache {
    dark: HashSet<String>,
    permissions: HashMap<String, HashMap<String, bool>>,
}

impl SiteCache {
    fn remember(&mut self, host: &str, kind: &str, allow: Option<bool>) {
        if let Some(allow) = allow {
            self.permissions
                .entry(host.to_owned())
                .or_default()
                .insert(kind.to_owned(), allow);
        } else if let Some(settings) = self.permissions.get_mut(host) {
            settings.remove(kind);
            if settings.is_empty() {
                self.permissions.remove(host);
            }
        }
    }

    fn permission(&self, host: &str, kind: PermissionKind) -> Option<bool> {
        self.permissions.get(host)?.get(kind.as_str()).copied()
    }
}

struct Request {
    id: u64,
    tab: i32,
    generation: u64,
    host: String,
    kind: PermissionKind,
}

pub(super) struct SiteState {
    cache: Rc<RefCell<SiteCache>>,
    // Check the generation on first display even when SourceChanged reports
    // exactly the URL that was already restored in the session model.
    initialized_zoom: Cell<Option<u64>>,
    prompt: Option<PermissionPrompt>,
    visible_request: Rc<Cell<Option<u64>>>,
    requests: VecDeque<Request>,
}

impl SiteState {
    pub(super) fn new(store: &SessionStore) -> AppResult<Self> {
        let mut cache = SiteCache {
            dark: store.force_dark_hosts()?,
            ..SiteCache::default()
        };
        for entry in store.site_permissions()? {
            cache.remember(&entry.host, &entry.kind, Some(entry.allow));
        }
        Ok(Self {
            cache: Rc::new(RefCell::new(cache)),
            initialized_zoom: Cell::new(None),
            prompt: None,
            visible_request: Rc::default(),
            requests: VecDeque::new(),
        })
    }

    pub(super) fn extend_hooks(&self, hooks: &mut ContentHooks) {
        let cache = self.cache.clone();
        hooks.permission = Rc::new(move |origin, kind| match web_host(origin) {
            Some(host) => cache.borrow().permission(&host, kind),
            None => Some(false),
        });
        let cache = self.cache.clone();
        hooks.force_dark = Rc::new(move |url| {
            web_host(url).is_some_and(|host| cache.borrow().dark.contains(host.as_ref()))
        });
    }
}

pub(super) enum SiteAction {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleBookmark,
    ToggleForceDark,
    ToggleFingerprintProtection,
    ToggleKeepCookies,
    ResetPermission(String),
    Answer(u64, Option<bool>),
    Blur(u64),
    RefreshPrompt,
}

/// Position an owned popup in physical screen coordinates using the owner's scale.
pub(super) fn popup_geometry(window: &AppWindow) -> Option<(PhysicalPosition, u32, f64)> {
    window.window().with_winit_window(|native| {
        let origin = native.inner_position().ok()?;
        Some((
            PhysicalPosition::new(origin.x, origin.y),
            native.inner_size().width,
            native.scale_factor(),
        ))
    })?
}

pub(super) fn own_popup(owner: &AppWindow, popup: &slint::Window) {
    if let (Some(owner), Some(popup)) = (window_hwnd(owner.window()), window_hwnd(popup)) {
        unsafe { SetWindowLongPtrW(popup, GWLP_HWNDPARENT, owner.0 as isize) };
    }
    popup.with_winit_window(|native| {
        native.set_skip_taskbar(true);
        native.focus_window();
    });
}

impl Browser {
    pub(super) fn connect_site(&self, window: &AppWindow) {
        let dispatch = self.dispatch.clone();
        window.on_bookmark_clicked(move || dispatch.send(Action::Site(SiteAction::ToggleBookmark)));
        let dispatch = self.dispatch.clone();
        window.on_zoom_clicked(move || dispatch.send(Action::Site(SiteAction::ZoomReset)));
        let dispatch = self.dispatch.clone();
        window.on_zoom_step(move |up| {
            dispatch.send(Action::Site(if up {
                SiteAction::ZoomIn
            } else {
                SiteAction::ZoomOut
            }))
        });
    }

    pub(super) fn site_action(&mut self, window: &AppWindow, action: SiteAction) -> AppResult {
        let tab = self.tabs.active();
        let host = web_host(&tab.record.url);
        match action {
            SiteAction::ZoomIn | SiteAction::ZoomOut | SiteAction::ZoomReset => {
                if let Some(view) = self.views.get(&tab.id) {
                    let zoom = match action {
                        SiteAction::ZoomIn => step_zoom(view.view.zoom(), true),
                        SiteAction::ZoomOut => step_zoom(view.view.zoom(), false),
                        _ => 1.0,
                    };
                    view.view.set_zoom(zoom)?;
                    if let Some(host) = host {
                        self.persist.set_site_zoom(&host, view.view.zoom())?;
                    }
                    self.publish_site(window);
                    self.publish_panel();
                }
            }
            SiteAction::ToggleBookmark => {
                if let Some(bookmark) = self.store.bookmark_by_url(&tab.record.url)? {
                    self.store.delete_bookmark(bookmark.id)?;
                } else if host.is_some() {
                    self.store.add_bookmark(
                        None,
                        &tab.record.title,
                        &tab.record.url,
                        unix_now(),
                    )?;
                }
                self.publish_site(window);
                self.notify_pages(window, PageData::Bookmarks)?;
            }
            SiteAction::ToggleForceDark => {
                if let Some(host) = host {
                    let enabled = !self.site.cache.borrow().dark.contains(host.as_ref());
                    self.persist.set_site_force_dark(&host, enabled)?;
                    {
                        let mut cache = self.site.cache.borrow_mut();
                        if enabled {
                            cache.dark.insert(host.to_string());
                        } else {
                            cache.dark.remove(host.as_ref());
                        }
                    }
                    for tab in &self.tabs.tabs {
                        if web_host(&tab.record.url).as_deref() == Some(host.as_ref())
                            && let Some(view) = self.views.get(&tab.id)
                        {
                            view.view.set_force_dark(enabled)?;
                        }
                    }
                    self.publish_panel();
                }
            }
            SiteAction::ToggleFingerprintProtection => {
                if let Some(host) = host {
                    self.privacy.set_fingerprint_off(
                        &self.persist,
                        &host,
                        !self.privacy.fingerprint_off(&host),
                    )?;
                    self.publish_panel();
                    let mut result = Ok(());
                    for tab in &self.tabs.tabs {
                        if web_host(&tab.record.url).as_deref() == Some(host.as_ref())
                            && let Some(view) = self.views.get(&tab.id)
                        {
                            let refresh = view.view.refresh_fingerprint();
                            result = result.and(refresh);
                        }
                    }
                    result?;
                }
            }
            SiteAction::ToggleKeepCookies => {
                if let Some(host) = host
                    && !self.persist.is_private()
                {
                    self.privacy.set_keep_cookies(
                        &self.persist,
                        &host,
                        !self.privacy.keeps_cookies(&host),
                    )?;
                    self.publish_panel();
                }
            }
            SiteAction::ResetPermission(kind) => {
                if let Some(host) = host {
                    self.persist.set_site_permission(&host, &kind, None)?;
                    self.site.cache.borrow_mut().remember(&host, &kind, None);
                    self.publish_panel();
                }
            }
            SiteAction::Answer(id, decision) => self.answer_prompt(window, id, decision)?,
            SiteAction::Blur(id) => {
                if self.site.visible_request.get() == Some(id) {
                    self.hide_prompt()?;
                    // A focus change dismisses the prompt without stealing focus
                    // back to show another request from the same batch.
                    for request in self.site.requests.drain(..) {
                        if let Some(view) = self
                            .views
                            .get(&request.tab)
                            .filter(|view| view.generation == request.generation)
                        {
                            let _ = view.view.respond_permission(request.id, false);
                        }
                    }
                }
            }
            SiteAction::RefreshPrompt => self.show_next_prompt(window)?,
        }
        Ok(())
    }

    pub(super) fn site_event(
        &mut self,
        window: &AppWindow,
        tab: i32,
        event: TabEvent,
    ) -> AppResult {
        match event {
            TabEvent::ZoomChanged(zoom) => {
                let Some(view) = self.views.get(&tab) else {
                    return Ok(());
                };
                // Ignore a notification queued before a newer zoom took effect.
                if !zoom.is_finite() || (zoom - view.view.zoom()).abs() > 0.0001 {
                    return Ok(());
                }
                if let Some(host) = self
                    .tabs
                    .tabs
                    .iter()
                    .find(|entry| entry.id == tab)
                    .and_then(|entry| web_host(&entry.record.url))
                {
                    self.persist.set_site_zoom(&host, zoom)?;
                }
                if self.tabs.active().id == tab {
                    self.publish_site(window);
                    self.publish_panel();
                }
            }
            TabEvent::PermissionRequested {
                request,
                origin,
                kind,
            } => {
                let Some(view) = self.views.get(&tab) else {
                    return Ok(());
                };
                let Some(host) = web_host(&origin) else {
                    view.view.respond_permission(request, false)?;
                    return Ok(());
                };
                self.site.requests.push_back(Request {
                    id: request,
                    tab,
                    generation: view.generation,
                    host: host.into_owned(),
                    kind,
                });
                if let Err(error) = self.show_next_prompt(window) {
                    let _ = self.hide_prompt();
                    for request in self.site.requests.drain(..) {
                        if let Some(view) = self
                            .views
                            .get(&request.tab)
                            .filter(|view| view.generation == request.generation)
                        {
                            let _ = view.view.respond_permission(request.id, false);
                        }
                    }
                    return Err(error);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn site_navigated(&mut self, window: &AppWindow, tab: i32) -> AppResult {
        if let Some(view) = self.views.get(&tab)
            && let Some(entry) = self.tabs.tabs.iter().find(|entry| entry.id == tab)
        {
            let zoom = match web_host(&entry.record.url) {
                Some(host) => self.store.site_settings(&host)?.zoom,
                None => 1.0,
            };
            view.view.set_zoom(zoom)?;
        }
        let mut cancelled = false;
        self.site.requests.retain(|request| {
            if request.tab != tab {
                return true;
            }
            if let Some(view) = self
                .views
                .get(&tab)
                .filter(|view| view.generation == request.generation)
            {
                let _ = view.view.respond_permission(request.id, false);
            }
            cancelled = true;
            false
        });
        if cancelled {
            self.show_next_prompt(window)?;
        }
        if self.tabs.active().id == tab {
            self.publish_site(window);
            self.publish_panel();
        }
        Ok(())
    }

    pub(super) fn publish_site(&self, window: &AppWindow) {
        let tab = self.tabs.active();
        let host = web_host(&tab.record.url);
        if let Some(view) = self.views.get(&tab.id)
            && self.site.initialized_zoom.get() != Some(view.generation)
        {
            // Each activation restores the active host setting. This covers the
            // initial SourceChanged where the URL may equal the restored URL.
            self.site.initialized_zoom.set(Some(view.generation));
            if let Some(host) = &host
                && let Ok(settings) = self.store.site_settings(host)
                && let Err(error) = view.view.set_zoom(settings.zoom)
            {
                eprintln!("Manul: {error}");
            }
        }
        window.set_page_zoom(
            self.views
                .get(&tab.id)
                .map_or(100, |view| percent(view.view.zoom())),
        );
        window.set_can_bookmark(host.is_some());
        window.set_bookmarked(
            host.is_some()
                && self
                    .store
                    .bookmark_by_url(&tab.record.url)
                    .is_ok_and(|entry| entry.is_some()),
        );

        if let Some(request) = self.site.requests.front()
            && self.request_view(request).is_none()
        {
            self.dispatch.send(Action::Site(SiteAction::RefreshPrompt));
        }
    }

    pub(super) fn connect_panel_site(&self, panel: &ShieldsPanel) {
        let dispatch = self.dispatch.clone();
        panel.on_adjust_zoom(move |step| {
            dispatch.send(Action::Site(match step {
                -1 => SiteAction::ZoomOut,
                1 => SiteAction::ZoomIn,
                _ => SiteAction::ZoomReset,
            }))
        });
        let dispatch = self.dispatch.clone();
        panel.on_toggle_dark(move || dispatch.send(Action::Site(SiteAction::ToggleForceDark)));
        let dispatch = self.dispatch.clone();
        panel.on_toggle_fingerprint(move || {
            dispatch.send(Action::Site(SiteAction::ToggleFingerprintProtection))
        });
        let dispatch = self.dispatch.clone();
        panel.on_toggle_keep_cookies(move || {
            dispatch.send(Action::Site(SiteAction::ToggleKeepCookies))
        });
        let dispatch = self.dispatch.clone();
        panel.on_reset_permission(move |kind| {
            dispatch.send(Action::Site(SiteAction::ResetPermission(kind.to_string())))
        });
    }

    pub(super) fn publish_panel_site(&self, panel: &ShieldsPanel) {
        let tab = self.tabs.active();
        let private = self.persist.is_private();
        panel.set_private_window(private);
        let host = web_host(&tab.record.url);
        panel.set_fingerprint_protection(
            host.as_ref()
                .is_some_and(|host| !self.privacy.fingerprint_off(host)),
        );
        panel.set_keep_cookies(
            !private
                && host
                    .as_ref()
                    .is_some_and(|host| self.privacy.keeps_cookies(host)),
        );
        let Some(host) = host else {
            return;
        };
        let cache = self.site.cache.borrow();
        panel.set_force_dark(cache.dark.contains(host.as_ref()));
        panel.set_page_zoom(
            self.views
                .get(&tab.id)
                .map_or(100, |view| percent(view.view.zoom())),
        );
        let rows: Vec<_> = KINDS
            .iter()
            .filter_map(|kind| {
                let allow = cache.permission(&host, *kind)?;
                Some(PermissionRow {
                    key: kind.as_str().into(),
                    label: kind.label().into(),
                    allow,
                })
            })
            .collect();
        panel.set_permissions(Rc::new(VecModel::from(rows)).into());
    }

    fn request_view(&self, request: &Request) -> Option<&super::LiveView> {
        self.views
            .get(&request.tab)
            .filter(|view| view.generation == request.generation)
    }

    fn show_next_prompt(&mut self, window: &AppWindow) -> AppResult {
        while let Some(request) = self.site.requests.front() {
            let Some(view) = self.request_view(request) else {
                self.site.requests.pop_front();
                continue;
            };
            let decision = self
                .site
                .cache
                .borrow()
                .permission(&request.host, request.kind);
            if let Some(allow) = decision {
                view.view.respond_permission(request.id, allow)?;
                self.site.requests.pop_front();
                continue;
            }
            if self.site.visible_request.get() == Some(request.id) {
                return Ok(());
            }
            break;
        }
        let Some(request) = self.site.requests.front() else {
            return self.hide_prompt();
        };
        if self.site.prompt.is_none() {
            let prompt = PermissionPrompt::new()?;
            manul_ui::themed(&prompt);
            let dispatch = self.dispatch.clone();
            let current = self.site.visible_request.clone();
            prompt.on_answer(move |allow| {
                if let Some(id) = current.get() {
                    dispatch.send(Action::Site(SiteAction::Answer(id, Some(allow))));
                }
            });
            let dispatch = self.dispatch.clone();
            let current = self.site.visible_request.clone();
            let dismiss = move || {
                if let Some(id) = current.get() {
                    dispatch.send(Action::Site(SiteAction::Answer(id, None)));
                }
            };
            prompt.on_dismiss(dismiss.clone());
            prompt.window().on_close_requested(move || {
                dismiss();
                CloseRequestResponse::KeepWindowShown
            });
            let dispatch = self.dispatch.clone();
            let current = self.site.visible_request.clone();
            prompt.window().on_winit_window_event(move |_, event| {
                if matches!(event, WindowEvent::Focused(false))
                    && let Some(id) = current.get()
                {
                    dispatch.send(Action::Site(SiteAction::Blur(id)));
                }
                EventResult::Propagate
            });
            self.site.prompt = Some(prompt);
        }
        let prompt = self
            .site
            .prompt
            .as_ref()
            .expect("permission prompt initialized");
        let capability = request.kind.label();
        let text = format!(
            "{} wants to {}{}",
            request.host,
            capability[..1].to_ascii_lowercase(),
            &capability[1..]
        );
        prompt.set_message(text.into());
        if let Some((origin, _, scale)) = popup_geometry(window) {
            let px = |length: f32| (f64::from(length) * scale).round() as i32;
            prompt.window().set_position(PhysicalPosition::new(
                origin.x + px(window.get_address_x()),
                origin.y + px(window.get_chrome_height() + 8.0),
            ));
        }
        let was_shown = self
            .site
            .visible_request
            .replace(Some(request.id))
            .is_some();
        if !was_shown {
            prompt.show()?;
            own_popup(window, prompt.window());
        }
        Ok(())
    }

    fn hide_prompt(&self) -> AppResult {
        if self.site.visible_request.take().is_some()
            && let Some(prompt) = &self.site.prompt
        {
            prompt.hide()?;
        }
        Ok(())
    }

    fn answer_prompt(&mut self, window: &AppWindow, id: u64, decision: Option<bool>) -> AppResult {
        if self
            .site
            .requests
            .front()
            .is_none_or(|request| request.id != id)
        {
            return Ok(());
        }
        let request = self.site.requests.pop_front().expect("request id checked");
        let result = (|| -> AppResult {
            if let Some(view) = self.request_view(&request) {
                if let Some(allow) = decision {
                    if let Err(error) = self.persist.set_site_permission(
                        &request.host,
                        request.kind.as_str(),
                        Some(allow),
                    ) {
                        let _ = view.view.respond_permission(id, false);
                        return Err(error.into());
                    }
                    self.site.cache.borrow_mut().remember(
                        &request.host,
                        request.kind.as_str(),
                        Some(allow),
                    );
                }
                view.view
                    .respond_permission(id, decision.unwrap_or(false))?;
            }
            Ok(())
        })();
        self.publish_panel();
        let advance = self.show_next_prompt(window);
        if self.site.visible_request.get().is_none() {
            focus_chrome(window.window());
        }
        result.and(advance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_in_both_directions_and_clamps() {
        assert_eq!(step_zoom(1.0, true), 1.1);
        assert_eq!(step_zoom(1.0, false), 0.9);
        assert_eq!(step_zoom(1.2, true), 1.25);
        assert_eq!(step_zoom(1.2, false), 1.1);
        assert_eq!(step_zoom(0.25, false), 0.25);
        assert_eq!(step_zoom(5.0, true), 5.0);
    }

    #[test]
    fn permission_cache_supports_denials_and_reset() {
        let mut cache = SiteCache::default();
        let kind = PermissionKind::Camera;
        cache.remember("example.com", kind.as_str(), Some(false));
        assert_eq!(cache.permission("example.com", kind), Some(false));
        assert_eq!(cache.permission("other.com", kind), None);
        cache.remember("example.com", kind.as_str(), Some(true));
        assert_eq!(cache.permission("example.com", kind), Some(true));
        cache.remember("example.com", kind.as_str(), None);
        assert!(cache.permissions.is_empty());
    }
}
