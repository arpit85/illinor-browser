// Downloads page logic.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

function fmtTime(unix) {
  if (!unix) return "";
  try {
    return new Date(unix * 1000).toLocaleString();
  } catch {
    return "";
  }
}

function render(downloads) {
  const box = document.getElementById("downloads");
  box.innerHTML = "";
  if (!downloads.length) {
    box.innerHTML = '<p class="empty">No downloads yet.</p>';
    return;
  }
  for (const d of downloads) {
    const row = document.createElement("div");
    row.className = "dl-row";

    const grow = document.createElement("div");
    grow.className = "grow";
    const name = document.createElement("div");
    name.className = "name";
    name.textContent = d.filename;
    const meta = document.createElement("div");
    meta.className = "meta";
    meta.textContent = d.url + (d.path ? "  →  " + d.path : "") + "  ·  " + fmtTime(d.startedUnix);
    grow.appendChild(name);
    grow.appendChild(meta);
    row.appendChild(grow);

    const status = document.createElement("span");
    status.className = "status " + d.status;
    status.textContent = d.status;
    row.appendChild(status);

    if (d.path) {
      const reveal = document.createElement("button");
      reveal.className = "small";
      reveal.textContent = "Show in folder";
      reveal.addEventListener("click", () =>
        invoke("reveal_download", { id: d.id }).catch((e) => alert(String(e)))
      );
      row.appendChild(reveal);
    }
    box.appendChild(row);
  }
}

document.getElementById("clear").addEventListener("click", () => {
  invoke("clear_downloads").catch(console.error);
});

listen("downloads-changed", (e) => render(e.payload.downloads));
invoke("list_downloads").then(render).catch(console.error);
