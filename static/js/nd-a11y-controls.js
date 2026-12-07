"use strict";
// Promote existing, already-visible tooltip text into real accessible names.
// This is intentionally narrow: it never invents labels and never replaces an
// explicit aria-label or useful visible text.
(function (root) {
  const SELECTOR = "button, a[href], input, select, textarea, [role='button']";

  function visibleName(node) {
    if (!node) return "";
    const text = node.textContent || node.value || "";
    return text.replace(/\s+/g, " ").trim();
  }

  function derivedLabel(node) {
    if (!node || node.getAttribute("aria-label") || node.getAttribute("aria-labelledby")) return "";
    const visible = visibleName(node);
    if (/[\p{L}\p{N}]/u.test(visible)) return "";
    const title = (node.getAttribute("title") || "").replace(/\s+/g, " ").trim();
    return title.slice(0, 180);
  }

  function label(node) {
    const value = derivedLabel(node);
    if (value) node.setAttribute("aria-label", value);
    return value;
  }

  function scan(parent) {
    if (!parent) return 0;
    const nodes = parent.matches && parent.matches(SELECTOR) ? [parent] : [];
    if (parent.querySelectorAll) nodes.push(...parent.querySelectorAll(SELECTOR));
    return nodes.reduce((count, node) => count + (label(node) ? 1 : 0), 0);
  }

  const api = { derivedLabel, label, scan };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndA11yControls = api;
  if (typeof document === "undefined") return;

  const start = () => {
    scan(document);
    if (!window.MutationObserver) return;
    const observer = new MutationObserver((mutations) => {
      mutations.forEach((mutation) => {
        mutation.addedNodes.forEach((node) => {
          if (node && node.nodeType === 1) scan(node);
        });
      });
    });
    observer.observe(document.body, { childList: true, subtree: true });
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})(typeof window !== "undefined" ? window : globalThis);
