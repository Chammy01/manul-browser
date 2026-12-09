# Manul v0.1.8

Every theme now has its own new tab page. Your favorite and recent sites are laid out in the theme's style over an
animated background. Shields, updates, windows and the rest of Manul's pages are unchanged from
[v0.1.7](release-notes-v0.1.7.md).

## Changes

- **Favorites and Recent.** Right-click a site on the new tab page (or press Shift+F10 / the Menu key) to open
  it in a new tab, pin it to Favorites, unpin it, or hide it. Favorites come first and show a small pin mark.
  Recent sites fill the rest, up to 14 in total. Favorites survive clearing your history.
- **Delete + Undo.** Press Delete on a focused site to hide it. An Undo button shows for 5 s, and Undo puts
  the site back where it was, including its place in Favorites.
- **Full keyboard control.** Tab enters the set of sites. The arrow keys, Home/End and Page Up/Page Down move
  through it, and Enter opens the focused site (Ctrl+Enter or Shift+Enter opens it in a new tab).
- **A design per theme:**
  - **Manul Dark:** a 3D gallery carousel with a pointer-following tilt (at most 8°), a drifting spotlight and
    a floor glow.
  - **Liquid Glass:** floating lenses over three slowly drifting light pools.
  - **Kawaii:** sticker cards with a spring hover and a wiggle, a drifting pattern and rising hearts and
    sparkles.
  - **Sci-Fi:** HUD nodes with a scanline hover, the scanner sweep, a drifting circuit grid and blips.
  - **Cozy Cottage:** pixel signboards with pixel clouds and twinkling fireflies.
  - **Old-School:** desktop icons on the teal desktop. Nothing moves except the focus rectangle, which blinks
    for 5 s and then stays solid.
- **Animated new tab** setting in Settings -> Appearance (on by default) turns the background animation off.

## Idle cost

- The background animations run for 25 s after the new tab opens, comes back into view, or gets pointer, key,
  scroll or focus input. They then pause where they are and continue on your next input.
- Measured idle cost once paused: within 0.13% of one CPU core of animations off, in every theme. A running
  animation costs about 25% of a core, which is why it pauses.
- Animations only ever run on the new tab page. All other Manul pages and the browser window have none.

## Accessibility

- With Windows "Show animations" off, or Animated new tab off, every loop stops at a designed rest frame, and
  tilts, wiggles, sparkles and the blink go away.
- The new tab text meets WCAG AA contrast on every theme's background layers. A test checks this.
- Nothing flashes more than three times a second.

## Project

- New-tab theme styles live in their own stylesheet, `newtab-themes.css`. Only the new tab page loads it.
- Tests enforce three rules:
  - animations may only move or fade things (transform and opacity)
  - endless loops are allowed only on the new tab page
  - colours in that stylesheet must come from an approved list
- No new third-party crates.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `cargo test --workspace`: 264 passed, 1 ignored (the network test, unchanged).
- `cargo audit --deny unsound --deny yanked`: no vulnerabilities, unsound or yanked crates. The same seven
  transitive "unmaintained" warnings as v0.1.7 remain.
- Idle CPU was measured on a throwaway profile without any input automation: 60 s of process-tree CPU, with
  animations on and off, after the 25 s window.
- No desktop GUI automation was used. Pages were checked as off-screen renders, and the release build was
  hand-tested.

## Download and run

- `ManulSetup-0.1.8.exe` (installer). Per-user install, no admin rights. Running it over an earlier version
  upgrades it in place. v0.1.6 and v0.1.7 installs can also update from Settings -> About.
- `manul-v0.1.8-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11 and not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). Windows 11 only.

## Known limitations

Unchanged from v0.1.7, plus:

- The README theme screenshots still show the v0.1.7 new tab page.
- Private windows show no sites on the new tab page, and pins or hides made there are not saved.
