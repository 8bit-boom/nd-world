"use strict";
// The questions the Workbench model asks the GM (docs/AI_STATS_AND_QUESTIONS_PLAN.md, D1): hiding the half-written block while it streams, drawing the card,
// collecting and checking the answers, and the one-line summary of what was answered. Pure logic (strings in, strings out), shared by the page and the node tests.
// The server cleans the questions (ask.rs); everything here still escapes whatever it shows.
(function (root) {
  function esc(s) { return String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;"); }

  // Where the nd-ask fence of a text is. before = the text without the block (what the GM reads), open = a block still being written, closed = a finished one.
  function streamState(text) {
    const t = String(text || "");
    const lines = t.split("\n");
    let open = null;      // { info, ticks, from }
    let pos = 0;
    let cut = null;       // the last block: [start, end, closed]
    for (const line of lines) {
      const start = pos;
      pos += line.length + 1;
      const m = /^ {0,3}(`{3,})(.*)$/.exec(line);
      if (!open) {
        if (m) open = { info: m[2].trim(), ticks: m[1].length, from: start };
      } else if (m && m[1].length >= open.ticks && !m[2].trim()) {
        if (open.info === "nd-ask") cut = [open.from, Math.min(pos, t.length), true];
        open = null;
      }
    }
    let isOpen = false;
    if (open && open.info === "nd-ask") { cut = [open.from, t.length, false]; isOpen = true; }
    if (!cut) return { before: t, open: false, closed: false };
    // the text before the block and after it, as the server joins them (a blank line between)
    const before = [t.slice(0, cut[0]).trim(), cut[2] ? t.slice(cut[1]).trim() : ""].filter(Boolean).join("\n\n");
    return { before, open: isOpen, closed: cut[2] };
  }

  function answerOf(answers, id) {
    const items = answers && Array.isArray(answers.items) ? answers.items : [];
    return items.find((a) => a && a.id === id) || null;
  }

  // The words of one answer: "Sniper, Other — "and it poisons""
  function answerWords(a) {
    if (!a) return "";
    const parts = [];
    if (Array.isArray(a.choices) && a.choices.length) parts.push(a.choices.join(", "));
    if (a.other) parts.push("Other — “" + a.other + "”");
    return parts.join(", ");
  }

  // "Tier: Tier 2 · Role: Sniper, Other — "and it poisons""
  function summary(ask, answers) {
    if (answers && answers.skipped) return "Skipped — the AI decided.";
    const qs = ask && Array.isArray(ask.questions) ? ask.questions : [];
    return qs.map((q) => (q.header || q.id) + ": " + answerWords(answerOf(answers, q.id))).join(" · ");
  }

  // The card for a question set. opts: { disabled, answers, status }. A disabled card shows what was answered (or that it was dropped) and has no buttons.
  function cardHtml(ask, opts) {
    opts = opts || {};
    if (!ask || !Array.isArray(ask.questions) || !ask.questions.length) return "";
    const disabled = !!opts.disabled;
    const id = esc(ask.id == null ? "" : ask.id);
    const parts = ['<form class="wb-ask' + (disabled ? " wb-ask-done" : "") + '" data-ask-id="' + id + '" novalidate>'];
    ask.questions.forEach((q) => {
      const qid = esc(q.id);
      const given = answerOf(opts.answers, q.id);
      const type = q.multi ? "checkbox" : "radio";
      parts.push('<fieldset class="wb-ask-q" data-q="' + qid + '"' + (disabled ? " disabled" : "") + '><legend><span class="wb-ask-head">' + esc(q.header || q.id) + '</span> ' + esc(q.question) + "</legend>");
      (q.options || []).forEach((o, i) => {
        const on = given && Array.isArray(given.choices) && given.choices.indexOf(o.label) >= 0;
        parts.push('<label class="wb-ask-opt"><input type="' + type + '" name="q-' + qid + '" value="' + esc(o.label) + '" data-n="' + (i + 1) + '"' + (on ? " checked" : "") + '>'
          + '<span class="wb-ask-label">' + esc(o.label) + "</span>" + (o.description ? '<span class="wb-ask-desc">' + esc(o.description) + "</span>" : "") + "</label>");
      });
      // the page always offers an Other text box (a question without options is answered here)
      parts.push('<label class="wb-ask-other"><span class="wb-ask-other-label">' + ((q.options || []).length ? "Other" : "Your answer") + '</span><input type="text" name="o-' + qid + '" maxlength="1000" autocomplete="off" value="' + esc(given ? given.other : "") + '"></label>');
      parts.push("</fieldset>");
    });
    if (ask.reason) parts.push('<p class="wb-ask-reason">' + esc(ask.reason) + "</p>");
    if (disabled) {
      const st = opts.status || ask.status || "answered";
      const text = st === "answered" || st === "skipped" ? summary(ask, opts.answers || ask.answers) : st === "superseded" ? "Not answered — you wrote a new message." : st === "cancelled" ? "Stopped." : "";
      if (text) parts.push('<p class="wb-ask-summary">' + esc(text) + "</p>");
    } else {
      parts.push('<label class="wb-ask-note"><span>Note (optional)</span><input type="text" name="note" maxlength="2000" autocomplete="off"></label>');
      parts.push('<div class="wb-ask-actions"><button type="submit" class="wb-ask-send">Send answers</button><button type="button" class="wb-ask-skip">Just answer (skip)</button></div>');
    }
    parts.push("</form>");
    return parts.join("");
  }

  // values: [{ id, choices, other }] (what the page read from the form) and an optional note -> the body of the answer request
  function collect(values, note) {
    const answers = (Array.isArray(values) ? values : []).map((v) => ({
      id: String(v.id), choices: (Array.isArray(v.choices) ? v.choices : []).map(String), other: String(v.other == null ? "" : v.other).trim(),
    }));
    const out = { answers };
    const n = String(note == null ? "" : note).trim();
    if (n) out.note = n;
    return out;
  }

  // Every question needs a choice or an Other text. missing = the ids that have neither.
  function validate(ask, payload) {
    const given = payload && Array.isArray(payload.answers) ? payload.answers : [];
    const missing = [];
    (ask && ask.questions || []).forEach((q) => {
      const a = given.find((x) => x.id === q.id);
      if (!a || (!(a.choices && a.choices.length) && !String(a.other || "").trim())) missing.push(q.id);
    });
    return { ok: missing.length === 0, missing };
  }

  // Keys on a question: 1-4 picks that option, Ctrl/Cmd+Enter sends. ctx: { options (how many the focused question has) }
  function keyAction(e, ctx) {
    const key = typeof e === "string" ? e : e && e.key;
    const mod = typeof e === "object" && e && (e.ctrlKey || e.metaKey);
    if (key === "Enter" && mod) return { type: "submit" };
    if (/^[1-4]$/.test(String(key)) && !mod && ctx && ctx.focusInQuestion !== false) {
      const n = +key;
      if (!ctx || !ctx.options || n <= ctx.options) return { type: "select", n };
    }
    return null;
  }

  const api = { esc, streamState, cardHtml, collect, validate, summary, keyAction };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbAsk = api;
})(typeof window !== "undefined" ? window : globalThis);
