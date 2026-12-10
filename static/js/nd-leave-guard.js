/* Unsaved-work guard: beforeunload (desktop) plus pagehide / visibilitychange (phones, where iOS often skips beforeunload). */
(function (root) {
  "use strict";
  // Should the page's save-on-hide run? Only when there is unsaved work and the page is going away.
  function shouldWarn(dirty, hidden) {
    return Boolean(dirty) && Boolean(hidden);
  }
  function ndLeaveGuard(isDirty, onHide) {
    const win = root;
    const doc = typeof document !== "undefined" ? document : root.document;
    win.addEventListener("beforeunload", function (e) {
      if (isDirty()) {
        e.preventDefault();
        e.returnValue = "";
      }
    });
    if (typeof onHide !== "function") return;
    function hide(hidden) {
      if (shouldWarn(isDirty(), hidden)) onHide();
    }
    win.addEventListener("pagehide", function () { hide(true); });
    if (doc && doc.addEventListener) {
      doc.addEventListener("visibilitychange", function () { hide(doc.visibilityState === "hidden"); });
    }
  }
  const api = { shouldWarn: shouldWarn, ndLeaveGuard: ndLeaveGuard };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndLeaveGuard = ndLeaveGuard;
})(typeof window !== "undefined" ? window : globalThis);
