# Manul v0.1.3

Fixes three Shields problems found after v0.1.2 and makes Google the default search engine.
Everything else is unchanged from [v0.1.2](release-notes-v0.1.2.md).

## Fixes

- **Avatars and profile photos load again.** Peter Lowe's blocklist is now served as bare hostnames
  such as `t.co`. Shields read a bare `t.co` as "any URL containing t.co", which blocked YouTube
  channel avatars (`yt3.ggpht.com`), Google profile photos (`lh3.googleusercontent.com`) and other
  addresses that happen to contain those letters. Plain hostnames in that list are now read as
  hostname rules, as uBlock Origin reads them. The bug was present since v0.1.0, but it only showed
  once the list changed format.
- **Ad cards in YouTube's feed and sidebar are hidden again.** Shields put many hiding selectors
  into one CSS rule. A single selector the browser does not understand (here a uBlock Origin-only
  `:has-text(...)`) makes the browser drop the whole rule, so none of YouTube's ad hiding applied.
  Each selector now gets its own rule, and uBlock Origin-only selectors are skipped. This affected
  any site with such a selector, since v0.1.0.
- **YouTube video ads.** uBlock Origin's working YouTube rules are now "trusted" scriptlets, which
  v0.1.2 never ran. v0.1.3 trusts the two official uBlock Origin lists, "uBlock filters" and the
  newly added "uBlock filters – Quick fixes", as uBlock Origin itself does. EasyList, EasyPrivacy,
  the uBlock privacy and unbreak lists and Peter Lowe's list stay untrusted.

## Changes

- **Strict mode toggle:** Settings → Filter lists → "Trusted scriptlets from uBlock Origin lists",
  on by default. Turning it off stops all trusted scriptlets; YouTube video ads then come back.
  It applies to pages loaded after the change.
- **Google is the default search engine** for address-bar searches. If you picked an engine in
  Settings before, that choice is kept, with no migration. Because the v0.1.2 settings page saved
  every field on any change, an engine saved then (such as Brave) stays until you change it under
  Settings → Search engine.
- **Lists refresh once after upgrading** so the new list and trust settings take effect. This
  happens on the first start of v0.1.3.

## Trust trade-off

Trusted scriptlets can rewrite network and JSON responses, change function arguments, set
cookies and storage, click elements and insert HTML on the sites a rule targets.

- **Who is trusted:** only the two official uBlock Origin lists, "uBlock filters" and "uBlock
  filters - Quick fixes". EasyList, EasyPrivacy, uBlock privacy, uBlock unbreak, Peter Lowe's list
  and any other list can never run them. A trusted rule in those lists does nothing.
- **What they can run:** the scriptlet code is pinned to uBlock Origin 1.77.4 and checked by SHA-256.
  The lists choose which scriptlet runs, where, and with which arguments; they cannot add new code.
- **Where:** the same sites uBlock Origin covers, not only YouTube (about 1,176 hostnames at the
  time of writing, none of them "all sites").
- **Default:** on, for new profiles and for upgrades, to match uBlock Origin.
- **Risk:** the lists are downloaded over HTTPS without a signature. Whoever controls the list
  hosting could change what runs on those sites, within the pinned scriptlets. uBlock Origin users
  give these lists the same trust.
- **Strict mode:** turn off Settings -> Filter lists -> "Trusted scriptlets from uBlock Origin
  lists". New page loads then run no trusted scriptlets; open pages keep what they already run
  until reloaded.

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.
- `cargo test --workspace`: 205 passed, 1 ignored (the network test below, run separately).
- New tests check that:
  - a bare `t.co` blocks `t.co` but not `ggpht.com`, `googleusercontent.com` or `microsoft.com`;
  - valid hiding rules survive next to `:has-text(...)`;
  - trusted scriptlets run only from trusted lists, also after the list cache is reloaded;
  - strict mode withholds them;
  - only the two official uBlock Origin lists are trusted.
- Network test against the live lists: the YouTube watch page gets the trusted rules (and loses
  them in strict mode), avatars and profile photos are allowed, and YouTube's hiding CSS has no
  uBlock Origin-only selectors.
- Headless Chrome check: a batched rule with `:has-text(...)` hides nothing, while the per-rule CSS
  hides the ad card and the masthead ad and leaves other content alone.
- Not yet tested by hand in Manul: YouTube video ads, feed ad cards, avatars, the strict mode
  toggle and Google search.

## Download and run

- `ManulSetup-0.1.3.exe` (installer). Per-user install, no admin rights. Running it over an earlier
  version upgrades in place.
- `manul-v0.1.3-win-x64.zip` (portable). Extract anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`).
- **Requires the Microsoft Edge WebView2 Runtime**, preinstalled on Windows 11, not bundled.
- **Not code-signed**: Windows SmartScreen will warn on first run (More info -> Run anyway). No
  auto-updater. Windows 11 only.

## Known limitations

- **YouTube can change.** YouTube changes how it delivers ads often. Blocking depends on the
  uBlock Origin lists keeping up, and on the pinned scriptlet library (uBlock Origin 1.77.4)
  still having the scriptlets those lists use.
- **Embeds are not covered.** Scriptlets do not run on `youtube-nocookie.com` embeds or on YouTube
  players embedded in other sites.
- **First load after a change.** If script registration loses the race with a fast page load,
  that load gets the scripts only after it has loaded, and an ad may play on it.
- **Some hiding rules are skipped.** Hiding rules that use uBlock Origin-only selectors are
  skipped rather than emulated.
- The Zapper "rule already saved or site limit reached" message does not yet say which case.

## Notes

- Memory figures are those of v0.1.0; they were not re-measured for this release.
- Manul is licensed GPL-3.0-or-later (Copyright (C) 2026 Sam Richard Jomento). The uBlock Origin
  scriptlets and lists it downloads are GPL-3.0. Source: https://github.com/Chammy01/manul-browser
