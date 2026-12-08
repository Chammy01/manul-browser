# Manul v0.1.4

Keeps the filter lists fresh while Manul stays open, adds an opt-out "new version" notice, and shows
what Shields has loaded. Blocking behaviour and the trusted-scriptlet policy are unchanged from
[v0.1.3](release-notes-v0.1.3.md).

## Changes

- **Filter lists refresh while Manul is open.** Until now lists were refreshed only at launch, so a
  browser left open for days kept day-old rules. Manul now re-checks every 3 hours and downloads when
  the lists are older than 24 hours. Two windows never download at the same time, and private windows
  never start a download.
- **A failed refresh no longer drops a list.** If a list that is already in use (for example uBlock
  filters - Quick fixes) cannot be downloaded, Manul keeps the previous lists as they are and tries
  again at the next check. Before, the failed list was left out of the new set. The reason is shown
  in Settings.
- **Update notice (new network request, on by default).** Once every 24 hours at start-up, Manul asks
  the GitHub releases API for `Chammy01/manul-browser` whether a newer version exists. If so, the menu
  and Settings show "vX.Y.Z available" and link to the release page. Nothing is downloaded or
  installed.
  - **Upgraders are included:** the check is on for existing profiles too, so the first start of
    v0.1.4 makes one request to GitHub without asking.
  - What GitHub sees: your IP address and the generic user agent `Manul`. No version, no profile data.
  - A failed or offline check is silent and tries again at the next start.
  - **Turn it off:** Settings -> About -> "Check for new versions". When off, Manul makes no such
    request and hides any stored notice.
  - Turning it on again takes effect at the next start.
- **Shields list status in Settings -> Filter lists.** Each list with its rule count (the two
  uBlock Origin lists that may use trusted scriptlets are marked), the time of the last update, the
  scriptlet library state (loaded, not downloaded yet, or failed and retried later) and the last
  update error. **Update now** was already there.

## Dependencies

`cargo audit` found three advisories in `serde_json` 1.0.154 (RUSTSEC-2026-0649, -0650, -0659; one
is a stack overflow when parsing untrusted JSON, relevant now that Manul parses the GitHub reply).
Updated to 1.0.157 (lockfile only). Seven "unmaintained" warnings remain
(`bincode`, `chrono`, `pin-utils`, `ttf-parser`, `zbus_names`, `zvariant`, `zvariant_derive`); they
come from dependencies of the UI and runtime libraries, have no fixed version, and are not
vulnerabilities.

## Project

- Continuous integration: `.github/workflows/ci.yml` runs format, clippy `-D warnings` and tests on
  Windows for every push to `main` and every pull request, plus an advisory dependency audit.
- `docs/memory.md` and the README table have refreshed memory numbers (median of five runs: Manul
  100.8 / 142.9 / 257.2 MiB against Brave 145.7 / 292.3 / 450.2 MiB at 1 / 5 / 10 tabs). They were
  measured on the v0.1.4 candidate, not on v0.1.3, and the 10-tab spread was narrower than before.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.
- `cargo test --workspace`: 219 passed, 1 ignored (the network test, run separately against the
  live lists: passed in 4 of 5 runs; the one failing run's output was not captured, and the four
  after it passed, so it was most likely a failed list download).
- `cargo audit`: see Dependencies below.
- New tests cover: the refresh decision (due, idle, normal window), the slot freed when a window
  closes mid-download, a failed cached list keeping the old lists, a new list failing alone being
  skipped, scriptlet library status, release tag parsing and comparison (`0.1.9` vs `0.1.10`), the
  24-hour gate, "off" making no request, failures leaving the stored notice alone, a stored notice
  hiding once the app is updated, and the new setting's default and storage.
- Not tested by hand yet: the menu row, the Settings page layout and a real update check against
  GitHub (there is no newer release to find until the next one is published).

## Download and run

- `ManulSetup-0.1.4.exe` (installer). Per-user install, no admin rights. Running it over an earlier
  version upgrades in place.
- `manul-v0.1.4-win-x64.zip` (portable). Extract anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, preinstalled on Windows 11, not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). No
  auto-updater. Windows 11 only.

## Known limitations

Unchanged from v0.1.3: YouTube can change how it serves ads, embeds on `youtube-nocookie.com` are
not covered, the scriptlet library is pinned and not refreshed automatically, and trusted scriptlets
apply to every site the two uBlock Origin lists target.

- The list status shows one "last updated" time for all lists, because they are downloaded together.
- The last update error is kept only while Manul runs.

## Notes

- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). Source:
  https://github.com/Chammy01/manul-browser
