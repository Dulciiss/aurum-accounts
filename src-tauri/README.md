# Tauri runtime

The desktop application uses Tauri v2 and Rust. Electron's runtime, preload
bridge, updater, and packaging scripts have been removed from the source tree.
Previously published Electron releases are not modified.

## Native capabilities

- Load, validate, back up, and atomically save local account/settings documents.
- Store, retrieve, and delete passwords in the operating-system keyring. Missing
  entries are treated as already deleted. The frontend reconciles credentials
  after successful account-list persistence, including import/replacement.
- Discover and launch League/Riot Client processes; use validated LCU lockfile
  credentials and HTTPS requests restricted to `127.0.0.1`.
- Export/import account data, clipboard access, notifications, global shortcuts,
  Windows startup, external links, tray, diagnostics, and Gamer Card assets.
- Run only the fixed Rust PowerShell/SendKeys login templates, with progress
  events and cancellation; the frontend cannot submit arbitrary scripts.
- Report Tauri/WebView runtime and build metadata through native commands.

The frontend is prepared by `scripts/prepare-tauri-frontend.js`; do not remove
it because `npm run tauri:prepare` populates the ignored `src-tauri/ui/`
directory required by Tauri's development/build commands.

## Legacy credentials and release readiness

Rust does not decrypt Electron's legacy DPAPI `safeStorage` blobs. If an old
account has a legacy encrypted password but no matching keyring entry, the UI
asks the user to re-enter it. The old account data is changed only after the
keyring confirms the new secure save; passwords are never written in
plaintext. Keyring credentials for deleted/replaced accounts are deleted only
after the new account document has been saved.

The Tauri updater plugin is present but automatic update installation is not
enabled. Before publishing an updater feed, configure a real signing key and
versioned endpoint, publish signed artifacts, and validate the update and
rollback flow. GitHub release checks currently open the public release page.

Packaged Windows validation is still required for LCU certificate handling,
login quoting/cancellation, keyring behavior, tray, shortcuts, startup,
notifications, dialogs, clipboard, import/export, and updater signing. The
LCU client accepts a self-signed certificate only for its validated local
League lockfile endpoint; it must never be reused for public HTTP.

## Checks

From the repository root:

```powershell
npm ci
npm run tauri:prepare
cargo fmt --manifest-path src-tauri\Cargo.toml -- --check
cargo check --manifest-path src-tauri\Cargo.toml
cargo test --manifest-path src-tauri\Cargo.toml
npx @tauri-apps/cli dev
```
