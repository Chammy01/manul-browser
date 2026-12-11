//! Manul web engine: WebView2 tabs (via `wry`) hosted as child views of the
//! Slint window.
//!
//! CONTRACT: the public types and method signatures below are frozen.
//! M2 adds `ContentHooks` (Shields) and the `interception` / `cosmetic`
//! modules; their `register` signatures are frozen too.
//! M3 adds internal `manul://` pages + IPC (`internal.rs`) and per-site zoom,
//! force-dark, permissions and downloads (`site.rs`). The TabView methods those
//! modules implement are declared (frozen) in their own files.
//! M4 adds per-tab profiles (`TabProfile`: containers = named WebView2
//! profiles, private = InPrivate), per-tab `ContentHooks`, fingerprint
//! randomization (`fingerprint.rs`) and cookie/site-data maintenance
//! (`cookies.rs`, which may add its own `impl Engine` block).
//! M5 adds password autofill (`autofill.rs`, W1), user scripts/styles
//! (`userscripts.rs`, W2) and picture-in-picture (`pip.rs`, W2).
//! M6 adds process memory sampling (`memory.rs`, W1), runtime info
//! (`about.rs`, W2), the new tab page (`display_url` hides it) and a
//! configurable search template for `resolve_input`.
//! M8 adds find in page (`find.rs`, W1), the Element Zapper (`zapper.rs`,
//! W2), per-tab memory (`Engine::page_memory` in `memory.rs`, W2), download
//! pause/resume (`site.rs`, W2), process-failure / audio / load-stage events
//! and a restartable shared environment (`Engine::restart`, W1).

mod about;
mod autofill;
mod cookies;
mod cosmetic;
mod docscript;
mod find;
mod fingerprint;
mod icons;
mod interception;
mod internal;
mod memory;
mod pip;
mod reader;
mod site;
pub mod theme;
mod userscripts;
mod zapper;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use internal::ClearData;
pub use memory::{MemorySnapshot, ProcessUsage};
pub use reader::{
    MAX_READER_HTML_BYTES, ReaderCapture, can_use_reader, is_reader_url, reader_source_url,
    reader_url_for,
};
pub use userscripts::parse_user_script;
pub use zapper::ZAP_MESSAGE_PREFIX;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use raw_window_handle::HasWindowHandle;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContentLoadingEventHandler, DOMContentLoadedEventHandler,
    FaviconChangedEventHandler, GetFaviconCompletedHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler, IsMutedChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, COREWEBVIEW2_KEY_EVENT_KIND,
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
        COREWEBVIEW2_PROCESS_FAILED_REASON, COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
        COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED,
        COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE, ICoreWebView2, ICoreWebView2_2,
        ICoreWebView2_3, ICoreWebView2_8, ICoreWebView2_15, ICoreWebView2_19, ICoreWebView2_20,
        ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2ProcessFailedEventArgs,
        ICoreWebView2ProcessFailedEventArgs2,
    },
    NavigationCompletedEventHandler, NavigationStartingEventHandler, ProcessFailedEventHandler,
    SourceChangedEventHandler, TrySuspendCompletedHandler, take_pwstr,
};
use windows::{
    Win32::System::Com::IStream,
    Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VIRTUAL_KEY, VK_0, VK_1, VK_9, VK_ADD, VK_CONTROL, VK_D, VK_F, VK_F3, VK_F5,
        VK_H, VK_J, VK_K, VK_L, VK_LEFT, VK_MENU, VK_N, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD9, VK_O,
        VK_OEM_MINUS, VK_OEM_PLUS, VK_P, VK_R, VK_RIGHT, VK_SHIFT, VK_SUBTRACT, VK_T, VK_TAB, VK_W,
        VK_Z,
    },
    core::{BOOL, Interface, PWSTR},
};
use wry::{WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

/// Accelerator names delivered by WebView2 when the page has keyboard focus.
pub mod accelerator {
    pub const FIND_CLOSE: &str = "Escape";
    pub const NEW_TAB: &str = "Ctrl+T";
    pub const CLOSE_TAB: &str = "Ctrl+W";
    pub const FOCUS_ADDRESS: &str = "Ctrl+L";
    pub const NEXT_TAB: &str = "Ctrl+Tab";
    pub const PREVIOUS_TAB: &str = "Ctrl+Shift+Tab";
    pub const REOPEN_TAB: &str = "Ctrl+Shift+T";
    pub const RELOAD: &str = "Ctrl+R";
    pub const RELOAD_F5: &str = "F5";
    pub const BACK: &str = "Alt+Left";
    pub const FORWARD: &str = "Alt+Right";
    // M3
    pub const COMMAND_PALETTE: &str = "Ctrl+K";
    pub const BOOKMARK_PAGE: &str = "Ctrl+D";
    pub const HISTORY: &str = "Ctrl+H";
    pub const DOWNLOADS: &str = "Ctrl+J";
    pub const BOOKMARKS: &str = "Ctrl+Shift+O";
    pub const ZOOM_IN: &str = "Ctrl+Plus";
    pub const ZOOM_OUT: &str = "Ctrl+Minus";
    pub const ZOOM_RESET: &str = "Ctrl+0";
    // M4
    pub const NEW_PRIVATE_WINDOW: &str = "Ctrl+Shift+N";
    // M5
    pub const FILL_PASSWORD: &str = "Ctrl+Shift+L";
    pub const PIP: &str = "Ctrl+Shift+P";
    // M8
    pub const FIND: &str = "Ctrl+F";
    pub const FIND_NEXT: &str = "F3";
    pub const FIND_PREVIOUS: &str = "Shift+F3";
    /// Ctrl+1..Ctrl+8 select a tab by position; Ctrl+9 selects the last tab.
    pub const SELECT_TAB: [&str; 8] = [
        "Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+4", "Ctrl+5", "Ctrl+6", "Ctrl+7", "Ctrl+8",
    ];
    pub const LAST_TAB: &str = "Ctrl+9";
    /// Element Zapper (Ctrl+Shift+Z stays the page's Redo).
    pub const ZAPPER: &str = "Alt+Shift+Z";
    // v0.2.0 Reader view (Ctrl+R stays Reload).
    pub const READER: &str = "Ctrl+Alt+R";
}

/// M4: which cookie/storage jar a tab lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabProfile {
    /// `None` = default container (the existing default WebView2 profile).
    pub container: Option<u32>,
    /// InPrivate: one shared ephemeral jar, discarded when the last private
    /// WebView closes. Containers are ignored for private tabs.
    pub private: bool,
}

impl TabProfile {
    /// WebView2 profile name (`c<id>`), `None` for the default profile.
    pub fn profile_name(&self) -> Option<String> {
        match (self.private, self.container) {
            (false, Some(id)) => Some(format!("c{id}")),
            _ => None,
        }
    }
}

/// v0.1.9: SmartScreen on (default). Set once at startup, before the shared
/// WebView2 environment exists; every WebView must use the same arguments.
static SMARTSCREEN: AtomicBool = AtomicBool::new(true);

pub fn set_smartscreen(on: bool) {
    SMARTSCREEN.store(on, Ordering::Relaxed);
}

/// Extra WebView2 browser arguments. Setting them replaces wry's defaults, so
/// those are repeated here. DoH flags are deliberately absent: the M4 gate
/// showed WebView2 158 ignores `DnsOverHttps` feature/field-trial flags.
pub fn browser_arguments() -> String {
    let features = if SMARTSCREEN.load(Ordering::Relaxed) {
        "--disable-features=msWebOOUI,msPdfOOUI"
    } else {
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"
    };
    [
        features,
        "--autoplay-policy=no-user-gesture-required",
        // Do not expose local/private IPs through WebRTC (Brave's default).
        "--force-webrtc-ip-handling-policy=default_public_interface_only",
    ]
    .join(" ")
}

/// Scheme users type / see for internal pages (`manul://history`).
pub const INTERNAL_SCHEME: &str = "manul://";
/// Origin WebView2 actually loads internal pages from (wry custom protocol
/// `manul` with `with_https_scheme(true)`). IPC is accepted only from here.
pub const INTERNAL_ORIGIN: &str = "https://manul.localhost";

/// Real URL for an internal page name (`"history"` -> `https://manul.localhost/history`).
pub fn internal_url(page: &str) -> String {
    format!("{INTERNAL_ORIGIN}/{page}")
}

/// Whether `url` is an internal page (by its real origin).
pub fn is_internal_url(url: &str) -> bool {
    url.get(..INTERNAL_ORIGIN.len())
        .is_some_and(|origin| origin.eq_ignore_ascii_case(INTERNAL_ORIGIN))
        && matches!(
            url.as_bytes().get(INTERNAL_ORIGIN.len()),
            None | Some(b'/' | b'?' | b'#')
        )
}

/// M6: the new tab page (normal windows).
pub fn is_new_tab_url(url: &str) -> bool {
    is_internal_url(url)
        && url[INTERNAL_ORIGIN.len()..]
            .split(['?', '#'])
            .next()
            .is_some_and(|path| path == "/newtab")
}

/// Address-bar form of a URL: internal pages show as `manul://page`; the new
/// tab page shows as an empty address bar (M6).
pub fn display_url(url: &str) -> String {
    if is_new_tab_url(url) {
        String::new()
    } else if is_internal_url(url) {
        let rest = url[INTERNAL_ORIGIN.len()..].trim_start_matches('/');
        format!("{INTERNAL_SCHEME}{rest}")
    } else {
        url.to_owned()
    }
}

fn engine_error(error: impl std::fmt::Display) -> EngineError {
    EngineError(error.to_string())
}

impl From<Bounds> for wry::Rect {
    fn from(bounds: Bounds) -> Self {
        Self {
            position: wry::dpi::PhysicalPosition::new(bounds.x, bounds.y).into(),
            size: wry::dpi::PhysicalSize::new(bounds.width, bounds.height).into(),
        }
    }
}

#[derive(Debug)]
pub struct EngineError(pub String);

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EngineError {}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Rectangle in *physical* pixels relative to the parent window's client area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// v0.2.2 CONTRACT: what a signup / change-password form tells Manul so a
/// suitable password can be generated. Validated numbers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SignupConstraints {
    /// Visible, empty-or-ours new-password fields on the form (1..=4).
    pub fields: u8,
    /// Largest `minlength` among those fields, if any.
    pub min_length: Option<u32>,
    /// Smallest `maxlength` among those fields, if any.
    pub max_length: Option<u32>,
}

/// v0.2.2 CONTRACT: outcome of a `TabView::fill_new_password` attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignupFillStatus {
    /// Every targeted field accepted the value (`checkValidity()` passed).
    Filled,
    /// A field's `pattern`/length rules rejected the value. The app may call
    /// `fill_new_password` once more (the page script replaces only the
    /// fields it filled itself) before telling the user.
    Invalid,
    /// No fillable new-password field (all non-empty, hidden, or gone).
    NoField,
}

/// Events a tab reports back. Delivered on the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum TabEvent {
    TitleChanged(String),
    UrlChanged(String),
    LoadingChanged(bool),
    HistoryChanged {
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// Page asked to open a new window/tab (target=_blank, window.open).
    NewWindowRequested(String),
    /// Keyboard shortcut pressed while the web content had focus
    /// (e.g. "Ctrl+T", "Ctrl+W", "Ctrl+L", "Ctrl+Tab", "Ctrl+Shift+T", "F5").
    Accelerator(String),
    /// A subresource request was blocked by Shields (payload: request URL).
    RequestBlocked(String),
    /// A top-level navigation was upgraded from http to https (payload: original URL).
    HttpsUpgraded(String),
    /// Tracking parameters were stripped from a top-level navigation (payload: original URL).
    TrackingParamsStripped(String),
    // ---- M3 ----
    /// Zoom factor changed (Ctrl+wheel or `TabView::set_zoom`).
    ZoomChanged(f64),
    /// A site asked for a permission and `ContentHooks::permission` returned
    /// `None` (ask). Answer with `TabView::respond_permission(request, ..)`.
    PermissionRequested {
        request: u64,
        /// Origin of the requesting frame, e.g. `https://meet.example`.
        origin: String,
        kind: PermissionKind,
    },
    Download(DownloadEvent),
    /// JSON message posted by an internal `manul://` page (origin already verified).
    IpcMessage(String),
    // ---- M5 ----
    /// The top frame has a login form (origin from WebView2, `scheme://host[:port]`).
    LoginFormSeen {
        origin: String,
    },
    /// A login was submitted in the top frame (never emitted by private tabs).
    LoginSubmitted {
        origin: String,
        username: String,
        password: SecretString,
    },
    /// v0.2.2 CONTRACT (signup suggestions): the top frame has a signup or
    /// change-password form with new-password fields (origin as for
    /// `LoginFormSeen`). Never carries page text, only validated numbers.
    SignupFormSeen {
        origin: String,
        constraints: SignupConstraints,
    },
    /// v0.2.2 CONTRACT: result of the latest `TabView::fill_new_password`.
    SignupFillResult {
        origin: String,
        status: SignupFillStatus,
    },
    /// The page's video state changed.
    MediaChanged {
        has_video: bool,
        in_pip: bool,
    },
    // ---- M7 ----
    /// The page's favicon changed: PNG bytes from WebView2's `GetFavicon`
    /// (site-controlled; the app decodes with limits and re-encodes). Not
    /// emitted for internal pages or when the page has no favicon.
    Favicon(Vec<u8>),
    // ---- M8 ----
    /// Find in page results (`TabView::find_*`). `active` is 0-based, -1 = none.
    FindResult {
        active: i32,
        count: i32,
    },
    /// Audio state changed (`IsDocumentPlayingAudio` / `IsMuted`).
    Audio {
        playing: bool,
        muted: bool,
    },
    /// A WebView2 process failed (renderer crash or hang, browser exit, ...).
    ProcessFailed(ProcessFailure),
    /// Main-frame navigation milestone (drives the load bar).
    LoadStage(LoadStage),
    /// The armed Element Zapper picker returned a selector. Untrusted: the
    /// engine checked only the prefix and nonce; the app validates the rest.
    ZapPicked {
        nonce: String,
        selector: String,
        /// Top-level URL that posted the message.
        source: String,
    },
}

/// M8: main-frame navigation milestones, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStage {
    /// NavigationStarting.
    Started,
    /// ContentLoading.
    ContentLoading,
    /// DOMContentLoaded.
    DomReady,
    /// NavigationCompleted (success or failure).
    Completed,
}

/// M8: which WebView2 process failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessFailureKind {
    /// The tab's main-frame renderer exited; the WebView can `reload`.
    RendererExited,
    /// The main-frame renderer stopped responding.
    RendererUnresponsive,
    /// An iframe's renderer exited (the main frame lives on).
    FrameRendererExited,
    /// The shared browser process exited: every WebView is dead.
    BrowserExited,
    /// The GPU process exited (Chromium restarts it itself).
    GpuExited,
    Other,
}

/// M8: why it failed (`COREWEBVIEW2_PROCESS_FAILED_REASON`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessFailureReason {
    Unexpected,
    Unresponsive,
    Terminated,
    Crashed,
    LaunchFailed,
    OutOfMemory,
    ProfileDeleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessFailure {
    pub kind: ProcessFailureKind,
    pub reason: ProcessFailureReason,
    /// Process exit code (0 when not applicable, e.g. unresponsive).
    pub exit_code: i32,
}

/// M8: in-session control of a running download (`TabView::control_download`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadControl {
    Pause,
    Resume,
}

/// M7: WebView2 memory usage target for a tab (`ICoreWebView2_19`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryLevel {
    /// Foreground tab.
    Normal,
    /// Background tab: WebView2 may trim the renderer's working set.
    Low,
}

/// M5: a password in memory. Zeroized on drop; `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretString(zeroize::Zeroizing<String>);

impl SecretString {
    pub fn new(value: String) -> Self {
        Self(zeroize::Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

/// M5: user script kind (storage `ScriptKind` maps 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserScriptKind {
    #[default]
    Js,
    Css,
}

/// M5: an enabled user script as handed to the engine (metadata is parsed
/// from `source` by `parse_user_script`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScript {
    pub id: i64,
    pub kind: UserScriptKind,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunAt {
    DocumentStart,
    DocumentEnd,
    #[default]
    DocumentIdle,
}

/// M5: parsed `==UserScript==` / `==UserStyle==` metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserScriptMeta {
    pub name: String,
    /// `@match` patterns (Chrome match-pattern syntax).
    pub matches: Vec<String>,
    /// `@include` globs (`*` wildcard only).
    pub includes: Vec<String>,
    /// `@exclude-match` / `@exclude` patterns.
    pub excludes: Vec<String>,
    pub run_at: RunAt,
}

/// M5: a metadata error, with its 1-based source line (0 = whole script).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScriptError {
    pub line: usize,
    pub message: String,
}

/// Site permission kinds Manul manages. `as_str` is the storage key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionKind {
    Camera,
    Microphone,
    Geolocation,
    Notifications,
    ClipboardRead,
    MultipleDownloads,
    Other,
}

impl PermissionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Geolocation => "geolocation",
            Self::Notifications => "notifications",
            Self::ClipboardRead => "clipboard-read",
            Self::MultipleDownloads => "multiple-downloads",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Camera => "Use your camera",
            Self::Microphone => "Use your microphone",
            Self::Geolocation => "Know your location",
            Self::Notifications => "Show notifications",
            Self::ClipboardRead => "See text and images copied to the clipboard",
            Self::MultipleDownloads => "Download multiple files",
            Self::Other => "Use a device feature",
        }
    }
}

/// Download lifecycle. `download` ids are unique per process.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadEvent {
    Started {
        download: u64,
        url: String,
        path: PathBuf,
        mime: String,
        total_bytes: Option<u64>,
    },
    Progress {
        download: u64,
        received_bytes: u64,
        total_bytes: Option<u64>,
    },
    Finished {
        download: u64,
        outcome: DownloadOutcome,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadOutcome {
    Completed,
    Interrupted,
    Cancelled,
}

/// A network request seen by WebView2's WebResourceRequested filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestInfo {
    /// Absolute URL being requested.
    pub url: String,
    /// URL of the top-level page that issued the request.
    pub source_url: String,
    /// adblock-rust request type: "document", "subdocument", "stylesheet",
    /// "script", "image", "font", "media", "xmlhttprequest", "fetch",
    /// "websocket", "ping", "other".
    pub resource_type: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestVerdict {
    Allow,
    Block,
    /// Serve this URL instead (e.g. adblock `$redirect` resource as a data: URL).
    Redirect(String),
}

/// Result of `ContentHooks::rewrite_navigation`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NavigationRewrite {
    /// Navigate here instead, or `None` to keep the original URL.
    pub url: Option<String>,
    pub https_upgraded: bool,
    pub params_stripped: bool,
}

/// Cosmetic filtering data for a page, computed by Shields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CosmeticPage {
    /// CSS to inject at document start (typically `sel1, sel2 { display: none !important }`).
    pub css: String,
    /// Scriptlet JS to run at document start (adblock `+js(...)`), if any.
    pub script: Option<String>,
    /// `$generichide`: when true, do not run generic class/id hiding.
    pub generichide: bool,
}

pub type CheckRequestFn = Rc<dyn Fn(&RequestInfo) -> RequestVerdict>;
pub type RewriteNavigationFn = Rc<dyn Fn(&str, bool) -> NavigationRewrite>;
pub type CosmeticPageFn = Rc<dyn Fn(&str) -> CosmeticPage>;
/// Script (Shields scriptlets) to run at document start for a top-level URL.
pub type DocumentScriptFn = Rc<dyn Fn(&str) -> Option<String>>;
pub type CosmeticNodesFn = Rc<dyn Fn(&str, &[String], &[String]) -> String>;
pub type PermissionFn = Rc<dyn Fn(&str, PermissionKind) -> Option<bool>>;
pub type ForceDarkFn = Rc<dyn Fn(&str) -> bool>;
pub type FingerprintFn = Rc<dyn Fn() -> FingerprintConfig>;
pub type UserScriptsFn = Rc<dyn Fn() -> Vec<UserScript>>;
pub type DownloadTargetFn = Rc<dyn Fn(&std::path::Path) -> DownloadTarget>;

/// M6: where a starting download goes (`ContentHooks::download_target`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadTarget {
    /// Keep WebView2's suggested path.
    Default,
    /// Save to this full file path instead.
    Path(PathBuf),
    /// Cancel the download (e.g. the save dialog was dismissed).
    Cancel,
}

/// M4: fingerprint randomization settings, read when a tab registers its
/// script and on `TabView::refresh_fingerprint`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FingerprintConfig {
    pub enabled: bool,
    /// Top-level hosts with protection off (baked into the injected script).
    pub exempt_hosts: Vec<String>,
}

/// Shields callbacks the engine consults for every tab. All run on the UI thread.
/// The defaults allow everything and inject nothing.
#[derive(Clone)]
pub struct ContentHooks {
    /// Decide on a subresource request.
    pub check_request: CheckRequestFn,
    /// Rewrite a top-level navigation (HTTPS upgrade, tracking-param stripping).
    /// The bool is `false` when HTTPS upgrade must be skipped (the upgraded
    /// https load already failed for this host this session).
    pub rewrite_navigation: RewriteNavigationFn,
    /// Page-level cosmetic data for a URL.
    pub cosmetic_page: CosmeticPageFn,
    /// Generic hiding: (page url, class names, ids) seen in the DOM -> CSS to inject.
    pub cosmetic_nodes: CosmeticNodesFn,
    /// Scriptlet JS registered before the page's own scripts run (YouTube ad
    /// data must be intercepted before the initial player response is read).
    pub document_script: DocumentScriptFn,
    /// M3: remembered decision for (origin, kind): `Some(allow)`, or `None` to
    /// ask the user (engine defers and emits `TabEvent::PermissionRequested`).
    pub permission: PermissionFn,
    /// M3: whether a top-level URL gets the injected force-dark stylesheet.
    pub force_dark: ForceDarkFn,
    /// M4: fingerprint randomization config.
    pub fingerprint: FingerprintFn,
    /// M5: enabled user scripts/styles (read at tab creation and on
    /// `TabView::refresh_user_scripts`).
    pub user_scripts: UserScriptsFn,
    /// M6: called with WebView2's suggested file path when a download starts
    /// (download folder / "ask where to save" settings). Runs on the UI
    /// thread inside `DownloadStarting`, so it may show a modal save dialog.
    pub download_target: DownloadTargetFn,
}

impl Default for ContentHooks {
    fn default() -> Self {
        Self {
            check_request: Rc::new(|_| RequestVerdict::Allow),
            rewrite_navigation: Rc::new(|_, _| NavigationRewrite::default()),
            cosmetic_page: Rc::new(|_| CosmeticPage::default()),
            cosmetic_nodes: Rc::new(|_, _, _| String::new()),
            document_script: Rc::new(|_| None),
            permission: Rc::new(|_, _| None),
            force_dark: Rc::new(|_| false),
            fingerprint: Rc::new(FingerprintConfig::default),
            user_scripts: Rc::new(Vec::new),
            download_target: Rc::new(|_| DownloadTarget::Default),
        }
    }
}

pub struct EngineConfig {
    /// WebView2 user-data folder (profile).
    pub data_dir: PathBuf,
}

/// Shared WebView2 environment — exactly one per process so all tabs share a
/// single browser process (memory goal). Containers and private tabs are
/// profiles inside this one environment.
pub struct Engine {
    context: RefCell<WebContext>,
    /// M8: resettable so `restart` can replace a dead environment.
    environment: RefCell<Option<ICoreWebView2Environment>>,
    /// M8: bumped by every successful `restart`.
    generation: Cell<u64>,
    data_dir: PathBuf,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir).map_err(engine_error)?;
        Ok(Self {
            context: RefCell::new(WebContext::new(Some(config.data_dir.clone()))),
            environment: RefCell::new(None),
            generation: Cell::new(0),
            data_dir: config.data_dir,
        })
    }

    /// The shared environment, once the first WebView created it.
    fn shared_environment(&self) -> Option<ICoreWebView2Environment> {
        self.environment.borrow().clone()
    }

    /// Keep the first WebView's environment for every later WebView.
    fn remember_environment(&self, view: &WebView) {
        let mut environment = self.environment.borrow_mut();
        if environment.is_none() {
            *environment = Some(view.environment());
        }
    }

    /// M8: engine generation; a `BrowserExited` failure belongs to the
    /// generation that was current when it was reported.
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// M8 (W1): replace the dead shared environment after the browser process
    /// exited. Every `TabView` of the old generation must be dropped first.
    /// On success the next `create_tab` starts a new browser process.
    pub fn restart(&self) -> Result<()> {
        let mut context = self.context.try_borrow_mut().map_err(engine_error)?;
        let mut environment = self.environment.try_borrow_mut().map_err(engine_error)?;
        *environment = None;
        *context = WebContext::new(Some(self.data_dir.clone()));
        self.generation.set(self.generation.get().wrapping_add(1));
        Ok(())
    }

    /// Bytes used by the WebView2 HTTP cache on disk (History "Clear browsing data").
    pub fn cache_size(&self) -> u64 {
        internal::cache_size(&self.data_dir)
    }

    /// Create a tab as a child view of `parent`, initially navigated to `url`.
    /// M4: `profile` picks the cookie jar; `hooks` are this window's Shields /
    /// site / privacy callbacks (private windows keep their own state).
    pub fn create_tab(
        &self,
        parent: &impl HasWindowHandle,
        url: &str,
        bounds: Bounds,
        profile: TabProfile,
        hooks: Rc<ContentHooks>,
        on_event: Box<dyn Fn(TabEvent) + 'static>,
    ) -> Result<TabView> {
        let on_event: Rc<dyn Fn(TabEvent)> = on_event.into();
        let mut context = self.context.try_borrow_mut().map_err(engine_error)?;
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_bounds(bounds.into())
            .with_background_color(theme::background())
            .with_devtools(cfg!(debug_assertions))
            .with_focused(false)
            .with_additional_browser_args(browser_arguments())
            .with_incognito(profile.private)
            .with_document_title_changed_handler({
                let emit = on_event.clone();
                move |title| emit(TabEvent::TitleChanged(title))
            })
            .with_new_window_req_handler({
                let emit = on_event.clone();
                move |url, _| {
                    emit(TabEvent::NewWindowRequested(url));
                    wry::NewWindowResponse::Deny
                }
            });
        if let Some(name) = profile.profile_name() {
            builder = builder.with_profile_name(name);
        }
        let reader_images_allowed = Arc::new(AtomicBool::new(false));
        builder = internal::configure(builder, on_event.clone(), reader_images_allowed.clone());
        // On Windows a wry context supplies the profile path. Explicitly reuse
        // the first controller's environment for subsequent tabs.
        if let Some(environment) = self.shared_environment() {
            builder = builder.with_environment(environment);
        }
        let view = builder.build_as_child(parent).map_err(engine_error)?;
        self.remember_environment(&view);
        let controller = view.controller();
        // The controller and its WebView are used exclusively on the UI thread.
        let core = unsafe { controller.CoreWebView2() }.map_err(engine_error)?;
        let environment = view.environment();
        // Shields: network blocking / HTTPS upgrade / param stripping, then cosmetics.
        let doc_scripts = Rc::new(docscript::DocScripts::default());
        interception::register(
            &core,
            &environment,
            hooks.clone(),
            on_event.clone(),
            doc_scripts.clone(),
        )
        .map_err(engine_error)?;
        docscript::register(&core, &doc_scripts).map_err(engine_error)?;
        cosmetic::register(&core, hooks.clone(), on_event.clone(), doc_scripts)
            .map_err(engine_error)?;
        // Before the first navigation so page scripts never see real values.
        let fingerprint =
            fingerprint::register(&core, profile, hooks.clone()).map_err(engine_error)?;
        // M5: autofill, user scripts and media detection, also before the
        // first navigation.
        let autofill =
            autofill::register(&core, profile, on_event.clone()).map_err(engine_error)?;
        let user_scripts = userscripts::register(&core, hooks.clone()).map_err(engine_error)?;
        pip::register(&core, on_event.clone()).map_err(engine_error)?;
        let find = find::register(&core, on_event.clone()).map_err(engine_error)?;
        let zapper = zapper::register(&core, on_event.clone()).map_err(engine_error)?;
        let internal = internal::register(&core, on_event.clone(), reader_images_allowed)
            .map_err(engine_error)?;
        let site = site::register(&controller, &core, &environment, hooks, on_event.clone())
            .map_err(engine_error)?;
        register_events(&controller, &core, on_event, find.1.clone()).map_err(engine_error)?;
        let tab = TabView {
            view,
            core,
            internal,
            site,
            fingerprint,
            profile,
            autofill,
            user_scripts,
            find,
            zapper,
        };
        tab.navigate(url)?;
        Ok(tab)
    }
}

fn register_events(
    controller: &ICoreWebView2Controller,
    core: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
    find_escape: Rc<Cell<bool>>,
) -> windows::core::Result<()> {
    let mut token = 0;
    let current_navigation = Rc::new(Cell::new(None));
    let favicon_revision = Rc::new(Cell::new(0_u64));
    // WebView2 owns the callbacks for the lifetime of the controller. Use the
    // event sender instead of capturing a controller or WebView in its callbacks.
    unsafe {
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new({
                let emit = emit.clone();
                let current_navigation = current_navigation.clone();
                let favicon_revision = favicon_revision.clone();
                move |_, args| {
                    if let Some(args) = args {
                        let mut id = 0;
                        let mut url = PWSTR::null();
                        args.NavigationId(&mut id)?;
                        args.Uri(&mut url)?;
                        let url = take_pwstr(url);
                        favicon_revision.set(favicon_revision.get().wrapping_add(1));
                        current_navigation.set(Some(id));
                        emit(TabEvent::LoadingChanged(true));
                        emit(TabEvent::UrlChanged(url));
                        emit(TabEvent::LoadStage(LoadStage::Started));
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new({
                let emit = emit.clone();
                let current_navigation = current_navigation.clone();
                move |_, args| {
                    if let Some(args) = args {
                        let mut id = 0;
                        args.NavigationId(&mut id)?;
                        if current_navigation.get() == Some(id) {
                            emit(TabEvent::LoadStage(LoadStage::ContentLoading));
                        }
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        if let Ok(core2) = core.cast::<ICoreWebView2_2>() {
            core2.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new({
                    let emit = emit.clone();
                    let current_navigation = current_navigation.clone();
                    move |_, args| {
                        if let Some(args) = args {
                            let mut id = 0;
                            args.NavigationId(&mut id)?;
                            if current_navigation.get() == Some(id) {
                                emit(TabEvent::LoadStage(LoadStage::DomReady));
                            }
                        }
                        Ok(())
                    }
                })),
                &mut token,
            )?;
        }
        core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new({
                let emit = emit.clone();
                move |sender, args| {
                    if let (Some(sender), Some(args)) = (sender, args) {
                        let mut id = 0;
                        args.NavigationId(&mut id)?;
                        if current_navigation.get() == Some(id) {
                            current_navigation.set(None);
                            emit(TabEvent::LoadingChanged(false));
                            emit(TabEvent::LoadStage(LoadStage::Completed));
                            emit_source(&sender, &*emit)?;
                        }
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new({
                let emit = emit.clone();
                move |sender, _| {
                    if let Some(sender) = sender {
                        emit_source(&sender, &*emit)?;
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new({
                let emit = emit.clone();
                move |sender, _| {
                    if let Some(sender) = sender {
                        let mut back = BOOL::default();
                        let mut forward = BOOL::default();
                        sender.CanGoBack(&mut back)?;
                        sender.CanGoForward(&mut forward)?;
                        emit(TabEvent::HistoryChanged {
                            can_go_back: back.as_bool(),
                            can_go_forward: forward.as_bool(),
                        });
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        if let Ok(favicon_core) = core.cast::<ICoreWebView2_15>() {
            let emit = emit.clone();
            favicon_core.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                    let revision = favicon_revision.get().wrapping_add(1);
                    favicon_revision.set(revision);
                    if let Some(sender) = sender {
                        let _ = request_favicon(
                            &sender,
                            emit.clone(),
                            favicon_revision.clone(),
                            revision,
                        );
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new({
                let emit = emit.clone();
                move |_, args| {
                    if let Some(args) = args {
                        emit(TabEvent::ProcessFailed(process_failure(&args)?));
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        if let Ok(audio) = core.cast::<ICoreWebView2_8>() {
            let report: Rc<dyn Fn(Option<ICoreWebView2>) -> windows::core::Result<()>> = {
                let emit = emit.clone();
                Rc::new(move |sender| {
                    if let Some(audio) =
                        sender.and_then(|sender| sender.cast::<ICoreWebView2_8>().ok())
                    {
                        let (mut playing, mut muted) = (BOOL::default(), BOOL::default());
                        audio.IsDocumentPlayingAudio(&mut playing)?;
                        audio.IsMuted(&mut muted)?;
                        emit(TabEvent::Audio {
                            playing: playing.as_bool(),
                            muted: muted.as_bool(),
                        });
                    }
                    Ok(())
                })
            };
            audio.add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new({
                    let report = report.clone();
                    move |sender, _| report(sender)
                })),
                &mut token,
            )?;
            audio.add_IsMutedChanged(
                &IsMutedChangedEventHandler::create(Box::new(move |sender, _| report(sender))),
                &mut token,
            )?;
        }
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                    let mut key = 0;
                    args.KeyEventKind(&mut kind)?;
                    args.VirtualKey(&mut key)?;
                    if let Some(shortcut) = pressed_shortcut(key, find_escape.get()) {
                        args.SetHandled(true)?;
                        if fires_on(kind) {
                            emit(TabEvent::Accelerator(shortcut.into()));
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

fn process_failure(
    args: &ICoreWebView2ProcessFailedEventArgs,
) -> windows::core::Result<ProcessFailure> {
    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
    unsafe { args.ProcessFailedKind(&mut kind)? };
    let (mut reason, mut exit_code) = (COREWEBVIEW2_PROCESS_FAILED_REASON::default(), 0);
    if let Ok(args) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
        unsafe {
            args.Reason(&mut reason)?;
            args.ExitCode(&mut exit_code)?;
        }
    }
    Ok(ProcessFailure {
        kind: match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                ProcessFailureKind::RendererExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                ProcessFailureKind::RendererUnresponsive
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => {
                ProcessFailureKind::FrameRendererExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                ProcessFailureKind::BrowserExited
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => ProcessFailureKind::GpuExited,
            _ => ProcessFailureKind::Other,
        },
        reason: match reason {
            COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE => ProcessFailureReason::Unresponsive,
            COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED => ProcessFailureReason::Terminated,
            COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED => ProcessFailureReason::Crashed,
            COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED => ProcessFailureReason::LaunchFailed,
            COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY => ProcessFailureReason::OutOfMemory,
            COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED => {
                ProcessFailureReason::ProfileDeleted
            }
            _ => ProcessFailureReason::Unexpected,
        },
        exit_code,
    })
}

fn request_favicon(
    sender: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
    current_revision: Rc<Cell<u64>>,
    revision: u64,
) -> windows::core::Result<()> {
    let core = sender.cast::<ICoreWebView2_15>()?;
    unsafe {
        let mut source = PWSTR::null();
        sender.Source(&mut source)?;
        let source = take_pwstr(source);
        if is_internal_url(&source) {
            return Ok(());
        }
        let mut uri = PWSTR::null();
        core.FaviconUri(&mut uri)?;
        if take_pwstr(uri).is_empty() {
            return Ok(());
        }
        core.GetFavicon(
            COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
            &GetFaviconCompletedHandler::create(Box::new(move |result, stream| {
                if result.is_ok()
                    && current_revision.get() == revision
                    && let Some(stream) = stream
                    && let Some(png) = read_favicon(&stream)
                {
                    emit(TabEvent::Favicon(png));
                }
                Ok(())
            })),
        )
    }
}

fn read_favicon(stream: &IStream) -> Option<Vec<u8>> {
    const MAX_BYTES: usize = 256 * 1024;
    let mut png = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        // Read one byte beyond the cap when necessary to detect truncation.
        let size = chunk.len().min(MAX_BYTES + 1 - png.len());
        let mut read = 0;
        unsafe { stream.Read(chunk.as_mut_ptr().cast(), size as u32, Some(&mut read)) }
            .ok()
            .ok()?;
        let read = read as usize;
        if read > size || png.len() + read > MAX_BYTES {
            return None;
        }
        png.extend_from_slice(&chunk[..read]);
        if read == 0 {
            return (!png.is_empty()).then_some(png);
        }
    }
}

fn emit_source(sender: &ICoreWebView2, emit: &dyn Fn(TabEvent)) -> windows::core::Result<()> {
    let mut url = PWSTR::null();
    unsafe { sender.Source(&mut url)? };
    emit(TabEvent::UrlChanged(take_pwstr(url)));
    Ok(())
}

/// Key-down events fire a shortcut. Windows reports keys pressed with Alt
/// held (Alt+Shift+Z, Alt+Left) as `SYSTEM_KEY_DOWN`, so both kinds count;
/// key-ups are swallowed without firing.
fn fires_on(kind: COREWEBVIEW2_KEY_EVENT_KIND) -> bool {
    matches!(
        kind,
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
    )
}

fn pressed_shortcut(key: u32, find_escape: bool) -> Option<&'static str> {
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) < 0 };
    match_shortcut(
        key,
        down(VK_CONTROL),
        down(VK_SHIFT),
        down(VK_MENU),
        find_escape,
    )
}

/// Pure shortcut table: virtual key plus Ctrl/Shift/Alt state.
fn match_shortcut(
    key: u32,
    control: bool,
    shift: bool,
    alt: bool,
    find_escape: bool,
) -> Option<&'static str> {
    use accelerator::*;

    let key = VIRTUAL_KEY(u16::try_from(key).ok()?);
    match (control, shift, alt, key) {
        (true, false, false, VK_T) => Some(NEW_TAB),
        (true, false, false, VK_W) => Some(CLOSE_TAB),
        (true, false, false, VK_L) => Some(FOCUS_ADDRESS),
        (true, false, false, VK_TAB) => Some(NEXT_TAB),
        (true, true, false, VK_TAB) => Some(PREVIOUS_TAB),
        (true, true, false, VK_T) => Some(REOPEN_TAB),
        (true, false, false, VK_R) => Some(RELOAD),
        (false, false, false, VK_F5) => Some(RELOAD_F5),
        (false, false, true, VK_LEFT) => Some(BACK),
        (false, false, true, VK_RIGHT) => Some(FORWARD),
        (true, false, false, VK_K) => Some(COMMAND_PALETTE),
        (true, false, false, VK_D) => Some(BOOKMARK_PAGE),
        (true, false, false, VK_H) => Some(HISTORY),
        (true, false, false, VK_J) => Some(DOWNLOADS),
        (true, true, false, VK_O) => Some(BOOKMARKS),
        (true, _, false, VK_OEM_PLUS | VK_ADD) => Some(ZOOM_IN),
        (true, false, false, VK_OEM_MINUS | VK_SUBTRACT) => Some(ZOOM_OUT),
        (true, false, false, VK_0 | VK_NUMPAD0) => Some(ZOOM_RESET),
        (true, true, false, VK_N) => Some(NEW_PRIVATE_WINDOW),
        (true, true, false, VK_L) => Some(FILL_PASSWORD),
        (true, true, false, VK_P) => Some(PIP),
        // M8
        (false, false, false, windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE)
            if find_escape =>
        {
            Some(FIND_CLOSE)
        }
        (true, false, false, VK_F) => Some(FIND),
        (false, false, false, VK_F3) => Some(FIND_NEXT),
        (false, true, false, VK_F3) => Some(FIND_PREVIOUS),
        (true, false, false, VK_9 | VK_NUMPAD9) => Some(LAST_TAB),
        (true, false, false, key) if (VK_1.0..VK_9.0).contains(&key.0) => {
            Some(SELECT_TAB[usize::from(key.0 - VK_1.0)])
        }
        (true, false, false, key) if (VK_NUMPAD1.0..VK_NUMPAD9.0).contains(&key.0) => {
            Some(SELECT_TAB[usize::from(key.0 - VK_NUMPAD1.0)])
        }
        (false, true, true, VK_Z) => Some(ZAPPER),
        (true, false, true, VK_R) => Some(READER),
        _ => None,
    }
}

/// One live WebView. Dropping it destroys the WebView (used for discard).
pub struct TabView {
    view: WebView,
    core: ICoreWebView2,
    internal: internal::TabInternal,
    site: site::TabSite,
    fingerprint: fingerprint::TabFingerprint,
    profile: TabProfile,
    autofill: autofill::TabAutofill,
    user_scripts: userscripts::TabUserScripts,
    // ---- M8 ----
    find: find::TabFind,
    zapper: zapper::TabZapper,
}

impl TabView {
    /// M4: the profile this tab was created with.
    pub fn profile(&self) -> TabProfile {
        self.profile
    }

    /// App-initiated navigation (address bar, palette, internal pages).
    pub fn navigate(&self, url: &str) -> Result<()> {
        if !is_reader_url(url) {
            self.internal.set_reader_images_allowed(false);
        }
        self.internal.allow_navigation(url);
        self.view.load_url(url).map_err(engine_error)
    }

    pub fn go_back(&self) -> Result<()> {
        unsafe { self.core.GoBack() }.map_err(engine_error)
    }

    pub fn go_forward(&self) -> Result<()> {
        unsafe { self.core.GoForward() }.map_err(engine_error)
    }

    pub fn reload(&self) -> Result<()> {
        unsafe { self.core.Reload() }.map_err(engine_error)
    }

    pub fn stop(&self) -> Result<()> {
        unsafe { self.core.Stop() }.map_err(engine_error)
    }

    /// v0.1.7: re-apply the active theme's color scheme and background to a
    /// live tab (`manul://` pages restyle themselves on the theme notice).
    pub fn apply_theme(&self) -> Result<()> {
        unsafe {
            self.core
                .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_13>()
                .and_then(|core| core.Profile())
                .and_then(|profile| profile.SetPreferredColorScheme(theme::color_scheme()))
        }
        .map_err(engine_error)?;
        self.view
            .set_background_color(theme::background())
            .map_err(engine_error)
    }

    pub fn set_bounds(&self, bounds: Bounds) -> Result<()> {
        self.view.set_bounds(bounds.into()).map_err(engine_error)
    }

    pub fn set_visible(&self, visible: bool) -> Result<()> {
        self.view.set_visible(visible).map_err(engine_error)
    }

    pub fn focus(&self) -> Result<()> {
        self.view.focus().map_err(engine_error)
    }

    /// Hide the view and request that WebView2 suspend its renderer.
    pub fn suspend(&self) -> Result<()> {
        self.set_visible(false)?;
        let core = self.core.cast::<ICoreWebView2_3>().map_err(engine_error)?;
        unsafe {
            let mut suspended = BOOL::default();
            core.IsSuspended(&mut suspended).map_err(engine_error)?;
            if !suspended.as_bool() {
                core.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))))
                    .map_err(engine_error)?;
            }
        }
        Ok(())
    }

    pub fn resume(&self) -> Result<()> {
        let core = self.core.cast::<ICoreWebView2_3>().map_err(engine_error)?;
        unsafe { core.Resume() }.map_err(engine_error)
    }

    /// M7: set this tab's memory usage target (a runtime
    /// without `ICoreWebView2_19` is a no-op).
    pub fn set_memory_level(&self, level: MemoryLevel) -> Result<()> {
        let Ok(core) = self.core.cast::<ICoreWebView2_19>() else {
            return Ok(());
        };
        let target = match level {
            MemoryLevel::Low => COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            MemoryLevel::Normal => COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        unsafe { core.SetMemoryUsageTargetLevel(target) }.map_err(engine_error)
    }

    pub fn is_playing_audio(&self) -> bool {
        let Ok(core) = self.core.cast::<ICoreWebView2_8>() else {
            return false;
        };
        let mut playing = BOOL::default();
        unsafe { core.IsDocumentPlayingAudio(&mut playing) }.is_ok() && playing.as_bool()
    }

    /// M8: mute or unmute this tab (`TabEvent::Audio` reports the change).
    pub fn set_muted(&self, muted: bool) -> Result<()> {
        let core = self.core.cast::<ICoreWebView2_8>().map_err(engine_error)?;
        unsafe { core.SetIsMuted(muted) }.map_err(engine_error)
    }

    pub fn is_muted(&self) -> bool {
        let Ok(core) = self.core.cast::<ICoreWebView2_8>() else {
            return false;
        };
        let mut muted = BOOL::default();
        unsafe { core.IsMuted(&mut muted) }.is_ok() && muted.as_bool()
    }

    /// M8: id of this tab's main frame (`ICoreWebView2_20::FrameId`), matched
    /// against `ProcessUsage::main_frame_ids` for per-tab memory.
    pub fn main_frame_id(&self) -> Option<u32> {
        let core = self.core.cast::<ICoreWebView2_20>().ok()?;
        let mut id = 0;
        unsafe { core.FrameId(&mut id) }.ok()?;
        Some(id)
    }
}

const QUERY_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Default search URL template (Brave Search); `{}` is the encoded query.
pub const DEFAULT_SEARCH_TEMPLATE: &str = "https://www.google.com/search?q={}";

/// Resolve an address-bar entry to an explicit URL or a search query.
/// Whether the address bar would send `input` to the search engine (rather
/// than open it as an address). Used to decide what counts as a search.
pub fn is_search_query(input: &str) -> bool {
    const PROBE: &str = "https://manul.invalid/search?q={}";
    let input = input.trim();
    !input.is_empty() && resolve_input(input, PROBE).starts_with("https://manul.invalid/search?q=")
}

/// M6: `search_template` is the user's search URL with `{}` for the
/// percent-encoded terms (validated by `manul_storage::Settings`); a template
/// without `{}` falls back to `DEFAULT_SEARCH_TEMPLATE`.
pub fn resolve_input(input: &str, search_template: &str) -> String {
    let input = input.trim();
    let lower = input.to_ascii_lowercase();
    if lower.starts_with(INTERNAL_SCHEME) {
        return internal_url(&input[INTERNAL_SCHEME.len()..]);
    }
    if ["http://", "https://", "file://", "about:", "view-source:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return input.to_owned();
    }

    if !input.chars().any(char::is_whitespace) {
        let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
        let host = match authority.split_once(':') {
            Some((host, port))
                if port.bytes().all(|byte| byte.is_ascii_digit())
                    && port.parse::<u16>().is_ok() =>
            {
                host
            }
            Some(_) => "",
            None => authority,
        };
        if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::Ipv4Addr>().is_ok() {
            return format!("http://{input}");
        }
        if looks_like_host(host) {
            return format!("https://{input}");
        }
    }

    let template = if search_template.contains("{}") {
        search_template
    } else {
        DEFAULT_SEARCH_TEMPLATE
    };
    template.replacen(
        "{}",
        &utf8_percent_encode(input, QUERY_ESCAPE).to_string(),
        1,
    )
}

fn looks_like_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let Some((_, suffix)) = host.rsplit_once('.') else {
        return false;
    };
    (suffix.len() >= 2)
        && (suffix.bytes().all(|byte| byte.is_ascii_alphabetic()) || suffix.starts_with("xn--"))
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_queries_are_told_apart_from_addresses() {
        use crate::is_search_query;
        assert!(is_search_query("rust lifetimes"));
        assert!(is_search_query("  solar mini 4 "));
        assert!(!is_search_query(""));
        assert!(!is_search_query("   "));
        assert!(!is_search_query("https://example.com/a"));
        assert!(!is_search_query("example.com"));
    }

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
    };

    use super::{
        DEFAULT_SEARCH_TEMPLATE, TabProfile, accelerator, browser_arguments, display_url, fires_on,
        is_internal_url, match_shortcut, set_smartscreen,
    };

    /// VK_Z; WebView2 reports the same virtual key for "z" and "Z".
    const VK_Z: u32 = 0x5A;

    #[test]
    fn alt_shift_z_matches_the_zapper_on_both_key_down_kinds() {
        // (ctrl, shift, alt): Shift held is what makes the typed letter "Z".
        assert_eq!(
            match_shortcut(VK_Z, false, true, true, false),
            Some(accelerator::ZAPPER)
        );
        assert_eq!(
            match_shortcut(VK_Z, false, true, true, true),
            Some(accelerator::ZAPPER)
        );
        // Alt held: Windows sends WM_SYSKEYDOWN, i.e. SYSTEM_KEY_DOWN.
        assert!(fires_on(COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN));
        assert!(fires_on(COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN));
        assert!(!fires_on(COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP));
        assert!(!fires_on(COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP));
    }

    #[test]
    fn ctrl_alt_r_matches_reader_without_taking_reload_or_redo() {
        const VK_R: u32 = 0x52;
        assert_eq!(
            match_shortcut(VK_R, true, false, true, false),
            Some(accelerator::READER)
        );
        // Ctrl+R stays Reload; other R combos stay the page's.
        assert_eq!(
            match_shortcut(VK_R, true, false, false, false),
            Some(accelerator::RELOAD)
        );
        for (control, shift, alt) in [
            (false, false, true),
            (true, true, true),
            (false, true, true),
        ] {
            assert_eq!(
                match_shortcut(VK_R, control, shift, alt, false),
                None,
                "ctrl={control} shift={shift} alt={alt}"
            );
        }
    }

    #[test]
    fn other_z_modifier_combos_do_not_open_the_zapper() {
        for (control, shift, alt) in [
            (true, true, true),    // Ctrl+Alt+Shift+Z (AltGr+Shift on some layouts)
            (false, false, true),  // Alt+Z
            (true, true, false),   // Ctrl+Shift+Z stays the page's Redo
            (true, false, false),  // Ctrl+Z
            (false, true, false),  // Shift+Z (typed "Z")
            (false, false, false), // plain "z"
            (true, false, true),   // Ctrl+Alt+Z
        ] {
            assert_eq!(
                match_shortcut(VK_Z, control, shift, alt, false),
                None,
                "ctrl={control} shift={shift} alt={alt}"
            );
        }
    }

    fn resolve_input(input: &str) -> String {
        super::resolve_input(input, DEFAULT_SEARCH_TEMPLATE)
    }

    #[test]
    fn secret_string_never_debug_prints() {
        let secret = super::SecretString::new("hunter2".into());
        assert_eq!(secret.expose(), "hunter2");
        assert!(!format!("{secret:?}").contains("hunter2"));
    }

    #[test]
    fn profile_names() {
        assert_eq!(TabProfile::default().profile_name(), None);
        let work = TabProfile {
            container: Some(4),
            private: false,
        };
        assert_eq!(work.profile_name().as_deref(), Some("c4"));
        let private = TabProfile {
            container: Some(4),
            private: true,
        };
        assert_eq!(private.profile_name(), None);
    }

    #[test]
    fn browser_arguments_keep_wry_defaults_and_add_webrtc_policy() {
        let args = browser_arguments();
        assert!(args.contains("--disable-features=msWebOOUI,msPdfOOUI"));
        assert!(args.contains("--force-webrtc-ip-handling-policy=default_public_interface_only"));
        assert!(!args.contains("DnsOverHttps"));
        assert_eq!(args.matches("--disable-features").count(), 1);
    }

    #[test]
    fn smartscreen_toggle_changes_the_argument_string() {
        // One test mutates the global; it restores the default at the end.
        set_smartscreen(true);
        assert!(!browser_arguments().contains("msSmartScreenProtection"));
        set_smartscreen(false);
        let args = browser_arguments();
        assert!(args.contains("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert_eq!(args.matches("--disable-features").count(), 1);
        set_smartscreen(true);
    }

    #[test]
    fn internal_pages_round_trip() {
        assert_eq!(
            resolve_input("manul://history"),
            "https://manul.localhost/history"
        );
        assert_eq!(
            resolve_input("MANUL://downloads"),
            "https://manul.localhost/downloads"
        );
        assert!(is_internal_url("https://manul.localhost/history"));
        assert!(!is_internal_url(
            "https://manul.localhost.evil.test/history"
        ));
        assert_eq!(
            display_url("https://manul.localhost/history"),
            "manul://history"
        );
        assert_eq!(display_url("https://example.org/"), "https://example.org/");
        assert_eq!(display_url("https://manul.localhost/newtab"), "");
        assert_eq!(
            display_url("https://manul.localhost/newtabs"),
            "manul://newtabs"
        );
    }

    #[test]
    fn search_template_substitutes_encoded_terms() {
        assert_eq!(
            super::resolve_input("a b&c", "https://duckduckgo.com/?q={}&ia=web"),
            "https://duckduckgo.com/?q=a%20b%26c&ia=web"
        );
        assert_eq!(
            super::resolve_input("rust", "https://no-placeholder.example/"),
            "https://www.google.com/search?q=rust"
        );
    }

    #[test]
    fn explicit_urls_pass_through() {
        for url in [
            "http://example.org",
            "https://example.org/path",
            "file:///C:/index.html",
            "about:blank",
            "view-source:https://example.org",
            "HTTPS://example.org",
        ] {
            assert_eq!(resolve_input(&format!("  {url}  ")), url);
        }
    }

    #[test]
    fn local_and_ipv4_addresses_use_http() {
        for host in [
            "localhost",
            "localhost:8080/a",
            "127.0.0.1",
            "192.168.1.2:9000/a",
        ] {
            assert_eq!(resolve_input(host), format!("http://{host}"));
        }
    }

    #[test]
    fn domain_names_use_https() {
        for host in ["example.org", "sub.example.dev:8443/a?b=c", "example.org."] {
            assert_eq!(resolve_input(host), format!("https://{host}"));
        }
    }

    #[test]
    fn queries_are_percent_encoded() {
        for (input, encoded) in [
            ("  rust browser  ", "rust%20browser"),
            ("café & Rust?", "caf%C3%A9%20%26%20Rust%3F"),
            ("has space.org", "has%20space.org"),
            ("bad..org", "bad..org"),
            ("invalid.123", "invalid.123"),
            ("example.org:no", "example.org%3Ano"),
            ("999.999.0.1", "999.999.0.1"),
            ("", ""),
        ] {
            assert_eq!(
                resolve_input(input),
                format!("https://www.google.com/search?q={encoded}")
            );
        }
    }
}
