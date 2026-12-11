//! Browser controller (one per window). CONTRACT: Lead owns this file. Worker
//! features live in child modules (`browser/*.rs`, which may use this file's
//! private items):
//! - M3 W1: `pages.rs`; M3 W2: `palette.rs`, `site.rs`, `downloads.rs`
//! - M4 W1: `privacy.rs` (PrivacyState + manul://privacy IPC), `autodelete.rs`
//! - M4 W2: `containers.rs`, plus `palette.rs`, `site.rs`, `downloads.rs`
//! - M5 W1: `passwords.rs` (+ `passwords/*.rs`), `crate::vault`
//! - M5 W2: `userscripts.rs`, `media.rs`
//! - M6 W1: `dashboard.rs`, `newtab.rs` (stats live in `self.pending_stats`)
//! - M6 W2: `settings.rs`, `menu.rs`, plus `userscripts.rs`, `downloads.rs`
//! - M8 W1: `find.rs`, `tabops.rs`, `recovery.rs`
//! - M8 W2: `zapper.rs`, `hovercard.rs`, plus `downloads.rs`, `dashboard.rs`,
//!   `favicons.rs`, `userscripts.rs`, `palette.rs`, `menu.rs`
//!
//! M8: one chrome strip at a time (`publish_strip`: hang > zapper > find);
//! `sleep_tab` is shared by the tab menu, hover card and dashboard.
//!
//! M4: several windows share one `Shared` (engine, store, Shields, privacy).
//! A private window (`WindowKind::Private`) writes nothing to the database:
//! every activity/decision write goes through `self.persist` (`crate::persist`).
//!
//! Workers must not edit this file; ask the Lead for seam changes.

mod autodelete;
mod bookmark_export;
mod bookmark_import;
mod containers;
mod dashboard;
mod downloads;
mod favicons;
mod find;
mod hovercard;
mod media;
mod memory;
mod menu;
mod native_dialog;
mod newtab;
mod pages;
mod palette;
mod passwords;
pub(crate) mod privacy;
mod reader;
mod recovery;
mod settings;
mod site;
mod suggest;
mod tabops;
mod updates;
mod userscripts;
mod zapper;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use manul_engine::{
    Bounds, ContentHooks, Engine, LoadStage, TabEvent, TabProfile, TabView, accelerator,
    display_url, internal_url, is_internal_url, resolve_input,
};
use manul_shields::{ListUpdate, ShieldsConfig, download_lists, update_due};
use manul_storage::{
    Container, GroupColor, Session, SessionStore, Settings, Startup, StatsDelta, TabRecord,
};
use manul_ui::{AppWindow, GroupData, ShieldsPanel, TabData};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{
    CloseRequestResponse, Color, ComponentHandle, Model, PhysicalPosition, Timer, TimerMode,
    VecModel,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, MouseButton, WindowEvent},
            platform::windows::WindowExtWindows,
        },
    },
};
use windows::Win32::{
    Foundation::{HWND, POINT},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, SetFocus, VK_LBUTTON},
        WindowsAndMessaging::{GWLP_HWNDPARENT, GetCursorPos, SetWindowLongPtrW},
    },
};

use crate::persist::Persist;
use crate::shields::{ShieldsState, list_age, web_host};
use crate::tabs::{
    PageCounters, Residency, SLEEP_CHECK_INTERVAL, Tab, TabManager, new_record, sleeping_policy,
};
use crate::vault::Vault;

const SAVE_DELAY: Duration = Duration::from_secs(1);

/// State shared by every window (M4).
pub struct Shared {
    pub engine: Rc<Engine>,
    pub store: Rc<SessionStore>,
    shields: Rc<RefCell<ShieldsState>>,
    privacy: privacy::PrivacyState,
    /// Whether the Shields filter lists are due for a refresh (normal window).
    refresh_lists: bool,
    /// The list download in progress (one for the whole process) and the
    /// last failure, shown in Settings.
    refresh: Rc<ListRefresh>,
    /// Update notice state (the check runs once per launch, from one window).
    updates: Rc<updates::UpdateShared>,
    /// v0.1.6 D3: the first normal window restores the session even when
    /// Startup is "New tab" (set when Manul quit to install an update).
    restore_once: Cell<bool>,
    // ---- M5 ----
    pub vault: Rc<dyn Vault>,
    scripts: userscripts::ScriptsShared,
    // ---- M6 ----
    /// Live settings; manul://settings (W2) saves and replaces them.
    settings: Rc<RefCell<Settings>>,
    // ---- M7 ----
    /// Every open window's dispatcher, for cross-window page notices.
    windows: Rc<RefCell<Vec<Weak<Dispatcher>>>>,
}

impl Shared {
    pub fn new(
        engine: Engine,
        store: SessionStore,
        config: ShieldsConfig,
        vault: Rc<dyn Vault>,
    ) -> AppResult<Rc<Self>> {
        let refresh_lists = update_due(&config, &crate::update::manifest_verifier());
        let shields = Rc::new(RefCell::new(ShieldsState::new(config, &store)?));
        let privacy = privacy::PrivacyState::new(&store)?;
        let scripts = userscripts::ScriptsShared::new(&store)?;
        let settings = Rc::new(RefCell::new(store.settings()?));
        // v0.1.7: before any window or WebView exists.
        let theme = settings.borrow().theme;
        manul_engine::theme::set(theme);
        manul_engine::theme::set_motion(settings.borrow().newtab_motion);
        // v0.1.9: browser arguments are fixed when the shared WebView2
        // environment is created, so this is read once, before any WebView.
        manul_engine::set_smartscreen(settings.borrow().smartscreen);
        manul_ui::set_theme(theme);
        let updates = Rc::new(updates::UpdateShared::new(
            store.update_notice()?,
            crate::install_mode::detect(),
        ));
        let restore_once = Cell::new(store.take_restore_once()?);
        // v0.1.9 H2: the vault starts locked; no Windows Hello prompt here.
        vault.load_meta(store.vault_meta()?);
        shields
            .borrow_mut()
            .engine
            .set_trusted_scriptlets(settings.borrow().trusted_scriptlets);
        Ok(Rc::new(Self {
            engine: Rc::new(engine),
            store: Rc::new(store),
            shields,
            privacy,
            refresh_lists,
            refresh: Rc::default(),
            updates,
            restore_once,
            vault,
            scripts,
            settings,
            windows: Rc::default(),
        }))
    }
}

/// How often a running Manul re-checks whether the filter lists are due.
const LIST_CHECK_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);

/// Filter-list download state shared by all windows, so two windows never
/// download at once and Settings shows the same result everywhere.
#[derive(Default)]
struct ListRefresh {
    in_flight: Cell<bool>,
    error: RefCell<Option<String>>,
}

/// Clears `in_flight` when dropped, so a window that closes mid-download
/// cannot leave later refreshes blocked.
struct InFlight(Rc<ListRefresh>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.set(false);
    }
}

/// The periodic refresh runs only in a normal window, only when the lists are
/// due, and never while a download is already running.
fn should_refresh(due: bool, in_flight: bool, private: bool) -> bool {
    due && !in_flight && !private
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Normal,
    Private,
}

impl WindowKind {
    pub fn is_private(self) -> bool {
        self == Self::Private
    }
}

/// Container display data (`None` for the default container).
fn container_meta(containers: &[Container], id: Option<u32>) -> Option<(&str, Color)> {
    let container = containers.iter().find(|c| Some(c.id) == id)?;
    Some((container.name.as_str(), group_color(container.color)))
}

fn group_color(color: GroupColor) -> Color {
    Color::from_argb_encoded(match color {
        GroupColor::Teal => 0xff34c7b6,
        GroupColor::Blue => 0xff7cb7ff,
        GroupColor::Lavender => 0xffbda0ff,
        GroupColor::Primary => 0xff2d5b8a,
    })
}

enum Action {
    NewTab,
    CloseTab(i32),
    Select(i32),
    Reopen,
    Adjacent(bool),
    Navigate(String),
    Back,
    Forward,
    Reload,
    Stop,
    Group(i32),
    Ungroup(i32),
    ToggleGroup(i32),
    Minimize,
    ToggleMaximize,
    Drag,
    CloseWindow,
    SyncWindow,
    CheckSleeping,
    ToggleShieldsPanel,
    DismissShieldsPanel,
    ShieldsPanelBlur,
    FinishPanelBlur,
    ToggleSiteShields,
    ToggleShieldsPref(i32),
    UpdateLists,
    ListsReady,
    /// Periodic check whether the filter lists are due.
    ListsTick,
    /// Poll the background update check.
    UpdatePoll,
    /// Poll the user-initiated update download (v0.1.6).
    UpdateDownloadPoll,
    Save,
    WebView(i32, u64, TabEvent),
    // ---- M3 ----
    /// Open (or focus an existing tab showing) an internal page: "bookmarks", "history", "downloads".
    OpenInternal(&'static str),
    /// Open `url` (already resolved) in a new tab after the active one.
    OpenUrl(String),
    Palette(palette::PaletteAction),
    Site(site::SiteAction),
    Downloads(downloads::DownloadsAction),
    Pages(pages::PagesAction),
    /// v0.1.7: the theme changed; restyle this window's chrome and pages.
    ApplyTheme,
    // ---- M4 ----
    NewPrivateWindow,
    Containers(containers::ContainersAction),
    Privacy(privacy::PrivacyAction),
    // ---- M5 ----
    Passwords(passwords::PasswordsAction),
    Scripts(userscripts::ScriptsAction),
    /// Toggle picture-in-picture for the active tab (user action only).
    Pip,
    // ---- M6 ----
    Settings(settings::SettingsAction),
    Menu(menu::MenuAction),
    // ---- M7 ----
    /// Another window changed data shown by these pages; refresh them here.
    NotifyPages(pages::PageData),
    /// Another window cleared history: drop cached favicons the store no longer has.
    FaviconsCleared,
    /// Another window cleared history: drop in-memory recently closed tabs.
    ClosedTabsCleared,
    TileIconsReady,
    // ---- M8 ----
    Find(find::FindAction),
    Tabs(tabops::TabsAction),
    HoverCard(hovercard::HoverAction),
    Suggest(suggest::SuggestAction),
    Zapper(zapper::ZapperAction),
    /// A button on the chrome strip; routed by the strip shown (`strip_kind`).
    Strip(String),
    /// A button on the recovery state ("primary" / "secondary").
    Recovery(String),
    // ---- v0.2.0 Reader view ----
    Reader(reader::ReaderAction),
}

/// Current time as Unix seconds (storage timestamps).
fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Run browser actions after native callbacks return. WebView2 controller
/// creation pumps messages, so callbacks can queue work even during an action.
struct Dispatcher {
    browser: Weak<RefCell<Browser>>,
    pending: RefCell<VecDeque<Action>>,
    timer: Timer,
}

impl Dispatcher {
    fn send(self: &Rc<Self>, action: Action) {
        self.pending.borrow_mut().push_back(action);
        if !self.timer.running() {
            self.schedule(Duration::ZERO);
        }
    }

    fn schedule(self: &Rc<Self>, delay: Duration) {
        let dispatcher = Rc::downgrade(self);
        self.timer.start(TimerMode::SingleShot, delay, move || {
            if let Some(dispatcher) = dispatcher.upgrade() {
                dispatcher.drain();
            }
        });
    }

    fn drain(self: &Rc<Self>) {
        let Some(browser) = self.browser.upgrade() else {
            return;
        };
        let Ok(mut browser) = browser.try_borrow_mut() else {
            self.schedule(Duration::from_millis(10));
            return;
        };
        while !browser.closed {
            let action = self.pending.borrow_mut().pop_front();
            let Some(action) = action else { break };
            if let Err(error) = browser.handle(action) {
                eprintln!("Manul: {error}");
            }
        }
    }
}

struct LiveView {
    generation: u64,
    view: TabView,
}

pub struct Browser {
    // Drop views before the engine and its environment.
    views: HashMap<i32, LiveView>,
    engine: recovery::RecoveryEngine,
    store: Rc<SessionStore>,
    shields: Rc<RefCell<ShieldsState>>,
    // ---- M4 ----
    kind: WindowKind,
    /// Gate for every activity / per-site-decision write (private: memory only).
    persist: Persist,
    /// This window's engine hooks (Shields + site + privacy).
    hooks: Rc<ContentHooks>,
    privacy: privacy::PrivacyState,
    containers: Vec<Container>,
    open_private: Rc<dyn Fn()>,
    panel: Option<ShieldsPanel>,
    panel_open: bool,
    panel_blurring: bool,
    list_update: Option<Receiver<manul_shields::Result<ListUpdate>>>,
    list_guard: Option<InFlight>,
    refresh: Rc<ListRefresh>,
    list_timer: Timer,
    updates: Rc<updates::UpdateShared>,
    update_check: updates::UpdateCheck,
    /// M6: Shields counts since the last save (blocked requests feed the
    /// lifetime counter in both modes; the rest goes through `persist`).
    pending_stats: StatsDelta,
    tabs: TabManager,
    tab_rows: Rc<VecModel<TabData>>,
    window: slint::Weak<AppWindow>,
    dispatch: Rc<Dispatcher>,
    next_generation: u64,
    save_timer: Timer,
    sleep_timer: Timer,
    closed: bool,
    /// Raised each time this window gains focus (see `next_focus_stamp`).
    focus_stamp: Rc<Cell<u64>>,
    // ---- M3 worker state ----
    pages: pages::PagesState,
    palette: palette::PaletteState,
    site: site::SiteState,
    downloads: downloads::DownloadsState,
    // ---- M4 worker state ----
    autodelete: autodelete::AutoDeleteState,
    containers_ui: containers::ContainersState,
    // ---- M5 worker state ----
    vault: Rc<dyn Vault>,
    scripts: userscripts::ScriptsShared,
    passwords: passwords::PasswordsState,
    media: media::MediaState,
    // ---- M6 ----
    settings: Rc<RefCell<Settings>>,
    settings_ui: settings::SettingsState,
    menu: menu::MenuState,
    // ---- M7 ----
    favicons: favicons::FaviconState,
    windows: Rc<RefCell<Vec<Weak<Dispatcher>>>>,
    // ---- M8 ----
    tabops: tabops::TabOpsState,
    recovery: recovery::RecoveryUiState,
    zapper: zapper::ZapperState,
    hovercard: hovercard::HoverCardState,
    suggest: suggest::SuggestState,
    /// `ChromeStrip::kind` currently shown (0 = none).
    strip_kind: i32,
    // ---- v0.2.0 Reader view (in-memory article HTML per tab) ----
    reader: reader::ReaderState,
}

type AppResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

impl Browser {
    /// Attach a browser to `window`. `open_private` opens a new private window
    /// (called from a timer, never re-entrantly).
    pub fn attach(
        window: &AppWindow,
        shared: &Rc<Shared>,
        kind: WindowKind,
        open_private: Rc<dyn Fn()>,
    ) -> AppResult<Rc<RefCell<Self>>> {
        let hwnd = window_hwnd(window.window()).ok_or("browser window has no HWND")?;
        let store = shared.store.clone();
        let persist = Persist::new(store.clone(), kind.is_private());
        let refresh = shared.refresh_lists && !kind.is_private();
        let shields = shared.shields.clone();
        // Private windows get their own site cache (read from the DB, written
        // only in memory), so their decisions never reach normal tabs.
        let site = site::SiteState::new(&store)?;
        let mut hooks = ShieldsState::hooks(&shields);
        site.extend_hooks(&mut hooks);
        shared.privacy.extend_hooks(&mut hooks);
        shared.scripts.extend_hooks(&mut hooks);
        settings::extend_hooks(&shared.settings, &mut hooks);
        let downloads = downloads::DownloadsState::new(&store, &persist)?;
        let blank = blank_url(kind);
        let restore_once = !kind.is_private() && shared.restore_once.replace(false);
        let new_tab_start = shared.settings.borrow().startup == Startup::NewTab && !restore_once;
        let session = if kind.is_private() || new_tab_start {
            Session::default()
        } else {
            store.load()?.unwrap_or_default()
        };
        let tabs = TabManager::restore_with_blank(session, Instant::now(), &blank);
        let containers = store.containers()?;
        let tab_rows = Rc::new(VecModel::default());
        window.set_tabs(tab_rows.clone().into());
        window.set_shields_blocked_count(0);
        window.set_private_window(kind.is_private());
        window.set_vertical_tabs(shared.settings.borrow().vertical_tabs);

        let browser = Rc::new_cyclic(|browser| {
            RefCell::new(Self {
                views: HashMap::new(),
                engine: recovery::RecoveryEngine::new(shared),
                store,
                shields,
                kind,
                persist,
                hooks: Rc::new(hooks),
                privacy: shared.privacy.clone(),
                containers,
                open_private,
                panel: None,
                panel_open: false,
                panel_blurring: false,
                list_update: None,
                list_guard: None,
                refresh: shared.refresh.clone(),
                list_timer: Timer::default(),
                updates: shared.updates.clone(),
                update_check: updates::UpdateCheck::default(),
                pending_stats: StatsDelta::default(),
                tabs,
                tab_rows,
                window: window.as_weak(),
                dispatch: Rc::new(Dispatcher {
                    browser: browser.clone(),
                    pending: RefCell::default(),
                    timer: Timer::default(),
                }),
                next_generation: 0,
                save_timer: Timer::default(),
                sleep_timer: Timer::default(),
                closed: false,
                focus_stamp: Rc::new(Cell::new(next_focus_stamp())),
                pages: pages::PagesState::default(),
                palette: palette::PaletteState::default(),
                site,
                downloads,
                autodelete: autodelete::AutoDeleteState::default(),
                containers_ui: containers::ContainersState::default(),
                vault: shared.vault.clone(),
                scripts: shared.scripts.clone(),
                passwords: passwords::PasswordsState::default(),
                media: media::MediaState::default(),
                settings: shared.settings.clone(),
                settings_ui: settings::SettingsState::default(),
                menu: menu::MenuState::default(),
                favicons: favicons::FaviconState::default(),
                windows: shared.windows.clone(),
                tabops: tabops::TabOpsState::default(),
                recovery: recovery::RecoveryUiState::default(),
                zapper: zapper::ZapperState::default(),
                hovercard: hovercard::HoverCardState::default(),
                suggest: suggest::SuggestState::default(),
                strip_kind: 0,
                reader: reader::ReaderState::default(),
            })
        });

        let weak_browser = Rc::downgrade(&browser);
        let weak_window = window.as_weak();
        crate::window_frame::install(hwnd, window, shared.vault.clone(), move || {
            // The native resize loop can defer winit delivery and Slint timers
            // until mouse-up. Keep the active child in sync with each WM_SIZE.
            if let (Some(browser), Some(window)) = (weak_browser.upgrade(), weak_window.upgrade())
                && let Ok(browser) = browser.try_borrow()
                && let Err(error) = browser.sync_view_bounds(&window)
            {
                eprintln!("Manul: {error}");
            }
        })?;

        {
            let mut state = browser.borrow_mut();
            {
                let mut windows = state.windows.borrow_mut();
                windows.retain(|dispatch| dispatch.strong_count() > 0);
                windows.push(Rc::downgrade(&state.dispatch));
            }
            state.connect(window);
            state.warm_favicons();
            let active = state.tabs.active().id;
            state.ensure_view(window, active)?;
            state.publish_models(window);
            state.publish_active(window, true);
            state.sync_window(window)?;
            if refresh {
                state.start_list_update();
            }
            if !kind.is_private() {
                state.autodelete_startup(window)?;
                let dispatch = state.dispatch.clone();
                state
                    .list_timer
                    .start(TimerMode::Repeated, LIST_CHECK_INTERVAL, move || {
                        dispatch.send(Action::ListsTick);
                    });
                state.start_update_check();
            }
            let dispatch = state.dispatch.clone();
            state
                .sleep_timer
                .start(TimerMode::Repeated, SLEEP_CHECK_INTERVAL, move || {
                    dispatch.send(Action::CheckSleeping);
                });
        }
        Ok(browser)
    }

    fn connect(&self, window: &AppWindow) {
        macro_rules! bind {
            ($callback:ident, $action:expr $(, $arg:ident)?) => {{
                let dispatcher = self.dispatch.clone();
                window.$callback(move |$($arg)?| dispatcher.send($action));
            }};
        }

        bind!(on_new_tab, Action::NewTab);
        bind!(on_close_tab, Action::CloseTab(id), id);
        bind!(on_select_tab, Action::Select(id), id);
        bind!(on_reopen_closed_tab, Action::Reopen);
        bind!(on_next_tab, Action::Adjacent(true));
        bind!(on_prev_tab, Action::Adjacent(false));
        bind!(on_navigate, Action::Navigate(text.to_string()), text);
        bind!(on_go_back, Action::Back);
        bind!(on_go_forward, Action::Forward);
        bind!(on_reload, Action::Reload);
        bind!(on_stop, Action::Stop);
        bind!(on_add_tab_to_new_group, Action::Group(id), id);
        bind!(on_remove_tab_from_group, Action::Ungroup(id), id);
        bind!(on_toggle_group_collapsed, Action::ToggleGroup(id), id);
        bind!(on_shields_clicked, Action::ToggleShieldsPanel);
        bind!(on_shields_lists_ready, Action::ListsReady);
        bind!(on_menu_clicked, Action::Menu(menu::MenuAction::Toggle));
        bind!(on_minimize_window, Action::Minimize);
        bind!(on_toggle_maximize_window, Action::ToggleMaximize);
        bind!(on_start_window_drag, Action::Drag);
        bind!(on_close_window, Action::CloseWindow);
        bind!(on_strip_action, Action::Strip(id.into()), id);
        bind!(on_recovery_action, Action::Recovery(id.into()), id);
        self.connect_find(window);
        self.connect_tabops(window);
        self.connect_hovercard(window);
        self.connect_suggest(window);
        self.connect_palette(window);
        self.connect_site(window);
        self.connect_downloads(window);
        self.connect_containers(window);
        self.connect_passwords(window);
        self.connect_media(window);

        let dispatcher = self.dispatch.clone();
        window.window().on_close_requested(move || {
            dispatcher.send(Action::CloseWindow);
            CloseRequestResponse::KeepWindowShown
        });

        let dispatcher = self.dispatch.clone();
        let focus_stamp = self.focus_stamp.clone();
        let suggest_window = window.as_weak();
        window.window().on_winit_window_event(move |window, event| {
            match event {
                WindowEvent::Focused(true) => {
                    focus_stamp.set(next_focus_stamp());
                    dispatcher.send(Action::Suggest(suggest::SuggestAction::WindowActive(true)));
                }
                WindowEvent::Focused(false) => {
                    dispatcher.send(Action::Suggest(suggest::SuggestAction::WindowActive(false)));
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    dispatcher.send(Action::DismissShieldsPanel);
                    dispatcher.send(Action::Suggest(suggest::SuggestAction::Reposition));
                    dispatcher.send(Action::SyncWindow);
                }
                WindowEvent::Moved(_) => {
                    dispatcher.send(Action::DismissShieldsPanel);
                    dispatcher.send(Action::Suggest(suggest::SuggestAction::Reposition));
                }
                WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button: MouseButton::Left,
                    ..
                } => {
                    // Let the Slint button finish processing this release first.
                    let dispatcher = dispatcher.clone();
                    Timer::single_shot(Duration::ZERO, move || {
                        dispatcher.send(Action::FinishPanelBlur);
                    });
                }
                // A click on the chrome must pull keyboard focus back from the
                // WebView2 child HWND, or typed text keeps going to the page.
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                } => {
                    dispatcher.send(Action::HoverCard(hovercard::HoverAction::Dismiss));
                    // A press in the address box renews the intent to show
                    // suggestions; a press anywhere else on the chrome is a
                    // background click and dismisses them at once. Either
                    // way the physical popup is reconciled with the
                    // visibility reducer, so a stranded popup HWND heals on
                    // the next click instead of surviving indefinitely.
                    let on_address = suggest_window.upgrade().is_some_and(|app| {
                        let mut cursor = POINT::default();
                        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
                            return false;
                        }
                        let geometry = app.window().with_winit_window(|native| {
                            native
                                .inner_position()
                                .ok()
                                .map(|origin| (origin, native.scale_factor()))
                        });
                        let Some((origin, scale)) = geometry.flatten() else {
                            return false;
                        };
                        let physical = |logical: f32| (f64::from(logical) * scale).round() as i32;
                        let x = cursor.x - origin.x;
                        let y = cursor.y - origin.y;
                        (physical(app.get_address_x())
                            ..physical(app.get_address_x() + app.get_address_w()))
                            .contains(&x)
                            && (physical(app.get_address_y())
                                ..physical(app.get_address_y() + app.get_address_h()))
                                .contains(&y)
                    });
                    dispatcher.send(Action::Suggest(suggest::SuggestAction::Reconcile(
                        on_address,
                    )));
                    focus_chrome(window);
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    fn handle(&mut self, action: Action) -> AppResult {
        let Some(window) = self.window.upgrade() else {
            return Ok(());
        };
        let active = self.tabs.active().id;
        match action {
            Action::NewTab => {
                self.open_tab(&window, new_record(blank_url(self.kind)), active)?;
                Self::focus_address(&window);
            }
            Action::NewPrivateWindow => {
                let open = self.open_private.clone();
                Timer::single_shot(Duration::ZERO, move || open());
            }
            Action::Containers(action) => self.containers_action(&window, action)?,
            Action::Privacy(action) => self.privacy_action(&window, action)?,
            Action::Passwords(action) => self.passwords_action(&window, action)?,
            Action::Scripts(action) => self.scripts_action(&window, action)?,
            Action::Pip => self.toggle_pip(&window)?,
            Action::Settings(action) => self.settings_action(&window, action)?,
            Action::Menu(action) => self.menu_action(&window, action)?,
            Action::NotifyPages(data) => self.notify_pages(&window, data)?,
            Action::ApplyTheme => self.apply_theme()?,
            Action::FaviconsCleared => self.favicons_store_changed(),
            Action::ClosedTabsCleared => self.persist.forget_closed_tabs(),
            Action::TileIconsReady => self.install_tile_icons()?,
            Action::Find(action) => self.find_action(&window, action)?,
            Action::Tabs(action) => self.tabs_action(&window, action)?,
            Action::HoverCard(action) => self.hover_action(&window, action)?,
            Action::Suggest(action) => self.suggest_action(&window, action)?,
            Action::Zapper(action) => self.start_zapper(&window, action)?,
            Action::Strip(action) => match self.strip_kind {
                2 => self.recovery_strip_action(&window, &action)?,
                3 | 4 if action == "arm" => {
                    self.start_zapper(&window, zapper::ZapperAction::Toggle)?
                }
                3 | 4 => self.zapper_strip_action(&window, &action)?,
                _ => {}
            },
            Action::Recovery(action) => self.recovery_action(&window, &action)?,
            Action::Reader(action) => self.reader_action(&window, action)?,
            Action::CloseTab(id) => self.close_tab(&window, id)?,
            Action::Select(id) => self.select(&window, id)?,
            Action::Reopen => {
                if let Some(record) = self.persist.pop_closed_tab()?
                    && let Err(error) = self.open_tab(&window, record.clone(), active)
                {
                    self.persist.push_closed_tab(&record)?;
                    return Err(error);
                }
            }
            Action::Adjacent(forward) => self.select(&window, self.tabs.adjacent(forward))?,
            Action::Navigate(text) => {
                self.hide_suggest(&window);
                self.ensure_view(&window, active)?;
                let view = &self.views[&active].view;
                let url = resolve_input(&text, self.settings.borrow().search.template());
                // v0.1.10: remember searches locally, never from a private window.
                if !self.persist.is_private()
                    && self.settings.borrow().remember_searches
                    && manul_engine::is_search_query(&text)
                {
                    self.store.record_search(&text, unix_now())?;
                }
                view.navigate(&url)?;
                window.set_address_text(display_url(&url).into());
                view.focus()?;
            }
            Action::OpenInternal(page) => {
                let url = internal_url(page);
                let existing = self
                    .tabs
                    .tabs
                    .iter()
                    .find(|tab| tab.record.url.split(['?', '#']).next() == Some(url.as_str()))
                    .map(|tab| tab.id);
                match existing {
                    Some(id) => self.select(&window, id)?,
                    None => self.open_tab(&window, new_record(url), active)?,
                }
            }
            Action::OpenUrl(url) => self.open_tab(&window, new_record(url), active)?,
            Action::Palette(action) => self.palette_action(&window, action)?,
            Action::Site(action) => self.site_action(&window, action)?,
            Action::Downloads(action) => self.downloads_action(&window, action)?,
            Action::Pages(action) => self.pages_action(&window, action)?,
            Action::Back => {
                if self.tabs.active().can_go_back
                    && let Some(view) = self.views.get(&active)
                {
                    view.view.go_back()?;
                }
            }
            Action::Forward => {
                if self.tabs.active().can_go_forward
                    && let Some(view) = self.views.get(&active)
                {
                    view.view.go_forward()?;
                }
            }
            Action::Reload => {
                if self.tabs.active().crashed {
                    return self.reload_crashed(&window, active);
                }
                if let Some(view) = self.views.get(&active) {
                    view.view.reload()?;
                } else {
                    self.ensure_view(&window, active)?;
                }
            }
            Action::Stop => {
                if let Some(view) = self.views.get(&active) {
                    view.view.stop()?;
                }
            }
            Action::Group(id) => {
                if self.tabs.create_group(id) {
                    self.publish_models(&window);
                    self.schedule_save();
                }
            }
            Action::Ungroup(id) => {
                if self.tabs.ungroup(id) {
                    self.publish_models(&window);
                    self.schedule_save();
                }
            }
            Action::ToggleGroup(id) => {
                if self.tabs.toggle_collapsed(id as u32) {
                    self.publish_groups(&window);
                    self.schedule_save();
                }
            }
            Action::Minimize => {
                self.hide_panel()?;
                window
                    .window()
                    .with_winit_window(|native| native.set_minimized(true));
            }
            Action::ToggleMaximize => {
                self.hide_panel()?;
                window
                    .window()
                    .with_winit_window(|native| native.set_maximized(!native.is_maximized()));
                self.sync_window(&window)?;
            }
            Action::Drag => {
                self.hide_panel()?;
                // The drag pumps a modal OS loop that freezes this event
                // loop, so the popup cannot follow, fade, or hide until it
                // ends. Take it off screen synchronously first (as with
                // the panel above) instead of leaving it stranded at the
                // position where it opened.
                self.hide_suggest_now(&window);
                if let Some(result) = window
                    .window()
                    .with_winit_window(|native| native.drag_window())
                {
                    result?;
                }
            }
            Action::CloseWindow => {
                self.hide_panel()?;
                self.hide_suggest(&window);
                self.save_timer.stop();
                // A save failure should leave the browser open to allow another attempt.
                self.save()?;
                window.hide()?;
                self.closed = true;
                // Work started here (manual check / update download) lives
                // in shared state: hand its polling to a live window.
                self.handoff_update_polling();
                // Destroy this window's WebViews now: other windows may keep the
                // app running, and InPrivate data is discarded only once every
                // private WebView is gone.
                self.views.clear();
            }
            Action::SyncWindow => self.sync_window(&window)?,
            Action::CheckSleeping => self.check_sleeping(),
            Action::Save => self.save()?,
            Action::ToggleShieldsPanel => {
                if self.panel_open {
                    self.hide_panel()?;
                } else {
                    self.show_panel(&window)?;
                }
            }
            Action::DismissShieldsPanel => self.hide_panel()?,
            Action::ShieldsPanelBlur => {
                if self.panel_open && toolbar_button_pressed(&window) {
                    self.panel_blurring = true;
                } else {
                    self.hide_panel()?;
                }
            }
            Action::FinishPanelBlur => {
                if self.panel_blurring {
                    self.hide_panel()?;
                }
            }
            Action::ToggleSiteShields => {
                if let Some(host) = web_host(&self.tabs.active().record.url) {
                    let mut state = self.shields.borrow_mut();
                    let enabled = state.disabled_hosts.contains(host.as_ref());
                    self.persist.set_site_shields(&host, enabled)?;
                    if enabled {
                        state.disabled_hosts.remove(host.as_ref());
                    } else {
                        state.disabled_hosts.insert(host.into_owned());
                    }
                    drop(state);
                    self.publish_shields(&window);
                    if let Some(view) = self.views.get(&active) {
                        view.view.reload()?;
                    }
                }
            }
            Action::ToggleShieldsPref(index) => {
                let mut state = self.shields.borrow_mut();
                let mut prefs = state.prefs;
                let pref = match index {
                    0 => &mut prefs.block_ads_trackers,
                    1 => &mut prefs.upgrade_https,
                    2 => &mut prefs.strip_tracking_params,
                    3 => &mut prefs.hide_ad_boxes,
                    _ => return Ok(()),
                };
                *pref = !*pref;
                self.store.set_shields_prefs(prefs)?;
                state.prefs = prefs;
                drop(state);
                self.publish_panel();
            }
            Action::UpdateLists => self.start_list_update(),
            Action::ListsReady => self.install_list_update(),
            Action::ListsTick => {
                let due = update_due(
                    &self.shields.borrow().config,
                    &crate::update::manifest_verifier(),
                );
                if should_refresh(due, self.refresh.in_flight.get(), self.kind.is_private()) {
                    self.start_list_update();
                }
            }
            Action::UpdatePoll => self.poll_update_check(&window),
            Action::UpdateDownloadPoll => self.poll_update_download(),
            Action::WebView(id, generation, event) => {
                let counted = match &event {
                    TabEvent::RequestBlocked(url) => {
                        self.pending_stats.record_block(web_host(url).as_deref());
                        true
                    }
                    TabEvent::HttpsUpgraded(_) => {
                        self.pending_stats.upgraded = self.pending_stats.upgraded.saturating_add(1);
                        true
                    }
                    TabEvent::TrackingParamsStripped(_) => {
                        self.pending_stats.stripped = self.pending_stats.stripped.saturating_add(1);
                        true
                    }
                    _ => false,
                };
                if counted && !self.save_timer.running() {
                    self.schedule_save();
                }
                if self
                    .views
                    .get(&id)
                    .is_some_and(|view| view.generation == generation)
                {
                    self.web_event(&window, id, event)?;
                } else if let TabEvent::Download(event) = event {
                    // W2: downloads of a closed tab whose view still lingers.
                    self.lingering_download_event(&window, id, generation, event)?;
                }
            }
        }
        Ok(())
    }

    /// True once the user closed this window (hidden, WebViews destroyed).
    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    /// Larger = focused more recently (default-browser launch targeting).
    pub(crate) fn focus_stamp(&self) -> u64 {
        self.focus_stamp.get()
    }

    /// Save this window's session and pending stats before the app exits
    /// (menu Exit can quit from any window; private windows save nothing).
    pub fn save_on_exit(&mut self) -> AppResult {
        if self.closed {
            return Ok(());
        }
        self.save_timer.stop();
        self.save()
    }

    fn save(&mut self) -> AppResult {
        self.persist.save_session(&self.tabs.session())?;
        let stats = std::mem::take(&mut self.pending_stats);
        if stats.blocked != 0 {
            self.persist.add_blocked_requests(stats.blocked)?;
        }
        self.persist.record_stats(unix_now(), &stats)?;
        Ok(())
    }

    fn show_panel(&mut self, window: &AppWindow) -> AppResult {
        let Some((x, y, width, height, scale)) = shields_button_bounds(window) else {
            return Ok(());
        };
        if self.panel.is_none() {
            let panel = ShieldsPanel::new()?;
            manul_ui::themed(&panel);
            let dispatch = self.dispatch.clone();
            panel.on_dismiss(move || dispatch.send(Action::DismissShieldsPanel));
            let dispatch = self.dispatch.clone();
            panel.on_toggle_site(move || dispatch.send(Action::ToggleSiteShields));
            let dispatch = self.dispatch.clone();
            panel.on_toggle_pref(move |id| dispatch.send(Action::ToggleShieldsPref(id)));
            let dispatch = self.dispatch.clone();
            panel.on_update_lists(move || dispatch.send(Action::UpdateLists));
            let dispatch = self.dispatch.clone();
            panel.window().on_close_requested(move || {
                dispatch.send(Action::DismissShieldsPanel);
                CloseRequestResponse::KeepWindowShown
            });
            let dispatch = self.dispatch.clone();
            panel.window().on_winit_window_event(move |_, event| {
                if matches!(event, WindowEvent::Focused(false)) {
                    dispatch.send(Action::ShieldsPanelBlur);
                }
                EventResult::Propagate
            });
            self.connect_panel_site(&panel);
            self.panel = Some(panel);
        }

        self.panel_open = true;
        self.publish_panel();
        let panel = self.panel.as_ref().expect("Shields panel created");
        panel.window().set_position(PhysicalPosition::new(
            x + width - (f64::from(panel.get_panel_width()) * scale).round() as i32,
            y + height + (8.0 * scale).round() as i32,
        ));
        if let Err(error) = panel.show() {
            self.panel_open = false;
            return Err(error.into());
        }
        if let (Some(owner), Some(popup)) =
            (window_hwnd(window.window()), window_hwnd(panel.window()))
        {
            // A Win32 owned window stays above its owner and follows minimization.
            unsafe { SetWindowLongPtrW(popup, GWLP_HWNDPARENT, owner.0 as isize) };
        }
        panel.window().with_winit_window(|native| {
            native.set_skip_taskbar(true);
            native.focus_window();
        });
        Ok(())
    }

    fn hide_panel(&mut self) -> AppResult {
        self.panel_blurring = false;
        if self.panel_open
            && let Some(panel) = &self.panel
        {
            panel.hide()?;
            self.panel_open = false;
        }
        Ok(())
    }

    fn publish_shields(&self, window: &AppWindow) {
        let tab = self.tabs.active();
        window.set_shields_up(self.shields.borrow().enabled(&tab.record.url));
        window.set_shields_blocked_count(tab.counters.blocked);
        self.publish_panel();
    }

    fn publish_panel(&self) {
        if !self.panel_open {
            return;
        }
        let Some(panel) = &self.panel else { return };
        let tab = self.tabs.active();
        let host = web_host(&tab.record.url);
        let shields = self.shields.borrow();
        panel.set_host(host.as_deref().unwrap_or("New Tab").into());
        panel.set_has_site(host.is_some());
        panel.set_shields_up(
            host.is_none_or(|host| !shields.disabled_hosts.contains(host.as_ref())),
        );
        panel.set_blocked_count(tab.counters.blocked);
        panel.set_upgrade_count(tab.counters.upgraded);
        panel.set_stripped_count(tab.counters.stripped);
        panel.set_block_ads_trackers(shields.prefs.block_ads_trackers);
        panel.set_upgrade_https(shields.prefs.upgrade_https);
        panel.set_strip_tracking_params(shields.prefs.strip_tracking_params);
        panel.set_hide_ad_boxes(shields.prefs.hide_ad_boxes);
        panel.set_list_age(list_age(shields.status.last_updated).into());
        panel.set_rule_count(format!("{} rules", shields.status.rule_count).into());
        panel.set_updating(self.refresh.in_flight.get());
        panel.set_update_failed(self.refresh.error.borrow().is_some());
        self.publish_panel_site(panel);
    }

    fn start_list_update(&mut self) {
        if self.list_update.is_some() || self.refresh.in_flight.get() {
            return;
        }
        let (config, cached, verifier) = {
            let shields = self.shields.borrow();
            let names: Vec<String> = shields
                .status
                .per_list
                .iter()
                .map(|list| list.name.clone())
                .collect();
            (
                shields.config.clone(),
                names,
                crate::update::manifest_verifier(),
            )
        };
        let (tx, rx) = mpsc::channel();
        let window = self.window.clone();
        let worker = std::thread::Builder::new()
            .name("manul-filter-download".into())
            .spawn(move || {
                if tx.send(download_lists(&config, &cached, &verifier)).is_ok() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = window.upgrade() {
                            window.invoke_shields_lists_ready();
                        }
                    });
                }
            });
        if worker.is_ok() {
            *self.refresh.error.borrow_mut() = None;
            self.refresh.in_flight.set(true);
            self.list_guard = Some(InFlight(self.refresh.clone()));
            self.list_update = Some(rx);
        } else {
            *self.refresh.error.borrow_mut() = Some("Could not start the download.".into());
        }
        self.publish_panel();
    }

    fn install_list_update(&mut self) {
        let Some(rx) = self.list_update.take() else {
            return;
        };
        self.list_guard = None;
        let mut shields = self.shields.borrow_mut();
        let error = match rx.try_recv() {
            Ok(Ok(update)) => shields
                .engine
                .install_update(update)
                .err()
                .map(|error| error.to_string()),
            Ok(Err(error)) => Some(error.to_string()),
            Err(_) => Some("The download did not finish.".to_owned()),
        };
        *self.refresh.error.borrow_mut() = error;
        shields.status = shields.engine.status();
        drop(shields);
        self.publish_panel();
    }

    fn ensure_view(&mut self, window: &AppWindow, id: i32) -> AppResult {
        if window.get_recovery().kind >= 2 {
            return Err("The page engine needs to restart".into());
        }
        if self.views.contains_key(&id) {
            return Ok(());
        }
        let Some(tab) = self.tabs.find_mut(id) else {
            return Ok(());
        };
        let generation = self.next_generation;
        self.next_generation += 1;
        let dispatcher = Rc::downgrade(&self.dispatch);
        let profile = TabProfile {
            container: tab.record.container,
            private: self.kind.is_private(),
        };
        let view = self.engine.create_tab(
            &window.window().window_handle(),
            &tab.record.url,
            content_bounds(window),
            profile,
            self.hooks.clone(),
            Box::new(move |event| {
                if let Some(dispatcher) = dispatcher.upgrade() {
                    dispatcher.send(Action::WebView(id, generation, event));
                }
            }),
        )?;
        if tab.muted {
            view.set_muted(true)?;
        }
        self.views.insert(id, LiveView { generation, view });
        tab.residency = Residency::Live;
        self.sync_reader_view(id)?;
        Ok(())
    }

    /// M4: open `url` in a new tab in `container` (ignored in private windows).
    fn open_tab_in(
        &mut self,
        window: &AppWindow,
        url: String,
        container: Option<u32>,
    ) -> AppResult {
        let record = TabRecord {
            container: container.filter(|_| !self.kind.is_private()),
            ..new_record(url)
        };
        self.open_tab(window, record, self.tabs.active().id)
    }

    /// Default-browser launch: open each URL in a new tab; the last ends up active.
    pub(crate) fn open_launch_urls(&mut self, urls: &[String]) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        for url in urls {
            if let Err(error) = self.open_tab_in(&window, url.clone(), None) {
                eprintln!("Manul: {error}");
            }
        }
    }

    /// M4: reload container metadata (after manul://privacy changes) and republish.
    fn reload_containers(&mut self, window: &AppWindow) -> AppResult {
        self.containers = self.store.containers()?;
        self.publish_models(window);
        self.publish_active(window, false);
        Ok(())
    }

    fn open_tab(&mut self, window: &AppWindow, record: TabRecord, after: i32) -> AppResult {
        let id = self.tabs.add(record, after, Instant::now());
        if let Err(error) = self.switch_view(window, id) {
            self.views.remove(&id);
            self.tabs.close(id, Instant::now());
            return Err(error);
        }
        self.animate_tab_open(window, id);
        self.publish_models(window);
        self.publish_active(window, true);
        self.schedule_save();
        // Record a tab opened straight to a site before it can navigate away.
        self.autodelete_navigated(window, id)
    }

    fn select(&mut self, window: &AppWindow, id: i32) -> AppResult {
        let previous = self.tabs.active().id;
        if self.tabs.find_mut(id).is_none() {
            return Ok(());
        }
        self.switch_view(window, id)?;
        self.publish_tab(previous);
        self.publish_tab(id);
        self.publish_active(window, previous != id);
        if previous != id {
            self.schedule_save();
        }
        Ok(())
    }

    fn switch_view(&mut self, window: &AppWindow, id: i32) -> AppResult {
        let previous = self.tabs.active().id;
        self.ensure_view(window, id)?;
        let tab = self.tabs.find_mut(id).expect("selected tab exists");
        let view = &self.views[&id].view;
        view.set_bounds(content_bounds(window))?;
        if tab.residency == Residency::Suspended {
            view.resume()?;
        }
        view.set_visible(true)?;
        if previous != id
            && let Some(old_view) = self.views.get(&previous)
        {
            old_view.view.set_visible(false)?;
        }
        tab.residency = Residency::Live;
        self.tabs.select(id, Instant::now());
        if let Err(error) = view.focus() {
            eprintln!("Manul: {error}");
        }
        if crate::BENCH_LOW_MEMORY.get() != Some(&false) {
            self.apply_memory_levels(id, previous);
        }
        self.zapper_selected(window)?;
        self.tab_switched(window, previous)
    }

    /// M7: refresh `data` pages in every open window (this one included),
    /// e.g. after a settings change. Each window refreshes on its own queue.
    /// v0.1.7: bring the engine, every Slint component and this window's
    /// WebViews to the saved theme. Idempotent; each window runs it once.
    fn apply_theme(&mut self) -> AppResult {
        let (theme, motion, vertical_tabs) = {
            let settings = self.settings.borrow();
            (
                settings.theme,
                settings.newtab_motion,
                settings.vertical_tabs,
            )
        };
        manul_engine::theme::set(theme);
        manul_engine::theme::set_motion(motion);
        // v0.2.0: the strip orientation also changes the web view's bounds.
        if let Some(window) = self.window.upgrade() {
            window.set_vertical_tabs(vertical_tabs);
            self.sync_view_bounds(&window)?;
        }
        if manul_ui::current_theme() != theme {
            manul_ui::set_theme(theme);
        }
        let notice = serde_json::json!({ "theme": theme.key(), "motion": motion }).to_string();
        // `post_message` only reaches manul:// documents.
        for live in self.views.values() {
            if let Err(error) = live.view.apply_theme() {
                eprintln!("Manul: could not restyle a tab: {error}");
            }
            live.view.post_message(&notice)?;
        }
        Ok(())
    }

    fn broadcast_pages(&self, data: pages::PageData) {
        self.broadcast(|| Action::NotifyPages(data));
    }

    /// Queue an action on every open window (this one included).
    fn broadcast(&self, action: impl Fn() -> Action) {
        for dispatch in self.windows.borrow().iter().filter_map(Weak::upgrade) {
            dispatch.send(action());
        }
    }

    fn close_tab(&mut self, window: &AppWindow, id: i32) -> AppResult {
        let was_active = self.tabs.active().id == id;
        let closing_width = self.stage_tab_close(window, id);
        let Some(record) = self.tabs.close(id, Instant::now()) else {
            return Ok(());
        };
        if let Some(view) = self.views.remove(&id) {
            // W2: keeps the hidden view alive while it has active downloads.
            self.downloads_tab_closing(id, view);
        }
        self.schedule_save();
        let activate = if was_active {
            self.switch_view(window, self.tabs.active().id)
        } else {
            Ok(())
        };
        self.animate_tab_close(window, id, closing_width);
        self.publish_models(window);
        self.publish_active(window, was_active);
        // v0.2.0: reader content dies with the tab, and neither the closed
        // list nor autodelete ever sees a manul://reader URL.
        self.reader.entries.remove(&id);
        let record = reader::persisted_record(&record, &blank_url(self.kind));
        self.persist.push_closed_tab(&record)?;
        let cleanup = self.autodelete_tab_closed(window, &record);
        activate.and(cleanup)
    }

    fn web_event(&mut self, window: &AppWindow, id: i32, event: TabEvent) -> AppResult {
        let active = self.tabs.active().id == id;
        let Some(tab) = self.tabs.find_mut(id) else {
            return Ok(());
        };
        match event {
            TabEvent::TitleChanged(title) => {
                let title = if title.is_empty() {
                    new_record(tab.record.url.clone()).title
                } else {
                    title
                };
                if tab.record.title != title {
                    tab.record.title = title;
                    if is_history_url(&tab.record.url) {
                        self.persist
                            .update_history_title(&tab.record.url, &tab.record.title)?;
                    }
                    self.schedule_save();
                }
            }
            TabEvent::UrlChanged(url) => {
                let mut counted_rewrite = false;
                if std::mem::take(&mut tab.navigation_start) {
                    // The canceled original and its replacement can both
                    // report a start. Attribute rewrites to the replacement.
                    if tab.rewrite_origin.as_deref() != Some(&url) {
                        counted_rewrite = tab.rewrite_origin.take().is_some();
                        if counted_rewrite {
                            tab.counters.upgraded +=
                                i32::from(std::mem::take(&mut tab.next_upgrade));
                            tab.counters.stripped += i32::from(std::mem::take(&mut tab.next_strip));
                        }
                    }
                }
                let changed = tab.record.url != url;
                let left_reader = changed && !manul_engine::is_reader_url(&url);
                if changed {
                    tab.record.url = url;
                    self.schedule_save();
                }
                if active && (changed || counted_rewrite) {
                    self.publish_active(window, changed);
                }
                self.publish_tab(id);
                if changed {
                    self.site_navigated(window, id)?;
                    self.autodelete_navigated(window, id)?;
                }
                if left_reader {
                    // Reader article HTML is memory-only: drop it (and the
                    // tab's image opt-in) as soon as the tab leaves.
                    self.reader.entries.remove(&id);
                    if let Some(view) = self.views.get(&id) {
                        view.view.set_reader_images_allowed(false);
                    }
                }
                return Ok(());
            }
            TabEvent::LoadingChanged(loading) => {
                // The engine pairs a main-frame NavigationStarting with
                // UrlChanged. Fragment and History API changes only emit the latter.
                if loading && !tab.loading {
                    tab.counters = PageCounters::default();
                }
                let finished = !loading && tab.loading;
                tab.navigation_start = loading;
                tab.loading = loading;
                if finished && is_history_url(&tab.record.url) {
                    let (url, title) = (tab.record.url.clone(), tab.record.title.clone());
                    self.persist.record_visit(&url, &title, unix_now())?;
                    self.notify_pages(window, pages::PageData::History)?;
                }
            }
            TabEvent::HistoryChanged {
                can_go_back,
                can_go_forward,
            } => {
                tab.can_go_back = can_go_back;
                tab.can_go_forward = can_go_forward;
            }
            TabEvent::NewWindowRequested(url) => {
                // Web pages must not open manul:// pages (only internal pages may).
                if manul_engine::is_internal_url(&url)
                    && !manul_engine::is_internal_url(&tab.record.url)
                {
                    return Ok(());
                }
                let url = if url.is_empty() {
                    blank_url(self.kind)
                } else {
                    url
                };
                // Links opened from a container tab stay in that container.
                let record = TabRecord {
                    container: tab.record.container,
                    ..new_record(url)
                };
                return self.open_tab(window, record, id);
            }
            TabEvent::Accelerator(shortcut) => {
                if active {
                    self.accelerator(window, id, &shortcut)?;
                }
                return Ok(());
            }
            TabEvent::RequestBlocked(_) => {
                tab.counters.blocked = tab.counters.blocked.saturating_add(1);
                if active {
                    window.set_shields_blocked_count(tab.counters.blocked);
                    if self.panel_open
                        && let Some(panel) = &self.panel
                    {
                        panel.set_blocked_count(tab.counters.blocked);
                    }
                }
                return Ok(());
            }
            // Interception is registered before the engine's loading events.
            TabEvent::HttpsUpgraded(url) => {
                tab.rewrite_origin = Some(url);
                tab.next_upgrade = true;
                return Ok(());
            }
            TabEvent::TrackingParamsStripped(url) => {
                tab.rewrite_origin = Some(url);
                tab.next_strip = true;
                return Ok(());
            }
            TabEvent::IpcMessage(json) => return self.page_message(window, id, json),
            event @ (TabEvent::ZoomChanged(_) | TabEvent::PermissionRequested { .. }) => {
                return self.site_event(window, id, event);
            }
            TabEvent::Download(event) => return self.download_event(window, id, event),
            event @ (TabEvent::LoginFormSeen { .. }
            | TabEvent::LoginSubmitted { .. }
            | TabEvent::SignupFormSeen { .. }
            | TabEvent::SignupFillResult { .. }) => {
                return self.passwords_event(window, id, event);
            }
            event @ TabEvent::MediaChanged { .. } => return self.media_event(window, id, event),
            TabEvent::Favicon(png) => return self.favicon_event(window, id, png),
            // ---- M8 ----
            TabEvent::Audio { playing, muted } => {
                tab.audio_playing = playing;
                tab.muted = muted;
            }
            TabEvent::LoadStage(stage) => {
                self.zapper_navigation(window, id, stage)?;
                if matches!(stage, LoadStage::Completed) {
                    self.discover_tile_icon(id)?;
                }
                return self.page_load_stage(window, id, stage);
            }
            TabEvent::FindResult { active, count } => {
                return self.find_event(window, id, active, count);
            }
            TabEvent::ProcessFailed(failure) => return self.recovery_event(window, id, failure),
            TabEvent::ZapPicked {
                nonce,
                selector,
                source,
            } => return self.zapper_event(window, id, nonce, selector, source),
        }
        self.publish_tab(id);
        if active {
            self.publish_active(window, false);
        }
        Ok(())
    }

    fn accelerator(&mut self, window: &AppWindow, id: i32, shortcut: &str) -> AppResult {
        let action = match shortcut {
            accelerator::NEW_TAB => Action::NewTab,
            accelerator::CLOSE_TAB => Action::CloseTab(id),
            accelerator::NEXT_TAB => Action::Adjacent(true),
            accelerator::PREVIOUS_TAB => Action::Adjacent(false),
            accelerator::REOPEN_TAB => Action::Reopen,
            accelerator::RELOAD | accelerator::RELOAD_F5 => Action::Reload,
            accelerator::BACK => Action::Back,
            accelerator::FORWARD => Action::Forward,
            accelerator::FOCUS_ADDRESS => {
                Self::focus_address(window);
                return Ok(());
            }
            accelerator::COMMAND_PALETTE => Action::Palette(palette::PaletteAction::Open),
            accelerator::BOOKMARK_PAGE => Action::Site(site::SiteAction::ToggleBookmark),
            accelerator::ZOOM_IN => Action::Site(site::SiteAction::ZoomIn),
            accelerator::ZOOM_OUT => Action::Site(site::SiteAction::ZoomOut),
            accelerator::ZOOM_RESET => Action::Site(site::SiteAction::ZoomReset),
            accelerator::HISTORY => Action::OpenInternal("history"),
            accelerator::DOWNLOADS => Action::OpenInternal("downloads"),
            accelerator::BOOKMARKS => Action::OpenInternal("bookmarks"),
            accelerator::NEW_PRIVATE_WINDOW => Action::NewPrivateWindow,
            accelerator::FILL_PASSWORD => Action::Passwords(passwords::PasswordsAction::Fill),
            accelerator::PIP => Action::Pip,
            accelerator::FIND_CLOSE => Action::Find(find::FindAction::Close),
            accelerator::FIND => Action::Find(find::FindAction::Open),
            accelerator::FIND_NEXT => Action::Find(find::FindAction::Next),
            accelerator::FIND_PREVIOUS => Action::Find(find::FindAction::Previous),
            accelerator::LAST_TAB => Action::Tabs(tabops::TabsAction::SelectLast),
            accelerator::ZAPPER => Action::Zapper(zapper::ZapperAction::Toggle),
            accelerator::READER => Action::Reader(reader::ReaderAction::Enter),
            _ => match accelerator::SELECT_TAB
                .iter()
                .position(|key| *key == shortcut)
            {
                Some(index) => Action::Tabs(tabops::TabsAction::SelectIndex(index)),
                None => return Ok(()),
            },
        };
        self.handle(action)
    }

    fn focus_address(window: &AppWindow) {
        focus_chrome(window.window());
        window.invoke_focus_address_bar();
    }

    fn sync_window(&self, window: &AppWindow) -> AppResult {
        if let Some(maximized) = window
            .window()
            .with_winit_window(|native| native.is_maximized())
        {
            window.set_is_maximized(maximized);
        }
        self.sync_view_bounds(window)
    }

    fn sync_view_bounds(&self, window: &AppWindow) -> AppResult {
        if let Some(view) = self.views.get(&self.tabs.active().id) {
            view.view.set_bounds(content_bounds(window))?;
        }
        Ok(())
    }

    fn check_sleeping(&mut self) {
        let active = self.tabs.active().id;
        let (suspend_after, discard_after) = {
            let settings = self.settings.borrow();
            (settings.suspend_after, settings.discard_after)
        };
        let now = Instant::now();
        for (index, tab) in self.tabs.tabs.iter_mut().enumerate() {
            if tab.id == active {
                continue;
            }
            let Some(view) = self.views.get(&tab.id) else {
                continue;
            };
            let policy = sleeping_policy(
                now.duration_since(tab.last_active),
                view.view.is_playing_audio() || self.downloads.has_active(tab.id),
                suspend_after,
                discard_after,
            );
            match policy {
                Residency::Live => {}
                Residency::Suspended => {
                    // TrySuspend is asynchronous. A later check retries if
                    // WebView2 declined the previous request.
                    if let Err(error) = view.view.suspend() {
                        eprintln!("Manul: {error}");
                        continue;
                    }
                }
                Residency::Discarded => {
                    self.views.remove(&tab.id);
                    tab.forget_view();
                }
            }
            if tab.residency != policy {
                tab.residency = policy;
                self.tab_rows.set_row_data(
                    index,
                    tab_data(tab, active, &self.containers, &self.favicons),
                );
            }
        }
    }

    /// M8: put tab `id` to sleep now (tab menu, hover card, dashboard) by
    /// discarding its WebView, like `check_sleeping`. The active tab and tabs
    /// with a running download stay awake.
    fn sleep_tab(&mut self, id: i32) -> AppResult {
        let active = self.tabs.active().id;
        if id == active {
            return Err("The active tab can't sleep.".into());
        }
        if self.downloads.has_active(id) {
            return Err("This tab is downloading a file.".into());
        }
        let Some(index) = self.tabs.tabs.iter().position(|tab| tab.id == id) else {
            return Ok(());
        };
        self.views.remove(&id);
        let tab = &mut self.tabs.tabs[index];
        tab.forget_view();
        tab.residency = Residency::Discarded;
        self.tab_rows.set_row_data(
            index,
            tab_data(tab, active, &self.containers, &self.favicons),
        );
        Ok(())
    }

    /// M8: show the highest-priority chrome strip (not responding > zapper >
    /// find) and resize the page once when the chrome height changes.
    fn publish_strip(&mut self, window: &AppWindow) -> AppResult {
        self.publish_find(window);
        let strip = self
            .recovery_strip()
            .or_else(|| self.zapper_strip())
            .or_else(|| self.find_strip())
            .unwrap_or_default();
        self.strip_kind = strip.kind;
        self.sync_find_escape();
        let before = window.get_chrome_height();
        window.set_chrome_strip(strip);
        if window.get_chrome_height() != before {
            self.sync_view_bounds(window)?;
        }
        Ok(())
    }

    fn schedule_save(&self) {
        let dispatcher = self.dispatch.clone();
        self.save_timer
            .start(TimerMode::SingleShot, SAVE_DELAY, move || {
                dispatcher.send(Action::Save);
            });
    }

    fn publish_models(&self, window: &AppWindow) {
        let active = self.tabs.active().id;
        self.tab_rows.set_vec(
            self.tabs
                .tabs
                .iter()
                .map(|tab| tab_data(tab, active, &self.containers, &self.favicons))
                .collect::<Vec<_>>(),
        );
        self.publish_groups(window);
    }

    fn publish_groups(&self, window: &AppWindow) {
        let groups: Vec<_> = self
            .tabs
            .groups
            .iter()
            .map(|group| GroupData {
                id: group.id as i32,
                name: group.name.as_str().into(),
                color: group_color(group.color),
                collapsed: group.collapsed,
            })
            .collect();
        window.set_groups(Rc::new(VecModel::from(groups)).into());
    }

    fn publish_tab(&self, id: i32) {
        if let Some((index, tab)) = self
            .tabs
            .tabs
            .iter()
            .enumerate()
            .find(|(_, tab)| tab.id == id)
        {
            let row = tab_data(tab, self.tabs.active().id, &self.containers, &self.favicons);
            if self.tab_rows.row_data(index).as_ref() != Some(&row) {
                self.tab_rows.set_row_data(index, row);
            }
        }
    }

    fn publish_active(&self, window: &AppWindow, update_address: bool) {
        let tab = self.tabs.active();
        if update_address {
            window.set_address_text(display_url(&tab.record.url).into());
        }
        let container = container_meta(&self.containers, tab.record.container);
        window.set_container_name(container.map_or("", |(name, _)| name).into());
        window.set_container_color(container.map_or(Color::default(), |(_, color)| color));
        window.set_internal_page(is_internal_url(&tab.record.url));
        self.publish_shields(window);
        self.publish_site(window);
        self.publish_passwords(window);
        self.publish_media(window);
        window.set_can_go_back(tab.can_go_back);
        window.set_can_go_forward(tab.can_go_forward);
        window.set_is_loading(tab.loading);
        window.set_is_secure(
            tab.record
                .url
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://")),
        );
        window.window().with_winit_window(|native| {
            let suffix = if self.kind.is_private() {
                "Manul Private"
            } else {
                "Manul"
            };
            native.set_title(&format!("{} — {suffix}", tab.record.title));
        });
    }
}

/// New-tab URL: manul://newtab (M6), or the private new-tab page in private windows.
fn blank_url(kind: WindowKind) -> String {
    if kind.is_private() {
        internal_url("private")
    } else {
        internal_url("newtab")
    }
}

/// Only real web pages go into history (not about:blank or manul:// pages).
fn is_history_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && !manul_engine::is_internal_url(url)
}

/// Give Win32 keyboard focus to the top-level (Slint) window; the keyboard can
/// be owned by a WebView2 child HWND.
fn focus_chrome(window: &slint::Window) {
    if let Some(hwnd) = window_hwnd(window) {
        let _ = unsafe { SetFocus(Some(hwnd)) };
    }
}

/// Monotonic focus counter shared by every window of the process.
fn next_focus_stamp() -> u64 {
    static FOCUS_SEQ: AtomicU64 = AtomicU64::new(1);
    FOCUS_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn window_hwnd(window: &slint::Window) -> Option<HWND> {
    let native = window.window_handle();
    let RawWindowHandle::Win32(handle) = native.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as *mut _))
}

fn shields_button_bounds(window: &AppWindow) -> Option<(i32, i32, i32, i32, f64)> {
    let (origin, scale) = window.window().with_winit_window(|native| {
        native
            .inner_position()
            .ok()
            .map(|origin| (origin, native.scale_factor()))
    })??;
    let physical = |length: f32| (f64::from(length) * scale).round() as i32;
    Some((
        origin.x + physical(window.get_shields_x()),
        origin.y + physical(window.get_shields_y()),
        physical(window.get_shields_width()),
        physical(window.get_shields_height()),
        scale,
    ))
}

fn toolbar_button_pressed(window: &AppWindow) -> bool {
    if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
        return false;
    }
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return false;
    }
    shields_button_bounds(window).is_some_and(|(x, y, width, height, _)| {
        (x..x + width).contains(&cursor.x) && (y..y + height).contains(&cursor.y)
    })
}

fn content_bounds(window: &AppWindow) -> Bounds {
    let (width, height, scale) = window
        .window()
        .with_winit_window(|native| {
            let size = native.inner_size();
            (size.width, size.height, native.scale_factor())
        })
        .unwrap_or_else(|| {
            let size = window.window().size();
            (
                size.width,
                size.height,
                f64::from(window.window().scale_factor()),
            )
        });
    let inset = window_hwnd(window.window()).map_or(0, crate::window_frame::resize_inset);
    content_rect(
        width,
        height,
        scale,
        f64::from(window.get_chrome_height()),
        f64::from(window.get_sidebar_width()),
        inset,
    )
}

/// Web-content rectangle in physical pixels: right of the frame inset and
/// the vertical-tabs sidebar (0px in the horizontal layout), below the
/// chrome. Pure so both layouts are unit-tested.
fn content_rect(
    width: u32,
    height: u32,
    scale: f64,
    chrome_height: f64,
    sidebar_width: f64,
    inset: u32,
) -> Bounds {
    let chrome = (chrome_height * scale).round() as u32;
    let sidebar = (sidebar_width.max(0.0) * scale).round() as u32;
    let left_inset = inset.min(width / 2);
    let x = left_inset.saturating_add(sidebar).min(width);
    let bottom = height.saturating_sub(inset);
    let y = chrome.min(bottom);
    Bounds {
        x: x as i32,
        y: y as i32,
        width: width.saturating_sub(2 * left_inset).saturating_sub(sidebar),
        height: bottom.saturating_sub(y),
    }
}

fn tab_data(
    tab: &Tab,
    active: i32,
    containers: &[Container],
    favicons: &favicons::FaviconState,
) -> TabData {
    let container = container_meta(containers, tab.record.container);
    let favicon = favicons.image_for(&tab.record.url);
    TabData {
        has_favicon: favicon.is_some(),
        favicon: favicon.unwrap_or_default(),
        has_container: container.is_some(),
        container_color: container.map_or(Color::default(), |(_, color)| color),
        container_name: container.map_or("", |(name, _)| name).into(),
        id: tab.id,
        title: tab.record.title.as_str().into(),
        url: tab.record.url.as_str().into(),
        group_id: tab.record.group_id.map_or(-1, |id| id as i32),
        loading: tab.loading,
        sleeping: tab.residency != Residency::Live,
        active: tab.id == active,
        pinned: tab.record.pinned,
        audio: if tab.muted {
            2
        } else {
            i32::from(tab.audio_playing)
        },
        crashed: tab.crashed,
    }
}

/// M8: load bar position for a main-frame milestone (DESIGN.md "Load bar").
fn load_progress(stage: LoadStage) -> f32 {
    match stage {
        LoadStage::Started => 0.15,
        LoadStage::ContentLoading => 0.45,
        LoadStage::DomReady => 0.8,
        LoadStage::Completed => 1.0,
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    #[test]
    fn periodic_refresh_runs_only_when_due_idle_and_normal() {
        assert!(should_refresh(true, false, false));
        assert!(!should_refresh(false, false, false), "not due");
        assert!(!should_refresh(true, true, false), "one download at a time");
        assert!(
            !should_refresh(true, false, true),
            "never from a private window"
        );
    }

    #[test]
    fn content_rect_matches_the_horizontal_layout_without_a_sidebar() {
        // 1280x800 logical at 100%, 42px strip + 48px toolbar, 8px inset.
        let bounds = content_rect(1280, 800, 1.0, 90.0, 0.0, 8);
        assert_eq!(
            bounds,
            Bounds {
                x: 8,
                y: 90,
                width: 1280 - 16,
                height: 800 - 8 - 90,
            }
        );
    }

    #[test]
    fn content_rect_offsets_right_of_the_vertical_sidebar() {
        // 150% scaling, toolbar-only chrome (48px), 232px sidebar.
        let bounds = content_rect(1920, 1200, 1.5, 48.0, 232.0, 8);
        assert_eq!(bounds.x, 8 + 348);
        assert_eq!(bounds.y, 72);
        assert_eq!(bounds.width, 1920 - 16 - 348);
        assert_eq!(bounds.height, 1200 - 8 - 72);
    }

    #[test]
    fn content_rect_never_underflows_a_tiny_window() {
        let bounds = content_rect(100, 60, 2.0, 48.0, 232.0, 8);
        assert_eq!(bounds.width, 0);
        assert_eq!(bounds.height, 0);
        assert!(bounds.x <= 100);
    }

    #[test]
    fn closing_a_window_mid_download_frees_the_slot() {
        let refresh = Rc::new(ListRefresh::default());
        refresh.in_flight.set(true);
        drop(InFlight(refresh.clone()));
        assert!(!refresh.in_flight.get());
    }
}
