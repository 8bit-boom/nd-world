"use strict";
// Small shared focus manager for aria-modal dialogs. It deliberately owns no
// presentation or click-away behavior; each dialog keeps its own close action.
(function (root) {
  const FOCUSABLE = 'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
  const states = new WeakMap();

  function nextTab(index, count, backwards) {
    if (count <= 0) return -1;
    if (index < 0) return backwards ? count - 1 : 0;
    return (index + (backwards ? -1 : 1) + count) % count;
  }

  function focusables(dialog) {
    return Array.from(dialog.querySelectorAll(FOCUSABLE)).filter((node) => {
      return !node.hidden && node.getAttribute("aria-hidden") !== "true" && node.getClientRects().length > 0;
    });
  }

  function activate(dialog, initialFocus, options) {
    if (!dialog) return;
    const old = states.get(dialog);
    if (old) deactivate(dialog);
    const previous = document.activeElement;
    const onKey = (event) => {
      if (!states.has(dialog) || dialog.hidden || dialog.style.display === "none") return;
      const options = states.get(dialog);
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (options.onEscape) options.onEscape();
        return;
      }
      if (event.key !== "Tab") return;
      const nodes = focusables(dialog);
      if (!nodes.length) {
        event.preventDefault();
        return;
      }
      const at = nodes.indexOf(document.activeElement);
      const next = nextTab(at, nodes.length, event.shiftKey);
      event.preventDefault();
      if (next >= 0) nodes[next].focus();
    };
    states.set(dialog, { previous, onEscape: options && options.onEscape, onKey });
    document.addEventListener("keydown", onKey, true);
    const first = initialFocus || focusables(dialog)[0];
    if (first && first.focus) first.focus();
  }

  function open(dialog, initialFocus, options) {
    activate(dialog, initialFocus, options);
  }

  function deactivate(dialog) {
    const state = states.get(dialog);
    if (!state) return;
    document.removeEventListener("keydown", state.onKey, true);
    states.delete(dialog);
    const previous = state.previous;
    if (previous && previous.focus && document.contains(previous)) {
      try { previous.focus(); } catch (e) { /* element went away */ }
    }
  }

  const api = { nextTab, focusables, open, close: deactivate };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndModal = api;
})(typeof window !== "undefined" ? window : globalThis);
