"use strict";
// The theme page's preview (docs/WORLD_THEMES_PLAN.md TH-12), both halves. On the theme page it drives the frame: which page, desktop or phone width and
// which look. Inside the frame (<html data-preview="1">, set by the server only for a theme manager asking with theme_preview=1) it keeps the links on
// the preview and switches forms off, so nothing can be changed by looking. Pure decisions are exported for tests/theme_preview.js.
(function (root) {
  // `href` as seen from `here`, with the preview parameters, or null when the link should be left alone (another site, a bare anchor, not a page).
  function previewUrl(href, here) {
    let to, from;
    try { from = new URL(here); to = new URL(href, from); } catch (e) { return null; }
    if ((to.protocol !== "http:" && to.protocol !== "https:") || to.origin !== from.origin) return null;
    if (to.hash && to.pathname === from.pathname && to.search === from.search) return null;
    ["theme_preview", "pv_look", "w"].forEach((k) => {
      const v = from.searchParams.get(k);
      if (v !== null && !(k === "w" && to.searchParams.has("w"))) to.searchParams.set(k, v);
    });
    return to.pathname + to.search + to.hash;
  }
  // The address of one preview: a page of the app with the parameters. `version` changes when the draft does, so the frame loads again.
  function frameUrl(path, look, slug, version) {
    const u = new URL(path, "http://x");
    u.searchParams.set("w", slug);
    u.searchParams.set("theme_preview", "1");
    u.searchParams.set("pv_look", look);
    if (version) u.searchParams.set("pv_v", String(version));
    return u.pathname + u.search;
  }
  // The frame's own size and the factor that fits it into a box `avail` wide: a desktop is drawn at its real width and shrunk, so its layout is a desktop's.
  function frameSize(width, avail) {
    const w = width === "phone" ? 390 : 1280, h = width === "phone" ? 740 : 800;
    const scale = avail > 0 ? Math.min(1, avail / w) : 1;
    return { w, h, scale };
  }
  const core = { previewUrl, frameUrl, frameSize };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.ndThemePreview = core;
  if (typeof document === "undefined") return;

  const html = document.documentElement;
  const say = "Preview of the theme: forms are switched off here, nothing you do is saved.";

  function insideFrame() {
    const bar = document.createElement("div");
    bar.className = "nd-preview-bar";
    bar.setAttribute("role", "status");
    bar.textContent = say;
    document.body.prepend(bar);
    const flash = () => { bar.classList.add("nd-preview-bar--hit"); setTimeout(() => bar.classList.remove("nd-preview-bar--hit"), 900); };
    // capture phase: before the page's own handlers
    document.addEventListener("submit", (e) => { e.preventDefault(); e.stopImmediatePropagation(); flash(); }, true);
    HTMLFormElement.prototype.submit = flash;
    HTMLFormElement.prototype.requestSubmit = flash;
    const keep = (e) => {
      const a = e.target && e.target.closest && e.target.closest("a[href]");
      if (!a || a.hasAttribute("download")) return;
      const next = previewUrl(a.getAttribute("href"), location.href);
      if (next) { a.setAttribute("href", next); if (a.target === "_blank") a.removeAttribute("target"); }
    };
    document.addEventListener("click", keep, true);
    document.addEventListener("auxclick", keep, true);
  }

  function themePage() {
    const box = document.querySelector(".theme-preview");
    const frame = document.getElementById("theme-frame");
    if (!box || !frame) return;
    const stage = frame.parentElement;
    const state = { tab: "/", width: window.innerWidth < 640 ? "phone" : "desktop", look: "dark" };
    const fit = () => {
      const s = frameSize(state.width, stage.clientWidth);
      frame.style.width = s.w + "px";
      frame.style.height = s.h + "px";
      frame.style.transform = "scale(" + s.scale + ")";
      frame.style.marginLeft = Math.max(0, (stage.clientWidth - s.w * s.scale) / 2) + "px";
      stage.style.height = Math.round(s.h * s.scale) + "px";
    };
    const mark = () => box.querySelectorAll("button[data-tab],button[data-width],button[data-look]").forEach((b) => {
      const key = b.dataset.tab !== undefined ? "tab" : b.dataset.width !== undefined ? "width" : "look";
      b.setAttribute("aria-pressed", String(b.dataset[key] === state[key]));
    });
    const load = () => { frame.src = frameUrl(state.tab, state.look, box.dataset.slug, box.dataset.version === "0" ? 0 : box.dataset.version); };
    box.addEventListener("click", (e) => {
      const b = e.target.closest("button[data-tab],button[data-width],button[data-look]");
      if (!b) return;
      if (b.dataset.width !== undefined) { state.width = b.dataset.width; fit(); mark(); return; }
      if (b.dataset.tab !== undefined) state.tab = b.dataset.tab; else state.look = b.dataset.look;
      mark(); load();
    });
    // the editor saves a new draft: the frame loads it
    core.reload = (version) => { box.dataset.version = String(version); load(); };
    if (window.ResizeObserver) new ResizeObserver(fit).observe(stage); else window.addEventListener("resize", fit);
    mark(); fit(); load();
  }

  const start = () => (html.dataset.preview === "1" ? insideFrame() : themePage());
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start); else start();
})(typeof window !== "undefined" ? window : globalThis);
