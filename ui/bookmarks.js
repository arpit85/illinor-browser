// Bookmarks page logic.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

function render(bookmarks) {
  const box = document.getElementById("bookmarks");
  box.innerHTML = "";
  if (!bookmarks.length) {
    box.innerHTML = '<p class="empty">No bookmarks yet.</p>';
    return;
  }
  for (const b of bookmarks) {
    const row = document.createElement("div");
    row.className = "bm-row";

    const grow = document.createElement("div");
    grow.className = "grow";
    const title = document.createElement("div");
    title.className = "title";
    title.textContent = b.title || b.url;
    const url = document.createElement("div");
    url.className = "url";
    url.textContent = b.url;
    grow.appendChild(title);
    grow.appendChild(url);
    grow.style.cursor = "pointer";
    grow.title = "Open in new tab";
    grow.addEventListener("click", () =>
      invoke("create_tab", { input: b.url }).catch(console.error)
    );
    row.appendChild(grow);

    const del = document.createElement("button");
    del.className = "small danger";
    del.textContent = "Remove";
    del.addEventListener("click", () =>
      invoke("remove_bookmark", { url: b.url }).catch(console.error)
    );
    row.appendChild(del);
    box.appendChild(row);
  }
}

listen("bookmarks-changed", () => invoke("list_bookmarks").then(render).catch(console.error));
invoke("list_bookmarks").then(render).catch(console.error);
