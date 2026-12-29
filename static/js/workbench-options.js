"use strict";
// The composer's options (WB-42): what the GM set stays set. This file is the pure logic (defaults, checks, what is saved, the length estimate text, the
// truncation and length checks); workbench-chat.js wires it to the page. Shared with the node tests.
(function (root) {
  const MIN_WORDS = 10, MAX_WORDS = 10000;
  const DEFAULTS = { paste: false, ask_first: false, create: false, format: "structured", kind: "", creativity: "gaps", length_words: 0, length_mode: "auto", variants: 1, takes: 3, hints: "", light: "auto", image_mode: false, image_model: "auto", web: false };
  const FORMATS = ["structured", "plain", "short"], LEVELS = ["lore", "gaps", "inventive", "wild"], MODES = ["auto", "one", "sections"], LIGHT = ["auto", "on", "compact", "off"];
  const PRESET_WORDS = [0, 25, 100, 250, 600, 1500, 4000, 10000];
  const LENGTH_TOLERANCE = 0.35;

  const clampWords = (n) => { n = Math.round(Number(n)); return !isFinite(n) || n <= 0 ? 0 : Math.min(MAX_WORDS, Math.max(MIN_WORDS, n)); };
  const int = (v, lo, hi, dflt) => { const n = Math.round(Number(v)); return isFinite(n) && n >= lo && n <= hi ? n : dflt; };

  // Anything saved (the server's copy, the browser's, an older version) as a complete, valid state: unknown or invalid values fall back to the default
  function normalize(raw) {
    const r = raw && typeof raw === "object" ? raw : {};
    const bool = (k) => (typeof r[k] === "boolean" ? r[k] : DEFAULTS[k]);
    const pick = (k, list) => (list.includes(r[k]) ? r[k] : DEFAULTS[k]);
    return {
      paste: bool("paste"), ask_first: bool("ask_first"), create: bool("create"), web: bool("web"), image_mode: bool("image_mode"),
      image_model: typeof r.image_model === "string" && /^[a-z0-9-]{1,40}$/.test(r.image_model) ? r.image_model : "auto",
      format: pick("format", FORMATS), creativity: pick("creativity", LEVELS), length_mode: pick("length_mode", MODES), light: pick("light", LIGHT),
      kind: typeof r.kind === "string" && /^[\p{L}\p{N}_ -]{0,40}$/u.test(r.kind) ? r.kind : "",
      length_words: clampWords(r.length_words), variants: int(r.variants, 1, 4, 1), takes: int(r.takes, 1, 4, 3),
      hints: typeof r.hints === "string" && /^[A-Za-z0-9]{0,8}$/.test(r.hints) ? r.hints : "",
    };
  }
  const isDefault = (state) => { const s = normalize(state); return Object.keys(DEFAULTS).every((k) => s[k] === DEFAULTS[k]); };
  // the names of the options that differ from the default (the summary line says "3 set")
  const changed = (state) => { const s = normalize(state); return Object.keys(DEFAULTS).filter((k) => s[k] !== DEFAULTS[k]); };
  // the server's saved copy wins when it has anything; else this browser's copy
  const choose = (server, local) => (server && typeof server === "object" && Object.keys(server).length ? normalize(server) : normalize(local));
  const storageKey = (userId, pid) => "wb-options:" + (userId || "0") + ":" + (pid || 0);

  // what a send carries (only what means something for this message)
  function forSend(state) {
    const s = normalize(state), out = {};
    if (s.paste) out.paste_ready = true;
    if (s.ask_first) out.ask_first = true;
    if (s.light !== "auto") out.light = s.light;
    if (s.create) { out.create = true; if (s.kind) out.create_kind = s.kind; }
    if (s.paste || s.create) {
      out.paste_format = s.format; out.creativity = s.creativity;
      if (s.kind) out.paste_kind = s.kind;
      if (s.length_words) out.length_words = s.length_words;
    }
    return out;
  }

  // the preset select's value for a word count ("custom" when it is none of the presets)
  const presetOf = (words) => (PRESET_WORDS.includes(words) ? String(words) : "custom");

  const num = (n) => Number(n).toLocaleString("en-US");
  const minutes = (m) => (m < 1 ? "under a minute" : m < 10 ? "about " + (Math.round(m * 2) / 2) + " min" : "about " + Math.round(m) + " min");
  // The line shown before anything starts, from the server's estimate: words, tokens, the share of the window, which mode is recommended, the time
  function estimateText(e, russian, mode) {
    if (!e || !e.words) return "";
    const pct = Math.max(1, Math.round((e.window_share || 0) * 100));
    const use = mode === "one" || mode === "sections" ? mode : e.recommended;
    let t = "About " + num(e.words) + " words ≈ " + num(e.tokens) + " tokens" + (russian ? " (Russian costs more per word)" : "") + ", " + pct + "% of the model's window.";
    t += use === "one"
      ? " In one go: " + minutes(e.one_go_minutes) + (e.one_go_fits ? "." : ", but it does NOT fit the window with the thinking reserve: use section by section.")
      : " Section by section: about " + e.sections + " sections, " + minutes(e.sections_minutes) + ".";
    if (use === "one" && e.words > 1500) t += " One long generation can be slow, can be cut off, and small models drift or repeat late in a very long text.";
    if (use !== e.recommended) t += " (Recommended for this size: " + (e.recommended === "one" ? "in one go" : "section by section") + ".)";
    return t;
  }

  // an answer whose last nd-text block never closed (cut off by the length limit or stopped)
  function truncated(answer) {
    const fences = (String(answer || "").match(/^\s*```/gm) || []).length;
    return fences % 2 === 1 && /```nd-text/.test(String(answer || ""));
  }
  const wordCount = (text) => String(text || "").split(/\s+/).filter((w) => /[\p{L}\p{N}]/u.test(w)).length;
  function lengthCheck(target, text) {
    if (!target) return "";
    const n = wordCount(text);
    return n < target * (1 - LENGTH_TOLERANCE) ? "short" : n > target * (1 + LENGTH_TOLERANCE) ? "long" : "ok";
  }

  const api = { DEFAULTS, MIN_WORDS, MAX_WORDS, normalize, isDefault, changed, choose, storageKey, forSend, presetOf, estimateText, truncated, wordCount, lengthCheck, clampWords };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbOptions = api;
})(typeof window !== "undefined" ? window : globalThis);
