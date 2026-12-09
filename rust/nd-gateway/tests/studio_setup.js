"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { steps, allDone } = require("../../../static/js/studio-setup.js");

const ids = (l) => l.filter((x) => !x.ok).map((x) => x.id);

test("a fresh install is missing the key first", () => {
  const l = steps({ configured: false }, { status: "error" }, {});
  assert.deepEqual(l.map((x) => x.id), ["key", "accepted", "answering", "chat_model"]);
  assert.equal(l[0].ok, false);
  assert.equal(allDone(l), false);
  assert.equal(l[0].href, "#llm-api-key");
});

test("a rejected key is not accepted", () => {
  const l = steps({ configured: true, key_failed: true }, { status: "ok", loaded_models: ["m"] }, {});
  assert.deepEqual(ids(l), ["accepted"]);
});

test("Studio answering with no loaded model lacks the chat model", () => {
  const l = steps({ configured: true }, { status: "ok", loaded_models: [] }, {});
  assert.deepEqual(ids(l), ["chat_model"]);
  assert.equal(l[3].href, "#cl-card");
});

test("everything present is done", () => {
  const l = steps({ configured: true, key_failed: false }, { status: "ok", loaded_models: ["qwen"] }, { tts_model: "x" });
  assert.equal(allDone(l), true);
});

test("missing inputs never throw", () => {
  const l = steps(null, null, null);
  assert.equal(l.length, 4);
  assert.equal(allDone(l), false);
  assert.equal(allDone(null), false);
});
