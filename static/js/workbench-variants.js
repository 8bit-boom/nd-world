"use strict";
// Answer variants in the Workbench (docs/AI_STATS_AND_QUESTIONS_PLAN.md, D4): splitting `::: variant <Label>` sections out of one answer, moving between tabs
// by keyboard, the texts for "Combine" and "Make more like this", and what a message with variants is in the history. Pure logic, shared by the page and the node tests.
(function (root) {
  const OPEN = /^\s{0,3}:::\s*variant\b[ \t]*(.*)$/i;
  const CLOSE = /^\s{0,3}:::\s*$/;
  const FENCE = /^\s{0,3}(`{3,}|~{3,})/;

  // The sections of an answer written as variants (outside code fences only). The last one may be still open (the answer is streaming).
  function splitInline(text) {
    const lines = String(text || "").split("\n");
    const intro = [], outro = [], variants = [];
    let cur = null, fence = null;
    for (const line of lines) {
      const f = FENCE.exec(line);
      if (fence) {
        (cur ? cur.lines : (variants.length ? outro : intro)).push(line);
        if (f && f[1][0] === fence[0] && f[1].length >= fence.length && !line.replace(FENCE, "").trim()) fence = null;
        continue;
      }
      if (f) { fence = f[1]; (cur ? cur.lines : (variants.length ? outro : intro)).push(line); continue; }
      const o = !cur && OPEN.exec(line);
      if (o) { cur = { label: (o[1] || "").trim().replace(/:+$/, "").trim(), lines: [] }; continue; }
      if (cur && CLOSE.test(line)) { variants.push({ label: cur.label || "Variant " + (variants.length + 1), body: cur.lines.join("\n").trim(), closed: true }); cur = null; continue; }
      (cur ? cur.lines : (variants.length ? outro : intro)).push(line);
    }
    if (cur) variants.push({ label: cur.label || "Variant " + (variants.length + 1), body: cur.lines.join("\n").trim(), closed: false });
    return { intro: intro.join("\n").trim(), variants, outro: outro.join("\n").trim() };
  }

  // The tab to move to for an arrow key (wraps around); the same index for any other key
  function keyNav(key, i, n) {
    if (!n) return 0;
    if (key === "ArrowRight" || key === "ArrowDown") return (i + 1) % n;
    if (key === "ArrowLeft" || key === "ArrowUp") return (i - 1 + n) % n;
    if (key === "Home") return 0;
    if (key === "End") return n - 1;
    return i;
  }

  const letter = (i) => String.fromCharCode(65 + i);

  // A label that says nothing: a letter, a number, "Variant B", "Вариант 1" (the tab then shows the letter alone)
  function generic(label) {
    const l = String(label == null ? "" : label).trim().replace(/[:.)\-\s]+$/, "").toLowerCase();
    if (!l) return true;
    if (Array.from(l).length === 1 || /^\d+$/.test(l)) return true;
    const m = /^(variant|option|take|version|вариант|опция|версия|вариация)\s*(\S{0,2})$/.exec(l);
    return !!m;
  }

  // A tab's words: "B · Sneaky ✓", "B" when the label says nothing, with a ⚠ when that take failed.
  function tabLabel(v, i, chosen) {
    const label = v && v.label ? String(v.label) : "";
    return letter(i) + (generic(label) ? "" : " · " + label)
      + (chosen && chosen === (v && v.n) ? " ✓" : "")
      + (v && v.state === "error" ? " ⚠" : "");
  }

  // The line under a panel: how long it took, what it was sampled with, and whether the AI offered it itself.
  function metaText(v) {
    if (!v) return "";
    const bits = [];
    if (v.ms) bits.push((v.ms / 1000).toFixed(v.ms < 10000 ? 1 : 0) + " s");
    if (v.sampling) bits.push(v.sampling);
    if (v.source === "inline") bits.push("offered by the AI");
    return bits.join(" · ");
  }

  // "Combine": the GM ticked some tabs (picks = their indexes)
  function combineText(variants, picks) {
    const list = (picks || []).filter((i) => variants[i]);
    const parts = list.map((i) => "Variant " + letter(i) + " — " + (variants[i].label || "") + ":\n" + (variants[i].content || variants[i].body || ""));
    return "Combine these variants into one answer that keeps the best of each. Say in one line what you took from which.\n\n" + parts.join("\n\n");
  }

  // "Make more like this"
  function moreLikeText(v) {
    const body = String((v && (v.content || v.body)) || "");
    return "Write 3 more variants in the same spirit as variant “" + ((v && v.label) || "") + "”: keep its approach and tone, change the details.\n\n" + (body.length > 1500 ? body.slice(0, 1500) + "…" : body);
  }

  // What a message with variants is in the history sent with later requests: the chosen one, else each label and its first 600 characters
  function historyText(m) {
    if (!m || !Array.isArray(m.variants) || !m.variants.length) return (m && m.content) || "";
    const c = m.variants.find((v) => v.n === m.chosen);
    if (c) return c.content || "";
    return m.variants.map((v, i) => "Variant " + letter(i) + " — " + (v.label || "") + ":\n" + String(v.content || "").slice(0, 600)).join("\n\n");
  }

  // (WB-25) Words, spaces and punctuation as separate pieces. \p{L} makes it Cyrillic-safe (a Russian word is one piece, not letters).
  const PIECE = /[\p{L}\p{N}_]+(?:['’\-][\p{L}\p{N}_]+)*|\s+|[^\p{L}\p{N}_\s]/gu;
  const MAX_DIFF_PIECES = 1500;   // longer takes are compared on their first part only (the table below is n x m)
  function pieces(text) { return String(text || "").match(PIECE) || []; }

  // What differs between two texts, word by word: `a` is the first text with the pieces the second lacks marked "del", `b` the second with the pieces the first
  // lacks marked "add". Spaces never count as a difference. `cut` is true when a text was too long to be compared in full.
  function diffWords(aText, bText) {
    const all = [pieces(aText), pieces(bText)];
    const cut = all[0].length > MAX_DIFF_PIECES || all[1].length > MAX_DIFF_PIECES;
    const A = all[0].slice(0, MAX_DIFF_PIECES), B = all[1].slice(0, MAX_DIFF_PIECES);
    const key = (x) => x.toLowerCase();
    const n = A.length, m = B.length;
    const L = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) L[i][j] = key(A[i]) === key(B[j]) ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
    const a = [], b = [];
    let i = 0, j = 0;
    const space = (x) => /^\s+$/.test(x);
    while (i < n && j < m) {
      if (key(A[i]) === key(B[j])) { a.push({ t: "same", text: A[i++] }); b.push({ t: "same", text: B[j++] }); }
      else if (L[i + 1][j] >= L[i][j + 1]) { a.push({ t: space(A[i]) ? "same" : "del", text: A[i++] }); }
      else { b.push({ t: space(B[j]) ? "same" : "add", text: B[j++] }); }
    }
    while (i < n) { a.push({ t: space(A[i]) ? "same" : "del", text: A[i++] }); }
    while (j < m) { b.push({ t: space(B[j]) ? "same" : "add", text: B[j++] }); }
    return { a, b, cut };
  }
  const esc = (t) => String(t).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  // The two texts as safe HTML: the words only one of them has are in <del> (first) and <ins> (second); newlines are kept
  function compareHtml(aText, bText) {
    const d = diffWords(aText, bText);
    const html = (list) => {
      let out = "", run = null, buf = "";
      const flush = () => {
        if (!buf) return;
        if (run === "same") out += buf;
        else { const core = buf.replace(/\s+$/, ""); out += (run === "del" ? "<del>" + core + "</del>" : "<ins>" + core + "</ins>") + buf.slice(core.length); }
        buf = "";
      };
      list.forEach((p) => {
        // a run of changed words with only spaces between them is one mark, not many
        const t = p.t === "same" && /^[^\S\n]+$/.test(p.text) && run && run !== "same" ? run : p.t;
        if (t !== run) { flush(); run = t; }
        buf += esc(p.text);
      });
      flush();
      return out.replace(/\n/g, "<br>");
    };
    return { a: html(d.a), b: html(d.b), cut: d.cut, same: d.a.every((p) => p.t === "same") && d.b.every((p) => p.t === "same") };
  }

  // (WB-25, OD-9) What the takes should differ by: one short instruction per take, sent as `variant_hints` (the server keeps four of at most 60 characters)
  const HINT_PRESETS = {
    "": { label: "Different approaches", hints: [] },
    sbs: { label: "Safe / bold / strange", hints: ["a safe, conventional choice", "a bold choice", "a strange, unexpected choice", "a darker, riskier choice"] },
    sml: { label: "Short / medium / detailed", hints: ["short: two or three sentences", "medium length: one or two paragraphs", "detailed: thorough, several paragraphs", "very detailed, with names and numbers"] },
    sf: { label: "Serious / funny", hints: ["serious and grounded", "funny, with a light touch", "dark and grim", "whimsical"] },
  };
  function hintsFor(id, n) {
    const p = HINT_PRESETS[id || ""];
    return p ? p.hints.slice(0, Math.max(0, Math.min(4, n | 0))) : [];
  }

  const api = { generic, splitInline, keyNav, combineText, moreLikeText, historyText, tabLabel, metaText, letter, diffWords, compareHtml, HINT_PRESETS, hintsFor, MAX_DIFF_PIECES };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbVariants = api;
})(typeof window !== "undefined" ? window : globalThis);
