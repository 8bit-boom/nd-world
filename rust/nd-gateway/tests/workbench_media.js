const test = require("node:test");
const assert = require("node:assert/strict");
const m = require("../../../static/js/workbench-media.js");

test("the coverage line says how much is read, waiting and unreadable, and why", () => {
  assert.equal(m.coverageLine({ total: 0 }), "No pictures or recordings on entities yet.");
  assert.equal(m.coverageLine({ total: 1, read: 1 }), "1 picture or recording: 1 read.");
  const line = m.coverageLine({ total: 12, read: 7, pending: 3, unreadable: 2, reasons: [{ reason: "a web address, not an uploaded file", count: 2 }], name_only: 1 });
  assert.equal(line, "12 pictures and recordings: 7 read, 3 waiting, 2 can't be read (a web address, not an uploaded file), 1 video with only a name.");
  assert.equal(m.coverageLine(null), "No pictures or recordings on entities yet.");
});

test("the progress line follows the job from running to done", () => {
  assert.equal(m.progressLine(null), "");
  assert.equal(m.progressLine({ status: "running", result: { done: 3, total: 25 } }), "Reading media… 3/25");
  assert.equal(m.progressLine({ status: "running", result: {} }), "Reading media… 0/?");
  assert.equal(m.progressLine({ status: "cancelled", result: { read: 4 } }), "Media read cancelled (4 kept).");
  assert.equal(m.progressLine({ status: "error", error: "Stopped by a server restart. Run it again.", result: {} }), "Media read stopped: Stopped by a server restart. Run it again.");
  const done = m.progressLine({ status: "completed", result: { read: 5, total: 7, skipped: [{}, {}], remaining: 4, notes: ["The loaded Studio model is not vision-capable."] } });
  assert.equal(done, "Read 5 of 7 (2 skipped). 4 still unread: run it again. The loaded Studio model is not vision-capable.");
});

test("the run size is a whole number from 1 up to the cap", () => {
  assert.equal(m.perRun("", 25, 100), 25);
  assert.equal(m.perRun("abc", 25, 100), 25);
  assert.equal(m.perRun("0", 25, 100), 25);
  assert.equal(m.perRun("40", 25, 100), 40);
  assert.equal(m.perRun("999", 25, 100), 100);
});
