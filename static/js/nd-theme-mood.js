"use strict";
// Moods (TH-22). Those who run the session switch the world's look (the pickers, the command palette); every open page of the world then reads itself
// again and swaps only what the theme draws: its style sheet and variables, the hero, the page background and the ambience. Forms, scroll position and
// everything else stay as they are. The signal says only "mood": no page learns a mood's name it was not already given.
(function (root) {
  const MIN_GAP_MS = 5000;   // at most one change of look in five seconds
  // How long to wait before the next swap: none for the first, else until five seconds after the last one.
  function waitFor(last, now) { return last ? Math.max(0, last + MIN_GAP_MS - now) : 0; }
  const core = { MIN_GAP_MS, waitFor };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.ndThemeMoodCore = core;
  if (typeof document === "undefined") return;

  let last = 0, timer = null, running = false, again = false;

  function refresh() {
    if (document.documentElement.dataset.preview === "1") return;
    if (running) { again = true; return; }
    if (timer) return;
    timer = setTimeout(swap, waitFor(last, Date.now()));
  }

  function swap() {
    timer = null;
    running = true;
    last = Date.now();
    fetch(location.pathname + location.search, { cache: "no-store", credentials: "same-origin", headers: { "X-ND-Partial": "theme" } })
      .then((r) => (r.ok ? r.text() : null))
      .then((html) => html && apply(new DOMParser().parseFromString(html, "text/html")))
      .catch(() => {})
      .then(() => { running = false; if (again) { again = false; refresh(); } });
  }

  const all = (doc, sel) => Array.from(doc.querySelectorAll(sel));
  const copy = (el) => document.importNode(el, true);

  // The new theme sheet first, so that nothing is drawn half changed; then the rest at once.
  function apply(doc) {
    const fresh = doc.querySelector('link[data-nd-theme="css"]');
    const old = document.querySelector('link[data-nd-theme="css"]');
    if (!fresh || (old && old.getAttribute("href") === fresh.getAttribute("href"))) { finish(doc); return undefined; }
    const link = copy(fresh);
    return new Promise((resolve) => {
      const done = () => { if (old) old.remove(); finish(doc); resolve(); };
      link.addEventListener("load", done, { once: true });
      link.addEventListener("error", () => { link.remove(); resolve(); }, { once: true });
      if (old) old.after(link); else document.head.appendChild(link);
    });
  }

  function finish(doc) {
    if (!doc.querySelector('link[data-nd-theme="css"]')) all(document, 'link[data-nd-theme="css"]').forEach((e) => e.remove());
    // the font faces and the page's own colour variables
    for (const kind of ["font", "vars"]) {
      const now = doc.querySelector('style[data-nd-theme="' + kind + '"]');
      const was = document.querySelector('style[data-nd-theme="' + kind + '"]');
      if (now && was) was.textContent = now.textContent;
      else if (now) { if (kind === "font") document.head.prepend(copy(now)); else document.head.appendChild(copy(now)); }
      else if (was) was.remove();
    }
    for (const name of ["data-surface", "data-kind", "data-still"]) {
      const v = doc.body.getAttribute(name);
      if (v === null) document.body.removeAttribute(name); else document.body.setAttribute(name, v);
    }
    const added = [];
    // the hero, one by one
    const heroes = all(doc, "section.hero");
    all(document, "section.hero").forEach((el, i) => {
      if (!heroes[i] || heroes[i].outerHTML === el.outerHTML) return;
      const node = copy(heroes[i]);
      el.replaceWith(node);
      added.push(node);
    });
    // the page's background and ambience, before the skip link
    const skip = document.querySelector("body > .skip-link");
    for (const sel of ["body > .nd-bg--page", "body > .nd-ambience--page"]) {
      const now = all(doc, sel), was = all(document, sel);
      if (now.map((e) => e.outerHTML).join() === was.map((e) => e.outerHTML.replace(" is-paused", "")).join()) continue;
      was.forEach((e) => e.remove());
      if (skip) now.forEach((e) => { const node = copy(e); document.body.insertBefore(node, skip); added.push(node); });
    }
    // the second screen's idle layer (nothing in it is typed into)
    const idle = document.getElementById("idle-layer"), freshIdle = doc.getElementById("idle-layer");
    if (idle && freshIdle && idle.innerHTML !== freshIdle.innerHTML) {
      idle.innerHTML = freshIdle.innerHTML;
      added.push(...idle.querySelectorAll(".nd-bg, .idle-stack"));
    }
    // the pickers show what is on now
    const data = doc.getElementById("nd-moods"), own = document.getElementById("nd-moods");
    if (data && own) {
      own.textContent = data.textContent;
      const current = state();
      if (current) all(document, "select[data-nd-mood]").forEach((s) => { s.value = current.current; });
    }
    if (!idle && document.querySelector(".hero-emblem, .nd-ambience") && !root.ndThemeMotionCore && !document.querySelector('script[src*="nd-theme-motion"]')) {
      const s = document.createElement("script");
      s.src = "/static/js/nd-theme-motion.js";
      document.head.appendChild(s);
    }
    added.forEach((el) => {
      if (!el.matches(".hero, .nd-bg, .nd-ambience, .idle-stack")) return;
      el.classList.add("nd-mood-fade");
      el.addEventListener("animationend", (e) => { if (e.target === el) el.classList.remove("nd-mood-fade"); });
    });
    window.dispatchEvent(new CustomEvent("nd-theme-swapped"));
  }

  function state() {
    const el = document.getElementById("nd-moods");
    if (!el) return null;
    try { return JSON.parse(el.textContent); } catch (e) { return null; }
  }

  function choose(name) {
    const s = state();
    if (!s) return;
    const body = new URLSearchParams();
    body.set("mood", name);
    fetch("/worlds/" + encodeURIComponent(s.world) + "/mood", { method: "POST", credentials: "same-origin", headers: { Accept: "application/json" }, body })
      .then((r) => { if (!r.ok) throw new Error(r.status); refresh(); })
      .catch(() => { all(document, "select[data-nd-mood]").forEach((sel) => { sel.value = (state() || {}).current || ""; }); window.alert("The mood could not be changed."); });
  }

  window.addEventListener("nd-signal", (e) => { if (e.detail && e.detail.name === "mood") refresh(); });
  // the second screen tells the map or turn order inside it
  window.addEventListener("message", (e) => { if (e.origin === location.origin && e.data && e.data.type === "nd-mood") refresh(); });
  document.addEventListener("change", (e) => { if (e.target && e.target.matches && e.target.matches("select[data-nd-mood]")) choose(e.target.value); });

  function register() {
    if (!window.ndPalette || !state()) return;
    window.ndPalette.addProvider(() => {
      const s = state();
      if (!s) return [];
      return [{ name: "", label: "Normal" }].concat(s.list).map((m) => ({ label: "🎭 Mood: " + m.label, sub: s.current === m.name ? "on now" : "world mood", kw: "mood theme look " + m.name, run: () => choose(m.name) }));
    });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", register); else register();

  root.ndThemeMood = { refresh, choose };
})(typeof window !== "undefined" ? window : globalThis);
