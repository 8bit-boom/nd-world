"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const core = require("../../../static/js/settings-onepage.js");

const tabs = ["options", "visibility", "system", "navigation", "diagnostics"];

test("hashTarget separates tabs, anchors and junk", () => {
  assert.deepEqual(core.hashTarget("#system", tabs), { tab: "system" });
  assert.deepEqual(core.hashTarget("system", tabs), { tab: "system" });
  assert.deepEqual(core.hashTarget("#cl-card", tabs), { id: "cl-card" });
  assert.equal(core.hashTarget("", tabs), null);
  assert.equal(core.hashTarget("#", tabs), null);
  assert.equal(core.hashTarget("#%E0%A4", tabs), null);
});

test("searchMode picks onepage, all or tab", () => {
  assert.equal(core.searchMode(true, ""), "onepage");
  assert.equal(core.searchMode(false, "  "), "tab");
  assert.equal(core.searchMode(false, "kv"), "all");
});

test("matches needs every word", () => {
  assert.equal(core.matches("Chat model memory & context", "memory kv"), false);
  assert.equal(core.matches("Chat model memory & context", "memory context"), true);
});

test("slug makes short anchor ids", () => {
  assert.equal(core.slug("💾 Detected hardware"), "detected-hardware");
  assert.equal(core.slug("System & integrations"), "system-integrations");
  assert.equal(core.slug(""), "section");
  assert.ok(core.slug("word ".repeat(20)).length <= 40);
});
