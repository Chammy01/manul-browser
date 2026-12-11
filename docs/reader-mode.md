# Reader mode

Reader view (`Ctrl+Alt+R`, Menu → **Reader view**, or “Reader view” in the
command palette) re-renders an article page as plain, readable text: no ads,
no popups, no trackers, and no images unless you ask for them. It is offered
only on http/https pages.

## How extraction works (and why it is safe)

Extraction never runs in the page's own context:

1. Manul reads the tab's current document HTML as plain data
   (`crates/engine/src/reader.rs`, `capture_reader_html`). The capture script
   proves it is in the top frame of the exact expected URL, and pages larger
   than 2 MB are rejected (`MAX_READER_HTML_BYTES`).
2. The HTML is handed to the internal `manul://reader` page, which parses it
   with `DOMParser` — inert by construction: no scripts run and no resources
   load while parsing.
3. Mozilla Readability (vendored, below) picks the article out of the parsed
   document. A node-count cap (20,000) and a nesting cap bail out to a
   friendly “too large” message instead of letting a hostile page freeze the
   browser.
4. The article HTML is sanitized by allowlist (`crates/engine/pages/reader.js`,
   pure functions in `sanitizeTree`) and only then inserted into the live
   reader document via `importNode` of the sanitized inert tree.

Sanitizer rules: allowed elements are headings, paragraphs, lists,
blockquote, pre/code, emphasis, links, images, figures, tables and plain
div/span. Everything else is dropped (script, style, iframe, form, svg, math,
template, …) with its subtree where unsafe, or unwrapped where harmless.
Only `a[href,title]`, `img[src,alt,title]` and `th/td[colspan,rowspan]`
attributes survive (spans validated to 1–100); there is no style/class/id or
any `on*` attribute. Links and images must resolve to http/https against the
source page — `javascript:`, `data:` and friends lose their href/src.
Links gain `rel="noopener noreferrer"` and lose `target`.

## Images are blocked until you ask

The reader page is served under the normal internal CSP
(`img-src 'self' data:`), so article images do not load and no requests leak.
Blocked images render as “Image blocked” placeholders. **Load images** asks
Rust to relax this tab's CSP to `img-src 'self' data: https:` and reloads the
reader page. The decision is per-tab state in Rust
(`TabView::set_reader_images_allowed`), reset whenever the tab leaves the
reader, and never taken from page input. Only https images load even then.

## Privacy

Reader pages are internal pages (`manul://reader?src=…`), so they are excluded
wherever internal URLs are: history, address-bar suggestions, new-tab tiles,
session restore and the closed-tabs list (the persisted stand-in for a reader
tab is its source page). The article HTML lives only in memory for that tab
and is dropped when the tab leaves Reader view or closes. Private windows can
use Reader view; the only thing ever stored is the reader preferences
(font size, width, font, theme), in the normal prefs table under `reader.*`
keys (`crates/storage/src/settings.rs`, `ReaderPrefs`).

## Vendored Readability

- **Source:** Mozilla Readability.js, tag `0.6.0`
  (commit `b81a8d97bfd5c6cc6dc2ba7c88eca9e696e62354`),
  <https://raw.githubusercontent.com/mozilla/readability/0.6.0/Readability.js>
- **License:** Apache-2.0 (see the header inside the file).
- **Vendored copy:** `crates/engine/pages/vendor/readability.js`, served at
  `/vendor/readability.js` under the internal origin. The file is kept
  byte-for-byte unmodified; `.gitattributes` keeps line-ending conversion
  away from it.
- **SHA-256:** `34dcab3d0832d0019f02990eed6b6124e029e8c32b9f0c6f2550544ff8dff174`
  (pinned in `crates/engine/src/reader.rs`, test
  `vendored_readability_matches_the_pinned_sha256`).

### Updating the vendored copy

1. Download `Readability.js` from a newer tagged Mozilla release (pick the
   tag deliberately; never track a moving branch).
2. Replace `crates/engine/pages/vendor/readability.js` with the downloaded
   bytes, unmodified.
3. Compute its SHA-256 (`Get-FileHash … -Algorithm SHA256` on Windows) and
   update the pin and this document (tag, commit, hash).
4. Run the reader tests
   (`cargo test -p manul-engine --locked reader`) and re-check the
   hand-test list in the release notes. The sanitizer and CSP layers mean a
   Readability change cannot widen what the reader page can do.

## Limits

- Pages over 2 MB of HTML, over 20,000 nodes, or with no article Readability
  can find show a friendly state with a way back — Reader view never strands
  the user.
- Loaded images are https-only (the relaxed CSP), so http images stay blocked
  placeholders even after **Load images**.
- “Load images” reloads the reader page (scroll position is restored).
- Reader view is a reading surface, not a print/save format: there is no
  export, and leaving the tab discards the extracted article.
