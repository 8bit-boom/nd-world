"use strict";
// Unusual text on the page (docs/TEXT_STYLES.md). Stored text is never changed; this file only decides how it is SHOWN:
//  * a word buried under combining marks is wrapped in span.nd-zalgo, which keeps the marks from covering the rest of the page;
//  * runes, alchemical signs and other rare symbols are wrapped in span.nd-glyph so a bundled font can draw them;
//  * the browser tab shows the plain reading; [redacted] bars open for the GM; the reader can turn text effects off.
// plain() / skeleton() mirror rust/nd-render/src/plain.rs (what search, @ suggestions and list filters match on).
(function (root) {
  const DIACRITIC = /[\u0300-\u036f\u0483-\u0489\u1ab0-\u1aff\u1dc0-\u1dff\u20d0-\u20ff\ufe20-\ufe2f]/;
  const DIACRITICS = new RegExp(DIACRITIC.source, "g");
  const MARK = /\p{M}/u;
  const INVISIBLE = /[\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff\ufe00-\ufe0f]/g;
  const SMALL = "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡʏᴢ", SMALL_TO = "abcdefghijklmnopqrstuvwyz";
  const RUNES = { "ᚠ": "f", "ᚢ": "u", "ᚦ": "th", "ᚨ": "a", "ᚪ": "a", "ᚫ": "a", "ᚱ": "r", "ᚲ": "k", "ᚳ": "k", "ᚷ": "g", "ᚹ": "w", "ᚺ": "h", "ᚻ": "h", "ᚾ": "n",
    "ᛁ": "i", "ᛃ": "j", "ᛄ": "j", "ᛇ": "ei", "ᛈ": "p", "ᛉ": "z", "ᛊ": "s", "ᛋ": "s", "ᛏ": "t", "ᛒ": "b", "ᛖ": "e", "ᛗ": "m", "ᛚ": "l", "ᛜ": "ng", "ᛝ": "ng",
    "ᛞ": "d", "ᛟ": "o", "ᛣ": "k", "ᛪ": "x", "ᚴ": "k", "ᛦ": "y", "᛫": " ", "᛬": " " };
  const FX = /\[\/?(?:glitch|whisper|flicker|bleed|runic|redacted|spill|static|holo|fae|eldritch|font|color)(?:=[^\]\n]{0,40})?\]/gi;

  const segmenter = typeof Intl !== "undefined" && Intl.Segmenter ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : null;
  function graphemes(s) {
    if (segmenter) return Array.from(segmenter.segment(s), (x) => x.segment);
    return String(s).match(/\P{M}\p{M}*|\p{M}+/gu) || [];
  }
  function isFlood(s) {
    if (!/[^\x00-\x7f]/.test(s)) return false;
    return graphemes(s).some((g) => {
      let d = 0, m = 0;
      for (const c of g) { if (DIACRITIC.test(c)) d++; if (MARK.test(c)) m++; }
      return d >= 3 || m >= 5;
    });
  }
  function drain(word) {
    return graphemes(word).map((g) => {
      const t = g.normalize("NFD").replace(DIACRITICS, "").replace(INVISIBLE, "");
      return Array.from(t).filter((c) => MARK.test(c)).length >= 5 ? t.replace(/\p{M}/gu, "") : t;
    }).join("").normalize("NFC");
  }
  function styled(c) {
    const u = c.codePointAt(0);
    for (const base of [0x1f150, 0x1f170]) if (u >= base && u < base + 26) return String.fromCharCode(65 + u - base);
    const candidate = (u >= 0x2100 && u <= 0x214f) || (u >= 0x2460 && u <= 0x24ff) || (u >= 0x1d400 && u <= 0x1d7ff) || (u >= 0x1f100 && u <= 0x1f149) || (u >= 0xff01 && u <= 0xff5e);
    if (!candidate) return null;
    const n = c.normalize("NFKC");
    return n !== c && Array.from(n).length === 1 && (/[\p{L}\p{N}]/u.test(n) || u >= 0xff01) ? n : null;
  }
  const smallCap = (c) => { const i = SMALL.indexOf(c); return i < 0 ? null : SMALL_TO[i]; };

  function plain(s) {
    s = String(s == null ? "" : s);
    if (!/[^\x00-\x7f]/.test(s)) return s;
    let out = s.split(/(\s+)/).map((w) => (isFlood(w) ? drain(w) : w)).join("");
    const caps = Array.from(out).filter((c) => smallCap(c)).length >= 2;
    out = Array.from(out, (c) => styled(c) || (caps && smallCap(c)) || c).join("");
    return out;
  }
  const stripFx = (s) => String(s == null ? "" : s).replace(FX, "");
  function skeleton(s) {
    s = stripFx(s);
    if (!/[^\x00-\x7f]/.test(s)) return s.toLowerCase();
    let out = "", latin = false;
    for (const c of plain(s).normalize("NFD")) {
      if (MARK.test(c)) { if (!(latin && DIACRITIC.test(c))) out += c; continue; }
      INVISIBLE.lastIndex = 0;
      if (INVISIBLE.test(c)) continue;
      latin = /[A-Za-z\u00c0-\u024f]/.test(c);
      out += RUNES[c] || smallCap(c) || c.toLowerCase();
    }
    return out.normalize("NFC");
  }
  const clip = (s, n) => graphemes(String(s || "")).slice(0, n).join("");

  // characters a system font often lacks and an emoji font would not draw: runes, ogham, alchemical and astrological signs, math letters ...
  const RARE = /[\u1680-\u169f\u16a0-\u16ff\u2100-\u214f\u2300-\u23ff\u2460-\u24ff\u25a0-\u27bf\u2800-\u28ff\u2b00-\u2bff\u{10140}-\u{101ff}\u{1d300}-\u{1d7ff}\u{1f700}-\u{1f77f}]/u;
  const EMOJI = /\p{Emoji_Presentation}|\p{Extended_Pictographic}/u;
  const rare = (c) => RARE.test(c) && !EMOJI.test(c);
  // pieces of a text node: [text, kind] where kind is "" (as it is), "zalgo" or "glyph"
  function pieces(text) {
    const out = [];
    const push = (t, k) => { const last = out[out.length - 1]; if (last && last[1] === k && k !== "zalgo") last[0] += t; else out.push([t, k]); };
    for (const word of String(text).split(/(\s+)/)) {
      if (!word) continue;
      if (isFlood(word)) { push(word, "zalgo"); continue; }
      let run = "", kind = "";
      for (const c of word) {
        const k = rare(c) ? "glyph" : MARK.test(c) ? kind : "";
        if (k !== kind && run) { push(run, kind); run = ""; }
        kind = k; run += c;
      }
      if (run) push(run, kind);
    }
    return out;
  }

  const api = { plain, skeleton, stripFx, isFlood, graphemes, clip, pieces, RUNES };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndText = api;
  if (typeof document === "undefined") return;

  // ── the page ──────────────────────────────────────────────────────────────
  const SKIP = "script, style, textarea, input, select, title, svg, canvas, [contenteditable=''], [contenteditable=true], .nd-zalgo, .nd-glyph, .nd-raw";
  const KEY = "ndTextFx";
  const off = () => { try { return localStorage.getItem(KEY) === "off"; } catch (e) { return false; } };
  const applyReader = () => document.documentElement.setAttribute("data-textfx", off() ? "off" : "on");
  applyReader();

  function wrapNode(node) {
    const text = node.nodeValue;
    if (!text || !/[^\x00-\x7f]/.test(text)) return;
    const parent = node.parentElement;
    if (!parent || parent.closest(SKIP)) {
      // the system draws drop-down entries itself and marks spill out of it: show the plain reading (the value sent is unchanged)
      if (parent && parent.tagName === "OPTION" && parent.hasAttribute("value") && isFlood(text)) parent.label = plain(text);
      return;
    }
    const parts = pieces(text);
    if (parts.every((p) => !p[1])) return;
    const frag = document.createDocumentFragment();
    for (const [t, kind] of parts) {
      if (!kind) { frag.appendChild(document.createTextNode(t)); continue; }
      const span = document.createElement("span");
      span.className = "nd-" + kind;
      span.textContent = t;
      if (kind === "zalgo") {
        // a screen reader is given the word, not sixty marks
        span.setAttribute("role", "img");
        span.setAttribute("aria-label", plain(t));
        span.setAttribute("data-i18n-skip", "");
      }
      frag.appendChild(span);
    }
    node.parentNode.replaceChild(frag, node);
  }
  function tidyAttrs(el) {
    for (const a of ["title", "alt", "aria-label"]) {
      const v = el.getAttribute && el.getAttribute(a);
      if (v && isFlood(v)) el.setAttribute(a, plain(v));
    }
  }
  function scan(node) {
    if (node.nodeType === 3) { wrapNode(node); return; }
    if (node.nodeType !== 1) return;
    tidyAttrs(node);
    node.querySelectorAll("[title], [alt], [aria-label]").forEach(tidyAttrs);
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    const found = [];
    while (walker.nextNode()) if (/[^\x00-\x7f]/.test(walker.currentNode.nodeValue)) found.push(walker.currentNode);
    found.forEach(wrapNode);
    if (node.matches(".nd-fx, .nd-redacted, .nd-zalgo") || node.querySelector(".nd-fx, .nd-redacted, .nd-zalgo")) readerButton();
    const fonts = node.matches(".nd-font") || node.querySelector(".nd-font");
    if (fonts && !document.getElementById("nd-world-fonts")) {
      const link = document.createElement("link");
      link.id = "nd-world-fonts"; link.rel = "stylesheet"; link.href = "/text/fonts.css";
      document.head.appendChild(link);
    }
  }

  // one small control, only on a page that has effects to turn off
  function readerButton() {
    if (document.getElementById("nd-textfx-toggle") || document.body.classList.contains("nd-embed")) return;
    const b = document.createElement("button");
    b.type = "button"; b.id = "nd-textfx-toggle";
    const show = () => { b.textContent = off() ? "✦ Text effects: off" : "✦ Text effects: on"; b.setAttribute("aria-pressed", off() ? "false" : "true"); };
    b.addEventListener("click", () => {
      try { localStorage.setItem(KEY, off() ? "on" : "off"); } catch (e) { /* private window */ }
      applyReader(); show();
    });
    show();
    (document.querySelector("footer") || document.body).appendChild(b);
  }

  function reveal(el) {
    if (!el || el.classList.contains("nd-sealed")) return;
    el.classList.toggle("is-open");
  }
  document.addEventListener("click", (e) => reveal(e.target.closest && e.target.closest(".nd-redacted")));
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" && e.key !== " ") return;
    const el = e.target.closest && e.target.closest(".nd-redacted");
    if (el) { e.preventDefault(); reveal(el); }
  });

  // the Text styles tool (nd-text-styles.js), fetched only when someone opens it
  const stylesVersion = (typeof document !== "undefined" && document.currentScript && document.currentScript.dataset.stylesV) || "";
  let tool = null;
  function styles() {
    if (root.ndTextStyles && root.ndTextStyles.open) return Promise.resolve(root.ndTextStyles);
    if (!tool) tool = new Promise((resolve, reject) => {
      const s = document.createElement("script");
      s.src = "/static/js/nd-text-styles.js" + (stylesVersion ? "?v=" + stylesVersion : "");
      s.onload = () => resolve(root.ndTextStyles);
      s.onerror = () => { tool = null; reject(new Error("text styles")); };
      document.head.appendChild(s);
    });
    return tool;
  }
  api.open = (field) => styles().then((t) => t.open(field));
  // names, summaries and Markdown fields of the editors get the button (or any field marked data-textstyles)
  const FIELDS = "textarea[data-fmt], textarea[data-fmt-gmonly], textarea[name=body], textarea[name=description], input[name=name][type=text], input[name=name]:not([type]), input[name=summary], textarea[name=summary], [data-textstyles]";
  function buttons(node) {
    if (!document.body || document.body.getAttribute("data-can-edit") !== "1" || node.nodeType !== 1) return;
    const found = node.matches(FIELDS) ? [node] : [];
    found.push(...node.querySelectorAll(FIELDS));
    for (const f of found) {
      if (f.dataset.ndStyles || f.disabled || f.readOnly || f.closest(".nd-ts, [data-no-textstyles]")) continue;
      f.dataset.ndStyles = "1";
      const b = document.createElement("button");
      b.type = "button"; b.className = "nd-ts-button"; b.textContent = "𝔄 Text styles";
      b.addEventListener("click", () => api.open(f));
      // after the field's label row, so a flex row of inputs is not squeezed
      (f.closest(".form-group") || f.parentNode).appendChild(b);
    }
  }

  function start() {
    document.title = plain(document.title);
    scan(document.body);
    buttons(document.body);
    new MutationObserver((muts) => {
      for (const m of muts) {
        if (m.type === "characterData") wrapNode(m.target);
        else m.addedNodes.forEach((n) => { scan(n); buttons(n); });
      }
    }).observe(document.body, { childList: true, subtree: true, characterData: true });
    new MutationObserver(() => { const t = plain(document.title); if (t !== document.title) document.title = t; })
      .observe(document.head, { childList: true, subtree: true, characterData: true });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})(typeof window !== "undefined" ? window : globalThis);
