//! M6 (W1): memory used by Manul's WebView2 processes (dashboard meter).
//!
//! CONTRACT: `MemorySnapshot` and `Engine::process_memory` are frozen.

use std::{cell::RefCell, rc::Rc};

use webview2_com::GetProcessExtendedInfosCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_FRAME_KIND, COREWEBVIEW2_FRAME_KIND_MAIN_FRAME, COREWEBVIEW2_PROCESS_KIND,
    COREWEBVIEW2_PROCESS_KIND_BROWSER, COREWEBVIEW2_PROCESS_KIND_GPU,
    COREWEBVIEW2_PROCESS_KIND_RENDERER, ICoreWebView2Environment8, ICoreWebView2Environment13,
    ICoreWebView2FrameInfo2, ICoreWebView2ProcessExtendedInfoCollection,
};
use windows::{
    Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    },
    core::Interface,
};

use crate::{Engine, Result, engine_error};

/// Private committed memory, in bytes, of this browser's WebView2 processes,
/// grouped by process kind. All zero before the first tab exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemorySnapshot {
    /// The WebView2 browser process.
    pub browser: u64,
    /// Renderer processes (pages).
    pub renderers: u64,
    pub gpu: u64,
    /// Utility, network, audio, and any other process kind.
    pub other: u64,
}

impl MemorySnapshot {
    pub fn total(&self) -> u64 {
        self.browser + self.renderers + self.gpu + self.other
    }
}

impl Engine {
    /// Sample process memory now (`ICoreWebView2Environment8::GetProcessInfos`
    /// and `K32GetProcessMemoryInfo`). Cheap enough to call every 2 s while
    /// the dashboard is visible; never polled otherwise.
    pub fn process_memory(&self) -> Result<MemorySnapshot> {
        let mut snapshot = MemorySnapshot::default();
        let Some(environment) = self.shared_environment() else {
            return Ok(snapshot);
        };
        let environment: ICoreWebView2Environment8 = environment.cast().map_err(engine_error)?;
        // COM objects are sampled on the same UI thread as the environment.
        unsafe {
            let processes = environment.GetProcessInfos().map_err(engine_error)?;
            let mut count = 0;
            processes.Count(&mut count).map_err(engine_error)?;
            for index in 0..count {
                let process = processes.GetValueAtIndex(index).map_err(engine_error)?;
                let mut id = 0;
                let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
                process.ProcessId(&mut id).map_err(engine_error)?;
                process.Kind(&mut kind).map_err(engine_error)?;
                if let Some(bytes) = private_bytes(id as u32) {
                    let total = match kind {
                        COREWEBVIEW2_PROCESS_KIND_BROWSER => &mut snapshot.browser,
                        COREWEBVIEW2_PROCESS_KIND_RENDERER => &mut snapshot.renderers,
                        COREWEBVIEW2_PROCESS_KIND_GPU => &mut snapshot.gpu,
                        _ => &mut snapshot.other,
                    };
                    *total += bytes;
                }
            }
        }
        Ok(snapshot)
    }
}

/// M8: one renderer process and the tabs (main frames) it hosts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessUsage {
    pub pid: u32,
    /// Private committed bytes (`PrivateUsage`).
    pub private_bytes: u64,
    /// Main-frame ids (`ICoreWebView2FrameInfo2::FrameId`, walked up from each
    /// associated frame) hosted by this process; empty = not tied to a tab.
    pub main_frame_ids: Vec<u32>,
}

impl Engine {
    /// Query renderer memory on the UI thread when the caller needs it.
    pub fn page_memory(&self, done: Box<dyn FnOnce(Result<Vec<ProcessUsage>>)>) {
        let Some(environment) = self.shared_environment() else {
            done(Ok(Vec::new()));
            return;
        };
        let environment: ICoreWebView2Environment13 = match environment.cast() {
            Ok(environment) => environment,
            Err(error) => {
                done(Err(engine_error(error)));
                return;
            }
        };
        let done = Rc::new(RefCell::new(Some(done)));
        let completion = done.clone();
        let handler =
            GetProcessExtendedInfosCompletedHandler::create(Box::new(move |status, infos| {
                let sample = status.and_then(|()| infos.map_or(Ok(Vec::new()), collect_processes));
                if let Some(done) = completion.borrow_mut().take() {
                    done(sample.map_err(engine_error));
                }
                Ok(())
            }));
        if let Err(error) = unsafe { environment.GetProcessExtendedInfos(&handler) }
            && let Some(done) = done.borrow_mut().take()
        {
            done(Err(engine_error(error)));
        }
    }
}

fn private_bytes(pid: u32) -> Option<u64> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let success = K32GetProcessMemoryInfo(handle, (&raw mut counters).cast(), counters.cb);
        let _ = CloseHandle(handle);
        success.as_bool().then_some(counters.PrivateUsage as u64)
    }
}

fn collect_processes(
    infos: ICoreWebView2ProcessExtendedInfoCollection,
) -> windows::core::Result<Vec<ProcessUsage>> {
    let mut result = Vec::new();
    unsafe {
        let mut count = 0;
        infos.Count(&mut count)?;
        for index in 0..count {
            let info = infos.GetValueAtIndex(index)?;
            let process = info.ProcessInfo()?;
            let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
            process.Kind(&mut kind)?;
            if kind != COREWEBVIEW2_PROCESS_KIND_RENDERER {
                continue;
            }
            let mut pid = 0;
            process.ProcessId(&mut pid)?;
            let mut row = ProcessUsage {
                pid: pid as u32,
                ..Default::default()
            };
            row.private_bytes = private_bytes(row.pid).unwrap_or(0);
            // Keep the collection alive while its iterator borrows the frames.
            if let Ok(collection) = info.AssociatedFrameInfos()
                && let Ok(frames) = collection.GetIterator()
            {
                let mut current = false.into();
                frames.HasCurrent(&mut current)?;
                while current.as_bool() {
                    if let Ok(frame) = frames.GetCurrent()
                        && let Ok(frame) = frame.cast::<ICoreWebView2FrameInfo2>()
                        && let Some(id) = main_frame(frame)
                        && !row.main_frame_ids.contains(&id)
                    {
                        row.main_frame_ids.push(id);
                    }
                    frames.MoveNext(&mut current)?;
                }
            }
            result.push(row);
        }
    }
    Ok(result)
}

// WebView2 reports main frames explicitly. Query the parent only for
// subframes, as main frames have no parent object.
fn main_frame(mut frame: ICoreWebView2FrameInfo2) -> Option<u32> {
    for _ in 0..128 {
        let mut kind = COREWEBVIEW2_FRAME_KIND::default();
        unsafe {
            frame.FrameKind(&mut kind).ok()?;
            if kind == COREWEBVIEW2_FRAME_KIND_MAIN_FRAME {
                let mut id = 0;
                frame.FrameId(&mut id).ok()?;
                return Some(id);
            }
            frame = frame.ParentFrameInfo().ok()?.cast().ok()?;
        }
    }
    None
}
