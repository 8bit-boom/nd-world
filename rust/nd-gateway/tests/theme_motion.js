// Node test of the emblem pause helper (static/js/nd-theme-motion.js). Run: node --test rust/nd-gateway/tests/theme_motion.js
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const core = require("../../../static/js/nd-theme-motion.js");

test("the emblem runs only while the tab is shown and the hero is on screen", () => {
  assert.equal(core.shouldRun({ visible: true, hidden: false }), true);
  assert.equal(core.shouldRun({ visible: false, hidden: false }), false);
  assert.equal(core.shouldRun({ visible: true, hidden: true }), false);
  assert.equal(core.shouldRun({ visible: false, hidden: true }), false);
});

test("an unknown state does not stop the emblem, a missing one does", () => {
  assert.equal(core.shouldRun({}), true);
  assert.equal(core.shouldRun(null), false);
});
