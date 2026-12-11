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

## Profiles

No database schema change: profiles used by v0.1.10–v0.1.12 open in v0.2.0, and vice versa. As
before, v0.1.8 and earlier cannot open a profile used by v0.1.9 or later.
