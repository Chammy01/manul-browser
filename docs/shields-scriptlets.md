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

## Signed-manifest refresh (v0.2.0)

The built-in pin above is the baseline (manifest sequence 0). Between Manul
releases the library can be refreshed from a **signed manifest**, so a newer
uBO library (or fixed hashes for a re-rolled upstream file) reaches installs
without an app update.

| | |
| :--- | :--- |
| Manifest | `scriptlets-manifest.json` at `https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json` |
| Signature | `scriptlets-manifest.json.sig` alongside it (same URL pattern) |
| Source files | `https://raw.githubusercontent.com/gorhill/uBlock/<commit>/src/js/<path>` per file |

Manifest format (schema 1; unknown fields are refused):

```json
{"schema":1,"sequence":17,"ubo_version":"1.78.0",
 "commit":"0123456789abcdef0123456789abcdef01234567",
 "created":"2026-01-01T00:00:00Z",
 "files":[{"path":"resources/set-constant.js","sha256":"<64 lowercase hex>"}]}
```

Limits: at most 64 files, each at most the existing 2 MiB, manifest at most
64 KiB, signature at most 256 bytes. Paths must be relative `src/js/` paths
ending in `.js` with no empty, `.` or `..` segments, backslashes or colons;
duplicate paths, a non-40-hex `commit`, or a non-64-hex `sha256` reject the
whole manifest. The file set may change between manifests (the converter is
fed exactly the listed files), so a newer uBO that moves/renames scriptlets
can be adopted by publishing a new manifest — no Manul release needed.

Trust model: the manifest is detached-signed (Ed25519, `manul-sig-v1` line
format, domain `manul-scriptlets-manifest-v1\n` so a release-checksum
signature never verifies a manifest) and verified against the **same**
built-in public keys the updater trusts (`CURRENT` and `NEXT` in
`crates/app/src/update_keys.rs`). The app passes the verifier into shields
(`library::ManifestVerifier`); shields holds no keys itself. HTTPS only:
the refresh agent is `https_only`, the initial URLs are constants, and
every URL in each redirect chain (final included) must be https on an
allowlisted host (`github.com` / `objects.githubusercontent.com` /
`release-assets.githubusercontent.com` for the manifest, 
`raw.githubusercontent.com` for sources) before the body is read.

Flow (background list-refresh thread, at most once every 7 days; a failure
backs off 24 h via the existing `scriptlets.failed` marker):

1. Fetch manifest + signature (caps above); verify the signature; only then
   parse/validate the manifest.
2. Require `sequence` strictly greater than the active library's sequence
   **and** at least the compiled-in floor (`MIN_MANIFEST_SEQUENCE`, currently
   1, so the built-in pin at sequence 0 is the baseline). A replayed or
   rolled-back manifest is refused. Note the floor is compiled in: raising
   it in a future release retires older manifests even if a cache is wiped.
3. Download every listed file at the manifest commit, verify each SHA-256,
   and convert the **whole** library with the existing converter.
4. Only if everything succeeded, atomically swap the cache: write the new
   cache (sources **plus the manifest and signature**) to a temp file,
   fsync, rename the old cache to `scriptlets.cache.prev`, rename the temp
   into place. Any failure leaves the active library untouched.

On load, caches are tried in order: `scriptlets.cache`, then
`scriptlets.cache.prev`, then (via the normal download path) the built-in
pin, then no scriptlets. A pinned cache behaves exactly as before. A
refreshed cache re-verifies its stored manifest signature and re-hashes
every source against the signed manifest on each load, so an edited cache
falls back to `.prev`/pin instead of running tampered scriptlets. Settings
→ Filter lists shows the provenance (`library::version_label`, e.g.
"uBlock Origin 1.78.0 (signed manifest, sequence 3)").

Signing/publishing a manifest is a release-time, offline-key procedure —
see "Release procedure" below. Nothing is published by the app itself.

## How it works

1. `Shields::download_lists` (background thread) downloads the filter lists and,
   if no cache exists, the pinned library (`library::download`), then converts
   it (`library::convert`) to adblock-rust `Resource`s. v0.1.9: the cache
   `scriptlets.cache` (next to the filter cache) holds the **verified raw
   sources**, and every load re-hashes each file against the compiled-in `FILES`
   pins before converting, so a cache edited on disk is treated as missing and
   downloaded again. v0.2.0 adds the signed-manifest refresh above: the cache
   it writes holds sources plus the signed manifest, loads re-verify both
   (falling back to `.prev`, then the pin), and a due refresh runs after the
   lists download, at most weekly.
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

Whether the late injection may be skipped is decided by the pure
`coverage_decision` in `docscript.rs` (covered / not covered / registration
lost the race / navigation moved on). Covered means a registration for this
host and this navigation completed **before the document was created**,
tracked with the `ContentLoading` boundary: a registration that completes
after the document exists applies only to future documents, so the late
injection still runs for this one. (Before this fix, merely having a
completed registration suppressed the late injection even when it had lost
that race.)

### youtube-nocookie.com and embeds

Direct visits to `youtube-nocookie.com` / `www.youtube-nocookie.com` are
covered: filter-list rules target youtube.com hosts (which do not match the
nocookie host), so `page_cosmetics` merges in what Shields computes for the
same path on `www.youtube.com` (`youtube_alias_url`, scoped to exactly those
two hosts; lookalikes such as `youtube-nocookie.com.evil.example` are not
aliased). The document-start wrapper still gates on the actual nocookie
host and on the top frame, and per-site Shields state, private windows and
strict mode apply exactly as for youtube.com, because the script is chosen
through the same `document_script` hook.

Embedded players (`youtube-nocookie.com/embed/…` or `youtube.com/embed/…`
inside a frame of another site) are **not** covered. Spike findings from the
`webview2-com` 0.39 bindings: `ICoreWebView2Frame` through `ICoreWebView2Frame6`
offer no `AddScriptToExecuteOnDocumentCreated` — the frame interfaces have
`NavigationStarting`/`ContentLoading`/`ExecuteScript` (late, async; the
document may already have run the player code that reads
`ytInitialPlayerResponse`) but no document-start registration. The only
document-start API is tab-level on `ICoreWebView2`, which does run in all
frames; using it for embeds would mean registering YouTube scriptlets on
every Shields-enabled page, precomputing the script text before the embed
URL (path-dependent rules) is known, and hoping a registration issued from a
frame's `NavigationStarting` beats that frame's document creation. That is
neither clean nor bounded, so embeds keep the documented limitation: the
player in another site's page gets no YouTube scriptlets (the same known
limitation uBlock-style per-frame document-start injection has here).

## Release procedure for a refreshed library

The release flow is automated in `tools/installer/build.ps1`; the full
checklist is [release-procedure.md](release-procedure.md). The single source
of truth for the pin is `tools/installer/scriptlets-pin.json`
(`ubo_version`, `commit`, `sequence`). Every release must attach
`scriptlets-manifest.json` **and** `scriptlets-manifest.json.sig` as GitHub
release assets: the app fetches them from
`releases/latest/download/…`, so a latest release without them breaks the
refresh (installs keep failing closed on the built-in pin) until fixed.

```powershell
# Carry the currently published manifest byte-for-byte (default; the pin
# sequence must equal the published sequence):
pwsh tools/installer/build.ps1 -SigningKey <path-to-key-file> `
  -ScriptletsMode Carry [-PreviousManifestDir <offline-dir>] [-Force]

# Or generate and sign a new manifest (pin sequence must be strictly
# greater than the published sequence and >= MIN_MANIFEST_SEQUENCE):
pwsh tools/installer/build.ps1 -SigningKey <path-to-key-file> `
  -ScriptletsMode Generate [-PreviousManifestDir <offline-dir>] [-Force]
```

* **Carry** downloads or copies (from `-PreviousManifestDir`) the published
  manifest+signature over HTTPS with the manifest size caps (64 KiB / 256 B),
  verifies them against the trusted keys parsed from
  `crates/app/src/update_keys.rs`, checks the sequence against the pin, and
  copies the exact bytes (asserted by hash; never re-signed or rewritten).
* **Generate** first derives the key's public key via
  `release_sign pubkey <key-path>`, refuses to sign with a key that is not a
  trusted `CURRENT`/`NEXT` key, checks the sequence rules above, then runs
  `release_sign manifest <ubo-version> <commit> <sequence> <out.json>
  <out.sig> <key-path>` (same flow as before: downloads the files the
  converter needs from `raw.githubusercontent.com` at `<commit>`, hashes
  them, writes and signs the manifest). `-AllowFirstManifest` permits
  sequence 1 when no published manifest is reachable yet.
  `release_sign manifest ... --from-dir <dir>` reads the listed files from a
  local directory instead (offline tests/fixtures; escaping paths rejected).
* **Skip** (`-ScriptletsMode Skip` / `-NoScriptlets`) produces no manifest
  assets and is refused when `-RequireSignature` is true.
* One-off `-ScriptletsUbo` / `-ScriptletsCommit` / `-ScriptletsSequence`
  overrides are printed as WARNING lines and are never written back to
  `scriptlets-pin.json`.
* Outputs are staged in a fresh temp directory beside `-OutDir` and only
  moved in (`.sig` second) after every check passes; on any failure the
  staging directory and any manifest files created by that run are removed.
  Existing manifest files in `-OutDir` are never overwritten without
  `-Force`. The manifest files are **not** listed in `SHA256SUMS.txt` (they
  have their own signature domain).
* The signing key is only ever passed as a *path*: `build.ps1` never opens,
  reads, hashes, prints or copies it (enforced by a static check in
  `tools/installer/test-release-scripts.ps1`).
* After publishing, verify the release from the downloaded assets:

```powershell
pwsh tools/installer/verify-release.ps1 -Tag vX.Y.Z
```

This downloads all assets with `gh release download` into fresh temp
directories (up to 3 attempts), checks every `SHA256SUMS.txt` hash, verifies
`SHA256SUMS.txt.sig` and the manifest signature against the trusted keys,
requires the manifest assets, byte-compares `-DistDir` when given, and (only
when the tag is the latest release) byte-compares the live
`releases/latest/download/scriptlets-manifest.json`.

Sequence numbers only ever move forward; a mistaken manifest is superseded
by a higher sequence, never edited in place. To retire a compromised
library, publish a fixed library with a higher sequence and/or raise
`MIN_MANIFEST_SEQUENCE` in a new app release.

Test hook (never for a real release): with `-TestMode`, `build.ps1` and
`verify-release.ps1` honor `MANUL_TEST_TRUSTED_KEYS` (comma-separated
throwaway public keys) instead of `update_keys.rs`, skip Inno Setup/CFG,
and accept `-ReleaseSignExe`. `tools/installer/test-release-scripts.ps1`
exercises all of the above offline with throwaway keys and a fixture uBO
directory.

## Verification

* `cargo test -p manul-shields`: converter (both registration styles, class
  helpers, trust bit, ISOLATED skip, dependency mapping, loud failures), hash
  mismatch, cache round trip and retry throttle, YouTube rules give a script only
  with the library, trusted scriptlets never injected from untrusted lists,
  injected from trusted ones (also after serialize/deserialize), withheld in
  strict mode, unrelated hosts unaffected; per-selector CSS with procedural
  selectors mixed in; hostname normalization (`t.co` vs `ggpht.com`,
  `googleusercontent.com`, `microsoft.com`); signed-manifest validation
  (file-count/size/hex/path-traversal/duplicate limits), signature
  accept/reject (wrong key, tampered manifest/signature, cross-domain),
  sequence/floor rules, https allowlists, weekly schedule with 24 h failure
  backoff, atomic swap with hash-mismatch and conversion-failure rollback,
  `.prev` then pin fallback at load, pinned-cache compatibility, and direct
  youtube-nocookie visits receiving the youtube.com scriptlet set.
* `cargo test -p manul-engine docscript`: the late-injection coverage
  decision (covered / not covered / lost the race / navigation moved on).
* `cargo test -p manul --example release_sign`: manifest sign/verify round
  trip with a throwaway in-test key.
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
