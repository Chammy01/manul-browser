# Manul v0.1.6

Installed copies of Manul can now update themselves when you ask them to. Shields, the
trusted-scriptlet policy and window behaviour are unchanged from [v0.1.5](release-notes-v0.1.5.md).

## Changes

- **Download & restart to update (installer copies only).** When the daily check finds a newer
  release, the menu shows "Update to vX.Y.Z". Clicking it opens Settings -> About, which offers
  **Download & restart to update**.
  - Manul asks before it closes. It warns when private windows would close (their tabs are not
    saved) and when downloads in progress would be interrupted.
  - Nothing is downloaded until you confirm. There are no background downloads.
  - Manul downloads `ManulSetup-X.Y.Z.exe` and `SHA256SUMS.txt` from that GitHub release. It checks
    the installer's SHA-256 before running anything. If the checksum is missing or does not match,
    the file is deleted, nothing is installed, and Settings says why.
  - When the check passes, Manul saves every window and closes. The installer then upgrades in
    place and reopens Manul. You will see Inno Setup's progress window, and any installer error
    stays visible.
  - The first launch after an update restores your tabs even if Settings -> On startup is
    "New tab". Your profile is not touched.
  - You can cancel during the download. If it fails, Settings shows **Try again** and the release
    page link.
- **Portable and all-users copies are unchanged.** They keep the "View release" link and never run
  an installer. Manul only offers to update itself when it was installed for your user and is
  running from that install folder, so updating never asks for admin rights.

## Security scope (read this)

The SHA-256 check protects against **corrupted or truncated downloads**. It does **not** prove who
built the installer: anyone able to publish a release on the repository could also publish a
matching `SHA256SUMS.txt`. The installer is still not code-signed. Files Manul downloads this way
carry no "downloaded from the internet" mark, so SmartScreen does not prompt for them. That is why
the checksum check is mandatory. Authenticode signing is planned for a later release.

## First update

v0.1.5 and earlier cannot update themselves. Install v0.1.6 once by hand (run
`ManulSetup-0.1.6.exe` over your current install). From then on, newer releases can be installed
from inside Manul.

## Project

- `tools/installer/build.ps1 -Zip` now builds the installer and the portable zip and writes
  `SHA256SUMS.txt`, in the exact `<hash> *<name>` format the updater reads.
- Installer:
  - A new `[Run]` entry relaunches Manul only for in-app updates (`/MANULUPDATE=1`), including
    silent ones.
  - The WebView2 warning can now be suppressed in silent mode.
  - `RestartApplications` stays off, because it cannot relaunch an app that already exited.
- New direct dependency: `sha2`, which was already in the lockfile, so no new crates were added.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --workspace`: 237 passed, 1 ignored (the network test, unchanged). The 14 new tests
  cover:
  - checksum-file parsing, including the real v0.1.5 file, text and binary modes, upper-case hex,
    CRLF, a BOM, comments, a missing entry, case and path look-alikes, duplicate entries and
    malformed lines
  - streaming hashing in uneven chunks against a known SHA-256 vector
  - a mismatched download being deleted
  - no installer request without a checksum
  - the size cap and cancellation
  - asset names and URLs built from version numbers only
  - installed vs portable detection (trailing backslash, case, `\\?\`, prefix folders)
  - the one-shot restore flag
  - the installer arguments
- `cargo audit --deny unsound --deny yanked`: no vulnerabilities, unsound or yanked crates. The
  same seven transitive "unmaintained" warnings as v0.1.5 remain.
- No installer was run and no desktop GUI automation was used. The registry read, the installer
  handoff and the relaunch need a hand test (see `docs/v0.1.6-spec.md`, section 11).

## Download and run

- `ManulSetup-0.1.6.exe` (installer). Per-user install, no admin rights. Running it over an earlier
  version upgrades it in place.
- `manul-v0.1.6-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11 and not
  bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway).
  Windows 11 only.

## Known limitations

Unchanged from v0.1.5, plus:

- If the installer fails after Manul has closed, Inno Setup shows the error and keeps the previous
  version. Manul does not reopen by itself, so start it again.
- With more than one normal window open, the update restart restores one session, the same as any
  other restart (all normal windows share one session store).
- The updater, like the daily check, honours only the `HTTPS_PROXY` environment variable, not the
  Windows system proxy.
