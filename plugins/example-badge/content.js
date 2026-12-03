// Example content script: runs on pages matching the manifest's
// `content_scripts[].matches` patterns (https://example.com/* here).
(function () {
  if (document.getElementById("illinor-example-badge")) return;
  var badge = document.createElement("div");
  badge.id = "illinor-example-badge";
  badge.textContent = "Illinor content script active";
  badge.style.cssText =
    "position:fixed;bottom:10px;right:10px;z-index:2147483647;" +
    "background:#6c8cff;color:#fff;font:12px -apple-system,sans-serif;" +
    "padding:5px 12px;border-radius:999px;opacity:.9;pointer-events:none;" +
    "box-shadow:0 2px 8px rgba(0,0,0,.3)";
  (document.body || document.documentElement).appendChild(badge);
})();
