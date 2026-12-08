# Manul v0.1.2

Adds YouTube scriptlet support to Shields. Everything else is unchanged from
[v0.1.1](release-notes-v0.1.1.md).

## What's new

### YouTube scriptlet support

- **Scriptlet library:** Shields now runs the `+js(...)` scriptlet rules in its filter lists. Before,
  those rules matched but produced no script, so YouTube's player ad data was never removed. The
  scriptlets come from uBlock Origin 1.77.4 (pinned commit
  `107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa`, GPL-3.0).
- **Verified and cached:** the library is downloaded with the filter lists the first time it is
  missing. Every source file is checked against a SHA-256 built into Manul, then converted and cached
  in the Shields folder of your profile. A mismatch or failed download leaves Shields working without
  scriptlets and is retried at most once a day. Details: [shields-scriptlets.md](shields-scriptlets.md).
- **Document-start injection:** a page's scripts are registered when the navigation starts, before
  the page is requested, so they are in place when YouTube reads its initial player response. They
  stay in place for videos opened inside the page (YouTube's in-page navigation).
- **Scoped:** scripts run only in the top-level page and only on the host they were chosen for.
  Frames and other sites never see them.
- **Follows the Shields toggle:** no scripts run on sites where Shields (or "hide ad boxes") is
  turned off.
- **Trusted scriptlets stay disabled:** scriptlets uBlock Origin restricts to trusted lists are never
  injected.

### Reliability

- Pages that have site scripts no longer hang on load. A development build held the page request
  until the script was registered, but WebView2 does not finish that registration while the request
  is held. This never shipped.
- Scripts are registered without holding any request. If the registration is not finished when the
  page has loaded, the scripts are injected right after load instead (the previous behaviour).

## Testing

- `cargo test --workspace`: 198 passed, 0 failed, 1 network test ignored by default. That test also
  passed when run explicitly: it downloads the real filter lists and the pinned library and checks
  that a YouTube watch page gets a script.
- Scriptlet regression tests cover the converter, the hash check, the cache, YouTube rule
  resolution, trusted scriptlets never being injected, and unrelated sites getting no script.
- Headless Chrome check (`tools/check-scriptlets.py`) on the real generated YouTube script: player
  ad data removed, other player data kept, same-host frames and other hosts untouched.
- Manual testing in Manul itself (WebView2), run by the maintainer with a fresh profile:
  - scriptlet library download;
  - first YouTube playback;
  - later videos;
  - Shorts;
  - turning Shields off and on for YouTube;
  - YouTube embeds still playing;
  - unrelated sites.

  All passed.

## Download and run

- `ManulSetup-0.1.2.exe` (installer). Per-user install, no admin rights. Running it over v0.1.0 or
  v0.1.1 upgrades in place.
- `manul-v0.1.2-win-x64.zip` (portable). Extract anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, preinstalled on Windows 11, not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). No
  auto-updater. Windows 11 only.
- After upgrading, Shields downloads the filter lists and the scriptlet library once in the
  background. Scriptlets take effect after that finishes.

## Known limitations

- **Embeds are not covered.** Scriptlets do not run on `youtube-nocookie.com` embeds, or on YouTube
  players embedded in other sites. Embeds still play.
- **No automatic library refresh.** The library stays pinned to uBlock Origin 1.77.4 until a later
  Manul release changes the pin. The filter lists still refresh as before.
- **YouTube can change.** YouTube can change how it delivers ads at any time, which may let ads
  through again until the filter lists or the library catch up.
- **Late-injection fallback.** If script registration loses the race with a fast page load, that load
  gets the scripts only after the page has loaded, and an ad may play on it.
- The Zapper "rule already saved or site limit reached" message does not yet say which case.

## Notes

- Memory figures are those of v0.1.0; they were not re-measured for this release.
- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). The uBlock Origin
  scriptlets it downloads are GPL-3.0. Source: https://github.com/Chammy01/manul-browser
