# Manul v0.1.5

Fixes links opened from other apps being lost when only a Private window is open, and makes the
dependency audit in CI a real check. Shields, the trusted-scriptlet policy and the update notice
are unchanged from [v0.1.4](release-notes-v0.1.4.md).

## Changes

- **Links from other apps are no longer lost when only a Private window is open.** Before this
  release, if you closed the normal window and kept a Private window open, a link clicked in another
  app (or an `.html` file opened from Explorer) went to the closed window. Nothing appeared on
  screen. Manul now opens a new normal window for the link and brings it to the front.
  - The new window follows Settings -> On startup. With "Restore session" it brings back the tabs
    you had when you closed the normal window, then opens the link as the active tab.
  - Private windows still never receive links from other apps. Use `manul.exe --private <url>` for
    that.
  - Clicking the Manul icon again when only a Private window is open now also opens a normal window,
    instead of doing nothing.
- **With more than one normal window open, links go to the one you used last.** Before, they always
  went to the first one.

## Dependencies

- Removed the unused `csv` dependency, which also drops `csv-core` and `ryu` from the lockfile.
- `pin-project-lite` is at 0.2.19, which is not yanked. `cargo update -p pin-project-lite` changed
  nothing.
- `cargo audit --deny unsound --deny yanked` finds no vulnerabilities, no unsound crates and no
  yanked crates. The same seven "unmaintained" warnings as v0.1.4 remain (`bincode`, `chrono`,
  `pin-utils`, `ttf-parser`, `zbus_names`, `zvariant`, `zvariant_derive`). They are transitive,
  have no fixed version and are not vulnerabilities.

## Project

- CI: the dependency audit now runs `cargo audit --deny unsound --deny yanked` directly. It
  previously used `rustsec/audit-check`, which failed on v0.1.4 only because the workflow may not
  create check runs. The audit is no longer advisory: a vulnerability, unsound crate or yanked
  crate fails the job. It also runs weekly (Mondays 03:00 UTC), so new advisories show up between
  pushes. `actions/checkout` was moved to v5 because GitHub deprecated Node 20.
- The first CI run, on v0.1.4, passed format, clippy and tests on `windows-latest`.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.
- `cargo test --workspace`: 223 passed, 1 ignored (the network test, unchanged).
- New tests cover how Manul picks the window for a link:
  - no window, or only a Private window, opens a normal window
  - a closed normal window is never used
  - the most recently focused normal window wins
  - a window that is still starting up counts as open
  - `--private` always opens a Private window
- No desktop GUI automation was used. Test the window behaviour by hand: open a Private window,
  close the normal one, then click a link in another app.

## Download and run

- `ManulSetup-0.1.5.exe` (installer). Per-user install, no admin rights. Running it over an earlier
  version upgrades it in place.
- `manul-v0.1.5-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, preinstalled on Windows 11, not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). No
  auto-updater. Windows 11 only.

## Known limitations

Unchanged from v0.1.4: YouTube can change how it serves ads, embeds on `youtube-nocookie.com` are
not covered, the scriptlet library is pinned and not refreshed automatically, and trusted scriptlets
apply to every site the two uBlock Origin lists target.

- A closed window's memory is kept until Manul exits. Its web pages are freed, but the window
  itself is not. This is an old issue, now noted.

## Notes

- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). Source:
  https://github.com/Chammy01/manul-browser
