# Manul v0.2.2

A password-manager release on top of [v0.2.1](release-notes-v0.2.1.md). No database schema change:
profiles used by v0.1.10 through v0.2.1 open in v0.2.2, and vice versa.

## Added

- **Password suggestions on sign-up forms.** On a sign-up or change-password form, click the key
  button in the toolbar and choose **Suggest a strong password**. Manul generates a strong password
  that fits the site's length rules (`minlength` / `maxlength`) and fills the new-password and
  confirm fields. Fields you have already typed in are left alone, and a current-password field is
  never filled. The suggestion is a row in Manul's own popup, never a button injected into the page,
  and it only acts when you click it.
- **One retry, then a clear message.** If the site's rules reject the first suggestion, Manul retries
  once with a letters-and-digits-only password. If the site rejects that too, you get a
  "Couldn't match this site's password rules" notice instead of repeated attempts. If the form has no
  empty password field, Manul says so.
- **Private windows.** Suggestions and filling work in private windows, but nothing is ever saved
  there.

## Fixed

- **Login "Save password?" prompts and Passwords-page Edit saves.** A message filter left over from
  the early rebrand dropped every message from the page that did not start with the old prefix, so
  Manul never saw login submissions or Passwords-page edits. The filter now accepts Manul's own
  `manul|` messages, so the "Save password?" prompt after logging in (never shown in private windows)
  and saving changes from the Passwords page Edit dialog should work again.

## Updates

The Shields scriptlet library manifest (`scriptlets-manifest.json` and its signature) is attached to
this release as it was to v0.2.1 (same uBlock Origin 1.77.4 library, sequence 1).
