const test = require("node:test");
const assert = require("node:assert/strict");
const preview = require("../../../static/js/restore-preview.js");

test("restore estimates use readable binary units", () => {
  assert.equal(preview.formatBytes(0), "0 B");
  assert.equal(preview.formatBytes(1024), "1 KiB");
  assert.equal(preview.formatBytes(10 * 1024 * 1024), "10 MiB");
});
