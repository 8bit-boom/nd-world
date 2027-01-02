"use strict";
// (WB-46) Long chats that compress themselves: the page's pure logic (paging, the summary message, the words of the status and the buttons).
// The server decides what to summarise (rust/nd-gateway/src/world_workbench/compact.rs); this file only says what the page shows. Shared with the node tests.
(function (root) {
  const PAGE = 60;   // the newest messages a chat opens with, and each "Load earlier"

  function isSummary(m) { return !!(m && m.auto_summary === true); }

  // GET …/chats/{cid}: the newest PAGE messages; ?before=N loads the PAGE before message N
  function pageQuery(before, limit) {
    const q = ["limit=" + (limit || PAGE)];
    if (before != null) q.push("before=" + before);
    return "?" + q.join("&");
  }

  // the chat as the page holds it: the loaded messages, where they start, how many there are
  function fresh(r) {
    const msgs = (r && r.messages) || [];
    return { start: r && r.start != null ? r.start : 0, total: r && r.total != null ? r.total : msgs.length, summaries: (r && r.summaries) || 0 };
  }

  function loadEarlierLabel(meta) {
    const n = meta.start;
    if (!n) return "";
    return "Load earlier messages (" + n + " more)";
  }

  // older messages go in front of the ones shown; the new start is what the server said
  function prepend(current, older, meta) {
    return { messages: older.concat(current), start: meta.start };
  }

  function shownLine(meta, shown) {
    if (!meta.start) return "";
    return "Showing the newest " + shown + " of " + meta.total + " messages.";
  }

  function summaryTitle(m) {
    const n = m.summarised || m.archive_count || 0;
    return "Chat summary so far" + (n ? " · " + n + " earlier message" + (n === 1 ? "" : "s") : "");
  }

  function summaryNote(m) {
    if (m.fallback) return "The AI could not write a summary, so the oldest messages were shortened instead. You can edit this text.";
    if (m.edited) return "Edited by you. The AI reads this text instead of the earlier messages.";
    return "Written by the AI. The AI reads this text instead of the earlier messages; you can edit it.";
  }

  // why it happened and what was left alone (the server records it); `t` translates a fixed phrase
  function whyLines(m, t) {
    const w = m && m.why, say = (s, v) => Object.keys(v || {}).reduce((out, k) => out.split("{" + k + "}").join(v[k]), t ? t(s) : s);
    const lines = [];
    if (w) {
      if (w.trigger === "asked") lines.push(say("Why: you pressed Compact now."));
      else lines.push(say("Why: the history (about {n} tokens) passed {at}% of its room ({budget} tokens of a {window}-token window).", { n: w.history_tokens, at: w.at, budget: w.budget_tokens, window: w.window }));
      if (w.window_source === "assumed") lines.push(say("The model's window is not known, so {window} tokens were assumed.", { window: w.window }));
      const kept = [say("newest messages: {n}", { n: w.newest })];
      if (w.starred) kept.push(say("starred: {n}", { n: w.starred }));
      if (w.questions) kept.push(say("open questions: {n}", { n: w.questions }));
      if (w.drafts) kept.push(say("answers with drafts to review: {n}", { n: w.drafts }));
      if (w.unfinished) kept.push(say("unfinished: {n}", { n: w.unfinished }));
      lines.push(say("Kept word for word") + ": " + kept.join(", "));
    }
    const src = (m && m.sources) || [];
    if (src.length) lines.push(say("Sources read in the summarised part") + ": " + src.map((s) => s.title).join("; "));
    return lines;
  }

  function foldLabel(m, open) {
    const n = m.archive_count || m.summarised || 0;
    return (open ? "Hide" : "Show") + " the " + n + " message" + (n === 1 ? "" : "s") + " this replaces";
  }

  // the result of Compact now → the line under the chat, and whether Undo is offered
  function compactResult(r) {
    if (!r || r.ok === false) return { text: (r && r.detail) || "Could not compact the chat.", undo: false, error: true };
    if (!r.compacted) return { text: r.note || "There is nothing to compact yet.", undo: false, error: false };
    if (r.fallback) return { text: "Could not get a summary" + (r.why ? " (" + r.why + ")" : "") + ", so " + r.compacted + " earlier messages were shortened instead.", undo: true, error: false };
    return { text: "Summarised " + r.compacted + " earlier message" + (r.compacted === 1 ? "" : "s") + ".", undo: true, error: false };
  }

  // the status the page shows while the server compacts before answering (the turn's note)
  function isCompacting(note) { return /^Compacting earlier messages/.test(note || ""); }

  function undoText(r) {
    return r && r.restored ? "Restored " + r.restored + " message" + (r.restored === 1 ? "" : "s") + "." : "There is no compaction to undo.";
  }

  // the settings line: "Auto-compact long chats: on, at 85 % of the history budget, newest 8 kept"
  function settingsLine(s) {
    const on = s.auto_compact !== false;
    return on ? "Auto-compact is on: from " + (s.compact_at || 85) + " % of the history budget, the newest " + (s.compact_keep || 8) + " messages stay whole." : "Auto-compact is off: only the newest messages that fit are sent.";
  }

  const api = { PAGE, isSummary, pageQuery, fresh, loadEarlierLabel, prepend, shownLine, summaryTitle, summaryNote, whyLines, foldLabel, compactResult, isCompacting, undoText, settingsLine };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbCompact = api;
})(typeof window !== "undefined" ? window : globalThis);
