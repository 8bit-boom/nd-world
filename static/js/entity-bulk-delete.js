(function (root) {
  "use strict";

  function confirmDelete(items, download) {
    return new Promise((resolve) => {
      const dialog = document.createElement("dialog");
      dialog.className = "nd-bulk-delete-dialog";
      const title = document.createElement("h2");
      title.textContent = "Delete " + items.length + " selected " + (items.length === 1 ? "entry" : "entries") + "?";
      const warning = document.createElement("p");
      warning.textContent = "This is permanent. Download a backup first if you may need these entries again.";
      const list = document.createElement("ul");
      items.forEach((item) => {
        const li = document.createElement("li");
        li.textContent = item.name;
        list.appendChild(li);
      });
      const actions = document.createElement("div");
      actions.className = "nd-bulk-delete-actions";
      const backup = document.createElement("button");
      backup.type = "button";
      backup.textContent = "Download backup first";
      backup.addEventListener("click", download);
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.textContent = "Cancel";
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "danger";
      remove.textContent = "Delete permanently";
      cancel.addEventListener("click", () => { dialog.close(); resolve(false); });
      remove.addEventListener("click", () => { dialog.close(); resolve(true); });
      dialog.addEventListener("cancel", (event) => { event.preventDefault(); dialog.close(); resolve(false); });
      actions.append(backup, cancel, remove);
      dialog.append(title, warning, list, actions);
      dialog.addEventListener("close", () => setTimeout(() => dialog.remove(), 0));
      document.body.appendChild(dialog);
      dialog.showModal();
      cancel.focus();
    });
  }

  root.ndEntityBulkDelete = { confirmDelete };
  if (typeof module !== "undefined" && module.exports) module.exports = root.ndEntityBulkDelete;
})(typeof window !== "undefined" ? window : globalThis);
