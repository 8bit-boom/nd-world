"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { running } = require("../../../static/js/studio-ops.js");

const ops = [
  { id: "a1", kind: "audio", state: "running", started_at: 10 },
  { id: "a2", kind: "audio", state: "running", started_at: 20 },
  { id: "c1", kind: "chat_load", state: "running", started_at: 30 },
  { id: "x1", state: "exporting", started_at: 5 },
  { id: "a3", kind: "audio", state: "done", started_at: 99 },
  { id: "x2", state: "failed", started_at: 98 },
];

test("the newest running op of the asked kind wins", () => {
  assert.equal(running(ops, "audio").id, "a2");
  assert.equal(running(ops, "chat_load").id, "c1");
});

test("an export row without kind matches export", () => {
  assert.equal(running(ops, "export").id, "x1");
});

test("done and failed ops are ignored", () => {
  assert.equal(running([{ kind: "audio", state: "done" }, { state: "failed" }], "audio"), null);
  assert.equal(running([{ state: "failed" }], "export"), null);
});

test("accepts {ops: [...]} and a bare array", () => {
  assert.equal(running({ ops }, "audio").id, "a2");
  assert.equal(running(ops, "audio").id, "a2");
});

test("null and garbage give null", () => {
  for (const g of [null, undefined, 5, "x", {}, [null, 3, "x"]]) assert.equal(running(g, "audio"), null);
});
