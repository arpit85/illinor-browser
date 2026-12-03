// Illinor Browser — chrome UI logic (tabs strip, navigation bar, plugin hosts).
// Runs inside the "chrome" webview; talks to Rust via window.__TAURI__.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const els = {
  tabs: document.getElementById("tabs"),
  url: document.getElementById("url"),
  toast: document.getElementById("toast"),
  tor: document.getElementById("tor"),
  pluginHosts: document.getElementById("plugin-hosts"),
};

let currentTabs = [];
let activeId = null;
let editingUrl = false; // don't clobber the address bar while the user types

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

function renderTabs(tabs, newActiveId) {
  currentTabs = tabs;
  activeId = newActiveId;
  els.tabs.innerHTML = "";
  for (const tab of tabs) {
    const el = document.createElement("div");
    el.className = "tab" + (tab.active ? " active" : "") + (tab.incognito ? " private" : "");
    el.title = tab.incognito ? tab.url + " (private — nothing is saved)" : tab.url;

    const spinner = document.createElement("span");
    spinner.className = "spinner" + (tab.loading ? "" : " done");
    el.appendChild(spinner);

    if (tab.incognito) {
      const chip = document.createElement("span");
      chip.className = "priv-chip";
      chip.textContent = "P";
      chip.title = "Private tab — nothing is saved";
      el.appendChild(chip);
    }

    const title = document.createElement("span");
    title.className = "title";
    title.textContent = tab.title || tab.url || "New Tab";
    el.appendChild(title);

    const close = document.createElement("button");
    close.className = "close";
    close.textContent = "×";
    close.title = "Close tab (Ctrl/Cmd+W)";
    close.addEventListener("click", (e) => {
      e.stopPropagation();
      invoke("close_tab", { id: tab.id }).catch(toast);
    });
    el.appendChild(close);

    el.addEventListener("click", () => {
      if (!tab.active) invoke("activate_tab", { id: tab.id }).catch(toast);
    });
    els.tabs.appendChild(el);
  }
  const active = tabs.find((t) => t.active);
  if (active && !editingUrl) {
    els.url.value = active.url || "";
  }
}

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

els.url.addEventListener("focus", () => {
  editingUrl = true;
  els.url.select();
});
els.url.addEventListener("blur", () => {
  editingUrl = false;
});
els.url.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    const input = els.url.value;
    editingUrl = false;
    invoke("navigate", { input }).catch(toast);
  } else if (e.key === "Escape") {
    const active = currentTabs.find((t) => t.active);
    els.url.value = active ? active.url : "";
    els.url.blur();
  }
});

document.getElementById("back").addEventListener("click", () =>
  invoke("tab_go_back", { id: null }).catch(toast)
);
document.getElementById("fwd").addEventListener("click", () =>
  invoke("tab_go_forward", { id: null }).catch(toast)
);
document.getElementById("reload").addEventListener("click", () =>
  invoke("tab_reload", { id: null }).catch(toast)
);
document.getElementById("new-tab").addEventListener("click", () =>
  invoke("create_tab", { input: null }).catch(toast)
);
document.getElementById("settings-btn").addEventListener("click", () =>
  invoke("open_settings").catch(toast)
);
document.getElementById("downloads-btn").addEventListener("click", () =>
  invoke("open_downloads").catch(toast)
);

// ---------------------------------------------------------------------------
// Bookmark star
// ---------------------------------------------------------------------------

const bookmarkBtn = document.getElementById("bookmark-btn");

async function updateBookmarkStar() {
  const active = currentTabs.find((t) => t.active);
  if (!active || !active.url.startsWith("https://")) {
    bookmarkBtn.classList.remove("filled");
    bookmarkBtn.disabled = true;
    return;
  }
  bookmarkBtn.disabled = false;
  try {
    const marked = await invoke("is_bookmarked", { url: active.url });
    bookmarkBtn.classList.toggle("filled", marked);
  } catch (e) {
    console.error(e);
  }
}

bookmarkBtn.addEventListener("click", async () => {
  const active = currentTabs.find((t) => t.active);
  if (!active) return;
  try {
    if (bookmarkBtn.classList.contains("filled")) {
      await invoke("remove_bookmark", { url: active.url });
      toast("Bookmark removed");
    } else {
      await invoke("add_bookmark", { url: active.url, title: active.title });
      toast("Bookmarked: " + (active.title || active.url));
    }
  } catch (e) {
    toast(e);
  }
});

listen("bookmarks-changed", () => updateBookmarkStar());

// Native menu: Cmd/Ctrl+L focuses the address bar.
listen("focus-url", () => els.url.focus());

// Downloads badge: show count of in-progress downloads.
listen("downloads-changed", (e) => {
  const active = e.payload.downloads.filter((d) => d.status === "in-progress").length;
  const badge = document.getElementById("dl-badge");
  if (active > 0) {
    badge.textContent = String(active);
    badge.classList.remove("hidden");
  } else {
    badge.classList.add("hidden");
  }
});

// Keyboard shortcuts (active while the chrome UI has focus).
window.addEventListener("keydown", (e) => {
  const mod = e.metaKey || e.ctrlKey;
  if (!mod) return;
  if (e.key === "t") {
    e.preventDefault();
    invoke("create_tab", { input: null }).catch(toast);
  } else if (e.key === "w") {
    e.preventDefault();
    if (activeId != null) invoke("close_tab", { id: activeId }).catch(toast);
  } else if (e.key === "l") {
    e.preventDefault();
    els.url.focus();
  } else if (e.key === "r") {
    e.preventDefault();
    invoke("tab_reload", { id: null }).catch(toast);
  }
});

// ---------------------------------------------------------------------------
// Tor toggle
// ---------------------------------------------------------------------------

function renderTor(status) {
  els.tor.classList.remove("tor-on", "tor-busy", "tor-error");
  if (status.state === "ready") {
    els.tor.textContent = "Tor: On";
    els.tor.classList.add("tor-on");
    els.tor.title = "Traffic exits through the Tor network via " + (status.socksAddr || "");
  } else if (status.state === "bootstrapping") {
    els.tor.textContent = "Tor: …";
    els.tor.classList.add("tor-busy");
    els.tor.title = status.detail || "Bootstrapping…";
  } else if (status.state === "error") {
    els.tor.textContent = "Tor: Error";
    els.tor.classList.add("tor-error");
    els.tor.title = status.detail || "Tor failed";
  } else {
    els.tor.textContent = "Tor: Off";
    els.tor.title = "Click to route all tab traffic through the Tor network";
  }
}

els.tor.addEventListener("click", async () => {
  try {
    const status = await invoke("tor_status");
    renderTor(await invoke("tor_set_enabled", { enabled: status.state === "off" || status.state === "error" }));
  } catch (e) {
    toast(e);
  }
});

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

let toastTimer = null;
function toast(message) {
  els.toast.textContent = String(message);
  els.toast.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => els.toast.classList.add("hidden"), 5000);
}

// ---------------------------------------------------------------------------
// Plugin hosts: sandboxed iframes + postMessage bridge
// ---------------------------------------------------------------------------

function pluginHostDocument(pluginId, mainJs) {
  const safeJs = mainJs.replace(/<\/script/gi, "<\\/script");
  return (
    "<!doctype html><meta charset='utf-8'><script>" +
    "(function(){" +
    "  var pending = new Map(); var seq = 0; var listeners = {};" +
    "  window.illinor = {" +
    "    call: function(method, params) {" +
    "      return new Promise(function(resolve, reject) {" +
    "        var id = ++seq; pending.set(id, { resolve: resolve, reject: reject });" +
    "        parent.postMessage({ illinor: true, type: 'call', id: id, method: method, params: params || {} }, '*');" +
    "      });" +
    "    }," +
    "    on: function(event, cb) { (listeners[event] = listeners[event] || []).push(cb); }" +
    "  };" +
    "  window.addEventListener('message', function(e) {" +
    "    var m = e.data; if (!m || !m.illinor) return;" +
    "    if (m.type === 'response') {" +
    "      var p = pending.get(m.id); if (!p) return; pending.delete(m.id);" +
    "      if (m.error) { p.reject(new Error(m.error)); } else { p.resolve(m.result); }" +
    "    } else if (m.type === 'event') {" +
    "      (listeners[m.event] || []).forEach(function(cb) { try { cb(m.payload); } catch (err) { console.error(err); } });" +
    "    }" +
    "  });" +
    "})();" +
    "</" + "script><script>\n" +
    safeJs +
    "\n</" + "script>"
  );
}

async function loadPluginHosts() {
  els.pluginHosts.innerHTML = "";
  let plugins;
  try {
    plugins = await invoke("list_plugins");
  } catch (e) {
    console.error("list_plugins failed", e);
    return;
  }
  for (const p of plugins) {
    if (!p.enabled || !p.hasMain) continue;
    try {
      const src = await invoke("plugin_source", { id: p.manifest.id });
      if (!src.mainJs) continue;
      const iframe = document.createElement("iframe");
      iframe.setAttribute("sandbox", "allow-scripts");
      iframe.dataset.pluginId = p.manifest.id;
      iframe.srcdoc = pluginHostDocument(p.manifest.id, src.mainJs);
      els.pluginHosts.appendChild(iframe);
    } catch (e) {
      console.error("failed to load plugin", p.manifest.id, e);
    }
  }
}

window.addEventListener("message", async (e) => {
  const m = e.data;
  if (!m || !m.illinor || m.type !== "call") return;
  const iframe = Array.from(els.pluginHosts.querySelectorAll("iframe")).find(
    (f) => f.contentWindow === e.source
  );
  if (!iframe) return;
  try {
    const result = await invoke("plugin_call", {
      id: iframe.dataset.pluginId,
      method: m.method,
      params: m.params,
    });
    e.source.postMessage({ illinor: true, type: "response", id: m.id, result }, "*");
  } catch (err) {
    e.source.postMessage(
      { illinor: true, type: "response", id: m.id, error: String(err) },
      "*"
    );
  }
});

function pushEventToPlugins(event, payload) {
  for (const iframe of els.pluginHosts.querySelectorAll("iframe")) {
    iframe.contentWindow.postMessage({ illinor: true, type: "event", event, payload }, "*");
  }
}

// ---------------------------------------------------------------------------
// Events from the Rust backend
// ---------------------------------------------------------------------------

listen("tabs-changed", (e) => {
  renderTabs(e.payload.tabs, e.payload.activeId);
  updateBookmarkStar();
  pushEventToPlugins("tabs-changed", e.payload);
});

listen("guard-event", (e) => {
  const g = e.payload;
  if (g.kind === "upgraded") {
    toast("Upgraded insecure connection to HTTPS: " + g.from);
  } else if (g.kind === "blocked") {
    toast("Blocked insecure scheme (" + g.scheme + "://): " + g.from);
  } else if (g.kind === "phish") {
    toast("Blocked dangerous site: " + g.from);
  } else {
    toast(g.to || g.from);
  }
  pushEventToPlugins("guard-event", g);
});

listen("tor-status", (e) => {
  renderTor(e.payload);
  if (e.payload.detail) toast(e.payload.detail);
  pushEventToPlugins("tor-status", e.payload);
});

listen("plugin-notification", (e) => {
  toast("[" + e.payload.pluginId + "] " + e.payload.message);
});

listen("plugins-changed", () => loadPluginHosts());

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

// Report the real DOM viewport height so Rust can compensate for platform
// webviews whose viewport is smaller than the native frame.
// Report the real DOM viewport height so Rust can compensate for platform
// webviews whose viewport is smaller than the native frame. The shrink can
// happen after this script boots (e.g. when the first tab webview is added),
// and no `resize` event fires for it — so report a few times on a timer.
function reportViewport() {
  invoke("calibrate_chrome", { viewportHeight: window.innerHeight }).catch(() => {});
}
window.addEventListener("resize", reportViewport);
[0, 300, 1000, 2500, 5000].forEach((ms) => setTimeout(reportViewport, ms));

(async function boot() {
  reportViewport();
  try {
    const state = await invoke("get_browser_state");
    renderTabs(state.tabs, state.activeId);
    renderTor(await invoke("tor_status"));
    await loadPluginHosts();
  } catch (e) {
    toast(e);
  }
})();
