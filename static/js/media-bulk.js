(function (root) {
  "use strict";

  function install() {
    document.querySelectorAll("[data-media-bulk]").forEach((bar) => {
      const kind = bar.dataset.mediaBulk;
      const rows = Array.from(document.querySelectorAll("." + kind + "-clip-row"));
      const selectAll = bar.querySelector("[data-media-select-all]");
      const count = bar.querySelector("[data-media-count]");
      const apply = bar.querySelector("[data-media-apply]");
      const status = bar.querySelector("[data-media-status]");
      const album = bar.querySelector("[data-media-album]");
      const visibility = bar.querySelector("[data-media-visibility]");
      const selected = () => rows.map((row) => row.querySelector("[data-media-id]")).filter((cb) => cb && cb.checked);
      const refresh = () => {
        const checked = selected();
        count.textContent = String(checked.length);
        apply.disabled = checked.length === 0;
        selectAll.textContent = checked.length === rows.length && rows.length ? "Deselect all" : "Select all";
      };
      selectAll.addEventListener("click", () => {
        const shouldSelect = selected().length !== rows.length;
        rows.forEach((row) => {
          const cb = row.querySelector("[data-media-id]");
          if (cb) cb.checked = shouldSelect;
        });
        refresh();
      });
      rows.forEach((row) => {
        const cb = row.querySelector("[data-media-id]");
        if (cb) cb.addEventListener("change", refresh);
      });
      apply.addEventListener("click", async () => {
        status.textContent = "";
        const checked = selected();
        const body = { ids: checked.map((cb) => Number(cb.dataset.mediaId)) };
        if (album.value !== "__unchanged") body.album_id = album.value === "__top" ? null : Number(album.value);
        if (visibility.value !== "__unchanged") body.visible_to_players = visibility.value === "visible";
        if (body.album_id === undefined && body.visible_to_players === undefined) {
          status.textContent = "Choose an album or visibility change first.";
          return;
        }
        apply.disabled = true;
        try {
          const response = await fetch("/api/" + kind + "/bulk-organize", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(body),
          });
          const data = await response.json().catch(() => ({}));
          if (!response.ok) throw new Error(data.detail || ("HTTP " + response.status));
          status.textContent = "Updated " + data.updated + " clip" + (data.updated === 1 ? "" : "s") + ".";
          setTimeout(() => location.reload(), 450);
        } catch (error) {
          status.textContent = "Update failed: " + error.message;
          apply.disabled = false;
        }
      });
      refresh();
    });
  }

  root.ndMediaBulk = { install };
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", install);
    else install();
  }
})(typeof window !== "undefined" ? window : globalThis);
