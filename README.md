# Illinor Browser

A security-focused desktop web browser written in **Rust**, for **macOS, Windows and Linux**.

- **HTTPS-only** — plain-HTTP navigations are automatically upgraded to HTTPS; every
  other non-web scheme (`file:`, `ftp:`, …) is blocked at the navigation layer.
- **Tor tunneling** — one toggle routes all tab traffic through the Tor network using
  an embedded [Arti](https://arti.torproject.org) client (pure-Rust Tor). No external
  `tor` binary and no system proxy changes required.
- **Plugin system** — sandboxed, permission-gated JavaScript plugins
  (WebExtension-inspired). See [docs/PLUGINS.md](docs/PLUGINS.md).
- **Custom default search engine** — pick a built-in privacy-friendly engine or add
  your own URL template. See `illinor://settings`.
- **No telemetry.** Nothing leaves the browser except the web requests you make.

## Architecture

```
┌──────────────────────────── main window (Rust / Tauri) ───────────────────────────┐
│  "chrome" webview (ui/index.html) — tabs strip, address bar, Tor toggle           │
├───────────────────────────────────────────────────────────────────────────────────┤
│  "tab-N-M" webviews — one per tab, rendered by the OS webview                     │
│  (WebKit on macOS, WebView2 on Windows, WebKitGTK on Linux)                       │
└───────────────────────────────────────────────────────────────────────────────────┘
        │                                 │
        ▼                                 ▼
  Tauri commands (Rust)          on_navigation guard (Rust)
  tabs / settings / plugins      allow HTTPS · upgrade HTTP · block other schemes
        │
        ▼
  TorManager (Arti)  ── bootstrap ──▶  Tor network
        │
        └── SOCKS5 listener 127.0.0.1:19050 ◀── per-tab webview proxy
```

Key implementation points:

- **`src-tauri/src/guard.rs`** — the navigation policy. Every main-frame navigation in
  every tab is evaluated here; `http:` is upgraded, unknown schemes are blocked.
  `.onion` addresses are allowed over plain HTTP *only while Tor is active* (onion
  services are end-to-end encrypted by the Tor protocol).
- **`src-tauri/src/tabs.rs`** — tab lifecycle. Each tab is a child webview of the main
  window; the chrome UI never renders web content, and web content webviews have **no
  IPC permissions** (see `src-tauri/capabilities/default.json`).
- **`src-tauri/src/tor.rs`** — embedded Arti client + a minimal SOCKS5 server.
  When Tor is ready, tabs are rebuilt with a `socks5://127.0.0.1:<port>` webview proxy.
- **`src-tauri/src/plugins.rs`** — plugin discovery, manifest validation, and the
  permission-gated host API (`tabs`, `storage`, `activeTab`, `notifications`,
  `content.css`).
- **`src-tauri/src/search.rs`** — address-bar resolution: URL vs. search query, with
  user-configurable engines (`Settings` → Search).

## Build & run

Prerequisites: a recent Rust toolchain (`rustup`) and the
[Tauri system prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS
(Xcode CLT on macOS, WebView2 on Windows, webkit2gtk on Linux). No Node.js needed —
the UI is plain HTML/CSS/JS served from `ui/`.

```bash
cd src-tauri
cargo run          # debug build
cargo run --release
```

First compile is slow: Arti and Tauri are large dependency trees.

If Tor bootstrap misbehaves, you can test the Tor stack standalone without the UI:

```bash
cargo run --example tor_probe   # bootstraps Arti and opens a Tor stream
```

With Tor enabled in the app, you can also verify the embedded SOCKS5 endpoint directly:

```bash
curl --socks5-hostname 127.0.0.1:19050 https://check.torproject.org/api/ip
# => {"IsTor":true,...}
```

### Platform note for Tor on macOS

Per-webview SOCKS proxying uses `WKWebsiteDataStore.proxyConfigurations`, which
requires **macOS 14+** (enabled via Tauri's `macos-proxy` cargo feature — already on).
Windows (WebView2) and Linux (WebKitGTK) support it natively.

## Using the browser

- Type an address or search terms in the address bar; Enter navigates.
- `illinor://newtab` and `illinor://settings` are internal pages.
- Shortcuts (while the toolbar has focus): `Ctrl/Cmd+T` new tab, `Ctrl/Cmd+W` close
  tab, `Ctrl/Cmd+L` focus address bar, `Ctrl/Cmd+R` reload.
- Click **Tor: Off** in the toolbar (or use the new-tab page / settings) to enable the
  Tor tunnel. All tabs reload through Tor once bootstrap completes.

## Plugins

Two example plugins are copied into the plugin directory on first run:

- **Dark Mode Lite** — declarative content CSS injected into every page.
- **Privacy Report** — counts HTTPS upgrades/blocks and notifies you every 10.

The plugin directory lives in the app config dir (shown in `illinor://settings`),
e.g. `~/Library/Application Support/com.illinor.browser/plugins` on macOS.

See [docs/PLUGINS.md](docs/PLUGINS.md) for the manifest format and host API.

## Security model & known limitations

See [docs/SECURITY.md](docs/SECURITY.md) for the full picture. In short:

- HTTPS-only is enforced for main-frame navigations by the guard; subresource
  (mixed-content) requests rely on the platform webview's mixed-content blocking.
- Toggling Tor rebuilds tabs; pages loaded *before* Tor is ready are not retroactively
  proxied.
- Arti is under active development: if the Tor network declares this Arti version
  obsolete, the Arti library may terminate the app process. Keep Arti updated.

## Roadmap

- Publish the first signed release so the update channel goes live
  (`docs/RELEASE.md`), per-site permission prompts instead of quiet-deny

Recently added: offline phishing blocklist (16k-domain feed with a proper
block page), native menus with global shortcuts, session restore, downloads
manager (`illinor://downloads`), private tabs (non-persistent data store,
never persisted), per-tab Tor circuit isolation (separate exit IPs per tab),
tracker blocking on all three platforms (WKContentRuleList on macOS,
WebResourceRequested interception on Windows, WebKitUserContentFilter on
Linux), content-script plugins with WebExtension-style `matches` patterns,
bookmarks (⌘D, `illinor://bookmarks`), opt-in local history
(`illinor://history`, off by default), per-site permissions for
camera/mic/geolocation (deny-by-default with a review UI in Settings),
blocklist checks for downloads, an auto-update channel
(`tauri-plugin-updater`, minisign-signed), and release hardening
(CI with `cargo audit`, macOS signing entitlements, `docs/RELEASE.md`).
