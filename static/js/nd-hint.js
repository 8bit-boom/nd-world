"use strict";
// The "?" Hint button: a dialog that says what the current page is for and what can be done on it.
// The texts live in /static/hints/*.json, keyed by URL path pattern (":x" stands for one segment), and are
// loaded only when the button is first pressed. English and Russian are written there; any other language
// gets the English text, which nd-i18n.js translates like the rest of the page.
(function (root) {
  const FILES = ["general", "characters", "table", "maps", "media", "ai", "admin"];
  const UI = {
    en: { close: "Close", gm: "GM only", edit: "GM and assistants", warn: "Careful:", here: "Current tab" },
    ru: { close: "Закрыть", gm: "Только мастер", edit: "Мастер и помощники", warn: "Осторожно:", here: "Открытая вкладка" }
  };

  function segments(path) {
    return String(path || "").split("?")[0].split("#")[0].split("/").filter(Boolean);
  }

  // How many literal segments of the pattern match the path, or -1 when it does not match.
  function score(pattern, path) {
    const want = segments(pattern);
    const have = segments(path);
    if (want.length !== have.length) return -1;
    let literal = 0;
    for (let i = 0; i < want.length; i++) {
      if (want[i].charAt(0) === ":") continue;
      if (want[i] !== have[i]) return -1;
      literal++;
    }
    return literal;
  }

  // The most specific entry for a path ("/maps/new" wins over "/maps/:slug"), else the "fallback" entry.
  function findPage(pages, path) {
    let best = null;
    let bestScore = -1;
    for (const page of pages) {
      for (const pattern of page.paths) {
        const s = score(pattern, path);
        if (s > bestScore) { best = page; bestScore = s; }
      }
    }
    return best || pages.find((p) => p.id === "fallback") || null;
  }

  function allowed(who, role) {
    if (!who) return true;
    if (who === "gm") return !!role.gm;
    if (who === "edit") return !!(role.gm || role.edit);
    if (who === "player") return !(role.gm || role.edit);
    return false;
  }

  // The entry as this viewer may see it: items and sections for other roles are dropped.
  function forRole(page, role) {
    const keep = (items) => (items || []).filter((it) => allowed(it.who, role));
    return {
      id: page.id,
      title: page.title,
      about: page.about,
      items: keep(page.items),
      sections: (page.sections || [])
        .filter((s) => allowed(s.who, role))
        .map((s) => ({ title: s.title, open: s.open, items: keep(s.items) }))
        .filter((s) => s.items.length)
    };
  }

  const api = { score, findPage, allowed, forRole, FILES };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndHint = api;
  if (typeof document === "undefined") return;

  let loading = null;
  function load() {
    if (!loading) {
      loading = Promise.all(FILES.map((name) =>
        fetch("/static/hints/" + name + ".json", { cache: "no-cache" })
          .then((r) => (r.ok ? r.json() : null))
          .catch(() => null)
      )).then((files) => {
        // A file that did not load is tried again next time; the others still answer.
        if (files.some((f) => !f)) loading = null;
        return files.reduce((all, f) => all.concat(f ? f.pages : []), []);
      });
    }
    return loading;
  }

  function language() {
    const m = document.cookie.match(/(?:^|;\s*)nd_lang=([^;]+)/);
    return m ? decodeURIComponent(m[1]).toLowerCase().split("-")[0] : "en";
  }

  function role() {
    return {
      gm: document.documentElement.getAttribute("data-gm") === "1",
      edit: !!document.body && document.body.getAttribute("data-can-edit") === "1"
    };
  }

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text) node.textContent = text;
    return node;
  }

  function list(items, pick, ui) {
    const ul = el("ul", "nd-hint-list");
    for (const item of items) {
      const li = el("li", item.warn ? "nd-hint-warn" : "");
      if (item.warn) li.appendChild(el("strong", "nd-hint-flag", "⚠ " + ui.warn));
      if (item.who === "gm" || item.who === "edit") li.appendChild(el("span", "nd-hint-who", ui[item.who]));
      li.appendChild(el("span", "", pick(item)));
      ul.appendChild(li);
    }
    return ul;
  }

  let dialog = null;

  function close() {
    if (!dialog) return;
    const d = dialog;
    dialog = null;
    if (d.open && d.close) d.close();
    if (root.ndModal) root.ndModal.close(d);
    d.remove();
  }

  function render(page, opener) {
    const lang = language();
    const ui = UI[lang] || UI.en;
    const pick = (text) => (lang === "ru" && text.ru) || text.en;
    const d = el("dialog", "nd-hint-dialog");
    d.setAttribute("aria-modal", "true");
    d.setAttribute("aria-labelledby", "nd-hint-title");
    // English and Russian are already written; only other languages are left to the page translator.
    if (lang === "en" || lang === "ru") d.setAttribute("data-i18n-skip", "");

    const head = el("div", "nd-hint-head");
    const title = el("h2", "", page ? pick(page.title) : "Hint");
    title.id = "nd-hint-title";
    const x = el("button", "nd-hint-close", "✕");
    x.type = "button";
    x.setAttribute("aria-label", ui.close);
    x.addEventListener("click", close);
    head.append(title, x);

    const body = el("div", "nd-hint-body");
    body.tabIndex = 0;
    if (!page) {
      body.appendChild(el("p", "", "The hints could not be loaded. Check the connection and try again."));
    } else {
      body.appendChild(el("p", "nd-hint-about", pick(page.about)));
      if (page.items.length) body.appendChild(list(page.items, pick, ui));
      // The section of the tab that is open now comes first and is marked.
      const current = (s) => !!(s.open && document.querySelector(s.open));
      for (const section of page.sections.slice().sort((a, b) => current(b) - current(a))) {
        const h = el("h3", "", pick(section.title));
        if (current(section)) h.appendChild(el("span", "nd-hint-who", ui.here));
        body.append(h, list(section.items, pick, ui));
      }
    }
    d.append(head, body);

    // Page shortcuts (arrows, letters, "/") must not act behind the open panel.
    d.addEventListener("keydown", (e) => e.stopPropagation());
    d.addEventListener("cancel", (e) => { e.preventDefault(); close(); });
    d.addEventListener("click", (e) => { if (e.target === d) close(); });

    dialog = d;
    document.body.appendChild(d);
    if (opener && opener.focus) opener.focus(); // focus returns here; some browsers do not focus a clicked button
    if (d.showModal) d.showModal();
    else d.setAttribute("open", "");
    if (root.ndModal) root.ndModal.open(d, x, { onEscape: close });
    else x.focus();
  }

  let busy = false;
  function open(opener) {
    if (dialog || busy) return;
    busy = true;
    const wanted = opener && opener.getAttribute("data-nd-hint-page");
    load().then((pages) => {
      busy = false;
      const found = (wanted && pages.find((p) => p.id === wanted)) || findPage(pages, location.pathname);
      render(found ? forRole(found, role()) : null, opener);
    });
  }
  api.open = open;
  api.close = close;

  document.addEventListener("click", (e) => {
    const button = e.target && e.target.closest ? e.target.closest("[data-nd-hint-open]") : null;
    if (!button) return;
    e.preventDefault();
    open(button);
  });
})(typeof window !== "undefined" ? window : globalThis);
