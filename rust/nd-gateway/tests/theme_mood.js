'use strict';
// TH-22: how long a page waits before it swaps to a new mood.
const test = require('node:test');
const assert = require('node:assert');
const core = require('../../../static/js/nd-theme-mood.js');

test('the first change is at once, the next not before five seconds', () => {
  assert.strictEqual(core.MIN_GAP_MS, 5000);
  assert.strictEqual(core.waitFor(0, 123456), 0);
  assert.strictEqual(core.waitFor(10000, 11000), 4000);
  assert.strictEqual(core.waitFor(10000, 16000), 0);
});
