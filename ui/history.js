// History page logic.

const { invoke } = window.__TAURI__.core;

let allEntries = [];

function fmtTime(unix) {
  try {
    return new Date(unix * 1000).toLocaleString();
  } catch {
    return "";
  }
}

function render() {
  const q = document.getElementById("filter").value.trim().toLowerCase();
  const box = document.getElementById("entries");
  box.innerHTML = "";
  const entries = q
    ? allEntries.filter(
        (e) => e.url.toLowerCase().includes(q) || (e.title || "").toLowerCase().includes(q)
      )
    : allEntries;
  if (!entries.length) {
    box.innerHTML = '<p class="empty">' + (allEntries.length ? "No matches." : "No history yet.") + "</p>";
    return;
  }
  for (const e of entries) {
    const row = document.createElement("div");
    row.className = "h-row";

    const time = document.createElement("div");
    time.className = "time";
    time.textContent = fmtTime(e.ts);
    row.appendChild(time);

    const grow = document.createElement("div");
    grow.className = "grow";
    grow.title = "Open in new tab";
    const title = document.createElement("div");
    title.className = "title";
    title.textContent = e.title || e.url;
    const url = document.createElement("div");
    url.className = "url";
    url.textContent = e.url;
    grow.appendChild(title);
    grow.appendChild(url);
    grow.addEventListener("click", () =>
      invoke("create_tab", { input: e.url }).catch(console.error)
    );
    row.appendChild(grow);
    box.appendChild(row);
  }
}

document.getElementById("filter").addEventListener("input", render);

document.getElementById("clear").addEventListener("click", async () => {
  await invoke("clear_history").catch(console.error);
  allEntries = [];
  render();
});

(async function boot() {
  try {
    const settings = await invoke("get_settings");
    if (!settings.security.history_enabled) {
      document.getElementById("hint").textContent =
        "History is currently OFF — enable it in illinor://settings (Security & privacy). Only new visits will be recorded.";
    }
    allEntries = await invoke("list_history");
    render();
  } catch (e) {
    console.error(e);
  }
})();
