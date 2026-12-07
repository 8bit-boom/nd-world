const test = require("node:test");
const assert = require("node:assert/strict");
const modal = require("../../../static/js/nd-modal.js");

test("modal Tab order wraps in both directions", () => {
  assert.equal(modal.nextTab(0, 3, false), 1);
  assert.equal(modal.nextTab(2, 3, false), 0);
  assert.equal(modal.nextTab(0, 3, true), 2);
  assert.equal(modal.nextTab(-1, 3, false), 0);
  assert.equal(modal.nextTab(-1, 3, true), 2);
  assert.equal(modal.nextTab(0, 0, false), -1);
});
