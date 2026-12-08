# Manul v0.1.1

Adds default-browser support. Everything else is unchanged from [v0.1.0](release-notes-v0.1.0.md).

## What's new

- **Default browser:** the installer registers Manul under Windows Settings -> Default apps
  (per user, no admin rights). Choose Manul there to open `http`/`https` links and `.html`/`.htm`
  files with it. Windows does not allow an app to set itself as default, so you pick it yourself.
  The portable zip registers nothing.
- **Command-line URLs:** `manul.exe <url-or-file>` opens `http(s)` URLs and existing `.html`/`.htm`
  files in a new tab; `--private` opens them in a private window. Anything else (`manul:`, `about:`,
  `javascript:`, bare words) is ignored, never turned into a search.
- **Single instance:** launching Manul while it is running opens the link in the running window
  and focuses it, instead of starting a second copy on the same profile.

## Download and run

- `ManulSetup-0.1.1.exe` (installer). Per-user install, no admin rights, Start Menu shortcut,
  optional desktop shortcut, uninstall entry; uninstall asks before deleting your profile.
  Running it over v0.1.0 upgrades in place.
- `manul-v0.1.1-win-x64.zip` (portable). Extract anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, preinstalled on Windows 11, not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run for both downloads (More info
  -> Run anyway). No auto-updater. Windows 11 only.

## Known limitations

- **YouTube in-stream video ads are not blocked.** Shields blocks ad network requests and hides ad
  elements, but it does not yet run the scripts that remove YouTube's ad data from the player, so
  video ads on YouTube can still play. Support is planned for a later release.
- The Zapper "rule already saved or site limit reached" message does not yet say which case.

## Notes

- Memory figures are those of v0.1.0 (see its notes); they were not re-measured for this release.
- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). Source:
  https://github.com/Chammy01/manul-browser
