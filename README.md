# Manul

https://github.com/user-attachments/assets/be842971-6df7-46ef-b1d7-7263b16775af

**[Download v0.1.12](https://github.com/Chammy01/manul-browser/releases/tag/v0.1.12)** · Video not playing? [Open the MP4](https://github.com/Chammy01/manul-browser/releases/download/v0.1.2/manul-demo.mp4)

A Windows 11 browser built to stay light: a native [Slint](https://slint.dev) interface written in
Rust over the Chromium-based Microsoft Edge WebView2 engine. Low memory use is the primary goal.

## Memory

Median private working set over the whole process tree, five runs, every tab visited once
(Windows 11 build 26300, Brave 158, measured 2026-12-09 on the v0.1.4 candidate). Full method and
the earlier v0.1.0 numbers: [`docs/memory.md`](docs/memory.md).

| Tabs | Manul (MiB) | Brave (MiB) |
| ---: | ---: | ---: |
| 1 | 100.8 | 145.7 |
| 5 | 142.9 | 292.3 |
| 10 | 257.2 | 450.2 |

At 10 tabs Manul's five samples ranged 233-281 MiB. Earlier runs on the same machine were wider
(363-562 MiB), so treat single numbers with care.

## Features

Tabs (pin, mute, drag-reorder, duplicate, sleep; optional vertical sidebar via Settings -> Tabs & memory), find in page, command palette, bookmarks (import and export),
history, downloads (pause/resume, SHA-256), containers, private windows, Shields (ad and tracker
blocking), strict DNS-over-HTTPS option, cookie auto-delete, per-site fingerprint protection,
Element Zapper (`Alt+Shift+Z`), Reader view (`Ctrl+Alt+R`, images blocked until you load them),
per-tab memory view, crash and hang recovery with session restore,
and address-bar suggestions — switch to an open tab, bookmarks, history with inline completion and
recent searches (never recorded in private windows; toggle and
clear them in Settings -> Search engine, and Clear browsing data removes them too). Six themes
(Settings -> Appearance): Manul Dark (default), Liquid Glass, Kawaii, Sci-Fi, Cozy Cottage and
Old-School. Each theme has its own new tab page: favorite and recent sites (pin, hide with Undo,
full keyboard control) in a sideways-scrolling strip in five themes (Manul Dark keeps its
coverflow gallery) over an animated background that pauses 25 s after your last input.

## Themes

Pick one in Settings -> Appearance; it applies at once to every window and Manul page.

| Manul Dark (default) | Liquid Glass |
| :---: | :---: |
| ![Manul Dark theme](docs/screenshots/themes/manul.png) | ![Liquid Glass theme](docs/screenshots/themes/glass.png) |
| **Kawaii** | **Sci-Fi** |
| ![Kawaii theme](docs/screenshots/themes/kawaii.png) | ![Sci-Fi theme](docs/screenshots/themes/scifi.png) |
| **Cozy Cottage** | **Old-School** |
| ![Cozy Cottage theme](docs/screenshots/themes/cottage.png) | ![Old-School theme](docs/screenshots/themes/retro.png) |

Rendered off-screen from the v0.1.7 code; v0.1.8 redesigned the new tab page for each theme.

## Install

Pick one of two downloads from the [v0.1.12 release](https://github.com/Chammy01/manul-browser/releases/tag/v0.1.12):

- **Installer:** `ManulSetup-0.1.12.exe`. Installs for your user without admin rights, adds a Start
  Menu shortcut (and an optional desktop shortcut) and an uninstall entry in Settings -> Apps.
  Uninstalling asks whether to also delete your profile.
- **Portable zip:** `manul-v0.1.12-win-x64.zip`. Extract it anywhere and run `manul.exe`.

Check either file against `SHA256SUMS.txt`, for example
`certutil -hashfile ManulSetup-0.1.12.exe SHA256`. Since v0.1.9 every release also carries
`SHA256SUMS.txt.sig`, an Ed25519 signature over the checksum list.

You need the Microsoft Edge WebView2 Runtime, which comes preinstalled on Windows 11. **The
installer and the exe are not code-signed with a Windows certificate**, so Windows SmartScreen will
warn on first run: click **More info -> Run anyway**. Manul asks GitHub once a day whether a newer
release exists and shows it in the menu and Settings -> About (turn this off there). Installed copies
offer **Download & restart to update**, and **Check for updates** in Settings -> About checks right
away (even with the daily check off) and updates the same way, asking first if private windows or
downloads would be closed. Manul downloads the installer only after one of those clicks, checks
that `SHA256SUMS.txt` carries a valid signature from Manul's release keys (built into the app), checks
the installer against it, closes, upgrades and reopens with your tabs. Updates from v0.1.8 or earlier
still use the old checksum-only check once; from v0.1.9 on, an unsigned or wrongly signed
release is refused.
The portable zip only links to the release page: replace the exe to update.
The installer registers Manul in Windows Settings -> Default apps (you still pick it there; see
[`docs/default-browser-spec.md`](docs/default-browser-spec.md)). The portable zip does not
register anything. Release notes: [`docs/release-notes-v0.1.12.md`](docs/release-notes-v0.1.12.md).

## Saved passwords

Saved passwords are encrypted with AES-256-GCM under a random vault key. That key is wrapped by a
secret that only a Windows Hello approval can produce, and each password is bound to its site and
username. After you approve Windows Hello once, the key stays in memory for 5 minutes of inactivity,
and locks at once when Windows locks (Win+L).
The Passwords page can also generate strong passwords (length and character classes, no unlock needed), export all saved passwords to a plaintext CSV after a fresh Windows Hello prompt (formula-looking fields are apostrophe-prefixed so spreadsheets cannot execute them, and Manul's importer reverses that), and check locally for weak or reused passwords.
Manul v0.1.9 and earlier cannot open a profile that v0.1.10 has used (the database schema changed again), and
Manul v0.1.8 and earlier also cannot read passwords after the Windows Hello upgrade. Without Windows Hello on the PC, passwords stay protected by your Windows account only (any program
running as you can read them), and Manul upgrades them the first time you use Windows Hello for
Reveal, Copy, Edit or Import.

Residual risks: the Windows Hello key belongs to your Windows user profile, not to the Manul program
file, so a different program running as you can ask Windows to show a Windows Hello prompt for it.
Manul only prompts after something you did and shows "Waiting for Windows Hello..." while it waits;
deny any prompt you did not start. Malware that reads Manul's memory while the vault is unlocked can
also get the key. Resetting Windows Hello or the TPM can make saved passwords unrecoverable (the Passwords
page has "Reset vault"), so keep your sign-in info somewhere else too.

## Known limitations

Shields runs uBlock Origin scriptlets (built-in pin uBO 1.77.4, refreshable between releases
from a signed manifest, see [`docs/shields-scriptlets.md`](docs/shields-scriptlets.md)) to remove
YouTube's ad data on youtube.com and direct `youtube-nocookie.com` pages. This relies on trusted
scriptlets, which run only from the two official uBlock Origin lists ("uBlock filters" and
"Quick fixes"), use pinned/signed and hash-checked scriptlet code, and apply wherever those
lists target, not only YouTube. They are on by default; turn them off in Settings -> Filter lists
for strict mode (YouTube video ads then come back).
Embedded players on other sites' pages are not covered (WebView2 offers no per-frame
document-start script API), and YouTube can change how it serves ads at any time.

## Build from source

```
cargo build --release -p manul
```

The binary lands in `target/release/manul.exe`. The demo video is rendered from [`tools/promo`](tools/promo/README.md) with headless Chrome and ffmpeg.

## License

Copyright (C) 2026 Sam Richard Jomento. Licensed under the GNU General Public License v3.0 or
later ([`LICENSE`](LICENSE)). Slint is used under its GPLv3 option.
