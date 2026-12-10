const test = require("node:test");
const assert = require("node:assert");
const { keyboardInset } = require("../../../static/js/keyboard-inset.js");

test("keyboardInset", () => {
  assert.strictEqual(keyboardInset(800, 800, 0), 0);
  assert.strictEqual(keyboardInset(800, 500, 0), 300);
  assert.strictEqual(keyboardInset(800, 500, 50), 250);
  assert.strictEqual(keyboardInset(800, 900, 0), 0);
  assert.strictEqual(keyboardInset(800, 700, 200), 0);
});
