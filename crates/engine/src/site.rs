//! WebView2 site settings, permission deferrals and download events.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, BytesReceivedChangedEventHandler,
    ContentLoadingEventHandler, DownloadStartingEventHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, PermissionRequestedEventHandler, StateChangedEventHandler,
    ZoomFactorChangedEventHandler, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR};

use crate::{
    ContentHooks, DownloadEvent, DownloadOutcome, DownloadTarget, PermissionKind, Result, TabEvent,
    TabView, engine_error,
};

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
static NEXT_DOWNLOAD: AtomicU64 = AtomicU64::new(1);

struct Permission {
    args: ICoreWebView2PermissionRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
}

impl Permission {
    fn answer(self, allow: bool) -> windows::core::Result<()> {
        let result = set_permission(&self.args, allow);
        let completed = unsafe { self.deferral.Complete() };
        result.and(completed)
    }
}

fn set_permission(
    args: &ICoreWebView2PermissionRequestedEventArgs,
    allow: bool,
) -> windows::core::Result<()> {
    unsafe {
        args.SetState(if allow {
            COREWEBVIEW2_PERMISSION_STATE_ALLOW
        } else {
            COREWEBVIEW2_PERMISSION_STATE_DENY
        })
    }
}

fn permission_kind(kind: COREWEBVIEW2_PERMISSION_KIND) -> PermissionKind {
    match kind {
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => PermissionKind::Camera,
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => PermissionKind::Microphone,
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => PermissionKind::Geolocation,
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => PermissionKind::Notifications,
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => PermissionKind::ClipboardRead,
        COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS => {
            PermissionKind::MultipleDownloads
        }
        _ => PermissionKind::Other,
    }
}

type Permissions = RefCell<HashMap<u64, Permission>>;
type Downloads = RefCell<HashMap<u64, DownloadOperation>>;

struct DownloadOperation {
    native: ICoreWebView2DownloadOperation,
    suggested: PathBuf,
    destination: PathBuf,
    url: String,
    serial: u64,
    resume_requested: Rc<Cell<bool>>,
    previous: Vec<ICoreWebView2DownloadOperation>,
}

#[derive(Default)]
struct DarkScript {
    serial: u64,
    target: Option<String>,
    id: Option<HSTRING>,
}

pub(crate) struct TabSite {
    controller: ICoreWebView2Controller,
    permissions: Rc<Permissions>,
    downloads: Rc<Downloads>,
    dark: Rc<RefCell<DarkScript>>,
}

impl TabSite {
    fn finish_pending(&self) {
        let pending = std::mem::take(&mut *self.permissions.borrow_mut());
        for (_, permission) in pending {
            let _ = permission.answer(false);
        }
        let downloads = std::mem::take(&mut *self.downloads.borrow_mut());
        for (_, operation) in downloads {
            let _ = unsafe { operation.native.Cancel() };
        }
    }
}

impl Drop for TabView {
    fn drop(&mut self) {
        // Wry closes the controller when its field drops. Answer deferrals
        // and cancel downloads while their WebView still exists.
        self.site.finish_pending();
    }
}

pub(crate) fn register(
    controller: &ICoreWebView2Controller,
    core: &ICoreWebView2,
    _environment: &ICoreWebView2Environment,
    hooks: Rc<ContentHooks>,
    emit: Rc<dyn Fn(TabEvent)>,
) -> windows::core::Result<TabSite> {
    let site = TabSite {
        controller: controller.clone(),
        permissions: Rc::default(),
        downloads: Rc::default(),
        dark: Rc::default(),
    };
    let mut token = 0;
    unsafe {
        core.cast::<ICoreWebView2_13>()?
            .Profile()?
            .SetPreferredColorScheme(COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK)?;
        controller.add_ZoomFactorChanged(
            &ZoomFactorChangedEventHandler::create(Box::new({
                let emit = emit.clone();
                move |controller, _| {
                    if let Some(controller) = controller {
                        let mut zoom = 1.0;
                        controller.ZoomFactor(&mut zoom)?;
                        emit(TabEvent::ZoomChanged(zoom));
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;

        core.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new({
                let pending = Rc::downgrade(&site.permissions);
                let hooks = hooks.clone();
                let emit = emit.clone();
                move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    // Manul owns persistence so a panel reset takes effect immediately.
                    if let Ok(args) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                        args.SetSavesInProfile(false)?;
                    }
                    let mut raw = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut raw)?;
                    let kind = permission_kind(raw);
                    let origin = read_string(|out| args.Uri(out))?;
                    // Unmapped capabilities cannot share one remembered grant.
                    if kind == PermissionKind::Other {
                        return set_permission(&args, false);
                    }
                    if let Some(allow) = (hooks.permission)(&origin, kind) {
                        return set_permission(&args, allow);
                    }
                    let Some(pending) = pending.upgrade() else {
                        return set_permission(&args, false);
                    };
                    let deferral = args.GetDeferral()?;
                    let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
                    pending
                        .borrow_mut()
                        .insert(request, Permission { args, deferral });
                    emit(TabEvent::PermissionRequested {
                        request,
                        origin,
                        kind,
                    });
                    Ok(())
                }
            })),
            &mut token,
        )?;

        core.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new({
                let downloads = Rc::downgrade(&site.downloads);
                let hooks = hooks.clone();
                move |_, args| {
                    if let (Some(args), Some(downloads)) = (args, downloads.upgrade()) {
                        args.SetHandled(true)?;
                        if let Err(error) = start_download(&args, &downloads, &emit, &hooks) {
                            let _ = args.SetCancel(true);
                            return Err(error);
                        }
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new({
                let hooks = hooks.clone();
                let dark = Rc::downgrade(&site.dark);
                move |sender, args| {
                    if let (Some(core), Some(args), Some(dark)) = (sender, args, dark.upgrade()) {
                        let mut cancelled = windows::core::BOOL::default();
                        args.Cancel(&mut cancelled)?;
                        if !cancelled.as_bool() {
                            let url = read_string(|out| args.Uri(out))?;
                            sync_dark_script(
                                &core,
                                &dark,
                                (hooks.force_dark)(&url).then_some(url),
                            )?;
                        }
                    }
                    Ok(())
                }
            })),
            &mut token,
        )?;
        // Registration is asynchronous. Also apply on the new document in case
        // it reached document creation before the script registration completed.
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |sender, _| {
                if let Some(core) = sender {
                    let url = read_string(|out| core.Source(out))?;
                    apply_dark(&core, &url, (hooks.force_dark)(&url))?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(site)
}

fn read_string(
    get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>,
) -> windows::core::Result<String> {
    let mut value = PWSTR::null();
    get(&mut value)?;
    Ok(take_pwstr(value))
}

fn download_total(
    operation: &ICoreWebView2DownloadOperation,
) -> windows::core::Result<Option<u64>> {
    let mut total = -1;
    unsafe { operation.TotalBytesToReceive(&mut total)? };
    Ok(total.try_into().ok())
}

fn download_progress(
    operation: &ICoreWebView2DownloadOperation,
    download: u64,
) -> windows::core::Result<TabEvent> {
    let mut received = 0;
    unsafe { operation.BytesReceived(&mut received)? };
    Ok(TabEvent::Download(DownloadEvent::Progress {
        download,
        received_bytes: received.max(0) as u64,
        total_bytes: download_total(operation)?,
    }))
}

fn download_outcome(
    state: COREWEBVIEW2_DOWNLOAD_STATE,
    reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
) -> Option<DownloadOutcome> {
    match state {
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => Some(DownloadOutcome::Completed),
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED
            if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED =>
        {
            Some(DownloadOutcome::Cancelled)
        }
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => Some(DownloadOutcome::Interrupted),
        _ => None,
    }
}

fn start_download(
    args: &ICoreWebView2DownloadStartingEventArgs,
    downloads: &Rc<Downloads>,
    emit: &Rc<dyn Fn(TabEvent)>,
    hooks: &ContentHooks,
) -> windows::core::Result<()> {
    let operation = unsafe { args.DownloadOperation()? };
    let suggested = PathBuf::from(read_string(|out| unsafe { args.ResultFilePath(out) })?);
    let url = read_string(|out| unsafe { operation.Uri(out) })?;
    let mut received = 0;
    unsafe { operation.BytesReceived(&mut received)? };
    let continued = {
        let downloads = downloads.borrow();
        if downloads.values().any(|entry| entry.native == operation) {
            return Ok(());
        }
        // WebView2 can supply a new operation wrapper for a range request.
        // The previous wrapper freezes at the same transferred byte count.
        let mut matches = downloads.iter().filter(|(_, entry)| {
            if entry.suggested != suggested || entry.url != url {
                return false;
            }
            let mut previous = 0;
            if received > 0 {
                return unsafe { entry.native.BytesReceived(&mut previous) }.is_ok()
                    && previous == received;
            }
            // A confirmed native Resume can start from zero on a server that
            // cannot satisfy a range. Preserve the original row in that case.
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            entry.resume_requested.get()
                && unsafe { entry.native.State(&mut state) }.is_ok()
                && state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
        });
        match (matches.next(), matches.next()) {
            (Some((&id, entry)), None) => Some((id, entry.destination.clone())),
            _ => None,
        }
    };
    let (download, destination, started) = if let Some((id, destination)) = continued {
        unsafe { args.SetResultFilePath(&HSTRING::from(destination.as_os_str()))? };
        (id, destination, false)
    } else {
        match (hooks.download_target)(&suggested) {
            DownloadTarget::Default => {}
            DownloadTarget::Path(path) => unsafe {
                args.SetResultFilePath(&HSTRING::from(path.as_os_str()))?;
            },
            DownloadTarget::Cancel => {
                unsafe { args.SetCancel(true)? };
                return Ok(());
            }
        }
        (
            NEXT_DOWNLOAD.fetch_add(1, Ordering::Relaxed),
            PathBuf::from(read_string(|out| unsafe { args.ResultFilePath(out) })?),
            true,
        )
    };
    let mime = read_string(|out| unsafe { operation.MimeType(out) })?;
    let total_bytes = download_total(&operation)?;
    let serial = if started {
        download
    } else {
        NEXT_DOWNLOAD.fetch_add(1, Ordering::Relaxed)
    };
    let resume_requested = Rc::new(Cell::new(false));
    let last = Cell::new(Instant::now());
    let mut bytes_token = 0;
    let mut state_token = 0;
    unsafe {
        operation.add_BytesReceivedChanged(
            &BytesReceivedChangedEventHandler::create(Box::new({
                let emit = emit.clone();
                let downloads = Rc::downgrade(downloads);
                let resume_requested = resume_requested.clone();
                move |sender, _| {
                    if let Some(operation) = sender
                        && last.get().elapsed() >= Duration::from_millis(250)
                        && downloads.upgrade().is_some_and(|downloads| {
                            downloads
                                .borrow()
                                .get(&download)
                                .is_some_and(|entry| entry.serial == serial)
                        })
                    {
                        last.set(Instant::now());
                        resume_requested.set(false);
                        emit(download_progress(&operation, download)?);
                    }
                    Ok(())
                }
            })),
            &mut bytes_token,
        )?;
        operation.add_StateChanged(
            &StateChangedEventHandler::create(Box::new({
                let emit = emit.clone();
                let downloads = Rc::downgrade(downloads);
                let resume_requested = resume_requested.clone();
                move |sender, _| {
                    let Some(operation) = sender else {
                        return Ok(());
                    };
                    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                    operation.State(&mut state)?;
                    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                    if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                        resume_requested.set(false);
                        operation.InterruptReason(&mut reason)?;
                        if reason == webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
                            return Ok(());
                        }
                    }
                    let Some(downloads) = downloads.upgrade() else {
                        return Ok(());
                    };
                    if downloads.borrow().get(&download).is_none_or(|entry| entry.serial != serial) {
                        return Ok(());
                    }
                    if let Some(outcome) = download_outcome(state, reason) {
                        // An interrupted operation may resume in this same profile.
                        if outcome != DownloadOutcome::Interrupted {
                            let _ = operation.remove_BytesReceivedChanged(bytes_token);
                            downloads.borrow_mut().remove(&download);
                        }
                        if let Ok(event) = download_progress(&operation, download) {
                            emit(event);
                        }
                        emit(TabEvent::Download(DownloadEvent::Finished { download, outcome }));
                    } else if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                        emit(download_progress(&operation, download)?);
                    }
                    Ok(())
                }
            })),
            &mut state_token,
        )?;
    }
    let mut downloads = downloads.borrow_mut();
    // Keep the old wrappers alive while the underlying download is replacing
    // its operation. Only the newest wrapper publishes events for this row.
    let previous = downloads
        .remove(&download)
        .map_or_else(Vec::new, |mut old| {
            old.previous.push(old.native);
            old.previous
        });
    downloads.insert(
        download,
        DownloadOperation {
            native: operation.clone(),
            suggested,
            destination: destination.clone(),
            url: url.clone(),
            serial,
            resume_requested,
            previous,
        },
    );
    drop(downloads);
    if started {
        emit(TabEvent::Download(DownloadEvent::Started {
            download,
            url,
            path: destination,
            mime,
            total_bytes,
        }));
    } else {
        emit(download_progress(&operation, download)?);
    }
    Ok(())
}

const DARK_STYLE: &str = r#"
    const previous = window.__manulDark;
    if (!ENABLED) { previous?.(); return; }
    if (previous) return;

    const style = document.createElement('style');
    style.textContent = 'html { background-color: white; filter: invert(1) hue-rotate(180deg) !important }'
        + ':is(img, video, canvas, [data-manul-dark-image]):not(:is(img, video, canvas, [data-manul-dark-image]) *)'
        + ' { filter: invert(1) hue-rotate(180deg) !important }';
    const marked = new Set();
    let timer = 0;
    function attachStyle() {
        if (!document.documentElement) return;
        if (!style.isConnected) (document.head || document.documentElement).append(style);
    }
    function refresh() {
        timer = 0;
        attachStyle();
        const images = new Set();
        for (const element of document.querySelectorAll('body, body *')) {
            if (getComputedStyle(element).backgroundImage.includes('url(')) images.add(element);
        }
        for (const element of marked) {
            if (images.has(element)) continue;
            element.removeAttribute('data-manul-dark-image');
            marked.delete(element);
        }
        for (const element of images) {
            if (marked.has(element)) continue;
            element.setAttribute('data-manul-dark-image', '');
            marked.add(element);
        }
    }
    function schedule() {
        attachStyle();
        if (!timer) timer = setTimeout(refresh, 180);
    }
    const observer = new MutationObserver(schedule);
    observer.observe(document, {subtree: true, childList: true, attributes: true, attributeFilter: ['class', 'style']});
    window.addEventListener('load', schedule, {once: true});
    window.__manulDark = () => {
        observer.disconnect();
        window.removeEventListener('load', schedule);
        clearTimeout(timer);
        style.remove();
        for (const element of marked) element.removeAttribute('data-manul-dark-image');
        delete window.__manulDark;
    };
    schedule();
"#;

fn dark_js(url: &str, enabled: bool) -> HSTRING {
    let url = utf8_percent_encode(url, NON_ALPHANUMERIC);
    let style = DARK_STYLE.replace("ENABLED", if enabled { "true" } else { "false" });
    HSTRING::from(format!(
        "(() => {{ if (self !== top || location.origin !== new URL(decodeURIComponent('{url}'), location.href).origin) return; {style} }})();"
    ))
}

fn sync_dark_script(
    core: &ICoreWebView2,
    dark: &Rc<RefCell<DarkScript>>,
    target: Option<String>,
) -> windows::core::Result<()> {
    let mut state = dark.borrow_mut();
    if target == state.target {
        return Ok(());
    }
    if let Some(id) = &state.id {
        unsafe { core.RemoveScriptToExecuteOnDocumentCreated(id)? };
        state.id = None;
    }
    state.serial += 1;
    let serial = state.serial;
    state.target = target;
    let Some(url) = state.target.as_ref() else {
        return Ok(());
    };
    let js = dark_js(url, true);
    drop(state);
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new({
        let core = core.clone();
        let dark = Rc::downgrade(dark);
        move |result, id| {
            if let Some(dark) = dark.upgrade() {
                let mut state = dark.borrow_mut();
                if state.serial == serial {
                    if result.is_ok() {
                        state.id = Some(id.into());
                    } else {
                        state.target = None;
                    }
                    return Ok(());
                }
                if result.is_ok() {
                    unsafe { core.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id))? };
                }
            }
            Ok(())
        }
    }));
    let result = unsafe { core.AddScriptToExecuteOnDocumentCreated(&js, &handler) };
    if result.is_err() {
        dark.borrow_mut().target = None;
    }
    result
}

fn apply_dark(core: &ICoreWebView2, url: &str, enabled: bool) -> windows::core::Result<()> {
    if enabled || url.starts_with("http") {
        unsafe { core.ExecuteScript(&dark_js(url, enabled), None)? };
    }
    Ok(())
}

impl TabView {
    pub fn set_zoom(&self, zoom: f64) -> Result<()> {
        unsafe { self.site.controller.SetZoomFactor(zoom) }.map_err(engine_error)
    }

    pub fn zoom(&self) -> f64 {
        let mut zoom = 1.0;
        let _ = unsafe { self.site.controller.ZoomFactor(&mut zoom) };
        zoom
    }

    pub fn set_force_dark(&self, enabled: bool) -> Result<()> {
        let url = read_string(|out| unsafe { self.core.Source(out) }).map_err(engine_error)?;
        sync_dark_script(&self.core, &self.site.dark, enabled.then(|| url.clone()))
            .map_err(engine_error)?;
        apply_dark(&self.core, &url, enabled).map_err(engine_error)
    }

    pub fn respond_permission(&self, request: u64, allow: bool) -> Result<()> {
        let permission = self.site.permissions.borrow_mut().remove(&request);
        if let Some(permission) = permission {
            permission.answer(allow).map_err(engine_error)?;
        }
        Ok(())
    }

    pub fn cancel_download(&self, download: u64) -> Result<()> {
        let operation = self
            .site
            .downloads
            .borrow()
            .get(&download)
            .map(|entry| entry.native.clone());
        if let Some(operation) = operation {
            unsafe { operation.Cancel() }.map_err(engine_error)?;
        }
        Ok(())
    }

    pub fn release_download(&self, download: u64) {
        let released = self.site.downloads.borrow_mut().remove(&download);
        drop(released);
    }

    pub fn download_is_running(&self, download: u64) -> bool {
        let operation = self
            .site
            .downloads
            .borrow()
            .get(&download)
            .map(|entry| entry.native.clone());
        operation.is_some_and(|operation| {
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            unsafe { operation.State(&mut state) }.is_ok()
                && state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
        })
    }

    /// Returns true if WebView2 accepted a resume request for this operation.
    pub fn try_resume_download(&self, download: u64) -> Result<bool> {
        let operation = self
            .site
            .downloads
            .borrow()
            .get(&download)
            .map(|entry| (entry.native.clone(), entry.resume_requested.clone()));
        let Some((operation, resume_requested)) = operation else {
            return Ok(false);
        };
        if resume_requested.get() {
            return Ok(true);
        }
        let mut can_resume = false.into();
        unsafe { operation.CanResume(&mut can_resume) }.map_err(engine_error)?;
        if !can_resume.as_bool() {
            return Ok(false);
        }
        resume_requested.set(true);
        if let Err(error) = unsafe { operation.Resume() } {
            resume_requested.set(false);
            return Err(engine_error(error));
        }
        Ok(true)
    }

    /// M8 (W2): pause or resume a running download (in-session only; WebView2
    /// cannot resume after a restart).
    pub fn control_download(&self, download: u64, control: crate::DownloadControl) -> Result<()> {
        let operation = self
            .site
            .downloads
            .borrow()
            .get(&download)
            .map(|entry| entry.native.clone());
        if let Some(operation) = operation {
            unsafe {
                match control {
                    crate::DownloadControl::Pause => operation.Pause(),
                    crate::DownloadControl::Resume => {
                        let mut can_resume = false.into();
                        operation.CanResume(&mut can_resume).map_err(engine_error)?;
                        if can_resume.as_bool() {
                            operation.Resume()
                        } else {
                            Ok(())
                        }
                    }
                }
            }
            .map_err(engine_error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_supported_permissions_and_groups_unknown_values() {
        assert_eq!(
            permission_kind(COREWEBVIEW2_PERMISSION_KIND_CAMERA),
            PermissionKind::Camera
        );
        assert_eq!(
            permission_kind(COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS),
            PermissionKind::MultipleDownloads
        );
        assert_eq!(
            permission_kind(COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS),
            PermissionKind::Other
        );
    }

    #[test]
    fn distinguishes_cancelled_and_interrupted_downloads() {
        let user = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED;
        let other = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
        assert_eq!(
            download_outcome(COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, other),
            None
        );
        assert_eq!(
            download_outcome(COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, other),
            Some(DownloadOutcome::Completed)
        );
        assert_eq!(
            download_outcome(COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, user),
            Some(DownloadOutcome::Cancelled)
        );
        assert_eq!(
            download_outcome(COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, other),
            Some(DownloadOutcome::Interrupted)
        );
    }
}
