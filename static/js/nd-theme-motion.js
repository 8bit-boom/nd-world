"use strict";
// Pauses a world theme's emblem and ambience while the tab is hidden or they are scrolled out of view (nothing to look at, so nothing to repaint).
// The CSS does the pausing: this file only toggles `.is-paused` on `.hero-emblem` and `.nd-ambience`. Reduced motion is handled in style.css (no animation at all).
(function (root) {
  // visible: the hero intersects the viewport; hidden: document.hidden
  function shouldRun(state) { return !!state && state.visible !== false && !state.hidden; }
  const core = { shouldRun };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.ndThemeMotionCore = core;
  if (typeof document === "undefined") return;

  function start() {
    const els = Array.from(document.querySelectorAll(".hero-emblem, .nd-ambience"));
    if (!els.length) return;
    const state = new Map(els.map((el) => [el, { visible: true, hidden: document.hidden }]));
    const apply = (el) => el.classList.toggle("is-paused", !shouldRun(state.get(el)));
    document.addEventListener("visibilitychange", () => { state.forEach((s, el) => { s.hidden = document.hidden; apply(el); }); });
    if ("IntersectionObserver" in root) {
      const io = new IntersectionObserver((entries) => {
        entries.forEach((e) => { const s = state.get(e.target); if (s) { s.visible = e.isIntersecting; apply(e.target); } });
      });
      els.forEach((el) => io.observe(el));
    }
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start); else start();
})(typeof window !== "undefined" ? window : globalThis);
