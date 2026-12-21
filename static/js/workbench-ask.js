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
    if (a.decide && !(a.choices && a.choices.length) && !a.other) return "you decide";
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
    const confirm = ask.kind === "confirm";   // (WB-35) "Here is what I understood": Looks right, or say what to change
    const change = !!opts.change;     // (WB-34) the GM edits answers already given: Send changes, no Skip
    const assumed = !!opts.assumed;   // (WB-22) a finished answer's assumptions: the recommended options are preselected and Revise sends only what changed
    const id = esc(ask.id == null ? "" : ask.id);
    const anyRec = !disabled && !assumed && !change && ask.questions.some((q) => (q.options || []).some((o) => o && o.recommended));
    const parts = ['<form class="wb-ask' + (disabled ? " wb-ask-done" : "") + '" data-ask-id="' + id + '" novalidate>'];
    // (WB-33) which round of questions this is, when the project allows more than one
    if (ask.round > 0 && ask.rounds >= 2) parts.push('<p class="wb-ask-round">Round ' + (ask.round | 0) + " of " + (ask.rounds | 0) + "</p>");
    // (WB-30) what the world already answered is not asked: one folded line says what was taken from it
    const lore = Array.isArray(ask.assumed_from_lore) ? ask.assumed_from_lore.filter((l) => l && l.question && l.answer) : [];
    if (lore.length) parts.push('<details class="wb-ask-lore"><summary>Taken from your world (' + lore.length + ")</summary><ul>" + lore.map((l) => "<li>" + esc(l.question) + " → <b>" + esc(l.answer) + "</b>" + (l.source ? " <span class=\"wb-ask-src\">(" + esc(l.source) + ")</span>" : "") + "</li>").join("") + "</ul></details>");
    if (anyRec) parts.push('<div class="wb-ask-top"><button type="button" class="wb-ask-accept" title="Answer every question with the option marked ★ (the AI decides the ones without one)">Accept recommended</button></div>');
    const optParts = [];
    let optOpen = false;
    ask.questions.forEach((q) => {
      const out = q.optional ? optParts : parts;
      const qid = esc(q.id);
      const given = answerOf(opts.answers, q.id);
      const type = q.multi ? "checkbox" : "radio";
      out.push('<fieldset class="wb-ask-q" data-q="' + qid + '"' + (disabled ? " disabled" : "") + '><legend><span class="wb-ask-head">' + esc(q.header || q.id) + '</span> ' + esc(q.question) + "</legend>" + (q.why ? '<p class="wb-ask-why">' + esc(q.why) + "</p>" : ""));
      if (q.optional && (disabled || (given && ((given.choices && given.choices.length) || given.other || given.decide)))) optOpen = true;
      (q.options || []).forEach((o, i) => {
        // a recommended option is preselected until the GM answers this question (an answered card shows only what was chosen)
        const touched = !!(given && ((given.choices && given.choices.length) || given.other || given.decide));
        const on = touched ? (Array.isArray(given.choices) && given.choices.indexOf(o.label) >= 0) : (!disabled && !!o.recommended);
        out.push('<label class="wb-ask-opt"><input type="' + type + '" name="q-' + qid + '" value="' + esc(o.label) + '" data-n="' + (i + 1) + '"' + (on ? " checked" : "") + '>'
          + '<span class="wb-ask-label">' + esc(o.label) + "</span>" + (o.recommended && !disabled ? '<span class="wb-ask-rec" title="The AI would pick this">★ recommended</span>' : "") + (o.entity_id ? '<span class="wb-ask-kind" title="An entity of this world">' + esc(o.kind || "entity") + "</span>" : "") + (o.description ? '<span class="wb-ask-desc">' + esc(o.description) + "</span>" : "") + "</label>" + (o.entity_id ? '<a class="wb-ask-open" href="/entity/' + (o.entity_id | 0) + '" target="_blank" rel="noopener" title="Open this entity in a new tab" aria-label="Open ' + esc(o.label) + '">↗</a>' : ""));
      });
      // "You decide": the AI picks and says what it picked
      if (!disabled && !confirm && (q.options || []).length) out.push('<label class="wb-ask-decide"><input type="checkbox" name="d-' + qid + '"' + (given && given.decide ? " checked" : "") + '><span>You decide</span></label>');
      // (WB-18) "Remember": this answer is kept for the project and the AI stops asking it (the Take question is never remembered)
      if (!disabled && q.id !== "take" && !confirm) out.push('<label class="wb-ask-remember"><input type="checkbox" name="r-' + qid + '"><span>Always (remember for this project)</span></label>');
      // the page always offers an Other text box (a question without options is answered here)
      out.push('<label class="wb-ask-other"><span class="wb-ask-other-label">' + (confirm ? "What should change?" : (q.options || []).length ? "Other" : "Your answer") + '</span><input type="text" name="o-' + qid + '" maxlength="1000" autocomplete="off" value="' + esc(given ? given.other : "") + '"></label>');
      out.push("</fieldset>");
    });
    // (WB-31) the minor questions are folded: the card opens with the few that matter
    if (optParts.length) parts.push('<details class="wb-ask-optgroup"' + (optOpen ? " open" : "") + '><summary>Optional (' + optParts.filter((x) => x.indexOf("<fieldset") === 0).length + ")</summary>" + optParts.join("") + "</details>");
    if (ask.reason) parts.push('<p class="wb-ask-reason">' + esc(ask.reason) + "</p>");
    if (disabled) {
      const st = opts.status || ask.status || "answered";
      const text = st === "answered" || st === "skipped" ? summary(ask, opts.answers || ask.answers) : st === "superseded" ? "Not answered — you wrote a new message." : st === "cancelled" ? "Stopped." : "";
      if (text) parts.push('<p class="wb-ask-summary">' + esc(text) + "</p>");
    } else {
      parts.push('<label class="wb-ask-note"><span>Note (optional)</span><input type="text" name="note" maxlength="2000" autocomplete="off"></label>');
      parts.push(assumed || change ? '<div class="wb-ask-actions"><button type="submit" class="wb-ask-send">' + (change ? "Send the changes" : "Revise the answer") + "</button>" + (change ? '<button type="button" class="wb-ask-cancel-change">Cancel</button>' : "") + "</div>" : '<div class="wb-ask-actions"><button type="submit" class="wb-ask-send">Send answers</button><button type="button" class="wb-ask-skip">Skip these, just continue</button>' + (opts.dismiss ? '<button type="button" class="wb-ask-dismiss" title="Close the questions without answering and keep chatting">Dismiss</button>' : "") + '</div>');
      parts.push('<p class="wb-ask-error" role="alert" hidden></p>');
      if (!assumed && !change) parts.push('<p class="wb-ask-optional">Leave a question empty and the AI decides it.</p>');
    }
    parts.push("</form>");
    return parts.join("");
  }

  // values: [{ id, choices, other }] (what the page read from the form) and an optional note -> the body of the answer request
  function collect(values, note) {
    const answers = (Array.isArray(values) ? values : []).map((v) => ({
      id: String(v.id), choices: (Array.isArray(v.choices) ? v.choices : []).map(String), other: String(v.other == null ? "" : v.other).trim(),
    }));
    (Array.isArray(values) ? values : []).forEach((v, i) => { if (v && v.decide) { answers[i].decide = true; answers[i].choices = []; } });
    const out = { answers };
    const n = String(note == null ? "" : note).trim();
    if (n) out.note = n;
    return out;
  }

  // (WB-29) A question may stay open (the AI decides it), so a card can never trap the GM: one answer, or a note, is enough. missing = the ids left open.
  function validate(ask, payload) {
    const given = payload && Array.isArray(payload.answers) ? payload.answers : [];
    const missing = [];
    (ask && ask.questions || []).forEach((q) => {
      const a = given.find((x) => x.id === q.id);
      if (!a || (!(a.choices && a.choices.length) && !String(a.other || "").trim() && !a.decide)) missing.push(q.id);
    });
    const total = (ask && ask.questions || []).length;
    const note = payload && String(payload.note || "").trim();
    return { ok: missing.length < total || !!note, missing };
  }
  const NOTHING = "Pick or type at least one answer, write a note, skip the questions or dismiss them.";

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


  // ── questions the model wrote as plain text (mirrors ask.rs scan_prose_questions) ──
  const NUM = /^\s*(\d{1,2})[.)]\s+/;
  const BULLET = /^\s*[-•*–—]\s+/;
  const strip = (l) => String(l).replace(/\*\*/g, "").replace(/\*/g, "").replace(/^[>\s]+/, "").trim();
  const isQ = (l) => { let t = strip(l); t = t.replace(NUM, "").replace(BULLET, ""); return /[?？]\s*$/.test(t); };
  const optOf = (l) => { const t = String(l).trim(); let m = /^\p{L}[.)]\s+(.*)$/u.exec(t); if (m) return strip(m[1]); m = BULLET.exec(t); return m ? strip(t.replace(BULLET, "")) : null; };
  const isHeader = (l) => { const t = strip(l).toLowerCase(); return /:$/.test(t) && /^(question|вопрос|a few questions|уточн|clarif|to decide)/.test(t); };
  // { rest, ask } when the text ends with a run of question lines (numbered or not, with a)/- option lines), else null
  function fromProse(text) {
    const lines = String(text || "").split("\n");
    let end = lines.length;
    while (end > 0 && !lines[end - 1].trim()) end--;
    let i = end;
    while (i > 0 && (!lines[i - 1].trim() || isQ(lines[i - 1]) || optOf(lines[i - 1]) !== null)) i--;
    let first = -1;
    for (let k = i; k < end; k++) if (isQ(lines[k])) { first = k; break; }
    if (first < 0) return null;
    let start = first, above = first;
    while (above > 0 && !lines[above - 1].trim()) above--;
    if (above > 0 && isHeader(lines[above - 1])) start = above - 1;
    const qs = [];
    for (let k = first; k < end; k++) {
      const l = lines[k];
      if (!l.trim()) continue;
      if (isQ(l)) qs.push({ q: strip(l).replace(NUM, "").replace(BULLET, ""), opts: [] });
      else if (qs.length) { const o = optOf(l); if (o) qs[qs.length - 1].opts.push(o); }
    }
    const questions = qs.slice(0, 4).map((x, n) => ({
      id: "q" + (n + 1), header: x.q.replace(/[?:.,\s]+$/, "").slice(0, 16), question: x.q.slice(0, 300), multi: false,
      options: x.opts.length >= 2 ? x.opts.slice(0, 4).map((o) => ({ label: o.slice(0, 60), description: "" })) : [],
    }));
    if (!questions.length) return null;
    return { rest: lines.slice(0, start).join("\n").trim(), ask: { id: "prose", questions } };
  }
  // The message sent for answers to prose questions: where it continues from, then each question and its answer
  function proseAnswerText(ask, payload, from) {
    const out = [from ? "Continuing from " + from + ". My answers:" : "My answers:"];
    (ask.questions || []).forEach((q, n) => {
      const a = ((payload && payload.answers) || []).find((x) => x.id === q.id) || {};
      const parts = (a.choices || []).slice();
      if (a.other) parts.push(a.other);
      out.push((n + 1) + ". " + q.question + " → " + parts.join(", "));
    });
    if (payload && payload.note) out.push("Note: " + payload.note);
    return out.join("\n");
  }

  // ── (WB-38) phone cards: one question per screen, and a microphone in each free-text field ──
  const PHONE_QUERY = "(max-width: 480px)";
  // The steps of a card: which one is showing, what Back/Next do, and the label ("2 of 4"). Pure, so it is tested without a page.
  function stepModel(count, at) {
    const n = Math.max(0, count | 0);
    const i = Math.min(Math.max(0, at | 0), Math.max(0, n - 1));
    return { count: n, at: i, label: n ? (i + 1) + " of " + n : "", hasBack: i > 0, hasNext: i < n - 1, last: i >= n - 1, back: Math.max(0, i - 1), next: Math.min(Math.max(0, n - 1), i + 1) };
  }
  // Make a rendered card friendly to a thumb: on a phone (or when forced) show one question at a time with Back / Next and a row of dots; the Send bar stays
  // at the bottom. Every question is still answerable: leaving one empty is allowed, so Next never blocks. Dictation buttons go next to the text fields.
  function enhance(form, opts) {
    if (!form || form.dataset.enhanced) return;
    form.dataset.enhanced = "1";
    opts = opts || {};
    const doc = form.ownerDocument;
    if (opts.dictation !== false && typeof window !== "undefined" && window.ndDictation) {
      form.querySelectorAll('input[type="text"]').forEach((inp) => {
        const b = doc.createElement("button");
        b.type = "button"; b.className = "wb-ask-mic"; b.textContent = "🎤"; b.setAttribute("aria-label", "Dictate");
        inp.insertAdjacentElement("afterend", b);
        window.ndDictation.attach(inp, b, { onError: () => {} });
      });
    }
    const sets = Array.prototype.slice.call(form.querySelectorAll("fieldset.wb-ask-q"));
    const phone = opts.force || (typeof window !== "undefined" && window.matchMedia && window.matchMedia(PHONE_QUERY).matches);
    if (!phone || sets.length < 2) return;
    form.classList.add("wb-ask-stepped");
    form.querySelectorAll("details.wb-ask-optgroup").forEach((d) => { d.open = true; });
    const nav = doc.createElement("div");
    nav.className = "wb-ask-steps";
    nav.innerHTML = '<button type="button" class="wb-ask-back">Back</button><span class="wb-ask-dots" aria-hidden="true"></span><span class="wb-ask-stepno" aria-live="polite"></span><button type="button" class="wb-ask-next">Next</button>';
    const actions = form.querySelector(".wb-ask-actions");
    if (actions) actions.parentNode.insertBefore(nav, actions); else form.appendChild(nav);
    const note = form.querySelector(".wb-ask-note"), optional = form.querySelector(".wb-ask-optional");
    let at = 0;
    const show = (to) => {
      const m = stepModel(sets.length, to);
      at = m.at;
      sets.forEach((f, k) => { f.hidden = k !== at; });
      const dots = nav.querySelector(".wb-ask-dots");
      dots.innerHTML = sets.map((_, k) => '<i class="' + (k === at ? "on" : "") + '"></i>').join("");
      nav.querySelector(".wb-ask-stepno").textContent = m.label;
      nav.querySelector(".wb-ask-back").disabled = !m.hasBack;
      nav.querySelector(".wb-ask-next").disabled = !m.hasNext;
      // the note and the Send bar belong to the last screen; Send is always reachable on a phone through the sticky bar
      if (note) note.hidden = !m.last;
      if (optional) optional.hidden = !m.last;
    };
    nav.querySelector(".wb-ask-back").onclick = () => show(stepModel(sets.length, at).back);
    nav.querySelector(".wb-ask-next").onclick = () => show(stepModel(sets.length, at).next);
    show(0);
  }

  const api = { stepModel, enhance, fromProse, proseAnswerText, esc, streamState, cardHtml, collect, validate, summary, keyAction, NOTHING };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbAsk = api;
})(typeof window !== "undefined" ? window : globalThis);
