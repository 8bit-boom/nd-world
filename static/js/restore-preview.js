"use strict";
(function (root) {
  function formatBytes(value) {
    const bytes = Number(value) || 0;
    if (bytes < 1024) return bytes + " B";
    const units = ["KiB", "MiB", "GiB", "TiB"];
    let n = bytes, unit = -1;
    do { n /= 1024; unit++; } while (n >= 1024 && unit < units.length - 1);
    return n.toFixed(n >= 10 ? 1 : 2).replace(/\.0+$/, "") + " " + units[unit];
  }
  const api = { formatBytes };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.restorePreview = api;
  if (typeof document === "undefined") return;
  const file = document.getElementById("restore-file");
  const button = document.getElementById("restore-preview-btn");
  const result = document.getElementById("restore-preview");
  if (!file || !button || !result) return;
  button.disabled = !file.files.length;
  file.addEventListener("change", () => { button.disabled = !file.files.length; result.textContent = ""; result.removeAttribute("data-state"); });
  button.addEventListener("click", async () => {
    if (!file.files.length) return;
    const body = new FormData();
    body.append("file", file.files[0]);
    button.disabled = true;
    result.dataset.state = "pending";
    result.textContent = "Checking archive and database…";
    try {
      const response = await fetch("/admin/backup/restore/preview", { method: "POST", credentials: "same-origin", body });
      const data = await response.json().catch(() => ({}));
      if (!response.ok || !data.ok) throw new Error(data.detail || "Could not inspect this backup");
      result.dataset.state = "ok";
      result.textContent = "Ready to stage: " + data.entry_count + " entries, " + formatBytes(data.uncompressed_bytes)
        + " uncompressed, " + data.world_count + " world" + (data.world_count === 1 ? "" : "s")
        + ". Estimated additional disk use: " + formatBytes(data.estimated_additional_bytes)
        + ". Staging still waits until you choose Stage restore and does nothing until the next restart.";
    } catch (error) {
      result.dataset.state = "error";
      result.textContent = "Restore check failed: " + error.message;
    } finally {
      button.disabled = !file.files.length;
    }
  });
})(typeof window !== "undefined" ? window : globalThis);
