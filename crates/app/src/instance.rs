//! Single-instance guard and launch forwarding (named mutex + named pipe).
//!
//! The first process per profile owns a `Local\` mutex and listens on a pipe
//! that only the current user can open. Later launches send their parsed
//! arguments over the pipe, wait for a one-byte ack, and exit.

use std::{
    ffi::OsString,
    ffi::c_void,
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
            ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError,
            HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
                PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{
                CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcessToken,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, IsIconic, SW_RESTORE, SetForegroundWindow,
            ShowWindow,
        },
    },
    core::{PCWSTR, PWSTR},
};

use crate::launch::{Launch, parse_args};

/// Protocol version carried in every message.
const VERSION: u32 = 1;
/// Largest accepted JSON message.
const MAX_MESSAGE: usize = 64 * 1024;
const ACK: u8 = 1;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Mutex and pipe names, derived from the profile directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceNames {
    pub mutex: String,
    pub pipe: String,
}

impl InstanceNames {
    pub fn for_profile(dir: &Path) -> Self {
        // FNV-1a over the case-folded path: stable across runs, short, and not
        // a secret (the pipe is access-controlled, not obscured).
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in dir.to_string_lossy().to_lowercase().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let hash = format!("{hash:016x}");
        Self {
            mutex: format!("Local\\Manul.Instance.{hash}"),
            pipe: format!("\\\\.\\pipe\\Manul.Ipc.{hash}"),
        }
    }
}

impl InstanceNames {
    /// v0.1.9 H2: the Windows Hello key name for this profile's vault.
    pub fn hello_key(&self) -> String {
        let hash = self.mutex.rsplit('.').next().unwrap_or_default();
        format!("Manul.Vault.{hash}")
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Owns a kernel handle.
struct Owned(HANDLE);

// SAFETY: a kernel handle value can be used and closed from any thread.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Result of [`acquire`].
pub enum Instance {
    /// This process owns the profile. Keep the value alive for the process
    /// lifetime; the OS releases the mutex on exit or crash.
    Primary(PrimaryLock),
    /// Another process already owns the profile.
    Secondary,
}

pub struct PrimaryLock(#[allow(dead_code)] Owned);

/// Create the named mutex (must happen before the profile is touched).
pub fn acquire(names: &InstanceNames) -> io::Result<Instance> {
    let name = wide(&names.mutex);
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }?;
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let owned = Owned(handle);
    Ok(if exists {
        Instance::Secondary
    } else {
        Instance::Primary(PrimaryLock(owned))
    })
}

#[derive(Serialize, Deserialize)]
struct Message {
    v: u32,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    private: bool,
}

/// Serialize a launch, dropping trailing URLs until it fits the size cap.
fn encode(launch: &Launch) -> Vec<u8> {
    let mut urls = launch.urls.clone();
    loop {
        let message = Message {
            v: VERSION,
            urls: urls.clone(),
            private: launch.private,
        };
        let mut bytes = serde_json::to_vec(&message).unwrap_or_default();
        if bytes.len() <= MAX_MESSAGE || urls.pop().is_none() {
            bytes.push(b'\n');
            return bytes;
        }
    }
}

/// Parse and re-validate a pipe message. Never trusts the sender: every URL
/// goes through the same rules as the command line.
fn decode(bytes: &[u8]) -> Option<Launch> {
    if bytes.len() > MAX_MESSAGE {
        return None;
    }
    let message: Message = serde_json::from_slice(bytes).ok()?;
    if message.v != VERSION {
        return None;
    }
    let mut args: Vec<OsString> = Vec::new();
    if message.private {
        args.push("--private".into());
    }
    // `--` so a URL that looks like a flag is rejected, not interpreted.
    args.push("--".into());
    args.extend(message.urls.into_iter().map(OsString::from));
    Some(parse_args(&args))
}

// ---------------------------------------------------------------- overlapped I/O

/// Run one overlapped operation to completion, a timeout, or a stop request.
fn run_io(
    handle: HANDLE,
    deadline: Option<Instant>,
    stop: Option<&AtomicBool>,
    start: impl FnOnce(&mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<u32> {
    let event = Owned(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }?);
    let mut overlapped = OVERLAPPED {
        hEvent: event.0,
        ..Default::default()
    };
    let mut transferred = 0u32;
    match start(&mut overlapped) {
        Ok(()) => {}
        Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => loop {
            let slice = match deadline {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return cancel(handle, &mut overlapped, io::ErrorKind::TimedOut);
                    }
                    left.min(Duration::from_millis(100))
                }
                None => Duration::from_millis(100),
            };
            if unsafe { WaitForSingleObject(event.0, slice.as_millis() as u32) } == WAIT_OBJECT_0 {
                break;
            }
            if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
                return cancel(handle, &mut overlapped, io::ErrorKind::Interrupted);
            }
        },
        Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(0),
        Err(error) => return Err(error.into()),
    }
    unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, false) }?;
    Ok(transferred)
}

fn cancel(handle: HANDLE, overlapped: &mut OVERLAPPED, kind: io::ErrorKind) -> io::Result<u32> {
    unsafe {
        let _ = CancelIoEx(handle, Some(overlapped));
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(handle, overlapped, &mut ignored, true);
    }
    Err(kind.into())
}

fn read_some(handle: HANDLE, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
    run_io(handle, Some(deadline), None, |overlapped| unsafe {
        ReadFile(handle, Some(buf), None, Some(overlapped))
    })
    .map(|count| count as usize)
}

fn write_all(handle: HANDLE, bytes: &[u8], deadline: Instant) -> io::Result<()> {
    let mut sent = 0;
    while sent < bytes.len() {
        let chunk = &bytes[sent..];
        let count = run_io(handle, Some(deadline), None, |overlapped| unsafe {
            WriteFile(handle, Some(chunk), None, Some(overlapped))
        })?;
        if count == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        sent += count as usize;
    }
    Ok(())
}

// ---------------------------------------------------------------- security

/// SDDL granting generic-all to exactly one SID and nobody else (protected
/// DACL, no inheritance).
fn user_only_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

fn current_user_sid() -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned(token);
        let mut len = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
        // u64 backing keeps the TOKEN_USER view aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            len,
            &mut len,
        )?;
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

// ---------------------------------------------------------------- server

/// Running pipe listener. Dropping it stops the thread.
pub struct Listener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Create the pipe (current user only) and serve it on a background thread.
/// `handler` runs on that thread; it must only hand the `Launch` to the UI
/// thread (e.g. `slint::invoke_from_event_loop`), never touch UI objects.
pub fn start_listener(
    names: &InstanceNames,
    handler: impl Fn(Launch) + Send + 'static,
) -> io::Result<Listener> {
    let pipe = create_pipe(&names.pipe)?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("manul-ipc".into())
            .spawn(move || serve(&pipe, &stop, &handler))?
    };
    Ok(Listener {
        stop,
        thread: Some(thread),
    })
}

fn create_pipe(name: &str) -> io::Result<Owned> {
    let sddl = wide(&user_only_sddl(&current_user_sid()?));
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let name = wide(name);
        let handle = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            Some(&attributes),
        );
        let error = io::Error::last_os_error();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        if handle == INVALID_HANDLE_VALUE {
            return Err(error);
        }
        Ok(Owned(handle))
    }
}

fn serve(pipe: &Owned, stop: &AtomicBool, handler: &dyn Fn(Launch)) {
    while !stop.load(Ordering::Relaxed) {
        match run_io(pipe.0, None, Some(stop), |overlapped| unsafe {
            ConnectNamedPipe(pipe.0, Some(overlapped))
        }) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => break,
            Err(error) => {
                eprintln!("Manul: ipc accept failed: {error}");
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        }
        serve_client(pipe.0, handler);
        unsafe {
            let _ = DisconnectNamedPipe(pipe.0);
        }
    }
}

fn serve_client(pipe: HANDLE, handler: &dyn Fn(Launch)) {
    let deadline = Instant::now() + READ_TIMEOUT;
    let Some(body) = read_line(pipe, deadline) else {
        return;
    };
    let Some(launch) = decode(&body) else {
        eprintln!("Manul: ignored a malformed or unsupported launch message");
        return;
    };
    handler(launch);
    if write_all(pipe, &[ACK], deadline).is_ok() {
        // Let the client read the ack before the pipe is disconnected.
        let mut sink = [0u8; 1];
        let _ = read_some(pipe, &mut sink, Instant::now() + Duration::from_secs(2));
    }
}

/// Read up to the terminating newline. `None` on timeout, EOF without a
/// newline, or a message over the size cap.
fn read_line(pipe: HANDLE, deadline: Instant) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let count = read_some(pipe, &mut chunk, deadline).ok()?;
        if count == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..count]);
        if let Some(end) = data.iter().position(|&byte| byte == b'\n') {
            data.truncate(end);
            return (data.len() <= MAX_MESSAGE).then_some(data);
        }
        if data.len() > MAX_MESSAGE {
            return None;
        }
    }
}

// ---------------------------------------------------------------- client

/// How long the secondary waits for the primary.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    pub ack: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            ack: Duration::from_secs(5),
        }
    }
}

/// Forward `launch` to the running instance and wait for its ack.
pub fn forward(names: &InstanceNames, launch: &Launch, timeouts: Timeouts) -> io::Result<()> {
    unsafe {
        // Lets the primary bring its window to the foreground.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    send_raw(names, &encode(launch), timeouts).and_then(|acked| {
        if acked {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no acknowledgement from the running instance",
            ))
        }
    })
}

/// Connect (with retry), write `bytes`, and report whether the one-byte ack
/// arrived. Exposed to tests for malformed payloads.
fn send_raw(names: &InstanceNames, bytes: &[u8], timeouts: Timeouts) -> io::Result<bool> {
    let pipe = connect(&names.pipe, timeouts.connect)?;
    write_all(pipe.0, bytes, Instant::now() + READ_TIMEOUT)?;
    let mut ack = [0u8; 1];
    let acked = matches!(
        read_some(pipe.0, &mut ack, Instant::now() + timeouts.ack),
        Ok(1) if ack[0] == ACK
    );
    Ok(acked)
}

fn connect(pipe: &str, timeout: Duration) -> io::Result<Owned> {
    let name = wide(pipe);
    let deadline = Instant::now() + timeout;
    loop {
        let opened = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        };
        match opened {
            Ok(handle) => return Ok(Owned(handle)),
            Err(error)
                if (error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                    || error.code() == ERROR_PIPE_BUSY.to_hresult())
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

// ---------------------------------------------------------------- focus

/// Restore (if minimized) and foreground a window.
pub fn focus_window(hwnd: windows::Win32::Foundation::HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use windows::Win32::Security::{
        ACL_SIZE_INFORMATION, AclSizeInformation, GetAce, GetAclInformation,
    };

    use super::*;

    fn names(test: &str) -> InstanceNames {
        InstanceNames::for_profile(Path::new(&format!(
            "manul-test-profile-{}-{test}",
            std::process::id()
        )))
    }

    fn listen(names: &InstanceNames) -> (Listener, Receiver<Launch>) {
        let (sender, receiver) = channel();
        let listener = start_listener(names, move |launch| {
            let _ = sender.send(launch);
        })
        .expect("listener");
        (listener, receiver)
    }

    const QUICK: Timeouts = Timeouts {
        connect: Duration::from_secs(5),
        ack: Duration::from_secs(5),
    };

    #[test]
    fn names_are_stable_and_differ_per_profile() {
        let a = InstanceNames::for_profile(Path::new(r"C:\Users\x\AppData\Local\Manul"));
        let again = InstanceNames::for_profile(Path::new(r"c:\users\x\appdata\local\manul"));
        let other = InstanceNames::for_profile(Path::new(r"C:\Users\y\AppData\Local\Manul"));
        assert_eq!(a, again);
        assert_ne!(a, other);
        assert!(a.mutex.starts_with("Local\\Manul.Instance."));
        assert!(a.pipe.starts_with("\\\\.\\pipe\\Manul.Ipc."));
    }

    #[test]
    fn second_acquire_reports_already_exists() {
        let names = names("mutex");
        let first = acquire(&names).unwrap();
        assert!(matches!(first, Instance::Primary(_)));
        assert!(matches!(acquire(&names).unwrap(), Instance::Secondary));
        drop(first);
        // Released with the last handle: a new owner can take it.
        assert!(matches!(acquire(&names).unwrap(), Instance::Primary(_)));
    }

    #[test]
    fn launch_is_delivered_and_acked() {
        let names = names("deliver");
        let (_listener, received) = listen(&names);
        let launch = Launch {
            urls: vec!["https://example.com/a".into(), "http://b.example/".into()],
            private: true,
            rejected: vec![],
        };
        forward(&names, &launch, QUICK).unwrap();
        let got = received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.urls, launch.urls);
        assert!(got.private);

        // The same pipe keeps serving later launches, including an empty one.
        forward(&names, &Launch::default(), QUICK).unwrap();
        let empty = received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(empty.urls.is_empty() && !empty.private);
    }

    #[test]
    fn primary_revalidates_urls_from_the_pipe() {
        let names = names("revalidate");
        let (_listener, received) = listen(&names);
        let body = br#"{"v":1,"urls":["manul://settings","javascript:alert(1)","--private","https://ok.example/"],"private":false}"#;
        let mut payload = body.to_vec();
        payload.push(b'\n');
        assert!(send_raw(&names, &payload, QUICK).unwrap());
        let got = received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.urls, ["https://ok.example/"]);
        assert!(!got.private);
        assert_eq!(got.rejected.len(), 3);
    }

    #[test]
    fn malformed_oversized_and_unknown_version_are_dropped() {
        let names = names("drop");
        let (_listener, received) = listen(&names);

        let mut oversized = br#"{"v":1,"urls":["https://example.com/"],"pad":""#.to_vec();
        oversized.extend(std::iter::repeat_n(b'a', MAX_MESSAGE + 10));
        oversized.extend_from_slice(b"\"}\n");
        let cases: Vec<Vec<u8>> = vec![
            b"not json\n".to_vec(),
            b"{\"v\":1,\"urls\":\n".to_vec(),
            b"{\"v\":2,\"urls\":[\"https://example.com/\"]}\n".to_vec(),
            b"{\"urls\":[\"https://example.com/\"]}\n".to_vec(),
            b"\xff\xfe\n".to_vec(),
            oversized,
        ];
        for case in cases {
            // A dropped message gets no ack (the write itself may also fail
            // once the server disconnects).
            let acked = send_raw(&names, &case, QUICK).unwrap_or(false);
            assert!(!acked);
        }
        assert!(received.recv_timeout(Duration::from_millis(200)).is_err());

        // The listener survived all of that.
        forward(&names, &Launch::default(), QUICK).unwrap();
        assert!(received.recv_timeout(Duration::from_secs(2)).is_ok());
    }

    #[test]
    fn forward_without_a_primary_fails_after_the_connect_timeout() {
        let names = names("nobody");
        let timeouts = Timeouts {
            connect: Duration::from_millis(200),
            ack: Duration::from_millis(200),
        };
        let started = Instant::now();
        assert!(forward(&names, &Launch::default(), timeouts).is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn forward_times_out_when_the_primary_never_acks() {
        let names = names("silent");
        // A pipe that accepts but never answers.
        let pipe = create_pipe(&names.pipe).unwrap();
        let server = std::thread::spawn(move || {
            let pipe = pipe; // capture the whole Send wrapper
            let stop = AtomicBool::new(false);
            let _ = run_io(
                pipe.0,
                Some(Instant::now() + Duration::from_secs(5)),
                Some(&stop),
                |o| unsafe { ConnectNamedPipe(pipe.0, Some(o)) },
            );
            std::thread::sleep(Duration::from_secs(1));
        });
        let timeouts = Timeouts {
            connect: Duration::from_secs(2),
            ack: Duration::from_millis(300),
        };
        let error = forward(&names, &Launch::default(), timeouts).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        server.join().unwrap();
    }

    #[test]
    fn pipe_dacl_grants_only_the_current_user() {
        use windows::Win32::Security::{
            Authorization::{ConvertStringSidToSidW, GetSecurityInfo, SE_KERNEL_OBJECT},
            DACL_SECURITY_INFORMATION, EqualSid, PSID,
        };

        let names = names("security");
        let (_listener, _received) = listen(&names);
        let client = connect(&names.pipe, Duration::from_secs(2)).unwrap();
        unsafe {
            let mut dacl = std::ptr::null_mut();
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let status = GetSecurityInfo(
                client.0,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                Some(&mut descriptor),
            );
            assert!(status.is_ok(), "{status:?}");
            assert!(!dacl.is_null(), "pipe has no DACL (would be open to all)");

            let mut info = ACL_SIZE_INFORMATION::default();
            GetAclInformation(
                dacl,
                (&raw mut info).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
            .unwrap();
            assert_eq!(info.AceCount, 1, "exactly one ACE expected");

            let mut ace = std::ptr::null_mut();
            GetAce(dacl, 0, &mut ace).unwrap();
            // ACCESS_ALLOWED_ACE: header (4) + mask (4), then the SID.
            let ace_sid = PSID(ace.cast::<u8>().add(8).cast());
            let mut user = PSID::default();
            let sid_text = wide(&current_user_sid().unwrap());
            ConvertStringSidToSidW(PCWSTR(sid_text.as_ptr()), &mut user).unwrap();
            assert!(
                EqualSid(ace_sid, user).is_ok(),
                "ACE is not the current user"
            );
            let _ = LocalFree(Some(HLOCAL(user.0)));
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
    }

    #[test]
    fn sddl_names_one_sid_with_a_protected_dacl() {
        assert_eq!(user_only_sddl("S-1-5-21-1"), "D:P(A;;GA;;;S-1-5-21-1)");
    }

    #[test]
    fn encode_drops_urls_that_would_overflow_the_cap() {
        let long = format!("https://example.com/{}", "a".repeat(8000));
        let launch = Launch {
            urls: vec![long; 10],
            private: false,
            rejected: vec![],
        };
        let bytes = encode(&launch);
        assert!(bytes.len() <= MAX_MESSAGE + 1);
        assert_eq!(bytes.last(), Some(&b'\n'));
        let decoded = decode(&bytes[..bytes.len() - 1]).unwrap();
        assert!(!decoded.urls.is_empty() && decoded.urls.len() < 10);
    }
}
