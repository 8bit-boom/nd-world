const test = require("node:test");
const assert = require("node:assert/strict");
const b = require("../../../static/js/workbench-budget.js");

test("a known window gives evidence a share by effort and a bigger per-source cut when there is room", () => {
  const low = b.plan(65536, "low"), high = b.plan(65536, "high");
  assert.equal(low.dynamic, true);
  assert.ok(high.evidenceTokens > low.evidenceTokens && high.evidenceTokens <= 60000);
  assert.equal(low.perSource, 3);
  assert.equal(b.plan(16384, "low").perSource, 2);
  assert.equal(b.plan(0, "high").dynamic, false, "an unknown window keeps the old fixed behaviour");
  assert.equal(b.plan(4096, "high").dynamic, false);
});

test("history keeps the newest turns that fit and condenses the rest instead of dropping it", () => {
  const msgs = [];
  for (let i = 0; i < 20; i++) { msgs.push({ role: "user", content: "Question " + i + " " + "x".repeat(200) }); msgs.push({ role: "assistant", content: "Answer " + i + " " + "y".repeat(2000) }); }
  const r = b.fitHistory(msgs, 4000);
  assert.ok(r.kept.length >= 2 && r.kept.length < msgs.length);
  assert.equal(r.kept[r.kept.length - 1], msgs[msgs.length - 1], "the newest message is always kept");
  assert.ok(r.used <= 4200);
  assert.ok(r.digest.includes("Q: Question") && r.digest.length < 4000, "older turns survive as a short digest");
  const tiny = b.fitHistory(msgs.slice(0, 2), 10);
  assert.equal(tiny.kept.length, 2, "at least the last two messages are kept");
  assert.equal(tiny.digest, "");
});
