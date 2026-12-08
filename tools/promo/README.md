# Manul promo video

A 34-second promo (no version shown or spoken, so it stays valid across releases): a silent 1920x1080 30 fps H.264 MP4, a poster frame, and a quiet UI
sound-effects bed. The voiceover and the final mux happen outside this folder.

- `scene.html`: the whole animation as one self-contained page. Every visual is a pure function of
  `window.seek(tSeconds)`, with no CSS animations and no rAF timing. It loads Inter from
  `crates/ui/assets/fonts` and the marks from `assets/`. To preview a moment, open
  `scene.html#t=12.5` in Chrome.
- `render.js`: starts headless Chrome over the DevTools protocol (no npm packages, Node 22 or
  later). It screenshots `seek(i/30)` for frames 0-1019, then encodes them with ffmpeg. It never
  opens a visible window.
- `sfx.js`: synthesizes `sfx.wav` from seeded noise and sines, so every run gives the same file:
  48 kHz stereo, 34.0 s, peak −18 dBFS.

## Reproduce

Requires Chrome at `C:\Program Files\Google\Chrome\Application\chrome.exe` and `ffmpeg` on
PATH. Run from the repo root:

```sh
node tools/promo/render.js        # frames + manul-promo-silent.mp4 + poster.png (about 3 min)
node tools/promo/sfx.js           # sfx.wav
```

Outputs go to `E:\cargo-target\promo\`. Change the folder with `--out <dir>`. Other flags:
`--crf <n>` (default 23), `--poster <t>` (default 15.0, the RAM chart), and `--stills 3,15,24.8`
(PNG stills only, written to `<out>/stills/`).

`docs/poster.png` is a committed copy of `poster.png`.

## Timeline (seconds)

| Time | Scene |
| --- | --- |
| 0–4 | Logo, wordmark, tagline |
| 4–9 | Browser chrome assembles, with Slint UI and WebView2 callouts |
| 9–16 | RAM bars, Manul vs Brave, from the medians in `docs/memory.md` |
| 16–21 | Shields panel, counters and blocked domains |
| 21–26 | Element Zapper: Alt+Shift+Z, hover, click, "Element hidden" toast |
| 26–30 | Container tabs, a tab reorder, the private window strip |
| 30–34 | Outro, which holds clean to the last frame |

The sound effects mark the scene changes at 4, 9, 16, 21, 26 and 30 s and the Zapper click at
23.5 s. Their event times are hard-coded in `sfx.js`, so if you retime a scene in `scene.html`,
update `sfx.js` to match.

## Music and final mix

`python music.py music.wav 35` synthesizes the original background bed (no samples). The final
mix uses ElevenLabs voiceover clips (not in the repo), the bed ducked under the voice with
`sidechaincompress`, `sfx.wav`, and the silent render padded to 35 s; loudness is normalized to
-16 LUFS.
