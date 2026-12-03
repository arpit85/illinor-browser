// Privacy Report — runs in a sandboxed iframe inside the browser chrome.
// Talks to the Rust host through the `illinor` bridge; every call is checked
// against the permissions declared in plugin.json.

let sessionCount = 0;

illinor.on("guard-event", async (event) => {
  if (event.kind !== "upgraded" && event.kind !== "blocked") {
    return;
  }
  sessionCount += 1;

  const previous = await illinor.call("storage.get", { key: "total" });
  const total = (typeof previous === "number" ? previous : 0) + 1;
  await illinor.call("storage.set", { key: "total", value: total });

  if (sessionCount % 10 === 0) {
    await illinor.call("notify", {
      message:
        "Privacy Report: " +
        sessionCount +
        " insecure connections upgraded/blocked this session (" +
        total +
        " all time).",
    });
  }
});
