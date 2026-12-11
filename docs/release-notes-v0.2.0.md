# Manul v0.2.0

A unified address bar, optional vertical tabs, a stronger password manager, Reader view and a
refreshable Shields scriptlet library, on top of [v0.1.12](release-notes-v0.1.12.md).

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

## Reader mode

- **Reader view.** `Ctrl+Alt+R`, Menu → **Reader view**, or “Reader view” in the command palette
  (http/https pages only) re-renders the article as plain reading text: title, byline, site and
  estimated reading time, with nothing else competing for attention. Extraction is hardened end to
  end — Manul reads the page HTML as data (pages over 2 MB are refused), parses it inertly with
  `DOMParser` on the internal `manul://reader` page, extracts the article with the vendored Mozilla
  Readability v0.6.0 (Apache-2.0, hash-pinned; see `docs/reader-mode.md`), and sanitizes the
  result by allowlist before anything reaches the live document: no scripts, styles, forms, frames
  or event handlers, and links must be http/https. A page with no readable article (or one too
  large or complex) says so and links straight back — you are never stuck.
- **Reading controls.** Font size in steps, narrow/medium/wide content width, serif or sans, and a
  reader theme — Follow Manul theme, Light, Sepia or Dark — applied live and remembered (the only
  thing Reader view stores). Images are blocked by default behind “Image blocked” placeholders, so
  no image requests leak; **Load images** opts this tab in to https images only, and the opt-in
  resets when you leave the reader.
- **Private by construction.** Reader pages are internal pages, so they never enter history,
  suggestions, new-tab tiles, session restore or closed tabs, and the extracted article lives only
  in memory until you leave. Reader view works the same in private windows and records nothing
  there besides the shared display preferences.

## Profiles

No database schema change: profiles used by v0.1.10–v0.1.12 open in v0.2.0, and vice versa. As
before, v0.1.8 and earlier cannot open a profile used by v0.1.9 or later.

## Shields

- **Scriptlet library refresh.** The uBlock Origin scriptlet library is no longer tied to a Manul release: at most once a week Manul fetches a signed manifest (`scriptlets-manifest.json`, verified against the same release keys as app updates), downloads the named uBO sources at that commit, checks every hash, converts the whole library, and only then swaps it in atomically — keeping the previous library for rollback. A bad signature, hash mismatch or conversion failure changes nothing and retries after 24 hours. The built-in uBO 1.77.4 pin remains the baseline, and Settings -> Filter lists shows which library is active.
- **youtube-nocookie.com pages.** Visiting `youtube-nocookie.com` directly now gets the same YouTube scriptlet treatment as youtube.com (the filter lists target youtube.com hosts, so Manul applies that set for the same path on the two nocookie hosts only). Embedded players inside other sites' pages remain a known limitation: WebView2 has no per-frame document-start script API, so there is no clean way to run the scriptlets before an embed's player code.
- **Late-injection race fix.** When a document-start scriptlet registration lost its race with page creation, the post-load fallback could be skipped even though the scriptlets never ran in that document. The decision is now explicit (covered / not covered / lost the race / navigation moved on) and the fallback runs in the lost-race case.
