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

  const state = new Map();
  const apply = (el) => el.classList.toggle("is-paused", !shouldRun(state.get(el)));
  let io = null;

  // also after a mood swapped the theme's elements: the new ones are watched, the gone ones forgotten
  function start() {
    state.forEach((s, el) => { if (!el.isConnected) { state.delete(el); if (io) io.unobserve(el); } });
    Array.from(document.querySelectorAll(".hero-emblem, .nd-ambience")).filter((el) => !state.has(el)).forEach((el) => {
      state.set(el, { visible: true, hidden: document.hidden });
      apply(el);
      if (io) io.observe(el);
    });
  }
  if ("IntersectionObserver" in root) {
    io = new IntersectionObserver((entries) => {
      entries.forEach((e) => { const s = state.get(e.target); if (s) { s.visible = e.isIntersecting; apply(e.target); } });
    });
  }
  document.addEventListener("visibilitychange", () => { state.forEach((s, el) => { s.hidden = document.hidden; apply(el); }); });
  root.addEventListener("nd-theme-swapped", start);
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start); else start();
})(typeof window !== "undefined" ? window : globalThis);
