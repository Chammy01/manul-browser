//! Renderer recovery and the shared browser-process restart.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Deref,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use manul_engine::{
    Engine, ProcessFailure, ProcessFailureKind, ProcessFailureReason, ProcessUsage,
};
use manul_ui::{AppWindow, ChromeStrip, RecoveryState};
use slint::{ComponentHandle, Timer};
use windows::Win32::{
    Foundation::{CloseHandle, GlobalFree, HANDLE},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    },
};

use super::{AppResult, Browser, Dispatcher, downloads::DownloadsState, unix_now, window_hwnd};
use crate::tabs::Residency;

const RESTART_WINDOW: Duration = Duration::from_secs(60);
const WAIT_TIME: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct RecoveryUiState {
    hangs: HashMap<i32, Hang>,
    crashes: HashMap<i32, Crash>,
    shown_crash: Option<i32>,
}

struct Crash {
    failure: ProcessFailure,
    sharers: Vec<String>,
}

type Windows = Rc<RefCell<Vec<Weak<Dispatcher>>>>;

/// Observe existing per-page memory queries from any browser feature.
pub(super) struct RecoveryEngine {
    engine: Rc<Engine>,
    windows: Windows,
}

impl Deref for RecoveryEngine {
    type Target = Engine;

    fn deref(&self) -> &Engine {
        &self.engine
    }
}

struct RendererTab {
    dispatch: Weak<Dispatcher>,
    id: i32,
    generation: u64,
    frame: u32,
}

#[derive(Default)]
struct RendererSnapshot {
    engine_generation: u64,
    by_pid: HashMap<u32, Vec<RendererTab>>,
}

type MemoryResult = manul_engine::Result<Vec<ProcessUsage>>;

impl RecoveryEngine {
    pub(super) fn new(shared: &super::Shared) -> Self {
        Self {
            engine: shared.engine.clone(),
            windows: shared.windows.clone(),
        }
    }

    pub(super) fn page_memory(&self, done: Box<dyn FnOnce(MemoryResult)>) {
        let windows = self.windows.clone();
        let engine = self.engine.clone();
        let generation = engine.generation();
        self.engine.page_memory(Box::new(move |result| {
            if let Ok(processes) = &result {
                let processes = processes.clone();
                Timer::single_shot(Duration::ZERO, move || {
                    if generation == engine.generation() {
                        refresh_renderers(&windows.borrow(), generation, &processes);
                    }
                });
            }
            done(result);
        }));
    }
}

// Extended info can associate a main-frame ID with a subframe's renderer too.
// Only use frame IDs with an unambiguous PID.
fn renderer_pids(processes: &[ProcessUsage]) -> HashMap<u32, Option<u32>> {
    let mut pids = HashMap::new();
    for process in processes {
        for &frame in &process.main_frame_ids {
            let pid = pids.entry(frame).or_insert(Some(process.pid));
            if *pid != Some(process.pid) {
                *pid = None;
            }
        }
    }
    pids
}

fn refresh_renderers(windows: &[Weak<Dispatcher>], generation: u64, processes: &[ProcessUsage]) {
    let pids = renderer_pids(processes);
    let mut snapshot = RendererSnapshot {
        engine_generation: generation,
        ..Default::default()
    };
    for dispatch in windows {
        let Some(browser) = dispatch
            .upgrade()
            .and_then(|dispatch| dispatch.browser.upgrade())
        else {
            continue;
        };
        let Ok(browser) = browser.try_borrow() else {
            continue;
        };
        for (&id, live) in &browser.views {
            if let Some(frame) = live.view.main_frame_id()
                && let Some(Some(pid)) = pids.get(&frame)
            {
                snapshot.by_pid.entry(*pid).or_default().push(RendererTab {
                    dispatch: dispatch.clone(),
                    id,
                    generation: live.generation,
                    frame,
                });
            }
        }
    }
    LAST_RENDERERS.with_borrow_mut(|last| *last = snapshot);
}

fn departed<'a>(
    previous: &'a RendererSnapshot,
    generation: u64,
    current: &[ProcessUsage],
) -> impl Iterator<Item = &'a [RendererTab]> {
    let live_pids: HashSet<_> = current.iter().map(|row| row.pid).collect();
    let live_frames: HashSet<_> = current
        .iter()
        .flat_map(|row| row.main_frame_ids.iter().copied())
        .collect();
    previous.by_pid.iter().filter_map(move |(pid, tabs)| {
        (previous.engine_generation == generation
            && !live_pids.contains(pid)
            && tabs.iter().all(|tab| !live_frames.contains(&tab.frame)))
        .then_some(tabs.as_slice())
    })
}

pub(super) fn forget_renderer(dispatch: &Rc<Dispatcher>, id: i32) {
    let dispatch = Rc::downgrade(dispatch);
    LAST_RENDERERS.with_borrow_mut(|snapshot| {
        snapshot.by_pid.retain(|_, tabs| {
            tabs.retain(|tab| tab.id != id || !tab.dispatch.ptr_eq(&dispatch));
            !tabs.is_empty()
        });
    });
}

fn attribute_crashes(generation: u64, processes: &[ProcessUsage]) {
    let groups = LAST_RENDERERS.with_borrow(|previous| {
        departed(previous, generation, processes)
            .filter_map(|tabs| {
                let affected: Vec<_> = tabs
                    .iter()
                    .filter_map(|entry| {
                        let browser = entry.dispatch.upgrade()?.browser.upgrade()?;
                        let state = browser.try_borrow().ok()?;
                        let live = state.views.get(&entry.id)?;
                        if state.closed || live.generation != entry.generation {
                            return None;
                        }
                        let tab = state.tabs.tabs.iter().find(|tab| tab.id == entry.id)?;
                        let title = if tab.record.title.trim().is_empty() {
                            &tab.record.url
                        } else {
                            &tab.record.title
                        };
                        Some((
                            browser.clone(),
                            entry.id,
                            title.clone(),
                            state
                                .recovery
                                .crashes
                                .get(&entry.id)
                                .map(|crash| crash.failure),
                        ))
                    })
                    .collect();
                // A missing renderer alone is not a crash notification.
                let failure = affected.iter().find_map(|entry| entry.3)?;
                Some((affected, failure))
            })
            .collect::<Vec<_>>()
    });
    for (affected, failure) in groups {
        for (index, (browser, id, _, _)) in affected.iter().enumerate() {
            let Ok(mut browser) = browser.try_borrow_mut() else {
                continue;
            };
            let Some(window) = browser.window.upgrade() else {
                continue;
            };
            let sharers = affected
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != index)
                .map(|(_, entry)| entry.2.clone())
                .collect();
            if let Err(error) = browser.mark_crash(&window, *id, failure, sharers) {
                eprintln!("Manul renderer attribution: {error}");
            }
        }
    }
}

struct Hang {
    generation: u64,
    muted_until: Option<Instant>,
    process: Option<ProcessUsage>,
    tab_count: usize,
}

#[derive(Default)]
struct EngineRecovery {
    pending: bool,
    stopped: bool,
    automatic: Vec<Instant>,
    exits: Vec<(i64, ProcessFailure)>,
}

thread_local! {
    // Manul creates one shared Engine per UI thread.
    static LAST_RENDERERS: RefCell<RendererSnapshot> = RefCell::default();
    static ENGINE_RECOVERY: RefCell<EngineRecovery> = RefCell::default();
}

fn allow_restart(restarts: &[Instant], now: Instant) -> bool {
    restarts
        .iter()
        .filter(|time| now.saturating_duration_since(**time) < RESTART_WINDOW)
        .count()
        < 2
}

impl Browser {
    pub(super) fn recovery_event(
        &mut self,
        window: &AppWindow,
        id: i32,
        failure: ProcessFailure,
    ) -> AppResult {
        match failure.kind {
            ProcessFailureKind::RendererExited => {
                if self.recovery.crashes.contains_key(&id) {
                    return Ok(());
                }
                self.mark_crash(window, id, failure, Vec::new())?;
                let engine = self.engine.engine.clone();
                let generation = engine.generation();
                self.engine.engine.page_memory(Box::new(move |result| {
                    if let Ok(processes) = result {
                        Timer::single_shot(Duration::ZERO, move || {
                            if engine.generation() == generation {
                                attribute_crashes(generation, &processes);
                            }
                        });
                    }
                }));
            }
            ProcessFailureKind::RendererUnresponsive => {
                let Some(live) = self.views.get(&id) else {
                    return Ok(());
                };
                let generation = live.generation;
                if self
                    .recovery
                    .hangs
                    .get(&id)
                    .is_none_or(|hang| hang.generation != generation)
                {
                    self.recovery.hangs.insert(
                        id,
                        Hang {
                            generation,
                            muted_until: None,
                            process: None,
                            tab_count: 0,
                        },
                    );
                    self.hang_process(id, generation, false);
                }
                self.publish_strip(window)?;
            }
            ProcessFailureKind::BrowserExited => {
                let schedule = ENGINE_RECOVERY.with_borrow_mut(|state| {
                    if state.pending || state.stopped {
                        return None;
                    }
                    state.exits.push((unix_now(), failure));
                    if state.exits.len() > 12 {
                        state.exits.remove(0);
                    }
                    let now = Instant::now();
                    state
                        .automatic
                        .retain(|time| now.duration_since(*time) < RESTART_WINDOW);
                    state.stopped = true;
                    if allow_restart(&state.automatic, now) {
                        state.automatic.push(now);
                        state.pending = true;
                    }
                    Some(state.pending)
                });
                if let Some(retry) = schedule {
                    let windows = self.windows.borrow().clone();
                    Timer::single_shot(Duration::ZERO, move || prepare_restart(windows, retry));
                }
            }
            _ => eprintln!("Manul WebView2: {:?}", failure),
        }
        Ok(())
    }

    fn mark_crash(
        &mut self,
        window: &AppWindow,
        id: i32,
        failure: ProcessFailure,
        sharers: Vec<String>,
    ) -> AppResult {
        self.recovery.hangs.remove(&id);
        self.recovery.crashes.insert(id, Crash { failure, sharers });
        let tab = self.tabs.find_mut(id).expect("failure tab exists");
        tab.crashed = true;
        tab.forget_view();
        self.publish_tab(id);
        if self.tabs.active().id == id {
            self.publish_crash(window)?;
            self.publish_strip(window)?;
        }
        Ok(())
    }

    fn publish_crash(&mut self, window: &AppWindow) -> AppResult {
        let tab = self.tabs.active();
        self.recovery.shown_crash = Some(tab.id);
        let crash = &self.recovery.crashes[&tab.id];
        if let Some(view) = self.views.get(&tab.id) {
            view.view.set_visible(false)?;
        }
        let shared = if crash.sharers.is_empty() {
            String::new()
        } else {
            format!(
                " Other tabs that shared the process · {}. These tabs reload when opened.",
                crash.sharers.join(", ")
            )
        };
        window.set_recovery(RecoveryState {
            kind: 1,
            title: "This tab stopped working".into(),
            body: format!("The page process stopped. Reloading starts it again.{shared}").into(),
            meta: format!("{} · {}", tab.record.url, reason(crash.failure.reason)).into(),
            primary: "Reload".into(),
            secondary: "Close tab".into(),
            ..Default::default()
        });
        Ok(())
    }

    pub(super) fn reload_crashed(&mut self, window: &AppWindow, id: i32) -> AppResult {
        if let Some(view) = self.views.get(&id) {
            view.view.resume().ok();
            view.view.reload()?;
            if id == self.tabs.active().id {
                view.view.set_visible(true)?;
            }
        } else {
            self.ensure_view(window, id)?;
            self.views[&id]
                .view
                .set_visible(id == self.tabs.active().id)?;
        }
        self.tabs.find_mut(id).expect("reloaded tab exists").crashed = false;
        self.recovery.crashes.remove(&id);
        self.publish_tab(id);
        if id == self.tabs.active().id {
            self.recovery.shown_crash = None;
            window.set_recovery(RecoveryState::default());
        }
        Ok(())
    }

    pub(super) fn tab_switched(&mut self, window: &AppWindow, previous: i32) -> AppResult {
        let tab = self.tabs.active();
        window.set_load_progress(tab.load_progress);
        self.recovery.hangs.retain(|id, hang| {
            self.views
                .get(id)
                .is_some_and(|view| view.generation == hang.generation)
        });
        self.recovery
            .crashes
            .retain(|id, _| self.tabs.tabs.iter().any(|tab| tab.id == *id));
        if tab.crashed && (tab.id != previous || self.recovery.shown_crash != Some(tab.id)) {
            self.reload_crashed(window, tab.id)?;
        } else if tab.crashed {
            self.publish_crash(window)?;
        } else {
            self.recovery.shown_crash = None;
            window.set_recovery(RecoveryState::default());
        }
        self.publish_strip(window)
    }

    pub(super) fn recovery_action(&mut self, window: &AppWindow, action: &str) -> AppResult {
        let id = self.tabs.active().id;
        match (window.get_recovery().kind, action) {
            (1, "primary") => self.reload_crashed(window, id)?,
            (1, "secondary") => self.close_tab(window, id)?,
            (3, "primary") => {
                let start = ENGINE_RECOVERY.with_borrow_mut(|state| {
                    if state.pending {
                        false
                    } else {
                        state.pending = true;
                        true
                    }
                });
                if start {
                    let windows = self.windows.borrow().clone();
                    Timer::single_shot(Duration::ZERO, move || prepare_restart(windows, true));
                }
            }
            (3, "secondary") => {
                let details = ENGINE_RECOVERY.with_borrow(|state| {
                    let runtime = self
                        .engine
                        .runtime_version()
                        .unwrap_or_else(|| "unknown".into());
                    let mut details = format!("WebView2 {runtime}");
                    for (at, event) in &state.exits {
                        details.push_str(&format!(
                            "\r\n{at} UTC seconds · {:#010x} · {}",
                            event.exit_code,
                            reason(event.reason)
                        ));
                    }
                    details
                });
                copy_details(window, &details)?;
            }
            (3, "exit") => slint::quit_event_loop()?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn recovery_strip_action(&mut self, window: &AppWindow, action: &str) -> AppResult {
        let id = self.tabs.active().id;
        let Some(hang) = self.recovery.hangs.get_mut(&id) else {
            return Ok(());
        };
        let generation = hang.generation;
        match action {
            "wait" => {
                hang.muted_until = Some(Instant::now() + WAIT_TIME);
                self.publish_strip(window)?;
            }
            "reload" => self.hang_process(id, generation, true),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn clear_hang(&mut self, window: &AppWindow, id: i32) -> AppResult {
        if self.recovery.hangs.remove(&id).is_some() {
            self.publish_strip(window)?;
        }
        Ok(())
    }

    pub(super) fn recovery_strip(&self) -> Option<ChromeStrip> {
        let tab = self.tabs.active();
        let hang = self.recovery.hangs.get(&tab.id)?;
        if hang.muted_until.is_some_and(|until| Instant::now() < until) {
            return None;
        }
        let site = super::web_host(&tab.record.url).unwrap_or_else(|| "This page".into());
        Some(ChromeStrip {
            kind: 2,
            message: format!("{site} isn't responding. You can wait or restart its page process.")
                .into(),
            detail: if hang.tab_count == 0 {
                "".into()
            } else {
                format!(
                    "Restart {} {}",
                    hang.tab_count,
                    if hang.tab_count == 1 { "tab" } else { "tabs" }
                )
                .into()
            },
        })
    }

    fn hang_process(&self, id: i32, generation: u64, restart: bool) {
        let Some(frame) = self
            .views
            .get(&id)
            .and_then(|live| live.view.main_frame_id())
        else {
            return;
        };
        let engine_generation = self.engine.generation();
        let origin = Rc::downgrade(&self.dispatch);
        let windows = self.windows.borrow().clone();
        self.engine.page_memory(Box::new(move |result| {
            let Ok(processes) = result else { return };
            let Some(process) = processes
                .into_iter()
                .find(|process| process.main_frame_ids.contains(&frame))
            else {
                return;
            };
            Timer::single_shot(Duration::ZERO, move || {
                if let Err(error) = update_hang(
                    origin,
                    &windows,
                    id,
                    generation,
                    engine_generation,
                    process,
                    restart,
                ) {
                    eprintln!("Manul hang recovery: {error}");
                }
            });
        }));
    }
}

fn update_hang(
    origin: Weak<Dispatcher>,
    windows: &[Weak<Dispatcher>],
    id: i32,
    generation: u64,
    engine_generation: u64,
    process: ProcessUsage,
    restart: bool,
) -> AppResult {
    let Some(origin) = origin
        .upgrade()
        .and_then(|dispatch| dispatch.browser.upgrade())
    else {
        return Ok(());
    };
    let mut browser = origin.try_borrow_mut()?;
    if browser.engine.generation() != engine_generation
        || !browser.views.get(&id).is_some_and(|view| {
            view.generation == generation
                && view
                    .view
                    .main_frame_id()
                    .is_some_and(|frame| process.main_frame_ids.contains(&frame))
        })
    {
        return Ok(());
    }
    let Some(hang) = browser.recovery.hangs.get_mut(&id) else {
        return Ok(());
    };
    if restart
        && hang
            .process
            .as_ref()
            .is_none_or(|old| old.pid != process.pid)
    {
        return Ok(());
    }
    drop(browser);

    let windows: Vec<_> = windows
        .iter()
        .filter_map(Weak::upgrade)
        .filter_map(|dispatch| dispatch.browser.upgrade())
        .collect();
    let mut affected = Vec::new();
    for window in &windows {
        let browser = window.try_borrow()?;
        for (&tab, live) in &browser.views {
            if live
                .view
                .main_frame_id()
                .is_some_and(|frame| process.main_frame_ids.contains(&frame))
            {
                affected.push((window.clone(), tab, live.generation));
            }
        }
    }
    if restart {
        if affected.is_empty() || process.pid == 0 {
            return Ok(());
        }
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, false, process.pid)?;
            let result = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
            result?;
        }
        // ProcessFailed notifications are asynchronous. Give WebView2 time
        // to report the renderer exit before issuing Reload on its views.
        Timer::single_shot(Duration::from_millis(500), move || {
            for (browser, tab, generation) in affected {
                if let Ok(mut browser) = browser.try_borrow_mut()
                    && browser
                        .views
                        .get(&tab)
                        .is_some_and(|live| live.generation == generation)
                    && let Some(window) = browser.window.upgrade()
                    && let Err(error) = browser.reload_crashed(&window, tab)
                {
                    eprintln!("Manul renderer restart: {error}");
                }
            }
        });
    } else {
        let mut browser = origin.try_borrow_mut()?;
        if let Some(hang) = browser.recovery.hangs.get_mut(&id) {
            hang.tab_count = affected.len();
            hang.process = Some(process);
        }
        if let Some(window) = browser.window.upgrade() {
            browser.publish_strip(&window)?;
        }
    }
    Ok(())
}

fn prepare_restart(windows: Vec<Weak<Dispatcher>>, retry: bool) {
    eprintln!(
        "Manul engine recovery: preparing restart for {} windows",
        windows.len()
    );
    each_window(&windows, |browser, window| {
        if let Err(error) = browser.save_on_exit() {
            eprintln!("Manul engine recovery could not save the session: {error}");
        }
        browser.views.clear();
        eprintln!("Manul engine recovery: old views closed");
        let downloads = DownloadsState::new(&browser.store, &browser.persist)?;
        browser.downloads = downloads;
        window.set_downloads_active(false);
        window.set_downloads_visible(false);
        browser.recovery = RecoveryUiState::default();
        for tab in &mut browser.tabs.tabs {
            tab.forget_view();
            tab.muted = false;
            tab.residency = Residency::Discarded;
            tab.crashed = false;
        }
        window.set_load_progress(0.0);
        browser.publish_models(window);
        browser.publish_strip(window)?;
        window.set_recovery(engine_state(browser, retry));
        Ok(())
    });
    if retry {
        Timer::single_shot(Duration::from_millis(30), move || restart_engine(windows));
    }
}

fn restart_engine(windows: Vec<Weak<Dispatcher>>) {
    eprintln!("Manul engine recovery: creating replacement views");
    let mut engine_started = false;
    let mut restored = false;
    each_window(&windows, |browser, window| {
        if !engine_started {
            browser.engine.restart()?;
            engine_started = true;
        }
        window.set_recovery(RecoveryState::default());
        if let Err(error) = browser.switch_view(window, browser.tabs.active().id) {
            window.set_recovery(engine_state(browser, false));
            return Err(error);
        }
        restored = true;
        if browser.kind.is_private() {
            browser.tab_toast(
                window,
                "The page engine restarted. Private sign-ins were cleared.".into(),
            );
        }
        browser.publish_models(window);
        browser.publish_active(window, false);
        Ok(())
    });
    ENGINE_RECOVERY.with_borrow_mut(|state| {
        state.pending = false;
        state.stopped = !restored;
    });
    if !restored {
        each_window(&windows, |browser, window| {
            window.set_recovery(RecoveryState {
                title: "The page engine could not restart".into(),
                body: "Open Manul again to restore saved tabs. Private windows and their sign-ins will close.".into(),
                ..engine_state(browser, false)
            });
            Ok(())
        });
        if let Err(error) = relaunch() {
            eprintln!("Manul relaunch: {error}");
        }
    }
}

fn each_window(
    windows: &[Weak<Dispatcher>],
    mut visit: impl FnMut(&mut Browser, &AppWindow) -> AppResult,
) {
    for dispatch in windows.iter().filter_map(Weak::upgrade) {
        if let Some(browser) = dispatch.browser.upgrade()
            && let Ok(mut browser) = browser.try_borrow_mut()
            && !browser.closed
            && let Some(window) = browser.window.upgrade()
            && let Err(error) = visit(&mut browser, &window)
        {
            eprintln!("Manul engine recovery: {error}");
        }
    }
}

fn engine_state(browser: &Browser, pending: bool) -> RecoveryState {
    if pending {
        RecoveryState {
            kind: 2,
            title: "Restarting the page engine".into(),
            body: "The shared WebView2 process stopped. Manul is starting it again and bringing back your tabs.".into(),
            step: 0.45,
            step_label: "Starting engine…".into(),
            ..Default::default()
        }
    } else {
        let meta = ENGINE_RECOVERY.with_borrow(|state| {
            state
                .exits
                .last()
                .map(|(at, event)| {
                    format!(
                        "Last exit · {:#010x} · {at} UTC seconds · WebView2 {}",
                        event.exit_code,
                        browser
                            .engine
                            .runtime_version()
                            .unwrap_or_else(|| "unknown".into())
                    )
                })
                .unwrap_or_default()
        });
        RecoveryState {
            kind: 3,
            title: "The page engine keeps stopping".into(),
            body: "The page engine stopped repeatedly. Your tabs are saved and come back when it starts.".into(),
            meta: meta.into(),
            primary: format!("Restart {} {}", browser.tabs.tabs.len(),
                if browser.tabs.tabs.len() == 1 { "tab" } else { "tabs" }).into(),
            secondary: "Copy details".into(),
            ..Default::default()
        }
    }
}

fn relaunch() -> AppResult {
    std::process::Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .spawn()?;
    slint::quit_event_loop()?;
    Ok(())
}

fn reason(reason: ProcessFailureReason) -> &'static str {
    match reason {
        ProcessFailureReason::Unexpected => "Unexpected exit",
        ProcessFailureReason::Unresponsive => "Unresponsive",
        ProcessFailureReason::Terminated => "Terminated",
        ProcessFailureReason::Crashed => "Crashed",
        ProcessFailureReason::LaunchFailed => "Launch failed",
        ProcessFailureReason::OutOfMemory => "Out of memory",
        ProcessFailureReason::ProfileDeleted => "Profile deleted",
    }
}

fn copy_details(window: &AppWindow, details: &str) -> AppResult {
    let owner = window_hwnd(window.window()).ok_or("Window unavailable")?;
    let text: Vec<_> = details.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(Some(owner))?;
        let result = (|| -> windows::core::Result<()> {
            EmptyClipboard()?;
            let handle = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>())?;
            let address = GlobalLock(handle);
            if address.is_null() {
                let error = windows::core::Error::from_thread();
                let _ = GlobalFree(Some(handle));
                return Err(error);
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), address.cast(), text.len());
            let _ = GlobalUnlock(handle);
            if let Err(error) = SetClipboardData(13, Some(HANDLE(handle.0))) {
                let _ = GlobalFree(Some(handle));
                return Err(error);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renderer(pid: u32, frames: &[u32]) -> ProcessUsage {
        ProcessUsage {
            pid,
            main_frame_ids: frames.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn only_unique_pid_ownership_is_attributable() {
        let pids = renderer_pids(&[renderer(10, &[1, 2, 2, 3]), renderer(20, &[3, 4])]);
        assert_eq!(
            pids,
            HashMap::from([(1, Some(10)), (2, Some(10)), (3, None), (4, Some(20))])
        );
    }

    #[test]
    fn departed_pid_preserves_sharers_and_rejects_live_or_reassigned_frames() {
        let tab = |frame| RendererTab {
            dispatch: Weak::new(),
            id: frame as i32,
            generation: 0,
            frame,
        };
        let previous = RendererSnapshot {
            engine_generation: 1,
            by_pid: HashMap::from([(10, vec![tab(1), tab(2)]), (20, vec![tab(3)])]),
        };
        let current = [renderer(20, &[3])];
        let groups: Vec<_> = departed(&previous, 1, &current).collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(departed(&previous, 2, &current).count(), 0);
        assert_eq!(departed(&previous, 1, &[renderer(20, &[1, 3])]).count(), 0);
    }

    #[test]
    fn third_restart_waits_for_the_oldest_attempt_to_expire() {
        let first = Instant::now();
        let second = first + Duration::from_secs(10);
        assert!(allow_restart(&[first], second));
        assert!(!allow_restart(
            &[first, second],
            first + Duration::from_secs(59)
        ));
        assert!(allow_restart(&[first, second], first + RESTART_WINDOW));
    }
}
