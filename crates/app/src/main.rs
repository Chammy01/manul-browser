// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod hardening;
mod icon;
mod install_mode;
mod instance;
mod launch;
mod persist;
mod profile;
mod shields;
mod tabs;
mod update;
mod vault;
mod vault_core;
mod window_frame;

use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::{Rc, Weak},
    time::Duration,
};

use manul_engine::{Engine, EngineConfig};
use manul_storage::SessionStore;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model};

use browser::{Browser, Shared, WindowKind};

static BENCH_LOW_MEMORY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static BENCH_HYDRATE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// All windows (M4: one normal window plus any private windows; v0.1.5: a
/// launch reopens a Normal window if only private ones are left). Closed
/// windows stay in the list, hidden. The event loop ends when the last window
/// is hidden.
struct App {
    shared: Rc<Shared>,
    windows: RefCell<Vec<AppWindowEntry>>,
    startup_error: RefCell<Option<String>>,
}

struct AppWindowEntry {
    kind: WindowKind,
    // Keeps the Slint window alive; `Browser` only holds a weak handle.
    _window: manul_ui::AppWindow,
    // Polls until winit created the native window, then attaches the browser.
    _attach: slint::Timer,
    browser: Rc<RefCell<Option<Rc<RefCell<Browser>>>>>,
}

impl App {
    fn open_window(self: &Rc<Self>, kind: WindowKind) -> Result<(), Box<dyn std::error::Error>> {
        let window = manul_ui::create_window()?;
        window.set_private_window(kind.is_private());
        window.show()?;

        // winit only creates the native window once the event loop is running,
        // so WebViews (which need the HWND) are attached as soon as it exists.
        let browser = Rc::new(RefCell::new(None));
        let attach = slint::Timer::default();
        attach.start(slint::TimerMode::Repeated, Duration::from_millis(10), {
            let app = Rc::downgrade(self);
            let window = window.as_weak();
            let browser = browser.clone();
            move || {
                let (Some(app), Some(window)) = (app.upgrade(), window.upgrade()) else {
                    return;
                };
                if browser.borrow().is_some() || window.window().with_winit_window(|_| ()).is_none()
                {
                    return;
                }
                icon::apply_to_window(window.window(), kind.is_private());
                match Browser::attach(&window, &app.shared, kind, app.private_opener()) {
                    Ok(attached) => {
                        *browser.borrow_mut() = Some(attached);
                        if !kind.is_private() && BENCH_HYDRATE.get() == Some(&true) {
                            hydrate_session(&window);
                        }
                    }
                    Err(error) if kind.is_private() => {
                        eprintln!("Manul: private window failed: {error}");
                        let _ = window.hide();
                    }
                    Err(error) => {
                        *app.startup_error.borrow_mut() = Some(error.to_string());
                        let _ = slint::quit_event_loop();
                    }
                }
            }
        });
        self.windows.borrow_mut().push(AppWindowEntry {
            kind,
            _window: window,
            _attach: attach,
            browser,
        });
        Ok(())
    }

    /// Open the URLs of a default-browser launch (command line or forwarded).
    /// Retries until the target window's browser has attached (winit creates
    /// the native window only once the event loop runs).
    fn apply_launch(self: &Rc<Self>, launch: launch::Launch, focus: bool) {
        for rejected in &launch.rejected {
            eprintln!("Manul: ignored argument: {rejected}");
        }
        let slots: Vec<_> = self
            .windows
            .borrow()
            .iter()
            .map(|entry| {
                // A window still attaching (or busy) counts as open, never focused.
                let (open, focus_stamp) = entry
                    .browser
                    .borrow()
                    .as_ref()
                    .and_then(|browser| {
                        let browser = browser.try_borrow().ok()?;
                        Some((!browser.is_closed(), browser.focus_stamp()))
                    })
                    .unwrap_or((true, 0));
                launch::WindowSlot {
                    private: entry.kind.is_private(),
                    open,
                    focus_stamp,
                }
            })
            .collect();
        let index = match launch::launch_target(&slots, launch.private) {
            launch::LaunchTarget::Existing(index) => index,
            target => {
                let kind = if target == launch::LaunchTarget::OpenPrivate {
                    WindowKind::Private
                } else {
                    WindowKind::Normal
                };
                if let Err(error) = self.open_window(kind) {
                    eprintln!("Manul: opening a window for the launch failed: {error}");
                    return;
                }
                self.windows.borrow().len() - 1
            }
        };
        self.apply_launch_when_ready(index, launch.urls, focus, 500);
    }

    fn apply_launch_when_ready(
        self: &Rc<Self>,
        index: usize,
        urls: Vec<String>,
        focus: bool,
        tries_left: u32,
    ) {
        let ready = {
            let windows = self.windows.borrow();
            windows.get(index).and_then(|entry| {
                let browser = entry.browser.borrow().clone()?;
                Some((browser, entry._window.as_weak()))
            })
        };
        let Some((browser, window)) = ready else {
            if tries_left > 0 {
                let app = Rc::downgrade(self);
                slint::Timer::single_shot(Duration::from_millis(20), move || {
                    if let Some(app) = app.upgrade() {
                        app.apply_launch_when_ready(index, urls, focus, tries_left - 1);
                    }
                });
            }
            return;
        };
        if !urls.is_empty() {
            browser.borrow_mut().open_launch_urls(&urls);
        }
        if focus
            && let Some(window) = window.upgrade()
            && let Some(hwnd) = browser::window_hwnd(window.window())
        {
            instance::focus_window(hwnd);
        }
    }

    fn private_opener(self: &Rc<Self>) -> Rc<dyn Fn()> {
        let app: Weak<Self> = Rc::downgrade(self);
        Rc::new(move || {
            if let Some(app) = app.upgrade()
                && let Err(error) = app.open_window(WindowKind::Private)
            {
                eprintln!("Manul: private window failed: {error}");
            }
        })
    }
}

thread_local! {
    /// UI-thread handle for closures queued by the pipe listener thread.
    static APP: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // First statement: before any other DLL can be loaded by bare name.
    if let Err(error) = hardening::restrict_dll_search() {
        eprintln!("Manul: could not restrict the DLL search path: {error}");
    }
    BENCH_LOW_MEMORY.get_or_init(|| std::env::var("MANUL_BENCH_LOW_MEMORY").as_deref() != Ok("0"));
    BENCH_HYDRATE.get_or_init(|| std::env::var("MANUL_BENCH_HYDRATE").as_deref() == Ok("1"));
    icon::set_process_app_id();
    let local_app_data = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unset"))?,
    );
    let launch = launch::parse_args(&std::env::args_os().skip(1).collect::<Vec<_>>());
    // Single-instance guard: must precede `profile::resolve`, which renames the
    // legacy Velin profile. (Directory name matches `profile`'s; not touched here.)
    let names = instance::InstanceNames::for_profile(&local_app_data.join("Manul"));
    let _primary = match instance::acquire(&names) {
        Ok(instance::Instance::Primary(lock)) => lock,
        Ok(instance::Instance::Secondary) => {
            match instance::forward(&names, &launch, instance::Timeouts::default()) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("Manul: could not reach the running instance: {error}");
                    show_startup_error("Manul is already running but is not responding.");
                    std::process::exit(1);
                }
            }
        }
        Err(error) => {
            eprintln!("Manul: single-instance check failed: {error}");
            show_startup_error(&format!("Manul could not start: {error}"));
            std::process::exit(1);
        }
    };
    // Leftovers of an earlier update (a `.part`, or the installer that just
    // relaunched us, which stays until it exits). Off the UI thread.
    let _ = std::thread::Builder::new()
        .name("manul-update-clean".into())
        .spawn(update::clean_download_dir);
    let data_dir = match profile::resolve(&local_app_data) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("Manul: {error}");
            show_startup_error(&error.to_string());
            std::process::exit(1);
        }
    };
    let engine = Engine::new(EngineConfig {
        data_dir: data_dir.join("webview"),
    })?;
    let store = SessionStore::open(&data_dir.join("manul.db"))?;
    // M6: drop per-domain block counts past the retention window.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    store.prune_blocked_domains(now)?;
    store.prune_favicons()?;
    let shields = manul_shields::ShieldsConfig {
        data_dir: data_dir.join("shields"),
    };
    let app = Rc::new(App {
        shared: Shared::new(
            engine,
            store,
            shields,
            vault::windows_vault(names.hello_key()),
        )?,
        windows: RefCell::default(),
        startup_error: RefCell::default(),
    });
    APP.with(|slot| *slot.borrow_mut() = Rc::downgrade(&app));
    let _listener = match instance::start_listener(&names, |launch| {
        // Listener thread: hand the parsed launch to the UI thread, nothing else.
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = APP.with(|slot| slot.borrow().upgrade()) {
                app.apply_launch(launch, true);
            }
        });
    }) {
        Ok(listener) => Some(listener),
        Err(error) => {
            eprintln!("Manul: could not start launch forwarding: {error}");
            None
        }
    };
    app.open_window(WindowKind::Normal)?;
    if !launch.urls.is_empty() || launch.private || !launch.rejected.is_empty() {
        app.apply_launch(launch, false);
    }
    slint::run_event_loop()?;
    // v0.1.9 H2 (D7): the last window is closed, so the vault locks (zeroizes).
    app.shared.vault.lock();

    // Drop every browser (and its WebViews) before the shared engine. Windows
    // still open (e.g. menu Exit from another window) save their session first.
    let windows = std::mem::take(&mut *app.windows.borrow_mut());
    for entry in &windows {
        if let Some(browser) = entry.browser.borrow().as_ref()
            && let Err(error) = browser.borrow_mut().save_on_exit()
        {
            eprintln!("Manul: {error}");
        }
    }
    for entry in &windows {
        entry.browser.borrow_mut().take();
    }
    drop(windows);
    let startup_error = app.startup_error.take();
    // v0.1.6: a verified update waits for this point, so the session is saved
    // and the engine is closed before the installer starts. Release the
    // single-instance lock first so the relaunched Manul becomes primary.
    if let Some(installer) = update::take_pending_installer() {
        drop(app);
        drop(_listener);
        drop(_primary);
        if let Err(error) = update::spawn_installer(&installer) {
            eprintln!("Manul update: {error}");
            show_startup_error(&format!(
                "The Manul update could not be started ({error}). Start Manul again to keep using this version."
            ));
        }
        return Ok(());
    }
    if let Some(error) = startup_error {
        return Err(error.into());
    }
    Ok(())
}

fn hydrate_session(window: &manul_ui::AppWindow) {
    let tabs: Vec<_> = window.get_tabs().iter().map(|tab| tab.id).collect();
    if let Some(&first) = tabs.first() {
        for (index, id) in tabs.iter().copied().chain([first]).enumerate() {
            let window = window.as_weak();
            slint::Timer::single_shot(Duration::from_millis(index as u64 * 1500), move || {
                if let Some(window) = window.upgrade() {
                    window.invoke_select_tab(id);
                }
            });
        }
    }
}

/// Release builds have no console, so profile errors also get a dialog.
fn show_startup_error(message: &str) {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::HSTRING,
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from("Manul"),
            MB_OK | MB_ICONERROR,
        );
    }
}
