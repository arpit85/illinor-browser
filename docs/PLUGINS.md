# Illinor plugin system

Plugins are sandboxed JavaScript modules, inspired by WebExtensions but deliberately
much smaller. A plugin can never touch the browser chrome's DOM or another plugin's
data, and every privileged operation requires a permission declared in its manifest.

## Layout

```
plugins/
  my-plugin/
    plugin.json      <- manifest (required)
    main.js          <- background script (optional)
    content.css      <- injected into every page (optional)
```

The plugin directory is shown in `illinor://settings`
(e.g. `~/Library/Application Support/com.illinor.browser/plugins` on macOS).
Restart the browser after adding a plugin folder, then enable it in Settings.

## Manifest (`plugin.json`)

```json
{
  "id": "my-plugin",
  "name": "My Plugin",
  "version": "1.0.0",
  "description": "What it does",
  "permissions": ["tabs", "storage", "notifications", "activeTab", "content.css"],
  "main": "main.js",
  "content_css": "content.css"
}
```

- `id`: lowercase letters, digits, `-`, `_` only (used in file paths).
- `main` / `content_css`: plain file names (no path separators, no `..`).
- `permissions`: declare only what you use; host calls without the matching
  permission are rejected.

## Host API

`main.js` runs in a hidden, sandboxed iframe (`sandbox="allow-scripts"`). A global
`illinor` object is injected by the host:

```js
// Promise-based RPC into the Rust backend.
await illinor.call(method, params);

// Subscribe to browser events.
illinor.on(event, (payload) => { ... });
```

### Methods

| Method | Params | Permission | Description |
|---|---|---|---|
| `tabs.list` | — | `tabs` | List open tabs (`id`, `title`, `url`, `active`, `loading`) |
| `tabs.activate` | `{id}` | `tabs` | Focus a tab |
| `tabs.navigate` | `{id?, input}` | `tabs` | Navigate a tab (defaults to active); same URL/search resolution as the address bar |
| `activeTab.injectCSS` | `{css}` | `activeTab` | Inject/replace a `<style>` element in the active tab |
| `storage.get` | `{key}` | `storage` | Read a JSON value from the plugin's private store |
| `storage.set` | `{key, value}` | `storage` | Write a JSON value |
| `notify` | `{message}` | `notifications` | Show a transient message in the browser chrome |

### Events

| Event | Payload |
|---|---|
| `tabs-changed` | `{tabs: [...], activeId}` |
| `guard-event` | `{kind: "upgraded"\|"blocked", from, to?/scheme?}` |
| `tor-status` | `{state, socksAddr?, detail?}` |

### Declarative content CSS

If the manifest declares `content_css` **and** the `content.css` permission, the file
is injected into every page after it finishes loading — no JavaScript runs in the
page. This is the safest kind of plugin and is preferred whenever it can do the job.

### Content scripts

For page-targeted JS (or CSS), declare `content_scripts` with WebExtension-style
match patterns:

```json
{
  "permissions": ["content.script"],
  "content_scripts": [
    { "matches": ["https://*.example.com/*"], "js": "content.js", "css": "skin.css" }
  ]
}
```

- Match pattern form: `<scheme>://<host>/<path>`. `*` scheme matches http and
  https; host `*` matches everything, `*.example.com` matches the domain and its
  subdomains; path supports `*` wildcards.
- `js` entries require the `content.script` permission; `css` entries require
  `content.css`. Scripts run wrapped in an IIFE with error isolation after each
  matching page finishes loading.
- Content scripts never run on internal pages (`illinor://…`) — patterns only
  match http/https URLs.

See `plugins/example-badge/` for a complete content-script plugin.

## Sandboxing rules

- Plugin code has no access to `window.__TAURI__`, the chrome DOM, or other plugins.
- The iframe's origin is opaque (`sandbox` without `allow-same-origin`).
- All RPC goes through the host, which re-validates the plugin id and the permission
  for every call.
- Plugin storage is per-plugin JSON under `<config>/plugin-storage/<id>.json`.

## Example

See `plugins/privacy-report/` for a complete plugin using events + storage +
notifications.
