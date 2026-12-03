# Illinor Browser — security model

## HTTPS-only enforcement

Every main-frame navigation in every tab passes through `guard::evaluate`
(`src-tauri/src/guard.rs`), installed via Tauri's `on_navigation` callback:

| Request | Decision |
|---|---|
| `https://…` | allowed |
| `http://…` | cancelled, then re-navigated to the `https://` equivalent |
| `http://*.onion` | allowed **only while Tor is active** (onion services are end-to-end encrypted and authenticated by the Tor protocol) |
| `http://localhost` / `127.0.0.1` | allowed in debug builds only (web development) |
| `tauri:`, `about:`, `data:`, `blob:`, Tauri local origins | allowed (browser internals) |
| anything else (`file:`, `ftp:`, custom schemes) | blocked |

There is **no setting to disable this**. The guard is part of the webview
construction in `src-tauri/src/tabs.rs`, not a runtime preference.

Scope notes:

- The guard covers main-frame navigations and `window.open` popups (popups are
  forced into new tabs, which get their own guard).
- Subresource requests are handled by the platform webview's mixed-content
  blocking: an HTTPS page cannot pull active content (scripts, stylesheets, XHR,
  WebSocket) over HTTP on WebKit/WebView2/WebKitGTK. Passive mixed content
  (images) follows the platform webview's upgrade-or-block behavior.
- The address bar upgrades `http://` input to `https://` before any navigation
  happens (`src-tauri/src/search.rs`).

## Tor tunneling

- Tor is implemented by embedding **Arti** (the Tor Project's Rust implementation).
  No external `tor` process is spawned and no system proxy settings are modified.
- Arti exposes Tor streams; `src-tauri/src/tor.rs` serves a minimal SOCKS5
  (CONNECT-only, no-auth, `127.0.0.1`-only) listener on top of it.
- Each tab's webview is configured with a `socks5://127.0.0.1:<port>` proxy while
  Tor is active, so *all* tab traffic — including DNS, which is resolved at the
  exit node — goes over Tor.
- Toggling Tor rebuilds all tabs. Pages loaded before bootstrap completed are not
  retroactively proxied; wait for "Tor: On" before browsing.
- Arti caveat (inherited): if the Tor network flags the running Arti version as
  obsolete, Arti may terminate the host process. Keep the `arti-client`
  dependency up to date.

## Webview and IPC isolation

- The browser chrome (tabs/address bar) is a separate webview from web content.
- Remote web pages receive **no IPC permissions**: `capabilities/default.json`
  grants `core:default` only to the `chrome` webview and app-origin `tab-*`
  pages, and declares no `remote` origins. A website cannot call any Tauri
  command.
- Internal pages (`illinor://newtab`, `illinor://settings`) can call a small set
  of application commands; `navigate_here` resolves the *calling* webview's tab
  so a page can only navigate itself.
- The chrome UI has a restrictive CSP (`tauri.conf.json`); user-controlled
  strings (page titles, URLs) are only ever rendered via `textContent`.

## Plugin sandbox

- Plugins run in `<iframe sandbox="allow-scripts">` — opaque origin, no DOM
  access to the chrome, no `window.__TAURI__`.
- All host interaction is a postMessage RPC validated per call in Rust against
  the manifest's `permissions` (`src-tauri/src/plugins.rs`).
- Plugin ids and file names are validated against path traversal.
- `content.css` plugins inject declarative CSS only; no plugin code executes in
  web pages.

## Data on disk

- Settings, plugins and plugin storage: app config dir
  (`~/Library/Application Support/com.illinor.browser` on macOS).
- Tor state: Arti's default platform cache/state dirs.
- Web content data (cookies, cache): the platform webview's default data store.
- The browser writes no history, no telemetry and no crash uploads.

## Reporting issues

If you find a security problem, please do not open a public issue; describe it
to the maintainers privately first.
