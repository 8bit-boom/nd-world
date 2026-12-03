"use strict";
// Interface language. The page is written in English; this script shows it in the language chosen in the top bar.
//
//   1. a built-in dictionary (static/i18n/<code>.json: navigation, buttons, the Workbench ...) is applied to the page's text and to placeholder / title /
//      aria-label / alt attributes, including text the page adds later;
//   2. whatever the dictionary does not have (a long tail of labels) is asked of the server once (POST /api/i18n/translate): the AI backend translates it,
//      the server keeps the answer, and every later visit just reads it (GET /api/i18n/<code>).
//
// Text the people of the world wrote (an entity's page, a note, a chat message) is never touched - only the app's own words. The choice is kept in the
// `nd_lang` cookie (so the server can answer the AI in the same language) and in localStorage.
(function (root) {
  const LANGS = {
    en: ["English", "English"], ru: ["Русский", "Russian"], zh: ["中文（简体）", "Simplified Chinese"], "zh-TW": ["中文（繁體）", "Traditional Chinese"],
    ja: ["日本語", "Japanese"], ko: ["한국어", "Korean"], es: ["Español", "Spanish"], de: ["Deutsch", "German"], fr: ["Français", "French"],
    it: ["Italiano", "Italian"], pt: ["Português", "Portuguese"], uk: ["Українська", "Ukrainian"], pl: ["Polski", "Polish"], tr: ["Türkçe", "Turkish"],
    nl: ["Nederlands", "Dutch"], sv: ["Svenska", "Swedish"], cs: ["Čeština", "Czech"], ar: ["العربية", "Arabic"], he: ["עברית", "Hebrew"],
    hi: ["हिन्दी", "Hindi"], vi: ["Tiếng Việt", "Vietnamese"], th: ["ไทย", "Thai"], id: ["Bahasa Indonesia", "Indonesian"],
  };
  const RTL = { ar: 1, he: 1 };
  const BUILTIN = { ru: 1, zh: 1, ja: 1, es: 1, de: 1, fr: 1 };
  const COOKIE = "nd_lang";
  const ATTRS = ["placeholder", "title", "aria-label", "alt"];
  // the people's own words: not translated
  const SKIP = ".rendered-md, .prose, .detail-body, .ai-msg, .en-note-content, [data-markup-field], [data-i18n-skip], textarea, pre, code, script, style, noscript, " +
    "#lightbox-caption, [contenteditable=true], .nd-lang-pick";
  const LETTERS = /\p{L}/u;
  const EDGES = /^([^\p{L}\p{N}]*)([\s\S]*?)([^\p{L}\p{N}]*)$/u;

  function read() {
    try {
      const m = document.cookie.match(/(?:^|; )nd_lang=([^;]*)/);
      if (m) return decodeURIComponent(m[1]);
    } catch (e) { /* no cookies */ }
    try { return localStorage.getItem(COOKIE) || ""; } catch (e) { return ""; }
  }
  function write(code) {
    try { document.cookie = COOKIE + "=" + encodeURIComponent(code) + "; Max-Age=31536000; Path=/; SameSite=Lax"; } catch (e) { /* ignore */ }
    try { localStorage.setItem(COOKIE, code); } catch (e) { /* ignore */ }
  }
  const lang = (() => { const c = read(); return c && c !== "en" ? c : "en"; })();
  const dict = {};           // English text -> translation (built-in, then the server's cache)
  const asked = new Set();   // sent to the server already (or not worth sending)
  const names = (code) => (LANGS[code] || [code, code]);

  function lookup(text) {
    if (dict[text] != null) return dict[text];
    // "🗑 Delete", "Save…", "Next →": the words are found with their edge symbols kept
    const m = EDGES.exec(text);
    if (m && m[2] && dict[m[2]] != null) return m[1] + dict[m[2]] + m[3];
    if (m && m[2] && m[3]) { const withDots = m[2] + m[3]; if (dict[withDots] != null) return m[1] + dict[withDots]; }
    return null;
  }

  const orig = new WeakMap();      // text node / element -> {attr or "text": original}
  const missing = new Set();
  function eligible(text) {
    const t = text.trim();
    return t.length >= 2 && t.length <= 120 && LETTERS.test(t) && /[A-Za-z]{2}/.test(t) && !/[0-9@\/\\{}<>=_]/.test(t) && !/^https?:/i.test(t);
  }
  function skipped(el) { return !el || (el.closest && el.closest(SKIP)); }

  function doText(node) {
    const raw = node.nodeValue;
    const hold = orig.get(node);
    if (hold && hold.shown === raw) return;           // our own change
    const text = raw.trim();
    if (!text) return;
    const tr = lookup(text);
    if (tr != null) {
      const lead = raw.match(/^\s*/)[0], tail = raw.match(/\s*$/)[0];
      const shown = lead + tr + tail;
      orig.set(node, { text: raw, shown });
      node.nodeValue = shown;
    } else if (eligible(text)) {
      missing.add(text);
    }
  }
  function doAttrs(el) {
    for (const a of ATTRS) {
      if (!el.hasAttribute(a)) continue;
      const raw = el.getAttribute(a);
      const key = "@" + a;
      const hold = orig.get(el);
      if (hold && hold[key] && hold[key].shown === raw) continue;
      const tr = lookup(raw.trim());
      if (tr != null) {
        orig.set(el, Object.assign(hold || {}, { [key]: { text: raw, shown: tr } }));
        el.setAttribute(a, tr);
      } else if (eligible(raw)) {
        missing.add(raw.trim());
      }
    }
  }
  function walk(rootEl) {
    if (!rootEl || (rootEl.nodeType === 1 && skipped(rootEl))) return;
    if (rootEl.nodeType === 3) { if (!skipped(rootEl.parentElement)) doText(rootEl); return; }
    if (rootEl.nodeType !== 1) return;
    const stack = [rootEl];
    while (stack.length) {
      const el = stack.pop();
      if (el.nodeType === 1) {
        if (skipped(el)) continue;
        if (el.tagName === "INPUT" && /^(button|submit|reset)$/i.test(el.type)) {
          const tr = lookup((el.value || "").trim());
          if (tr != null) el.value = tr;
        }
        doAttrs(el);
      }
      for (let c = el.firstChild; c; c = c.nextSibling) {
        if (c.nodeType === 3) doText(c); else if (c.nodeType === 1) stack.push(c);
      }
    }
  }

  // what the dictionary lacks goes to the server in small batches; the answers are applied to the page and kept for next time
  let timer = null, busy = false;
  function scheduleAsk() {
    if (timer || busy) return;
    timer = setTimeout(async () => {
      timer = null;
      const batch = [...missing].filter((s) => !asked.has(s)).slice(0, 40);
      if (!batch.length) return;
      batch.forEach((s) => { asked.add(s); missing.delete(s); });
      busy = true;
      try {
        const r = await fetch("/api/i18n/translate", { method: "POST", headers: { "Content-Type": "application/json" }, credentials: "same-origin",
          body: JSON.stringify({ lang, strings: batch }) });
        if (r.ok) {
          const d = await r.json();
          Object.assign(dict, d.translations || {});
          walk(document.body);
        }
      } catch (e) { /* offline or no AI: the page stays in English where there is no translation */ }
      busy = false;
      if ([...missing].some((s) => !asked.has(s))) scheduleAsk();
    }, 700);
  }
  function pass(el) { walk(el || document.body); if (missing.size) scheduleAsk(); }

  async function start() {
    document.documentElement.lang = lang;
    if (RTL[lang]) document.documentElement.dir = "rtl";
    pickerInit();
    if (lang === "en") return;
    const jobs = [];
    if (BUILTIN[lang]) jobs.push(fetch("/static/i18n/" + lang + ".json").then((r) => (r.ok ? r.json() : {})).then((d) => Object.assign(dict, d)).catch(() => {}));
    jobs.push(fetch("/api/i18n/" + encodeURIComponent(lang), { credentials: "same-origin" }).then((r) => (r.ok ? r.json() : {})).then((d) => Object.assign(dict, d.translations || {})).catch(() => {}));
    await Promise.all(jobs);
    pass(document.body);
    const mo = new MutationObserver((list) => {
      let again = false;
      for (const m of list) {
        if (m.type === "childList") { m.addedNodes.forEach((n) => { walk(n); again = true; }); }
        else if (m.type === "characterData") { if (!skipped(m.target.parentElement)) { doText(m.target); again = true; } }
        else if (m.type === "attributes") { if (!skipped(m.target)) { doAttrs(m.target); again = true; } }
      }
      if (again && missing.size) scheduleAsk();
    });
    mo.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ATTRS });
  }

  // the picker in the top bar (an element with id nd-lang-slot, or none)
  function pickerInit() {
    const slot = document.getElementById("nd-lang-slot");
    if (!slot || slot.dataset.ready) return;
    slot.dataset.ready = "1";
    const sel = document.createElement("select");
    sel.className = "nd-lang-pick";
    sel.id = "nd-lang";
    sel.setAttribute("aria-label", "Interface language");
    sel.title = "Interface language";
    sel.style.cssText = "cursor:pointer;background:var(--bg2);border:1px solid var(--border);color:var(--text);font-family:inherit;font-size:.8rem;border-radius:2px;padding:.2rem .3rem";
    Object.keys(LANGS).forEach((code) => {
      const o = document.createElement("option");
      o.value = code; o.textContent = LANGS[code][0]; if (code === lang) o.selected = true;
      sel.appendChild(o);
    });
    sel.onchange = () => { write(sel.value); location.reload(); };
    slot.appendChild(sel);
  }

  // for scripts that build text themselves, and the AI: the chosen language's English name
  root.ndI18n = {
    lang,
    t: (s) => { const tr = lookup(String(s).trim()); return tr == null ? s : tr; },
    languageName: () => names(lang)[1],
    languageList: () => Object.keys(LANGS).map((c) => [c, LANGS[c][0]]),
    // an instruction line for an AI system prompt: answer in the chosen language (English: in the language the person writes in)
    aiInstruction: () => (lang === "en"
      ? "Reply in the language the user writes in."
      : "Reply in " + names(lang)[1] + " (the user's interface language) unless the user asks for another language; keep names, quotes and terms from the world as written."),
    pass,
    set: (code) => { write(code); location.reload(); },
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start); else start();
})(typeof window !== "undefined" ? window : globalThis);
