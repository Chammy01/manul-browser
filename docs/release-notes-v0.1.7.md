# Manul v0.1.7

Manul now has six themes. Manul Dark stays the default and looks the same as in
[v0.1.6](release-notes-v0.1.6.md); the other five are opt-in. Shields, updates and window behaviour are
unchanged.

## Changes

- **Appearance in Settings.** `manul://settings` has a new Appearance section with a preview card for each
  theme. Picking one applies it at once to every window, popup and open Manul page, with no restart. The
  choice is saved in your profile. If the save fails, the previous theme comes back and Settings says so.
- **The themes:**
  - **Manul Dark** (default): unchanged.
  - **Liquid Glass**: light, translucent layers over a painted colour backdrop with a soft top sheen. There
    is no live blur, so it costs nothing extra to draw.
  - **Kawaii**: pastel pink and lavender, pill-shaped tabs and a quiet sparkle-and-heart pattern behind
    Manul's own pages.
  - **Sci-Fi**: dark cyan HUD. The address bar uses a monospace font. Manul's pages get a grid, chamfered
    cards with corner brackets, and on the new tab page a slow scanner sweep and pulsing mark.
  - **Cozy Cottage**: parchment, sage and oak with pixel-stepped borders and a pixel meadow on the new tab
    page.
  - **Old-School**: a classic desktop look with a caption gradient, bevelled buttons, a toolbar grip and an
    "Address" label, dotted focus rectangles, classic scrollbars and a teal desktop on the new tab page.
- **A matching Manul mark per theme**, in the title bar, on the new tab page and in the Appearance previews.
- **Web pages follow the theme's light or dark side.** Sites that support it switch to their light or dark
  look, and the backdrop shown before a page paints matches the theme.
- **Command palette fix.** The divider above the palette footer was drawn through the middle of the footer
  instead of along its top edge. It was invisible on the dark theme, so you would only notice it on light
  themes.

## Accessibility

- Every theme's text meets WCAG AA contrast (4.5:1) on every surface it is drawn on, including translucent
  layers and background patterns. Chrome icons meet 3:1. Automated tests check this for all six themes.
- The Sci-Fi animations stop when Windows "Show animations" is off (reduced motion). No other theme animates.

## Project

- New crate `manul-theme` with no dependencies. It holds the colour tables, generates the page stylesheet
  and runs the contrast tests.
- Theme marks are built into the exe, so no runtime SVG decoder was added.
- Every `manul://` page stylesheet uses theme variables. A test fails if a raw colour slips back in.
- `crates/ui/examples/theme_shots.rs` renders every window type in every theme without showing a window.
- Unchanged in every theme:
  - container and tab-group colours, because you pick those
  - the text fields in the password and download popups, which keep Slint's built-in style as before
- No new third-party crates.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --workspace`: 251 passed, 1 ignored (the network test, unchanged).
- `cargo audit --deny unsound --deny yanked`: no vulnerabilities, unsound or yanked crates. The same seven
  transitive "unmaintained" warnings as v0.1.6 remain.
- Manul Dark was checked against v0.1.6 by rendering both versions' windows and comparing the pixels.
  - 8 of 12 windows are identical.
  - The others differ by at most 7 colour units out of 255.
  - The only intended change is the palette divider fix.
- No desktop GUI automation was used. Windows and Manul pages were checked as off-screen renders in every
  theme.

## Download and run

- `ManulSetup-0.1.7.exe` (installer). Per-user install, no admin rights. Running it over an earlier version
  upgrades it in place. v0.1.6 installs can also update from Settings -> About.
- `manul-v0.1.7-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11 and not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). Windows 11 only.

## Known limitations

Unchanged from v0.1.6, plus:

- Themes restyle Manul's own interface and pages only. Websites choose their own look; they only receive the
  theme's light or dark preference.
- The window frame keeps the caption buttons on the right in every theme.
