# Manul v0.1.10

Address-bar suggestions with recent searches, a sideways-scrolling new tab strip, and the vault and update staging fixes below. Themes, Shields and the rest of Manul are otherwise unchanged from
[v0.1.9](release-notes-v0.1.9.md).

## Read this first: profiles and downgrading

- **Manul v0.1.9 and earlier cannot open a profile that v0.1.10 has used.** The database schema becomes 10 on the
  first v0.1.10 start (a new `recent_searches` table), and older versions refuse to open it.
- Profiles from v0.1.9 and earlier open fine in v0.1.10: they are migrated to schema 10 on that first start.
  Keep a copy of your profile folder if you might go back.

## Changes

- **Address bar suggestions with recent searches.** Typing in the address bar opens a suggestions popup with your
  visited pages and your recent searches. Recent searches live in a new local `recent_searches` table (schema 10).
  They are never recorded in private windows, and Clear browsing data removes them with your history. Settings ->
  Search engine has a "Remember what I search for" switch (on by default) and a **Clear recent searches** button.
- **New tab strip scrolls sideways.** Favorites and Recent on the new tab page now sit in one horizontal strip
  with scroll-snap: faded edges and an arrow cue show only while more sites are off-screen. This is in the row
  themes (Liquid Glass, Kawaii, Sci-Fi and Cozy Cottage) and the Old-School desktop; Manul Dark keeps its gallery
  carousel.
- **Vault locks when Windows locks.** The saved-passwords vault now locks at once when your Windows session locks
  (`WTS_SESSION_LOCK`), instead of staying unlocked until the 5-minute idle timeout or Manul exiting.

## Fixed

- **Update staging folder owner.** The check that guards the update staging folder now accepts the elevated
  token's default owner (Administrators, the owner Windows gives an elevated process for folders it creates)
  while keeping the folder's user-only DACL. The shipped v0.1.9 binary still has the old check, which refuses
  that owner outright, so an elevated v0.1.9 copy fails closed rather than staging an update.

## Testing

- Storage tests cover the schema 10 `recent_searches` table: recording and bumping repeats, prefix matching,
  keeping only the newest 100, deleting one row, and clearing by date range or entirely. A cleared search leaves
  no trace in the database or its write-ahead log.

## Download and run

- `ManulSetup-0.1.10.exe` (installer). Per-user install, no admin rights. Running it over an earlier version
  upgrades it in place.
- `manul-v0.1.10-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`). `SHA256SUMS.txt.sig` is the
  Ed25519 signature the updater checks.
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11 and not bundled.
- **Not code-signed with a Windows certificate**: Windows SmartScreen will warn on first run (More info -> Run
  anyway). Windows 11 only.

## Known limitations

Unchanged from v0.1.9, plus:

- Updating from v0.1.8 or earlier to v0.1.10 uses the old checksum-only check once, so that single hop is as
  trustworthy as before. From v0.1.9 on, updates must be signed.
- The shipped v0.1.9 binary still refuses a staging folder owned by Administrators (see Fixed); download
  v0.1.10 from the release page instead of updating in-app from an elevated v0.1.9 copy.
- The installer and exe are not Authenticode-signed.
