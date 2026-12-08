# Default-browser support (Phase 2) - implementation spec

Status: implemented in v0.1.1. Scope: Balanced. Prerequisite for registering Manul in Windows
Settings -> Default apps. Today `manul.exe` ignores argv and has no single-instance guard
(`crates/app/src/main.rs`), so a registered handler would start Manul without opening the link,
and a second launch would fight the running instance for the same profile.

## Goals / non-goals

- Goals: open `http(s)` URLs and local `.html`/`.htm` files passed on the command line; one
  running instance per profile that receives later launches; Default apps registration by the
  installer with clean removal.
- Non-goals: other file types, jump lists, Windows 10, setting the default programmatically
  (Windows protects `UserChoice`; the user picks Manul in Settings), a `--new-window` flag,
  multi-profile.

## 1. CLI URL invocation (`crates/app`)

New module `launch.rs` with a pure function `parse_args(args: &[OsString]) -> Launch`, where
`Launch { urls: Vec<String>, private: bool, rejected: Vec<String> }`. No I/O except the file
existence check, so it is unit-testable.

- Flags: `--private` (open the URLs in a Private window). Unknown flags are ignored. `--` ends
  flags.
- Accepted per argument, in order:
  - `http://` / `https://` (case-insensitive scheme): must parse with `url::Url`, have a host,
    no userinfo; the normalized serialization is used.
  - A local path ending in `.html` / `.htm` (case-insensitive): `C:\x\y.html`, a UNC path, or a
    `file:///` URL for such a file. It must exist and be a file. It is converted to a
    percent-encoded `file:///` URL via `Url::from_file_path`. Directories and other extensions
    are rejected.
- Rejected (never reach the engine): `manul://`, `about:`, `view-source:`, `javascript:`,
  `data:`, `blob:`, `ftp:`, bare words (never turned into a search, unlike the omnibox), empty
  strings, embedded control characters, arguments over 8192 chars. At most 10 URLs are taken;
  the rest are dropped.
- Do not route CLI input through `manul_engine::resolve_input` (it accepts `manul:`, `about:`,
  `view-source:`, and search terms).
- Windows passes the clicked link as the single `%1` argument; always quote it in the registry
  command so spaces and `&` survive.

Applying a `Launch` (first instance): after normal startup and session restore, open each URL
in a new tab in the Normal window (`Browser::open_tab_in`, `browser.rs`) and activate the last
one. Restored tabs are kept. With `private`, call `App::open_window(WindowKind::Private)` and
open the URLs there. If every argument was rejected, start normally and log the rejection to
stderr; do not show a dialog for an invalid argument.

## 2. Single-instance forwarding (`crates/app`)

New module `instance.rs`. Names derive from the profile directory so a test can use its own:
`InstanceNames::for_profile(dir) -> { mutex, pipe }`, using a short hash of the directory:
`Local\Manul.Instance.<hash>` and `\\.\pipe\Manul.Ipc.<hash>`. `Local\` scopes the mutex to the
login session.

Startup order in `main` (the mutex must be taken before `profile::resolve`, which renames the
legacy Velin profile):

1. Compute the profile directory path without touching it, then `CreateMutexW`.
2. `ERROR_ALREADY_EXISTS` -> secondary: call `AllowSetForegroundWindow(ASFW_ANY)`, connect to the
   pipe, send the message, wait for a one-byte ack (5 s timeout), `exit(0)`. Retry the connect for
   up to 5 s (50 ms steps) because the primary may not be listening yet. If the pipe never
   appears or the ack times out, show `show_startup_error` ("Manul is already running but is not
   responding") and exit 1. Never start a second engine on the same profile.
3. Otherwise primary: keep the mutex handle for the process lifetime and start the pipe listener
   thread before opening the first window. The mutex is released by the OS on crash, so there is
   no stale lock.
4. Launching with no URLs while an instance runs still forwards an empty message, so the running
   window is restored and focused.

Pipe: byte mode, `PIPE_REJECT_REMOTE_CLIENTS`, one client at a time, security descriptor
granting only the current user. Message: one UTF-8 JSON object, at most 64 KiB:
`{"v":1,"urls":["https://..."],"private":false}`. The primary re-validates every URL with the
same `parse_args` rules (do not trust the pipe), ignores unknown versions, replies `1` after
queuing, and drops malformed or oversized messages.

Cross-thread rule: Slint and WebView2 objects are single-threaded. The listener thread only
sends the parsed `Launch` through `slint::invoke_from_event_loop`; the closure opens tabs and
focuses. Focus: restore if minimized (`ShowWindow(SW_RESTORE)`), then `SetForegroundWindow` on
the window the user last used (private windows are not targeted unless `private` is set). The
secondary's `AllowSetForegroundWindow` is what lets this succeed.

New `windows` crate features for `crates/app/Cargo.toml`: `Win32_System_Threading`,
`Win32_System_Pipes`, `Win32_Storage_FileSystem`, `Win32_Security`, `Win32_System_IO`. Add `url`
if it is not already a dependency of `app`.

## 3. Windows Default apps integration (`tools/installer/manul.iss`)

Per-user only (HKCU, no admin). Add `ChangesAssociations=yes` and a `[Registry]` block, every key
with `uninsdeletekey`:

- `HKCU\Software\Classes\ManulHTML`: `shell\open\command` = `"{app}\manul.exe" "%1"`,
  `DefaultIcon` = `{app}\manul.exe,0`, friendly name "Manul HTML Document".
- `HKCU\Software\Classes\ManulURL`: same, with `URL Protocol` = "".
- `HKCU\Software\Clients\StartMenuInternet\Manul`: default value "Manul";
  `Capabilities` (`ApplicationName`, `ApplicationDescription`, `ApplicationIcon`),
  `Capabilities\URLAssociations` (`http`, `https` -> `ManulURL`),
  `Capabilities\FileAssociations` (`.html`, `.htm` -> `ManulHTML`),
  `Capabilities\StartMenu` = "Manul", `shell\open\command` = `"{app}\manul.exe"`.
- `HKCU\Software\RegisteredApplications`: value `Manul` =
  `Software\Clients\StartMenuInternet\Manul\Capabilities` (`uninsdeletevalue`).
- Finish page: optional unchecked-by-default entry that opens `ms-settings:defaultapps`
  (`shellexec postinstall`). The installer never writes `UserChoice`.
- Uninstall removes all of the above; an existing default selection then falls back to Windows.
- Bump `AppVersion` to the release that ships the app change, and keep the same `AppId` so
  installs upgrade in place.

## 4. Verification (AGENTS.md rule 11: no desktop GUI automation)

Automated, headless, in-process only:

- `launch.rs` unit tests: the accepted/rejected matrix above (each scheme, UNC and drive paths,
  paths with spaces and `&`, `.HTML` casing, directory, missing file, control characters,
  8193-char argument, 11 URLs, `--private`, `--`).
- `instance.rs` tests: use `InstanceNames` with a unique per-test suffix. One test thread runs the
  primary listener against a channel (no Slint, no window); another acts as the secondary. Assert:
  the message arrives, the ack returns, a second mutex create reports already-exists, malformed
  and oversized messages are dropped, an unknown `v` is ignored, and the pipe's security
  descriptor grants only the current user (assert the descriptor, not a second account).
- Installer: `build.ps1` compiles; `/CURRENTUSER /VERYSILENT` install into a temp directory, then
  `reg query` asserts every key above; uninstall, then assert they are gone. Always pass
  `/CURRENTUSER`, otherwise Setup waits on the install-mode dialog.
- Gate: `cargo fmt`, `cargo clippy -D warnings`, workspace tests, release build.

Manual (by the user, not automated): select Manul in Settings -> Default apps, click an `https`
link in another app and open a `.html` file from Explorer, once with Manul closed and once open;
confirm a new tab opens and the window focuses.

## 5. Risks

- SmartScreen and the unsigned exe do not change; registration does not help there.
- Windows 11 may show its own "keep using Edge?" prompts; out of our control.
- A hung primary (event loop blocked) makes forwarded launches wait out the ack timeout, then show
  the same error dialog as step 2.
- Taking the mutex before `profile::resolve` is a startup-order change; keep it the first
  statement after argv parsing and cover it with the instance tests.

## 6. Effort and dispatch

Balanced: one worker for `launch.rs`, `instance.rs` and the `main.rs` wiring (about a day with
review) plus a small installer change. Per AGENTS.md rule 2, confirm worker count and models with
the user before dispatching.
