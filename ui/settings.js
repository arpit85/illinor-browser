// Settings page logic. Runs in a "tab-*" webview on the app origin.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

function setMsg(id, text, ok) {
  const el = document.getElementById(id);
  el.textContent = text || "";
  el.className = "msg " + (ok ? "ok" : "err");
}

// ---------------------------------------------------------------------------
// Search engines
// ---------------------------------------------------------------------------

async function renderEngines() {
  const settings = await invoke("get_settings");
  const box = document.getElementById("engines");
  box.innerHTML = "";
  for (const engine of settings.search_engines) {
    const row = document.createElement("div");
    row.className = "engine-row";

    const radio = document.createElement("input");
    radio.type = "radio";
    radio.name = "default-engine";
    radio.checked = engine.name === settings.default_search_engine;
    radio.title = "Make default";
    radio.addEventListener("change", async () => {
      try {
        await invoke("set_default_search_engine", { name: engine.name });
        setMsg("search-msg", "Default search engine: " + engine.name, true);
      } catch (e) {
        setMsg("search-msg", String(e), false);
      }
    });
    row.appendChild(radio);

    const grow = document.createElement("div");
    grow.className = "grow";
    const name = document.createElement("div");
    name.textContent = engine.name + (engine.builtin ? "" : " (custom)");
    const tmpl = document.createElement("code");
    tmpl.textContent = engine.template;
    grow.appendChild(name);
    grow.appendChild(tmpl);
    row.appendChild(grow);

    if (!engine.builtin) {
      const del = document.createElement("button");
      del.className = "small danger";
      del.textContent = "Remove";
      del.addEventListener("click", async () => {
        try {
          await invoke("remove_search_engine", { name: engine.name });
          renderEngines();
        } catch (e) {
          setMsg("search-msg", String(e), false);
        }
      });
      row.appendChild(del);
    }
    box.appendChild(row);
  }
}

document.getElementById("engine-add").addEventListener("click", async () => {
  const name = document.getElementById("engine-name").value;
  const template = document.getElementById("engine-template").value;
  try {
    await invoke("upsert_search_engine", { name, template });
    document.getElementById("engine-name").value = "";
    document.getElementById("engine-template").value = "";
    setMsg("search-msg", "Engine added.", true);
    renderEngines();
  } catch (e) {
    setMsg("search-msg", String(e), false);
  }
});

// ---------------------------------------------------------------------------
// Tor
// ---------------------------------------------------------------------------

function renderTor(status) {
  const toggle = document.getElementById("tor-toggle");
  toggle.checked = status.state === "ready" || status.state === "bootstrapping";
  document.getElementById("tor-detail").textContent =
    status.state === "ready"
      ? "ready — SOCKS5 on " + status.socksAddr
      : status.detail
        ? status.state + " — " + status.detail
        : status.state;
}

document.getElementById("tor-toggle").addEventListener("change", async (e) => {
  try {
    const status = await invoke("tor_set_enabled", { enabled: e.target.checked });
    renderTor(status);
    setMsg(
      "tor-msg",
      e.target.checked
        ? "Connecting to Tor — tabs will reload through the tunnel when ready."
        : "Tor disabled — tabs are reloading on the direct connection.",
      true
    );
  } catch (err) {
    setMsg("tor-msg", String(err), false);
  }
});

listen("tor-status", (e) => renderTor(e.payload));

// ---------------------------------------------------------------------------
// Plugins
// ---------------------------------------------------------------------------

async function renderPlugins() {
  const plugins = await invoke("list_plugins");
  const box = document.getElementById("plugins");
  box.innerHTML = "";
  if (plugins.length === 0) {
    box.textContent = "No plugins installed.";
    return;
  }
  for (const p of plugins) {
    const row = document.createElement("div");
    row.className = "plugin-row";

    const grow = document.createElement("div");
    grow.className = "grow";
    const name = document.createElement("div");
    name.textContent = p.manifest.name + " v" + p.manifest.version;
    const desc = document.createElement("div");
    desc.className = "desc";
    desc.textContent = p.manifest.description || "";
    const perms = document.createElement("div");
    perms.className = "perms";
    perms.textContent = p.manifest.permissions.length
      ? "permissions: " + p.manifest.permissions.join(", ")
      : "no permissions";
    grow.appendChild(name);
    grow.appendChild(desc);
    grow.appendChild(perms);
    row.appendChild(grow);

    const label = document.createElement("label");
    label.className = "switch";
    const input = document.createElement("input");
    input.type = "checkbox";
    input.checked = p.enabled;
    input.addEventListener("change", async () => {
      try {
        await invoke("set_plugin_enabled", { id: p.manifest.id, enabled: input.checked });
        setMsg("plugins-msg", p.manifest.name + (input.checked ? " enabled." : " disabled."), true);
      } catch (e) {
        input.checked = !input.checked;
        setMsg("plugins-msg", String(e), false);
      }
    });
    const track = document.createElement("span");
    track.className = "track";
    label.appendChild(input);
    label.appendChild(track);
    row.appendChild(label);

    box.appendChild(row);
  }
}

// ---------------------------------------------------------------------------
// Clear browsing data
// ---------------------------------------------------------------------------

document.getElementById("clear-data").addEventListener("click", async () => {
  try {
    await invoke("clear_browsing_data");
    setMsg("data-msg", "Cleared. Reload your tabs to refetch everything.", true);
  } catch (e) {
    setMsg("data-msg", String(e), false);
  }
});

// ---------------------------------------------------------------------------
// Security & privacy (blocklist + session restore)
// ---------------------------------------------------------------------------

function fmtUpdated(unix) {
  if (!unix) return "never";
  return new Date(unix * 1000).toLocaleString();
}

async function renderSecurity() {
  const settings = await invoke("get_settings");
  document.getElementById("phishing-toggle").checked = settings.security.phishing_protection;
  document.getElementById("restore-toggle").checked = settings.security.restore_session;
  document.getElementById("tracker-toggle").checked = settings.security.tracker_blocking;
  document.getElementById("history-toggle").checked = settings.security.history_enabled;
  const bl = await invoke("blocklist_status");
  document.getElementById("blocklist-status").textContent = bl.enabled
    ? bl.entries.toLocaleString() + " domains blocked, updated " + fmtUpdated(bl.updatedUnix)
    : "disabled";
  document.getElementById("blocklist-detail").textContent = "source: " + bl.source;
}

document.getElementById("phishing-toggle").addEventListener("change", async (e) => {
  try {
    await invoke("update_security", { phishingProtection: e.target.checked, restoreSession: null, trackerBlocking: null, historyEnabled: null });
    setMsg("security-msg", "Phishing protection " + (e.target.checked ? "enabled." : "disabled."), true);
    renderSecurity();
  } catch (err) {
    setMsg("security-msg", String(err), false);
  }
});

document.getElementById("restore-toggle").addEventListener("change", async (e) => {
  try {
    await invoke("update_security", { phishingProtection: null, restoreSession: e.target.checked, trackerBlocking: null, historyEnabled: null });
    setMsg("security-msg", "Session restore " + (e.target.checked ? "enabled." : "disabled."), true);
  } catch (err) {
    setMsg("security-msg", String(err), false);
  }
});

document.getElementById("tracker-toggle").addEventListener("change", async (e) => {
  try {
    await invoke("update_security", { phishingProtection: null, restoreSession: null, trackerBlocking: e.target.checked, historyEnabled: null });
    setMsg("security-msg", "Tracker blocking " + (e.target.checked ? "enabled." : "disabled."), true);
  } catch (err) {
    setMsg("security-msg", String(err), false);
  }
});

document.getElementById("history-toggle").addEventListener("change", async (e) => {
  try {
    await invoke("update_security", { phishingProtection: null, restoreSession: null, trackerBlocking: null, historyEnabled: e.target.checked });
    setMsg("security-msg", "History " + (e.target.checked ? "enabled — new visits will be recorded." : "disabled (existing entries are kept until cleared)."), true);
  } catch (err) {
    setMsg("security-msg", String(err), false);
  }
});

document.getElementById("blocklist-update").addEventListener("click", async () => {
  setMsg("security-msg", "Updating blocklist…", true);
  try {
    await invoke("blocklist_update_now");
  } catch (e) {
    setMsg("security-msg", String(e), false);
  }
});

listen("blocklist-updated", (e) => {
  setMsg("security-msg", "Blocklist updated: " + e.payload.entries.toLocaleString() + " domains.", true);
  renderSecurity();
});
listen("blocklist-update-failed", (e) => {
  setMsg("security-msg", "Blocklist update failed (keeping previous list): " + e.payload.error, false);
});

// ---------------------------------------------------------------------------
// Site permissions
// ---------------------------------------------------------------------------

async function renderPermissions() {
  const info = await invoke("list_site_permissions");
  const pendingBox = document.getElementById("perm-pending");
  const rulesBox = document.getElementById("perm-rules");
  pendingBox.innerHTML = "";
  rulesBox.innerHTML = "";

  if (info.pending.length) {
    const h = document.createElement("p");
    h.className = "hint";
    h.textContent = "Pending requests:";
    pendingBox.appendChild(h);
  }
  for (const [host, kind] of info.pending) {
    const row = permRow(host, kind, null);
    pendingBox.appendChild(row);
  }

  const hosts = Object.keys(info.rules).sort();
  if (hosts.length) {
    const h = document.createElement("p");
    h.className = "hint";
    h.textContent = "Saved rules:";
    rulesBox.appendChild(h);
  }
  for (const host of hosts) {
    for (const [kind, decision] of Object.entries(info.rules[host])) {
      rulesBox.appendChild(permRow(host, kind, decision));
    }
  }
  if (!info.pending.length && !hosts.length) {
    pendingBox.innerHTML = '<p class="hint">No permission requests or rules yet.</p>';
  }
}

function permRow(host, kind, decision) {
  const row = document.createElement("div");
  row.className = "engine-row";
  const grow = document.createElement("div");
  grow.className = "grow";
  const title = document.createElement("div");
  title.textContent = host + " — " + kind;
  grow.appendChild(title);
  if (decision) {
    const sub = document.createElement("code");
    sub.textContent = decision;
    grow.appendChild(sub);
  }
  row.appendChild(grow);
  for (const [label, value, cls] of [
    ["Allow", "allow", "small"],
    ["Deny", "deny", "small danger"],
  ]) {
    const b = document.createElement("button");
    b.className = cls;
    b.textContent = label;
    if (decision === value) b.disabled = true;
    b.addEventListener("click", async () => {
      try {
        await invoke("set_site_permission", { host, kind, decision: value });
        renderPermissions();
      } catch (e) {
        setMsg("perm-msg", String(e), false);
      }
    });
    row.appendChild(b);
  }
  const clear = document.createElement("button");
  clear.className = "small";
  clear.textContent = "Clear";
  clear.addEventListener("click", async () => {
    try {
      await invoke("set_site_permission", { host, kind, decision: null });
      renderPermissions();
    } catch (e) {
      setMsg("perm-msg", String(e), false);
    }
  });
  row.appendChild(clear);
  return row;
}

listen("site-permissions-changed", () => renderPermissions());
listen("permission-request", () => renderPermissions());

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

(async function boot() {
  try {
    const info = await invoke("get_app_info");
    document.getElementById("version").textContent = "v" + info.version;
    document.getElementById("plugins-path").textContent = info.pluginsDir;
    await renderEngines();
    renderTor(await invoke("tor_status"));
    await renderPlugins();
    await renderSecurity();
  } catch (e) {
    setMsg("plugins-msg", String(e), false);
  }
})();

