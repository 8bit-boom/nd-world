/* Scheduled database snapshots card on the Export page. */
(function (root) {
  "use strict";
  function sizeText(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1048576) return (n / 1048576).toFixed(1) + " MB";
    if (n >= 1024) return Math.round(n / 1024) + " KB";
    return n + " B";
  }
  function lastText(last) {
    if (!last) return "No snapshot has run yet.";
    let when = "";
    if (typeof last.at === "number" && last.at > 0) {
      when = " at " + new Date(last.at * 1000).toLocaleString();
    }
    if (last.ok) return "Last snapshot succeeded" + when + (last.name ? " (" + last.name + ")" : "") + ".";
    return "Last snapshot failed" + when + (last.error ? ": " + last.error : ".");
  }
  function formatSnapshots(json) {
    if (!json || typeof json !== "object") return { error: "Unexpected response" };
    if (json.detail) return { error: String(json.detail) };
    const list = Array.isArray(json.backups) ? json.backups : [];
    return {
      items: list.map(function (b) { return { name: String(b.name), sizeText: sizeText(b.size_bytes) }; }),
      last: lastText(json.last_run),
    };
  }
  function start() {
    const list = document.getElementById("snapshots-list");
    const last = document.getElementById("snapshots-last");
    const btn = document.getElementById("snapshots-run");
    if (!list || !last || !btn) return;
    function load() {
      return fetch("/api/backups", { credentials: "same-origin" })
        .then(function (r) { return r.json().catch(function () { return {}; }); })
        .then(function (j) {
          const f = formatSnapshots(j);
          list.textContent = "";
          if (f.error) { last.textContent = f.error; return; }
          f.items.forEach(function (it) {
            const li = document.createElement("li");
            li.textContent = it.name + " (" + it.sizeText + ")";
            list.appendChild(li);
          });
          last.textContent = f.last;
        })
        .catch(function () { last.textContent = "Could not load snapshots."; });
    }
    btn.addEventListener("click", function () {
      btn.disabled = true;
      fetch("/api/backups/run", { method: "POST", credentials: "same-origin" })
        .then(function () { return load(); })
        .catch(function () { last.textContent = "Snapshot request failed."; })
        .then(function () { btn.disabled = false; });
    });
    load();
  }
  const api = { formatSnapshots: formatSnapshots };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
    else start();
  }
})(typeof window !== "undefined" ? window : globalThis);
