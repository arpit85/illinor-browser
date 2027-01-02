# Releasing Illinor Browser

This document describes how to produce hardened, distributable builds.

## Pre-flight checklist

1. Bump the version in **both** `src-tauri/Cargo.toml` and
   `src-tauri/tauri.conf.json` (keep them in sync), and in
   `browser-cef/Cargo.toml` for the Chromium-based browser.
2. CI is green: `cargo check` on macOS/Windows/Linux and `cargo audit`
   (see `.github/workflows/ci.yml`).
3. Run `cargo audit` locally: `cargo install cargo-audit && cargo audit`.
4. Confirm the phishing blocklist feed URL is live (see
   `src-tauri/src/blocklist.rs`, `FEED_URL`).
5. Review `docs/SECURITY.md` for accuracy after behavior changes.

## What is already hardened in-tree

- **Devtools are debug-only**: `WebviewBuilder::devtools(true)` is gated
  behind `cfg(debug_assertions)` in `src/lib.rs` and `src/tabs.rs`, and the
  `devtools` Tauri feature is not enabled, so release builds expose no
  inspector.
- **Release profile**: `lto = true`, `codegen-units = 1`, `panic = "abort"`
  in `src-tauri/Cargo.toml`.
- **CSP** for the browser chrome and internal pages is set in
  `tauri.conf.json` (`app.security.csp`).
- **Remote web content has no IPC permissions** (`capabilities/default.json`
  declares no `remote` origins).
- **macOS minimum system version 14.0** and a minimal entitlements file
  (`src-tauri/entitlements.plist`) for hardened-runtime signing.

## macOS (signed + notarized)

Prerequisites: Apple Developer Program membership, a "Developer ID
Application" certificate in your keychain, and either an app-specific
password or notarization API key.

```bash
cd src-tauri
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
export APPLE_ID="you@example.com"
export APPLE_PASSWORD="app-specific-password"
export APPLE_TEAM_ID="TEAMID"

cargo tauri build          # signs with the hardened runtime + entitlements
xcrun notarytool submit "target/release/bundle/dmg/Illinor Browser_0.2.0_aarch64.dmg" \
  --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
xcrun stapler staple "target/release/bundle/dmg/Illinor Browser_0.2.0_aarch64.dmg"
```

Notes:

- The per-webview Tor proxy requires macOS 14+ (already enforced via
  `bundle.macOS.minimumSystemVersion`).
- The entitlements file is intentionally minimal; add entitlements only if
  notarization rejects something concrete.

## macOS: the Chromium-based browser (`browser-cef`)

Ships separately from the Tauri app as **Illinor Browser CEF**
(`com.illinor.browser.cef`), so both can be installed side by side. Its
version comes from `browser-cef/Cargo.toml`.

```bash
cd browser-cef
./bundle.sh      # optimised build
./package.sh     # target/dist/Illinor-Browser-CEF_<version>_aarch64.dmg
```

- `package.sh` signs with `APPLE_SIGNING_IDENTITY`, and notarizes when
  `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` are also set. Without an
  identity the image is only ad-hoc signed: it runs locally, but Gatekeeper
  blocks it for anyone who downloads it.
- Only the GPU, renderer and plugin helpers may run JIT code
  (`packaging/helper-jit.entitlements`). The app itself may only ask for the
  camera and microphone (`packaging/app.entitlements`).
- **Chromium's process sandbox is still disabled** (`browser-cef/Cargo.toml`).
  Treat these builds as previews until it is enabled.
- There is no auto-update; `latest.json` covers the Tauri app only.

## Windows

Prerequisites: Windows 10/11 with WebView2 Runtime (present by default on
Windows 11; the Tauri bundler can embed the bootstrapper), Rust stable
`x86_64-pc-windows-msvc`.

```bash
cd src-tauri
cargo tauri build          # produces .msi / .exe (NSIS) installers
```

- Code-sign the installer with your certificate
  (`signtool sign /fd sha256 /a installer.exe` or Azure Code Signing).
- Tracker blocking uses the WebView2 `WebResourceRequested` API and requires
  a WebView2 runtime from the last few years (any currently serviced version).

## Linux

Debian/Ubuntu prerequisites:

```bash
sudo apt install pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev libglib2.0-dev libsoup-3.0-dev
cd src-tauri && cargo tauri build   # produces .deb / .AppImage
```

- Tracker blocking uses `WebKitUserContentFilter` (WebKitGTK ≥ 2.30; the
  crate is pinned with `v2_40` support).

## CI builds & releases

`.github/workflows/build.yml` builds all three platforms (tag pushes `v*`
or manual dispatch), signs artifacts, and on tags publishes a GitHub
Release with the installers plus `latest.json` for the updater. Its
`build-cef` job adds the `browser-cef` disk image for Apple silicon Macs. If
any build fails, nothing is published.

### Required secrets (repo → Settings → Secrets and variables → Actions)

| Secret | Purpose |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | minisign key for updater signatures (already set from `~/.tauri/illinor.key`) |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)` — macOS signing |
| `APPLE_CERTIFICATE` | Developer ID certificate and key as a base64-encoded `.p12` — `browser-cef` signing |
| `APPLE_CERTIFICATE_PASSWORD` | Password of that `.p12` |
| `APPLE_ID` | Apple ID email — notarization |
| `APPLE_PASSWORD` | App-specific password — notarization |
| `APPLE_TEAM_ID` | 10-char team ID — notarization |
| `AZURE_TENANT_ID` | Azure Trusted Signing auth (service principal) |
| `AZURE_CLIENT_ID` | Azure Trusted Signing auth |
| `AZURE_CLIENT_SECRET` | Azure Trusted Signing auth |

### Required variables (Actions → Variables)

| Variable | Purpose |
|---|---|
| `AZURE_TRUSTED_SIGNING_ACCOUNT` | Trusted Signing account name |
| `AZURE_CERTIFICATE_PROFILE` | Certificate profile name |
| `AZURE_TRUSTED_SIGNING_ENDPOINT` | Optional; defaults to `https://eus.codesigning.azure.net` (use your account's region) |

Signing steps are skipped gracefully when secrets are absent, so the
workflow still produces unsigned builds until secrets are configured.

## Auto-updates

The updater (`tauri-plugin-updater`) is wired in: Browser menu →
**Check for Updates…** checks the endpoint in `tauri.conf.json`, downloads,
verifies the minisign signature, installs, and asks the user to restart.

Key management:

- **Public key**: embedded in `tauri.conf.json` (`plugins.updater.pubkey`).
- **Private key**: `~/.tauri/illinor.key` on the signing machine — never
  commit it. In CI it lives in the `TAURI_SIGNING_PRIVATE_KEY` secret.
- The endpoint is
  `https://github.com/arpit85/illinor-browser/releases/latest/download/latest.json`;
  the release job generates `latest.json` from the signed artifacts.
- **Caveat**: release downloads from a *private* repository require
  authentication, so the in-app updater will not be able to fetch updates
  while the repo is private. Make the repo public (or proxy the endpoint)
  for updater use.

Until the first signed release is published, the check reports a friendly
error — that is expected.

See the [Tauri updater docs](https://v2.tauri.app/plugin/updater/).

## Build verification after packaging

- Launch the packaged build (not `cargo run`) and smoke-test: HTTPS upgrade,
  Tor toggle, phishing block page (`malware.test`), downloads, a plugin.
- macOS: `spctl -a -vv "Illinor Browser.app"` should say
  `accepted source=Notarized Developer ID`.
- Windows: installer shows the publisher name from your certificate.
