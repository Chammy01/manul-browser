(draft)
# Manul v0.2.0

A unified address bar and an optional vertical tab sidebar, on top of
[v0.1.12](release-notes-v0.1.12.md).

## New

- **The address bar suggests more.** Typing now also matches your bookmarks (marked "Bookmark", ranked
  above plain history for the same match) and the tabs already open in this window (marked
  "Switch to tab" — choosing one jumps to that tab instead of navigating). The same page is only ever
  listed once, whichever source ranks it highest. As you type a prefix of a known site, the rest of
  its address appears selected in the field: typing replaces it, Backspace removes it, and Enter
  accepts it. Private windows still record nothing and now only ever suggest their own tabs — never
  history, bookmarks or recent searches.

- **Vertical tabs.** Settings -> Tabs & memory gains a "Vertical tabs" switch (off by default). Turned
  on, the tab strip becomes a 232px sidebar on the left in every open window, with the same pin,
  mute, groups, containers, drag-reorder, sleep/crash/loading states, favicons, close, new tab,
  hover cards and context menus. The page area moves over to make room; turning it off restores the
  top strip exactly as before.

## Password manager

- **Generate strong passwords.** The Passwords page gains a generator panel (length 8–64, choose
  lowercase/uppercase/digits/symbols, optionally avoiding ambiguous characters like 0O1lI) that needs
  no Windows Hello unlock; an edit form's "Generate" button fills the field the same way. Passwords are
  created from the operating system's random generator in Rust, are never logged, and the panel's Copy
  button uses the same private clipboard handling as copying a saved password (clears after 30 seconds
  if the clipboard is unchanged).
- **Export passwords to CSV.** "Export passwords" first shows what you are about to do — the file will
  contain plaintext passwords, fields that look like spreadsheet formulas (`=`, `+`, `-`, `@`, tab or
  carriage return first) are prefixed with an apostrophe `'`, which changes those values if the file is
  re-imported elsewhere, and bytes written to disk cannot be wiped — then always prompts Windows Hello
  again (the cached 5-minute unlock is never reused) before the save dialog. Manul's own importer strips
  that apostrophe back, so an exported file re-imports exactly. Export is refused in private windows and
  refuses to write through links/junctions.
- **Check for weak or reused passwords.** "Check passwords" audits everything locally (no network
  lookups) after a Windows Hello unlock: too-short, common, repeated-character, sequential,
  low-entropy, username- or site-derived, and reused-across-sites passwords are flagged per row with a
  summary ("N weak · M reused") and All/Weak/Reused filters. Only the flags ever reach the page —
  passwords are decrypted just for the check and wiped afterwards, and reuse is matched with keyed
  hashes under a fresh random key that is discarded straight away.

## Profiles

No database schema change: profiles used by v0.1.10–v0.1.12 open in v0.2.0, and vice versa. As
before, v0.1.8 and earlier cannot open a profile used by v0.1.9 or later.
