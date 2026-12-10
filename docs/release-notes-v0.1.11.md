# Manul v0.1.11

A fix for the address bar suggestions popup in [v0.1.10](release-notes-v0.1.10.md). Nothing else changed.

## Fixed

- **Suggestions popup flicker.** While the address bar was focused the suggestions popup could open and close in a
  loop. Showing the popup briefly took window activation from the address field, which hid the popup, which gave
  activation back and reopened it. The popup now stays open while the address bar is focused. Esc, choosing a row,
  and clicking away still close it (a click away closes it after a short grace of about 150 ms), and it follows the
  window when you move or resize it instead of closing.

- **Suggestions popup single-click, width, and drag.** A single click in the address bar now opens the popup and
  keeps it open (previously a second click seemed to be needed). The popup spans the full width of the address
  bar instead of stopping partway. The popup window can no longer be stranded on screen — clicking away, removing a
  row with its ✕, dragging the window, or closing it always take it off screen, and dragging the window dismisses
  it immediately instead of leaving it behind at the position where it opened.

## Profiles

No database change: profiles used by v0.1.10 open in v0.1.11. As in v0.1.10, v0.1.8 and earlier cannot open a
profile used by v0.1.9 or later.
