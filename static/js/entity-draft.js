(function (root) {
  "use strict";

  function controls(form) {
    return Array.from(form.elements).filter((el) =>
      el.name && !el.disabled &&
      !["submit", "button", "file", "reset", "image", "password", "hidden"].includes(el.type) &&
      !["current-password", "new-password", "one-time-code"].includes(String(el.autocomplete || "").toLowerCase())
    );
  }

  function snapshot(form) {
    return controls(form).map((el) => ({
      name: el.name,
      type: el.type,
      checked: "checked" in el ? el.checked : false,
      value: el.value,
    }));
  }

  function serialize(form) {
    return JSON.stringify(snapshot(form));
  }

  function applySnapshot(form, values) {
    const eligible = controls(form);
    const positions = Object.create(null);
    values.forEach((saved) => {
      const index = positions[saved.name] || 0;
      positions[saved.name] = index + 1;
      const matches = eligible.filter((el) => el.name === saved.name);
      const el = matches[index];
      if (!el || el.type !== saved.type) return;
      el.value = saved.value;
      if ("checked" in el) el.checked = !!saved.checked;
      el.dispatchEvent(new Event("change", { bubbles: true }));
      el.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  function install() {
    const form = document.querySelector("form.entity-form");
    let pending = null;
    try { pending = sessionStorage.getItem("nd-entity-draft-pending"); } catch (_) {}
    if (!form) {
      if (pending) {
        try {
          sessionStorage.removeItem(pending);
          sessionStorage.removeItem("nd-entity-draft-pending");
        } catch (_) {}
      }
      return;
    }
    const formPath = new URL(form.action, location.href).pathname;
    if (formPath !== "/new" && !/^\/entity\/[0-9]+\/edit$/.test(formPath)) return;
    const key = "nd-entity-draft:" + location.pathname + location.search;
    if (pending === key) {
      try { sessionStorage.removeItem("nd-entity-draft-pending"); } catch (_) {}
    }
    let initial = serialize(form);
    let timer = null;
    let submitting = false;

    const read = () => {
      try {
        const value = JSON.parse(sessionStorage.getItem(key) || "null");
        return value && Array.isArray(value.values) ? value : null;
      } catch (_) {
        return null;
      }
    };
    const save = () => {
      if (submitting || serialize(form) === initial) return;
      try {
        sessionStorage.setItem(key, JSON.stringify({ saved_at: Date.now(), values: snapshot(form) }));
      } catch (_) {
        // Storage may be unavailable in private/locked-down browsers.
      }
    };
    const clear = () => {
      try { sessionStorage.removeItem(key); } catch (_) {}
    };

    const saved = read();
    if (saved && JSON.stringify(saved.values) !== initial) {
      const banner = document.createElement("div");
      banner.className = "entity-draft-banner";
      banner.setAttribute("role", "status");
      const text = document.createElement("span");
      text.textContent = "An unsaved draft from this tab is available. It may contain GM-only content.";
      const restore = document.createElement("button");
      restore.type = "button";
      restore.className = "btn-save";
      restore.textContent = "Restore draft";
      const discard = document.createElement("button");
      discard.type = "button";
      discard.className = "btn-cancel";
      discard.textContent = "Discard";
      restore.addEventListener("click", () => {
        applySnapshot(form, saved.values);
        banner.remove();
      });
      discard.addEventListener("click", () => {
        clear();
        banner.remove();
      });
      banner.append(text, restore, discard);
      form.before(banner);
    }

    form.addEventListener("input", () => {
      clearTimeout(timer);
      timer = setTimeout(save, 250);
    });
    form.addEventListener("change", () => {
      clearTimeout(timer);
      timer = setTimeout(save, 250);
    });
    form.addEventListener("submit", () => {
      save();
      submitting = true;
      clearTimeout(timer);
      try { sessionStorage.setItem("nd-entity-draft-pending", key); } catch (_) {}
    });
    window.addEventListener("pagehide", save);
    window.addEventListener("beforeunload", (event) => {
      save();
      if (!submitting && serialize(form) !== initial) {
        event.preventDefault();
        event.returnValue = "";
      }
    });
  }

  root.ndEntityDraft = { snapshot, serialize, applySnapshot };
  if (typeof module !== "undefined" && module.exports) module.exports = root.ndEntityDraft;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", install);
    else install();
  }
})(typeof window !== "undefined" ? window : globalThis);
