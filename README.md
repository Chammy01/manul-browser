# Manul

https://github.com/user-attachments/assets/be842971-6df7-46ef-b1d7-7263b16775af

**[Download v0.2.2](https://github.com/Chammy01/manul-browser/releases/tag/v0.2.2)** · Video not playing? [Open the MP4](https://github.com/Chammy01/manul-browser/releases/download/v0.1.2/manul-demo.mp4)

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

**Browsing**
- Tabs: pin, mute, drag to reorder, duplicate, sleep, per-tab memory view, and an optional vertical
  sidebar (Settings -> Tabs & memory).
- Address bar with suggestions: open tabs, bookmarks, history with inline completion, and recent
  searches. Command palette, find in page, bookmarks (import and export), history, and downloads
  with pause/resume and SHA-256.
- Reader view (`Ctrl+Alt+R`, images blocked until you load them) and Element Zapper (`Alt+Shift+Z`).
- Crash and hang recovery with session restore.

**Privacy and security**
- Shields: ad and tracker blocking, plus uBlock Origin scriptlets for YouTube ads.
- Per-site fingerprint protection, cookie auto-delete, and an optional strict DNS-over-HTTPS mode.
- Containers keep sites' cookies and storage apart. Private windows record nothing: no history,
  no searches, no saved passwords.
- Saved passwords are encrypted (AES-256-GCM) and unlocked with Windows Hello. Manul can suggest a
  strong password on sign-up forms. See [Saved passwords](#saved-passwords).
- Updates are only installed after you click, and only if the checksums carry a valid signature from
  Manul's release keys.
- The Windows build is hardened with Control Flow Guard and restricted DLL loading.

**Looks**
- Six themes: Manul Dark (default), Liquid Glass, Kawaii, Sci-Fi, Cozy Cottage and Old-School.
  Each has its own new tab page with favorite and recent sites (pin, hide with Undo, full keyboard
  control) over a subtle animated background that pauses when you stop using it. See
  [Themes](#themes).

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

Pick one of two downloads from the [v0.2.2 release](https://github.com/Chammy01/manul-browser/releases/tag/v0.2.2):

- **Installer:** `ManulSetup-0.2.2.exe`. Installs for your user without admin rights, adds a Start
  Menu shortcut (and an optional desktop shortcut) and an uninstall entry in Settings -> Apps.
  Uninstalling asks whether to also delete your profile.
- **Portable zip:** `manul-v0.2.2-win-x64.zip`. Extract it anywhere and run `manul.exe`.

Check either file against `SHA256SUMS.txt`, for example
`certutil -hashfile ManulSetup-0.2.2.exe SHA256`. Since v0.1.9 every release also carries
`SHA256SUMS.txt.sig`, an Ed25519 signature over the checksum list.

Good to know:

- Needs the Microsoft Edge WebView2 Runtime, which is preinstalled on Windows 11.
- The installer and exe are not code-signed with a Windows certificate, so SmartScreen warns on
  first run: click **More info -> Run anyway**.
- Manul checks GitHub once a day for a new release (turn it off in Settings -> About). **Check for
  updates** there checks right away.
- Updates install only after you click **Download & restart to update**. Manul verifies the
  installer against a signed `SHA256SUMS.txt` (release keys are built into the app), then upgrades
  and reopens with your tabs.
- The portable zip only links to the release page: replace the exe to update.
- The installer registers Manul under Windows Settings -> Default apps (you still pick it there, see
  [`docs/default-browser-spec.md`](docs/default-browser-spec.md)); the zip registers nothing.

Release notes: [`docs/release-notes-v0.2.2.md`](docs/release-notes-v0.2.2.md).

## Saved passwords

**How they are protected**
- Passwords are encrypted with AES-256-GCM under a random vault key, and each one is bound to its
  site and username.
- The vault key is wrapped by a secret that only a Windows Hello approval can produce.
- After one approval the key stays in memory for 5 minutes of inactivity, and locks at once when
  Windows locks (Win+L).
- Without Windows Hello on the PC, passwords are protected by your Windows account only (any program
  running as you can read them). Manul upgrades them the first time you use Windows Hello for
  Reveal, Copy, Edit or Import.

**What you can do**
- Save a password after logging in (never in private windows) and fill it later.
- On sign-up forms, pick **Suggest a strong password** from the key button.
- On the Passwords page: generate strong passwords (no unlock needed), check locally for weak or
  reused ones, import, and export to a plaintext CSV after a fresh Windows Hello prompt. Exported
  formula-looking fields are apostrophe-prefixed so spreadsheets cannot run them, and Manul's
  importer reverses that.

**Compatibility**
- Manul v0.1.9 and earlier cannot open a profile that v0.1.10 or later has used (the database
  schema changed).
- Manul v0.1.8 and earlier cannot read passwords after the Windows Hello upgrade.

**Residual risks**
- The Windows Hello key belongs to your Windows user profile, not to the Manul program file, so
  another program running as you can ask Windows to show a Windows Hello prompt for it. Manul only
  prompts after something you did and shows "Waiting for Windows Hello..." while it waits; deny any
  prompt you did not start.
- Malware that reads Manul's memory while the vault is unlocked can also get the key.
- Resetting Windows Hello or the TPM can make saved passwords unrecoverable (the Passwords page has
  "Reset vault"), so keep your sign-in info somewhere else too.

## Known limitations

- Shields runs uBlock Origin scriptlets (pinned uBO 1.77.4, refreshed from a signed manifest, see
  [`docs/shields-scriptlets.md`](docs/shields-scriptlets.md)) to remove YouTube ad data on
  youtube.com and youtube-nocookie.com.
- Scriptlets run only from the two official uBlock lists, use hash-checked code, and apply wherever
  those lists target. They are on by default; turn them off in Settings -> Filter lists for strict
  mode (YouTube video ads then come back).
- Embedded players on other sites are not covered (WebView2 has no per-frame document-start script
  API), and YouTube can change how it serves ads at any time.

## Build from source

```
cargo build --release -p manul
```

The binary lands in `target/release/manul.exe`. The demo video is rendered from [`tools/promo`](tools/promo/README.md) with headless Chrome and ffmpeg.

## License

Copyright (C) 2026 Sam Richard Jomento. Licensed under the GNU General Public License v3.0 or
later ([`LICENSE`](LICENSE)). Slint is used under its GPLv3 option.
