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

  const api = { generic, splitInline, keyNav, combineText, moreLikeText, historyText, tabLabel, metaText, letter };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbVariants = api;
})(typeof window !== "undefined" ? window : globalThis);
