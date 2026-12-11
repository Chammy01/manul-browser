# Manul release procedure

Complete checklist for cutting a release. **Every release must attach
`scriptlets-manifest.json` + `scriptlets-manifest.json.sig`** alongside the
installer/zip: the app refreshes its scriptlet library from
`releases/latest/download/…`, so a release that becomes "latest" without
those assets breaks the refresh for every install (they fail closed on the
built-in pin) until a fixed release is published. The manifest files are
**not** listed in `SHA256SUMS.txt`; they carry their own Ed25519 signature
(domain `manul-scriptlets-manifest-v1`).

## 1. Gates

Run from a clean tree on the release branch and paste the real outputs:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p manul --locked --example release_sign
cargo deny --locked check
cargo audit --deny unsound --deny yanked
pwsh -NoProfile -File tools/installer/test-release-scripts.ps1
```

All must pass. (`test-release-scripts.ps1` is fully offline and uses
throwaway keys only.)

## 2. Version bump

- Bump the version in the workspace `Cargo.toml` (and anywhere else the
  previous bump touched), update `docs/release-notes-vX.Y.Z.md`, and commit
  as Chammy (`git config user.name "Chammy"`,
  `git config user.email "samrichardjomento@gmail.com"`, no
  `Co-Authored-By:` trailers).

## 3. Scriptlets pin decision

`tools/installer/scriptlets-pin.json` is the single source of truth:
`{"ubo_version":"…","commit":"…","sequence":N}`.

- **Carry (default, unchanged library):** leave the pin as is. Its sequence
  must equal the currently published manifest sequence.
- **Generate (new/changed library):** update the pin first in its own
  commit: new `ubo_version`/`commit` and a `sequence` strictly greater than
  the published sequence (and ≥ `MIN_MANIFEST_SEQUENCE`). Updating the pin
  also means updating the built-in library in
  `crates/shields/src/library.rs` (`UBO_VERSION`/`UBO_COMMIT`/`FILES`) in
  the same release when the app pin changes.

Do not use `-ScriptletsUbo`/`-ScriptletsCommit`/`-ScriptletsSequence`
overrides for a real release; they are one-off escapes that print WARNINGs
and are never written back to the pin file.

## 4. Build the release artifacts

Build `manul.exe` first (release profile, CFG via `.cargo/config.toml`),
then run the installer script with the offline signing key **path only**
(the script never opens/reads/prints the key file; keep it outside the
repo and off CI):

```powershell
# Carry the published manifest (typical release):
pwsh tools/installer/build.ps1 `
  -Exe E:\cargo-target\release\manul.exe `
  -OutDir E:\cargo-target\dist\installer `
  -Version X.Y.Z -Zip -RequireSignature:$true `
  -SigningKey <path-to-key-file-outside-repo> `
  -ScriptletsMode Carry

# Generate + sign a new manifest instead (pin already bumped in step 3):
#   … same, with -ScriptletsMode Generate
# Offline published reference (no network): add -PreviousManifestDir <dir>
# holding scriptlets-manifest.json + .sig.
```

This produces `ManulSetup-X.Y.Z.exe`, optionally
`manul-vX.Y.Z-win-x64.zip`, `SHA256SUMS.txt` (+ detached `.sig`), and —
unless you deliberately pass `-ScriptletsMode Skip` with
`-RequireSignature:$false` for a local test build —
`scriptlets-manifest.json` + `.sig` (staged beside `-OutDir`, moved in only
after every verification passes; existing files need `-Force` to replace).

## 5. Local checks on the artifacts

```powershell
pwsh -NoProfile -File tools/check-cfg.ps1 -Exe E:\cargo-target\release\manul.exe
```

(`build.ps1` already runs this; re-run to confirm.) Confirm `OutDir`
contains the manifest pair and that they do **not** appear in
`SHA256SUMS.txt`.

## 6. Push and wait for CI

Push the release branch/commit and the version bump; wait for CI to go
green. Do not tag until CI passes.

## 7. Tag

Create an annotated tag and push it:

```powershell
git tag -a vX.Y.Z -m "Manul vX.Y.Z"
git push origin vX.Y.Z
```

## 8. Create the GitHub release with ALL assets

```powershell
gh release create vX.Y.Z `
  E:\cargo-target\dist\installer\ManulSetup-X.Y.Z.exe `
  E:\cargo-target\dist\installer\manul-vX.Y.Z-win-x64.zip `
  E:\cargo-target\dist\installer\SHA256SUMS.txt `
  E:\cargo-target\dist\installer\SHA256SUMS.txt.sig `
  E:\cargo-target\dist\installer\scriptlets-manifest.json `
  E:\cargo-target\dist\installer\scriptlets-manifest.json.sig `
  --title "Manul vX.Y.Z" --notes-file docs/release-notes-vX.Y.Z.md
```

(Adjust to the artifacts you built; the manifest pair is mandatory. Never
publish or upload anything from `build.ps1` itself — it only stages files
in `-OutDir`.)

## 9. Verify the published release

```powershell
pwsh tools/installer/verify-release.ps1 -Tag vX.Y.Z `
  -DistDir E:\cargo-target\dist\installer
```

This downloads every asset with `gh release download` into fresh temp
directories (up to 3 attempts), verifies every `SHA256SUMS.txt` hash and
both signatures against the trusted keys in `crates/app/src/update_keys.rs`,
requires the manifest assets, byte-compares `-DistDir`, and — when the tag
is the latest release — byte-compares the live
`releases/latest/download/scriptlets-manifest.json`. It must print `PASS`;
anything else means fix and re-publish before announcing.

## 10. Memory / handoff note

Update the project memory/handoff note with: version, tag, commit, the
scriptlets pin (uBO version/commit/sequence) and mode used (Carry/Generate),
gate results, and the `verify-release.ps1` outcome. Note the next expected
manifest sequence (published sequence + the step the next Generate must
exceed).
