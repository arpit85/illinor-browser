// New-tab page logic. Runs in a "tab-*" webview on the app origin.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const form = document.getElementById("search-form");
const input = document.getElementById("search-input");
const torBtn = document.getElementById("toggle-tor");
const torState = document.getElementById("tor-state");

form.addEventListener("submit", (e) => {
  e.preventDefault();
  const value = input.value.trim();
  if (value) invoke("navigate_here", { input: value }).catch(console.error);
});

document.getElementById("open-settings").addEventListener("click", () => {
  invoke("open_settings").catch(console.error);
});

document.getElementById("open-bookmarks").addEventListener("click", () => {
  invoke("open_bookmarks").catch(console.error);
});

document.getElementById("open-history").addEventListener("click", () => {
  invoke("open_history").catch(console.error);
});

function render(status) {
  torState.textContent =
    status.state === "ready"
      ? "on — traffic exits via Tor (" + (status.socksAddr || "") + ")"
      : status.state;
  torBtn.textContent =
    status.state === "ready"
      ? "Tor: On"
      : status.state === "bootstrapping"
        ? "Tor: starting…"
        : "Tor: Off";
}

torBtn.addEventListener("click", async () => {
  const status = await invoke("tor_status");
  render(
    await invoke("tor_set_enabled", {
      enabled: status.state === "off" || status.state === "error",
    })
  );
});

listen("tor-status", (e) => render(e.payload));
invoke("tor_status").then(render).catch(console.error);
