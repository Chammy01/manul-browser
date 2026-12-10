# Shields scriptlet library

Why: filter lists (EasyList, uBlock Origin filters) express YouTube in-stream
ad handling as `+js(...)` scriptlet rules, e.g.
`www.youtube.com##+js(set-constant, ytInitialPlayerResponse.adPlacements, undefined)`.
adblock-rust only turns such a rule into script when the engine was given the
scriptlet *resources* it names. Before this change Manul never supplied any, so
those rules matched but produced no script.

## Source, pin and licence

| | |
| :--- | :--- |
| Upstream | uBlock Origin, <https://github.com/gorhill/uBlock> |
| Version | `1.77.4` (`UBO_VERSION`) |
| Commit | `107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa` (`UBO_COMMIT`) |
| Files | `src/js/**` listed below, fetched from `raw.githubusercontent.com` at that commit |
| Licence | GPL-3.0-or-later (uBO scriptlets are GPL-3.0). Manul only downloads them at run time and does not ship them in the repository or installer; any redistribution of the cached/converted text carries the GPL. |
| Cache id | `ubo-1.77.4-107ff911f2c0-v2` (`LIBRARY_ID`); a cache written for another id is ignored |

## Integrity

Every downloaded file is checked against a SHA-256 compiled into the binary
(`library::FILES`). Any mismatch, non-UTF-8 text, oversize file (2 MiB) or
conversion error rejects the whole library; Shields then keeps working without
scriptlets. Bumping uBO means changing `UBO_VERSION`, `UBO_COMMIT`,
`LIBRARY_ID` and the table together (and re-running the checks below).

| File (under `src/js/`) | SHA-256 |
| :--- | :--- |
| `arglist-parser.js` | `57dbdf89705f59d79bb20189c8b1c784ea4105323d0bcd07eec74e818cc8c106` |
| `jsonpath.js` | `2accde5c2b714e96b22e9811cd7accb6a964b5144a26c9586073560e648ead44` |
| `urlskip.js` | `1d71ddafee30b70137e603e32c79b5ae65af65e7b71f4b61ae65301d76216d6d` |
| `resources/abort-current-script.js` | `820b2234576b91a7d71b8ff380a03d604a561a83a0ad7334900d146b616e380d` |
| `resources/attribute.js` | `c8cfbf5f44baa8d80f8150218540d50fce0a6d4f65823ec15648ae105603a90e` |
| `resources/base.js` | `5eb0f5c20866149f99537e64959c51c466f9b43cd4fde1682ae0534a4096a4b8` |
| `resources/cookie.js` | `31cf19e9dd0f6e5c957e9e952647e1bc7094ff603303924625c3c530a009a315` |
| `resources/create-html.js` | `0d8025aa3748395c6d0c7bd1b7487a2d2d8b1632e109b509576341cb7254fedf` |
| `resources/href-sanitizer.js` | `b17df68062d8d87240c970763c10e891224961759b6178cb7c58e1ade2ed7bfc` |
| `resources/json-edit.js` | `56887ef336b10aec5319ac62deb9ce4800314d2893cddae512f531e2d18eb161` |
| `resources/json-prune.js` | `e4f13cc99cb4ae8428de4889135ed5f62e30f02c397f3f5f4b2941189bd76ced` |
| `resources/localstorage.js` | `ea2ebb44b8189fb4c98e08a86c2ac6afde781c6b3d6af03195b8fcaeaef89ced` |
| `resources/noeval.js` | `0b42472114120bd586410d0bbfd912c198de1abb0b3b62d11183ff6b893e5731` |
| `resources/object-prune.js` | `fc68ac88bcadc6774c0a1a3d87b142a9062d804dc5f0f87bb18a7d48c690d135` |
| `resources/parse-replace.js` | `fca20f23d68dfc906a02838330e26d1123dce48fcdaa086b37dba5c0d5b38e57` |
| `resources/prevent-addeventlistener.js` | `ce919028953e4cb4a49db61e0649d475ccab7b3cf150c77aeb001305a384b8c8` |
| `resources/prevent-bab.js` | `ef5762c46a193211b335e0cb2ea439865cb98cb9cd4df8a90b159ddd35a66094` |
| `resources/prevent-clipboard-write.js` | `d9e753154dd92972c87c3e93bff6547178947df4cac1736818fa50e0bc0d4a62` |
| `resources/prevent-dialog.js` | `904fcae08eb72ea2e1624650c7e24741fc80f717f8c2438367807fbca195821d` |
| `resources/prevent-fetch.js` | `46ab941003b999cb506201c786eaf428e78a4c3e519656f45361d7b0a1b6c887` |
| `resources/prevent-innerHTML.js` | `18719306c7beb87b5f09d5b241cf2ec893638e3fb96a93d2218cbde217bbee2d` |
| `resources/prevent-navigation.js` | `bd7031b200172aca316b489e4b4e95a52e891b1098b83c483a45f8cf7995ac49` |
| `resources/prevent-settimeout.js` | `4a5152c4cc9715183bc9e49c4e4e27a87f02b978de89b71c6a1586cc9cc15f95` |
| `resources/prevent-xhr.js` | `3619684e46f0cfc7a9f48553cc8e8f193c807b61a07e4b9e9a7ff043c242d9bf` |
| `resources/proxy-apply.js` | `7fb12b6e29dcdae0dcaa5709e76271bf6152eb0dfc7e55894ffceb3eafd8a4ca` |
| `resources/replace-argument.js` | `667a602eee73ced208f9f42a6eba85300a0fb81b6dedbd6abbbc1a974a6cde10` |
| `resources/run-at.js` | `12daa1b79691095b8ba782b77122ef68923ff2dd1020f3b1b008fc33adf95a6c` |
| `resources/safe-self.js` | `75739a88e26b0c389d800e1c145cb7ea9def918136a99cf0c0fe1455729d27d8` |
| `resources/scriptlets.js` | `fadafd1f9b3b25ccfe29b98fb791014c169fd6337edd58d63fbe3633bfb50b91` |
| `resources/set-constant.js` | `827d8ca244d2fbcdb967592c9247958e9e6eb7ebbe7186d0165015093ced0ab9` |
| `resources/shared.js` | `26b04fa095d81230f46ac90addf6810a01bbf096f06afd14304dfbb9001995e2` |
| `resources/spoof-css.js` | `dd30b098802b23ef0b46c62d9242c0af49997a6d66afac54493791d7fbcee225` |
| `resources/stack-trace.js` | `7a912904f5816f09605cbafa6e40be595e520f96eeb8e267e4f628f29a9767db` |
| `resources/utils.js` | `9d8781cc4ae1e16aa5330f18377addcbd2cd8f67d86edc20136f73df5ac2e40d` |
| `resources/vod.js` | `8de2a299d79f51336ebaa5ac66c2c8f73e0ca34dfe562e1e18da557d0b594899` |

## How it works

1. `Shields::download_lists` (background thread) downloads the filter lists and,
   if no cache exists, the pinned library (`library::download`), then converts
   it (`library::convert`) to adblock-rust `Resource`s. v0.1.9: the cache
   `scriptlets.cache` (next to the filter cache) holds the **verified raw
   sources**, and every load re-hashes each file against the compiled-in `FILES`
   pins before converting, so a cache edited on disk is treated as missing and
   downloaded again. The cache is reused until the pin changes: there is **no**
   periodic refresh of the library.
2. `Shields::new` loads the cache; `Engine::use_resources` gives the engine the
   scriptlets. After a list update the resources are re-applied to the new engine.
3. A failed download writes `scriptlets.failed`; for 24 h that stops the missing
   library from making the lists "due" on every start (offline users).
   Existing installs fetch the library on their first list refresh after upgrading.
4. Conversion understands uBO's two registration styles
   (`registerScriptlet(fn, {...})` and `builtinScriptlets.push({..., fn: ident})`),
   function and class helpers, aliases and `dependencies`. `world: 'ISOLATED'`
   scriptlets are skipped (they need the extension world). Unknown layouts are an
   error, never a guess.
5. Trusted scriptlets (`requiresTrust`) keep their permission bit. Since v0.1.3
   only the two first-party uBlock Origin lists, "uBlock filters" and "uBlock
   filters – Quick fixes" (both from `ublockorigin.github.io/uAssetsCDN`), are
   parsed with that permission, as uBO itself trusts them. YouTube's current ad
   defences are trusted scriptlets (for example `trusted-replace-xhr-response`
   on the `/player` response), so v0.1.2, which trusted no list, could not run
   them. EasyList, EasyPrivacy, uBO privacy/unbreak and Peter Lowe's list stay
   untrusted: a trusted rule in them resolves to nothing.
6. Strict mode: Settings → Filter lists → "Trusted scriptlets from uBlock Origin
   lists" (on by default). Off withholds the trusted resources from the engine,
   so trusted rules resolve to nothing and every other scriptlet keeps working.
   It applies to pages loaded after the change.
7. Risk accepted with trust on: whoever controls the uBO list hosting could run
   script in pages through trusted scriptlets. This is the same trust a uBlock
   Origin user gives those lists.

## Cosmetic CSS and hosts-style lists (v0.1.3)

* Each hiding selector is its own CSS rule. Before, up to 500 shared one rule,
  and the browser drops a whole rule when one selector is invalid: one uBO
  procedural selector (`…:has-text(Ad)`) that adblock-rust passes through
  disabled all of YouTube's feed and sidebar ad hiding. Known procedural
  operators (`:has-text(`, `:upward(`, `:xpath(`, `:matches-css…`, …) are now
  skipped; any other invalid selector can only fail its own rule.
* Peter Lowe's list is served as bare hostnames (`t.co`, `*.t.co`). adblock-rust
  reads a bare `t.co` as "URL contains t.co", which blocked `yt3.ggpht.com`
  (YouTube avatars) and `lh3.googleusercontent.com` (Google profile photos).
  Lines of that list that are plain hostnames are rewritten to `||host^`, the
  way uBO reads them. Other lists are not rewritten (EasyPrivacy has substring
  filters such as `-didomi.js` that must stay as they are).
* A cache from an older build (no Quick fixes, no trust) is refreshed on the
  next start (`lists.id`).

## Document-start injection

`AddScriptToExecuteOnDocumentCreated` is asynchronous, so the script must be
registered before the document is created. `crates/engine/src/docscript.rs`
asks the app for the page's script (`ContentHooks::document_script`) at
`NavigationStarting` (and again for each redirect) and registers it before the
document request goes out. The script is wrapped to run only in the top frame
and only on the host it was chosen for, is removed when the tab navigates to
another host or an internal page, and is not registered where Shields is
disabled. A registration that completes after the tab moved on is removed.
The late (post-load) injection in `cosmetic.rs` stays as a fallback and is
skipped only when a completed document-start script already covers the page.
Scripts stay in the document across YouTube's in-page (SPA) navigations.

The navigation is deliberately **not** held while registering. An earlier
version deferred the main-document `WebResourceRequested` event until the
registration completed; WebView2 never completes the registration while the
request is held, so every page with a site script (YouTube) hung at
`about:blank`. The cost of not holding: if the registration loses the race with
the network, the first load falls back to the late injection.

## Verification

* `cargo test -p manul-shields`: converter (both registration styles, class
  helpers, trust bit, ISOLATED skip, dependency mapping, loud failures), hash
  mismatch, cache round trip and retry throttle, YouTube rules give a script only
  with the library, trusted scriptlets never injected from untrusted lists,
  injected from trusted ones (also after serialize/deserialize), withheld in
  strict mode, unrelated hosts unaffected; per-selector CSS with procedural
  selectors mixed in; hostname normalization (`t.co` vs `ggpht.com`,
  `googleusercontent.com`, `microsoft.com`).
* `cargo test -p manul-shields downloads_real_lists -- --ignored` (network):
  real lists plus the real pinned library; asserts a YouTube script with the
  trusted rules (and without them in strict mode), avatars and profile photos
  allowed, no procedural selector in YouTube's CSS.
* `cargo run -p manul-shields --example youtube_script -- <dir> > yt.js` then
  `python -I tools/check-scriptlets.py yt.js`: runs the real generated script in
  headless Chrome before a page that assigns `ytInitialPlayerResponse`; ad data
  must be gone, other data kept, same-host iframes and other hosts untouched.
* During development the converter output was compared with uBO's own modules
  evaluated in Node (131/131 identical function text).
* Not automatable here: real WebView2 timing on live YouTube. For v0.1.2 the
  maintainer tested Manul with a fresh profile and everything passed: library
  download, first playback, later videos, Shorts, the Shields toggle, embeds
  and unrelated sites. See [release-notes-v0.1.2.md](release-notes-v0.1.2.md).
