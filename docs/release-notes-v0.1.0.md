# Manul v0.1.0

First release of Manul: a Windows 11 browser built on WebView2 (Chromium) with a native Slint
interface, designed around low memory use.

## Download and run

- `ManulSetup-0.1.0.exe` (installer). Per-user install, no admin rights, Start Menu shortcut,
  optional desktop shortcut, uninstall entry; uninstall asks before deleting your profile.
- `manul-v0.1.0-win-x64.zip` (portable). Extract anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11. It is
  not bundled. Tested with runtime 158.0.4370.61.
- **Not code-signed**: Windows SmartScreen will warn on first run for both downloads (More info
  -> Run anyway). No auto-updater; update by running the new installer or replacing the exe. User
  data lives in your profile folder.
- Not yet registered as a default browser (planned; see `docs/default-browser-spec.md`).
- Windows 11 only.

## Highlights

Tabs (pin, mute, drag-reorder, duplicate, sleep), find in page, command palette, bookmarks,
history, downloads (pause/resume, SHA-256), containers, private windows, Shields (ad and tracker
blocking), strict DNS-over-HTTPS option, cookie auto-delete, per-site fingerprint protection,
Element Zapper (`Alt+Shift+Z`, web pages only), per-tab memory view, crash and hang recovery
with session restore.

## Memory (the primary goal)

Private working set summed over the browser process tree, median of five runs, every tab visited
once, Manul with its background Low memory target on (default). Brave re-measured in each run.

| Tabs | Manul median (MiB) | Brave median (MiB) |
| ---: | ---: | ---: |
| 1 | 99.6 | 143.7 |
| 5 | 151.0 | 279.1 |
| 10 | 374.8 | 559.5 |

At 10 tabs Manul's samples are bimodal (363-562 MiB), so quote the median with its range. With
the Low target off, Manul matches Brave at 5 tabs and is about 24% higher at 10. Full method:
`docs/memory.md`. Windows build 26300, Brave 158.1.100.62.

## Known limitations

- The Zapper "rule already saved or site limit reached" message does not yet say which case.
- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). The Slint UI
  toolkit is used under its GPLv3 option, so the whole program is distributed under the GPL.
  Source: https://github.com/Chammy01/manul-browser
