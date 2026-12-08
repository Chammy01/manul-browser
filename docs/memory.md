# Browser memory benchmark

Measured 2026-12-07 on Windows 26300.
Manul source commit `a7d850a86dceb7b5ce1bd289324e49be77632ab6`. WebView2 runtime 158.0.4370.61. Brave executable version 158.1.100.62.

Each run starts a fresh process tree with a temporary profile. Manul uses the release build
and restores a seeded SQLite session. Brave opens the same URL prefix via the command line.
After 20 seconds, the harness sums private working set across each browser root
and all descendants. MiB are rounded to one decimal. Run with `python tools/membench.py`.

Manul restores the active tab immediately and defers the other tabs until selection.
The startup table measures lazy session restore. Run `python tools/membench.py --hydrate --low on`
and repeat with `--low off` for the active session tables. The active-session run visits each
tab for 1.5 seconds, returns to the first, and waits for the configured settle period.

Manul reads the benchmark switches at startup. `MANUL_BENCH_HYDRATE=1` visits restored tabs
after attach. `MANUL_BENCH_LOW_MEMORY=0` skips background WebView2 Low memory targets.

| Session tabs | Manul startup (MiB) | Brave startup (MiB) |
| ---: | ---: | ---: |
| 1 | 98.6 | 100.6 |
| 5 | 101.4 | 253.9 |
| 10 | 100.0 | 400.2 |

The URL sequence used for all runs

1. https://www.rust-lang.org/
2. https://www.wikipedia.org/
3. https://www.python.org/
4. https://www.mozilla.org/
5. https://www.gnu.org/
6. https://www.w3.org/
7. https://www.nasa.gov/
8. https://news.ycombinator.com/
9. https://developer.mozilla.org/
10. https://www.openstreetmap.org/

## Active session, all tabs visited (M8)

Measured 2026-12-07 on Windows build 26300, WebView2 158.0.4370.61, Brave 158.1.100.62, release
builds of Manul. For each tab count the harness used fresh throwaway profiles, selected every tab
with a 1.5-second dwell, returned to the first tab, then waited 20 seconds. Each value is one
private-working-set sample summed across the browser process tree. "Low" is Manul's background
WebView2 Low memory target (on by default). Brave was re-measured in every run.

Five Low-on runs (A = `6be1cf2`, B = `59684a3`, C/D/E = `b2a8a99`, the v0.1.0 candidate):

| Session tabs | Manul A / B / C / D / E (MiB) | Manul median | Brave A / B / C / D / E (MiB) | Brave median |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 99.6 / 98.1 / 103.6 / 101.3 / 98.8 | **99.6** | 146.9 / 145.8 / 143.2 / 104.5 / 143.7 | **143.7** |
| 5 | 151.0 / 149.4 / 177.6 / 143.9 / 155.7 | **151.0** | 254.1 / 289.6 / 292.3 / 214.9 / 279.1 | **279.1** |
| 10 | 505.0 / 374.8 / 363.1 / 373.8 / 562.0 | **374.8** | 558.0 / 573.4 / 387.9 / 559.5 / 576.7 | **559.5** |

One Low-off run (`6be1cf2` plus download-retry edits): Manul 98.1 / 284.1 / 700.9 MiB vs
Brave 144.6 / 279.7 / 565.5 MiB at 1 / 5 / 10 tabs.

Reading: with Low on, Manul's median is about 30% below Brave at 1 tab, 46% below at 5 and
33% below at 10. Manul was lower than Brave in the same run in 15 of 15 pairs. At 10 tabs
Manul's samples are bimodal (363-375 MiB in three runs, 505-562 MiB in two), most likely
depending on whether WebView2 has applied the Low target to every background renderer when the
sample is taken, so quote the 10-tab figure as a median with its range (363-562 MiB). With Low
off, Manul matches Brave at 5 tabs and is about 24% higher at 10: the Low target is what
produces the active-session savings.

## Active session, re-measured for v0.1.4 (Low on)

Measured 2026-12-09 on Windows build 26300, WebView2 158.0.4370.61, Brave 158.1.100.62, release
build of commit `7267c4d` (the v0.1.4 candidate; v0.1.3 plus the periodic list refresh and update
check, which add one timer and one small request). Same method as the M8 table: fresh throwaway
profiles, every tab visited for 1.5 seconds, back to the first tab, 20 seconds settle, one
private-working-set sample per run (`python tools/membench.py --hydrate --low on`, five runs).
Brave was re-measured in every run.

| Session tabs | Manul run 1 / 2 / 3 / 4 / 5 (MiB) | Manul median | Brave run 1 / 2 / 3 / 4 / 5 (MiB) | Brave median |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 103.5 / 96.9 / 101.8 / 99.0 / 100.8 | **100.8** | 146.8 / 142.8 / 145.7 / 147.9 / 144.5 | **145.7** |
| 5 | 142.9 / 166.6 / 142.7 / 145.4 / 142.8 | **142.9** | 288.9 / 292.3 / 293.8 / 294.5 / 281.8 | **292.3** |
| 10 | 260.3 / 257.2 / 233.1 / 244.4 / 281.2 | **257.2** | 433.9 / 483.7 / 450.2 / 440.6 / 467.2 | **450.2** |

Reading: Manul's median is about 31% below Brave at 1 tab, 51% below at 5 and 43% below at 10,
and it was lower than Brave in the same run in 15 of 15 pairs. At 10 tabs the five Manul samples
ranged 233-281 MiB; the bimodal 363-562 MiB spread of the M8 runs did not appear this time. Five
runs on one machine do not show whether that came from the build or from the day, so the M8 table
above stays as the earlier record.
