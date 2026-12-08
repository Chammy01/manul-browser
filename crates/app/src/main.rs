// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod icon;
mod persist;
mod profile;
mod shields;
mod tabs;
mod vault;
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

/// All windows (M4: one normal window plus any private windows). The event
/// loop ends when the last window is hidden.
struct App {
    shared: Rc<Shared>,
    windows: RefCell<Vec<AppWindowEntry>>,
    startup_error: RefCell<Option<String>>,
}

struct AppWindowEntry {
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
            _window: window,
            _attach: attach,
            browser,
        });
        Ok(())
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    BENCH_LOW_MEMORY.get_or_init(|| std::env::var("MANUL_BENCH_LOW_MEMORY").as_deref() != Ok("0"));
    BENCH_HYDRATE.get_or_init(|| std::env::var("MANUL_BENCH_HYDRATE").as_deref() == Ok("1"));
    icon::set_process_app_id();
    let local_app_data = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unset"))?,
    );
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
        shared: Shared::new(engine, store, shields, vault::windows_vault())?,
        windows: RefCell::default(),
        startup_error: RefCell::default(),
    });
    app.open_window(WindowKind::Normal)?;
    slint::run_event_loop()?;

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
    if let Some(error) = app.startup_error.take() {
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
