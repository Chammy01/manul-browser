# Manul

[![Manul v0.1.0 demo: click to play the 34-second video](docs/poster.png)](https://github.com/Chammy01/manul-browser/releases/download/v0.1.0/manul-v0.1.0-demo.mp4)

**▶ [Watch the 34-second demo (MP4)](https://github.com/Chammy01/manul-browser/releases/download/v0.1.0/manul-v0.1.0-demo.mp4)** · **[Download v0.1.0](https://github.com/Chammy01/manul-browser/releases/tag/v0.1.0)**

A Windows 11 browser built to stay light: a native [Slint](https://slint.dev) interface written in
Rust over the Chromium-based Microsoft Edge WebView2 engine. Low memory use is the primary goal.

## Memory

Median private working set over the whole process tree, five runs, every tab visited once
(Windows 11 build 26300, Brave 158). Full method: [`docs/memory.md`](docs/memory.md).

| Tabs | Manul (MiB) | Brave (MiB) |
| ---: | ---: | ---: |
| 1 | 99.6 | 143.7 |
| 5 | 151.0 | 279.1 |
| 10 | 374.8 | 559.5 |

At 10 tabs Manul's samples are bimodal (363-562 MiB), so the median comes with that range.

## Features

Tabs (pin, mute, drag-reorder, duplicate, sleep), find in page, command palette, bookmarks,
history, downloads (pause/resume, SHA-256), containers, private windows, Shields (ad and tracker
blocking), strict DNS-over-HTTPS option, cookie auto-delete, per-site fingerprint protection,
Element Zapper (`Alt+Shift+Z`), per-tab memory view, crash and hang recovery with session restore.

## Install

1. Download `manul-v0.1.0-win-x64.zip` from the [v0.1.0 release](https://github.com/Chammy01/manul-browser/releases/tag/v0.1.0).
2. Check it against `SHA256SUMS.txt`: `certutil -hashfile manul-v0.1.0-win-x64.zip SHA256`.
3. Extract it anywhere and run `manul.exe`.

You need the Microsoft Edge WebView2 Runtime, which comes preinstalled on Windows 11. The exe is
not code-signed, so SmartScreen will warn on first run (More info -> Run anyway). There is no
auto-updater. Release notes: [`docs/release-notes-v0.1.0.md`](docs/release-notes-v0.1.0.md).

## Build from source

```
cargo build --release -p manul
```

The binary lands in `target/release/manul.exe`. The demo video is rendered from [`tools/promo`](tools/promo/README.md) with headless Chrome and ffmpeg.

## License

Copyright (C) 2026 Sam Richard Jomento. Licensed under the GNU General Public License v3.0 or
later ([`LICENSE`](LICENSE)). Slint is used under its GPLv3 option.
