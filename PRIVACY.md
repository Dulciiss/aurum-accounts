# Privacy Policy for Aurum Accounts

Last updated: December 2026

**Aurum Accounts** ("we", "our", or "the application") is committed to protecting user privacy. This Privacy Policy explains how data is handled within the application.

This source branch uses Tauri and Rust. Previously published Electron releases are historical and have not been changed; their legacy DPAPI-encrypted credentials are not automatically transferred into Tauri's system keyring.

---

## 1. Local Data Storage & Encryption

- **Local account data:** Account details, preferences, tags, and locally stored game information remain on your machine. Aurum Match is an optional exception: if you explicitly publish an announcement, the selected public profile fields are sent to Supabase and remain visible for up to two hours.
- **Secure Credential Storage:** New passwords are stored in the operating-system keyring. If secure storage is unavailable, new password saves/imports are rejected and passwords are not written in plaintext. Existing Electron DPAPI credentials are not decrypted by Rust; the app asks the user to re-enter a legacy password before moving it to the keyring. Existing legacy plaintext data is retained if secure migration fails.
- **Application Settings:** Your preferences, tags, and local display options are stored locally on your device.

---

## 2. Information Collection & Analytics

- **No behavioral analytics:** Aurum Accounts does not collect behavioral analytics or account usage histories. The public online counter uses a temporary random Presence session key and join timestamp so Realtime can count connected sessions; it is not linked to a Riot account or credentials and is removed when the app closes.
- **Public download count:** The application and website request asset download totals from GitHub's public Releases API. The last successful total is cached locally for 15 minutes. GitHub may receive ordinary request metadata such as the network address.
- **Diagnostics:** The "Copy Diagnostics" feature in Settings generates a local Markdown summary of application status and environment details. This tool is triggered solely by the user and explicitly strips out sensitive data, credentials, and user paths before copying to the clipboard.

---

## 3. Third-Party Services & Integration

- **Riot Games / League of Legends Client:** Aurum Accounts interacts locally with the Riot Client running on your machine to detect active session states and display account info. The Tauri LCU client is restricted to `127.0.0.1`. No credentials or session tokens are transmitted anywhere outside your local system.
- **GitHub Releases & Updates:** The application queries GitHub's public API for updates and public asset download totals. No account credentials or local account data are included in those requests.
- **Supabase Realtime:** The online counter connects to a dedicated Presence channel using only the project's public client key. Aurum Match uses Supabase separately for data explicitly published by the user and is governed by the consent shown before publishing.

---

## 4. Open Source Transparency

Aurum Accounts is an open-source project. All source code responsible for data storage, local client integration, and UI rendering is publicly available for review in our GitHub repository.

---

## 5. Contact & Questions

If you have any questions or concerns regarding this Privacy Policy or data security in Aurum Accounts, please open an issue on our GitHub repository:
[https://github.com/Dulciiss/aurum-accounts](https://github.com/Dulciiss/aurum-accounts)