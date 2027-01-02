const test = require("node:test");
const assert = require("node:assert/strict");
const c = require("../../../static/js/workbench-compact.js");

test("a chat opens with its newest page and loads earlier ones in front", () => {
  assert.equal(c.pageQuery(), "?limit=60");
  assert.equal(c.pageQuery(15, 5), "?limit=5&before=15");
  const meta = c.fresh({ messages: new Array(60), start: 83, total: 143, summaries: 1 });
  assert.deepEqual(meta, { start: 83, total: 143, summaries: 1 });
  assert.equal(c.loadEarlierLabel(meta), "Load earlier messages (83 more)");
  assert.equal(c.shownLine(meta, 60), "Showing the newest 60 of 143 messages.");
  const got = c.prepend(["c", "d"], ["a", "b"], { start: 23 });
  assert.deepEqual(got, { messages: ["a", "b", "c", "d"], start: 23 });
  assert.equal(c.loadEarlierLabel({ start: 0 }), "", "nothing earlier, no button");
  assert.equal(c.shownLine(c.fresh({ messages: [1, 2, 3] }), 3), "", "a whole chat says nothing");
});

test("a summary says how many messages it replaces and who wrote it", () => {
  assert.ok(c.isSummary({ auto_summary: true }) && !c.isSummary({ role: "assistant" }) && !c.isSummary(null));
  assert.equal(c.summaryTitle({ auto_summary: true, summarised: 12 }), "Chat summary so far · 12 earlier messages");
  assert.equal(c.summaryTitle({ auto_summary: true, archive_count: 1 }), "Chat summary so far · 1 earlier message");
  assert.match(c.summaryNote({ fallback: true }), /could not write a summary/);
  assert.match(c.summaryNote({ edited: true }), /Edited by you/);
  assert.match(c.summaryNote({}), /Written by the AI/);
  assert.equal(c.foldLabel({ archive_count: 12 }, false), "Show the 12 messages this replaces");
  assert.equal(c.foldLabel({ archive_count: 1 }, true), "Hide the 1 message this replaces");
});

test("Compact now and Undo report plainly, a failed summary is said out loud", () => {
  assert.deepEqual(c.compactResult({ ok: true, compacted: 12 }), { text: "Summarised 12 earlier messages.", undo: true, error: false });
  assert.match(c.compactResult({ ok: true, compacted: 4, fallback: true, why: "the model fell over" }).text, /shortened instead/);
  assert.equal(c.compactResult({ ok: true, compacted: 0, note: "Nothing yet." }).text, "Nothing yet.");
  assert.equal(c.compactResult({ ok: true, compacted: 0 }).undo, false);
  assert.equal(c.compactResult(null).error, true);
  assert.equal(c.undoText({ restored: 12 }), "Restored 12 messages.");
  assert.equal(c.undoText({}), "There is no compaction to undo.");
});

test("the compacting status and the settings line", () => {
  assert.ok(c.isCompacting("Compacting earlier messages…") && !c.isCompacting("Read 3 passages."));
  assert.match(c.settingsLine({ auto_compact: true, compact_at: 70, compact_keep: 10 }), /on: from 70 %.*newest 10/);
  assert.match(c.settingsLine({ auto_compact: false }), /off/);
  assert.match(c.settingsLine({}), /on: from 85 %.*newest 8/);
});

test("a summary says why it was made, what stayed and what was read", () => {
  const lines = c.whyLines({ auto_summary: true, why: { trigger: "auto", history_tokens: 5000, at: 85, budget_tokens: 4096, window: 16384, window_source: "assumed", newest: 8, starred: 1, questions: 0, drafts: 2, unfinished: 0 }, sources: [{ title: "Harbour" }] });
  assert.equal(lines.length, 4);
  assert.match(lines[0], /about 5000 tokens\) passed 85% of its room \(4096 tokens of a 16384-token window/);
  assert.match(lines[1], /16384 tokens were assumed/);
  assert.equal(lines[2], "Kept word for word: newest messages: 8, starred: 1, answers with drafts to review: 2");
  assert.equal(lines[3], "Sources read in the summarised part: Harbour");
  assert.match(c.whyLines({ why: { trigger: "asked", newest: 8 } })[0], /Compact now/);
  assert.deepEqual(c.whyLines({ auto_summary: true }), [], "an older summary has no reason recorded");
});
