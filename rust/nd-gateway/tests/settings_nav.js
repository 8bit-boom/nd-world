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
