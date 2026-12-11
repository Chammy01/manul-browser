# Manul v0.2.1

A visual polish release on top of [v0.2.0](release-notes-v0.2.0.md). No database schema change:
profiles used by v0.1.10 through v0.2.0 open in v0.2.1, and vice versa.

## Changed

- **New app icon.** The Manul icon (taskbar, Alt-Tab, Start menu, installer, window and toolbar icons,
  normal and private) no longer sits on a background shape: it is a transparent cat with a little
  padding, drawn about 12% larger so it keeps its presence at small sizes. The private-window icon keeps its
  purple look.
- **Subtle window outline.** Manul's own window frame now has a faint 1px grey outline so the edge reads
  against any desktop background. It is the same neutral grey in all six themes, never takes clicks
  or moves content, and disappears when the window is maximized.
- **Drag the new tab gallery.** On the default Manul Dark new tab, click and drag the gallery sideways
  to slide through your sites; releasing settles on the nearest one (a quick flick advances one).
  Dragging never opens a site by accident, plain clicks, the arrows, dots, mouse wheel and keyboard work
  as before, it respects reduced motion and the Animated new tab setting, and the other themes'
  scrolling strips are unchanged.

## Updates

The Shields scriptlet library manifest (`scriptlets-manifest.json` and its signature) is attached to
this release as it was to v0.2.0 (same uBlock Origin 1.77.4 library, sequence 1).
