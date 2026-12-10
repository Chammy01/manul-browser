# Manul v0.1.11

A fix for the address bar suggestions popup in [v0.1.10](release-notes-v0.1.10.md). Nothing else changed.

## Fixed

- **Suggestions popup flicker.** While the address bar was focused the suggestions popup could open and close in a
  loop. Showing the popup briefly took window activation from the address field, which hid the popup, which gave
  activation back and reopened it. The popup now stays open while the address bar is focused. Esc, choosing a row,
  and clicking away still close it (a click away closes it after a short grace of about 150 ms), and it follows the
  window when you move or resize it instead of closing.

## Profiles

No database change: profiles used by v0.1.10 open in v0.1.11. As in v0.1.10, v0.1.8 and earlier cannot open a
profile used by v0.1.9 or later.
