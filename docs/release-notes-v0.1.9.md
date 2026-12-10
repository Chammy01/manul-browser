# Manul v0.1.9

A security and hardening release from the 2026-12-10 audit. Browsing, themes and the new tab page are unchanged
from [v0.1.8](release-notes-v0.1.8.md). Details and the threat model are in
[`docs/v0.1.9-spec.md`](v0.1.9-spec.md).

## Read this first: saved passwords and downgrading

- Saved passwords move to a new vault format (v2) the first time you use Windows Hello in Manul (Reveal, Copy,
  Edit, Import or Unlock on the Passwords page).
- **Manul v0.1.8 and earlier cannot open a profile that v0.1.9 has used.** The database schema becomes 9 on the
  first v0.1.9 start, and older versions refuse to open it. After the vault upgrade they could not read the
  migrated passwords either. Keep a copy of your profile folder if you might go back.
- Windows Hello is required for v2. Without it, passwords stay in the old format, protected by your Windows
  account only, and Manul offers the upgrade once Windows Hello is set up.

## Security changes

- **Signed updates.** Every release now carries `SHA256SUMS.txt.sig`, an Ed25519 signature over the checksum list
  (with a fixed domain prefix). From v0.1.9 on, the in-app updater refuses an update whose signature is missing or
  wrong, using two release public keys built into the app (current and next, so keys can be rotated). The checksum
  file is not parsed before its signature verifies.
- **Safer update staging.** The installer is downloaded into a private folder only your account can use, a
  reparse point or a folder owned by someone else is refused, and the file is re-hashed through a read-share handle
  right before it runs. The old `%TEMP%` staging folder is cleaned up.
- **Windows Hello vault (v2).** Each saved password is AES-256-GCM encrypted under a random vault key and bound to
  its site and username, so rows cannot be swapped inside the database. The vault key is wrapped by a secret that
  only a Windows Hello approval can produce. After one approval the key stays in memory for 5 minutes of
  inactivity, then it is wiped. Filling a saved login or saving a new one asks for Windows Hello when the vault is
  locked. The Passwords page shows "Waiting for Windows Hello..." while the prompt is open.
- **Upgrade without surprises.** The upgrade never runs at startup, only on your first Windows Hello action. It
  re-encrypts every row in one database transaction, checks each result by decrypting it again, and rolls back
  completely on any failure. If Windows Hello later becomes unavailable (PIN removed, TPM cleared), the vault stays
  locked and never falls back to the old format. **Reset vault** (type `RESET`) deletes all saved passwords so you
  can start over.
- **Residual risk (stated plainly).** The Windows Hello key belongs to your Windows user profile, not to the Manul
  program file. A different program running as you could ask Windows to show a Windows Hello prompt for it, and if
  you approved a prompt you did not start, it could unlock the vault. Manul only prompts after something you did.
  **Deny any Windows Hello prompt you did not start in Manul.** Malware that reads Manul's memory while the vault is
  unlocked can also get the key. Resetting Windows Hello or the TPM can make saved passwords unrecoverable, so keep
  your sign-in info somewhere else too.
- **SmartScreen is back on.** WebView2's Microsoft SmartScreen (phishing and malware pages, flagged downloads) is
  enabled again. It sends visited addresses and download hashes to Microsoft, so there is a switch, "Check sites
  and downloads with Microsoft SmartScreen" in Settings, with that disclosure. It takes effect after a restart.
- **Guarded Open on downloads.** The Open action on a download refuses unmarked links, alternate data streams and
  network paths, and asks before opening executable and script file types (including double extensions such as
  `a.pdf.exe`) or a file Windows did not mark as downloaded. Both places that can open a download use the same check.
- **Password CSV prompt.** After an import, Manul offers to permanently delete the CSV, which holds your passwords
  in plain text (it does not use the Recycle Bin).
- **HTTPS-only lists.** Filter lists, the scriptlet library and the release check no longer follow a downgrade to
  plain `http://`, and every list download has a size cap. Trusted scriptlets stay on by default, as in v0.1.8.
- **Tamper-evident scriptlet cache.** The cache keeps the verified raw sources and re-checks each file against its
  pinned SHA-256 on load; a mismatch means a fresh download.
- **Secure delete.** Deleted database rows are overwritten, and the write-ahead log is truncated after history,
  download and password clears, so removed data does not linger in the `-wal` file.
- **Process hardening.** DLLs load only from System32 and the application folder, and the build uses Control Flow
  Guard (checked by the release script).
- **Supply chain.** CI actions are pinned to commit SHAs, the Rust toolchain is pinned, and `cargo deny` runs in CI.
  New crates: `ed25519-dalek` (verify only), `aes-gcm` and `hkdf` with their small RustCrypto dependencies.

## Fixed

- The executable now embeds a Common Controls 6 manifest. Without it the new native dialogs (download guard and
  CSV prompt) could stop Manul from starting with "Entry Point Not Found".

## Testing

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
- `cargo test --workspace --locked`: 317 passed, 1 ignored (the network test, unchanged).
- `cargo deny --locked check`: advisories, bans, licenses and sources ok.
- `cargo audit --deny unsound --deny yanked`: no vulnerabilities, unsound or yanked crates; 2 allowed
  "unmaintained" warnings (`chrono`, `pin-utils`, both inside Slint).
- The release build was hand-tested: Windows Hello opens in front of the window, cancelling keeps the vault locked,
  approving upgrades the vault, Reset vault works, and the CSV delete prompt, the executable download prompt and the
  SmartScreen switch behave as described. No desktop GUI automation was used.

## Download and run

- `ManulSetup-0.1.9.exe` (installer). Per-user install, no admin rights. Running it over an earlier version
  upgrades it in place.
- `manul-v0.1.9-win-x64.zip` (portable). Extract it anywhere and run `manul.exe`.
- Verify either file with `SHA256SUMS.txt` (`certutil -hashfile <file> SHA256`). `SHA256SUMS.txt.sig` is the
  Ed25519 signature the updater checks.
- **Requires the Microsoft Edge WebView2 Runtime**, which is preinstalled on Windows 11 and not bundled.
- **Not code-signed with a Windows certificate**: Windows SmartScreen will warn on first run (More info -> Run
  anyway). Windows 11 only.

## Known limitations

Unchanged from v0.1.8, plus:

- Updating from v0.1.8 or earlier to v0.1.9 uses the old checksum-only check once, so that single hop is as
  trustworthy as before. From v0.1.9 on, updates must be signed.
- The vault does not lock when Windows locks; it locks after 5 minutes of inactivity and when Manul exits.
- The installer and exe are not Authenticode-signed.
