# Promo voiceover

Generated in ElevenLabs, one clip per line, voice **Lyan**, model Eleven v4, English,
stability about 50%, similarity about 75%, clone strength 0, no audio tags. Save the clips as
`1.mp3` to `7.mp3`. The clips are not in the repo.

The spelling below is written for pronunciation ("Mah-nool" is how Manul is said). The video
mentions no version, so it stays valid across releases.

```
1.  Meet Mah-nool. A Windows browser built to stay light.
2.  A native Slint interface, on Chromium's WebView two engine.
3.  With ten tabs open, Mah-nool uses about three hundred seventy-five megabytes. Brave uses five hundred sixty.
4.  Shields block ads and trackers, before they even load.
5.  Element Zapper. Press Alt, Shift, Zee. Click, and it's gone.
6.  Containers, private windows, and tabs that stay out of your way.
7.  Mah-nool. Free and open source, on GitHub.
```

## Timing

Silence is trimmed from both ends of each clip (`silenceremove` at -45 dB), then each clip is
sped up slightly where needed and placed at its scene:

| Clip | Scene | atempo | Starts at |
| --- | --- | --- | --- |
| 1 | 0–4 s logo | 1.07 | 0.15 s |
| 2 | 4–9 s chrome | 1.00 | 4.35 s |
| 3 | 9–16 s RAM bars | 1.08 | 9.05 s |
| 4 | 16–21 s Shields | 1.00 | 16.35 s |
| 5 | 21–26 s Zapper | 1.08 | 21.05 s |
| 6 | 26–30 s containers | 1.08 | 26.00 s |
| 7 | 30–35 s outro | 1.00 | 30.00 s |

These atempo values fit the clips used in the current video. Regenerated clips may need
different ones; keep the last line ending before about 34.5 s.

## Mix

VO, `sfx.wav` (×1.5) and `music.wav` (−21 dB, ducked under the voice with `sidechaincompress`).
The silent render is padded to 35 s by holding its last frame. Loudness is normalized to
−16 LUFS, then encoded as H.264 CRF 23 with AAC 128k and `+faststart`.
