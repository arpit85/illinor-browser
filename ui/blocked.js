// Block page logic: show what was blocked and offer a way back (or a bypass).

const { invoke } = window.__TAURI__.core;

(async function boot() {
  try {
    const info = await invoke("get_block_info");
    if (info) {
      document.getElementById("url").textContent = info.url;
      document.getElementById("reason").textContent = info.reason;
      document.title = "Blocked: " + info.url;
    } else {
      document.getElementById("url").textContent = "(no block recorded)";
    }
  } catch (e) {
    document.getElementById("reason").textContent = String(e);
  }
})();

document.getElementById("back").addEventListener("click", () => {
  invoke("navigate_here", { input: "illinor://newtab" }).catch(console.error);
});

document.getElementById("bypass").addEventListener("click", () => {
  invoke("bypass_block").catch((e) => {
    document.getElementById("reason").textContent = String(e);
  });
});
