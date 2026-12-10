# Manul v0.1.12

An on-demand update check, bookmarks export, privacy and hardening fixes on top of
[v0.1.11](release-notes-v0.1.11.md).

## New

- **Check for updates on demand.** Settings -> About has a "Check for updates" button that asks GitHub for the
  latest release right now, ignoring the daily throttle and the automatic-checks switch. On an installed
  (per-user) copy in a normal window it goes straight into the verified download and restart when a newer
  release is found — unless that would close private windows or interrupt downloads, in which case it asks
  first (the usual confirmation). It works with automatic checks off, and the download progress, Cancel and
  failure messages stay visible. A check or download started in one window now finishes even if that window
  is closed while others stay open.

- **Export bookmarks.** The Bookmarks page has an Export button that saves all your bookmarks (folders
  included) as a standard Netscape bookmark HTML file other browsers can import.

## Fixed

- **Clear browsing data now also clears recently closed tabs and per-site Shields tracker stats** with your
  history: the recently-closed list (which holds URLs) is emptied entirely, and the per-domain blocked
  tracker counts are removed for the cleared range (by whole day). The aggregate blocked counters stay.
- **Deleting selected visits from History now wipes the `-wal` file too**, like the other history deletes,
  and a busy WAL checkpoint is reported instead of silently ignored.
- **Download guard asks first about more file types** (Office macro documents, OneNote, installers and
  Windows helper formats, Python scripts, CAB archives and MHTML pages).

## Hardening

- **Load-time DLLs resolve only from System32.** The release binary is linked with
  `/DEPENDENTLOADFLAG:0x800`, so a DLL planted next to `manul.exe` cannot be picked up at startup. The
  release check script verifies the flag and the Control Flow Guard.
- **The password vault also locks when the system suspends or the Windows console/remote session
  disconnects** (in addition to session lock), and the vault key is no longer copied through a plain
  stack value when used.

## Profiles

No database schema change: profiles used by v0.1.10 or v0.1.11 open in v0.1.12, and vice versa. As before,
v0.1.8 and earlier cannot open a profile used by v0.1.9 or later.
