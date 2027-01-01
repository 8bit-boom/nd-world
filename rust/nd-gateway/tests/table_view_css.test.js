"use strict";
const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const css = fs.readFileSync(require("node:path").join(__dirname, "../../../static/style.css"), "utf8");

test("the table view's name cell stays a table cell", () => {
  const rule = css.match(/\.stat-table \.col-name \{([^}]*)\}/);
  assert.ok(rule);
  assert.doesNotMatch(rule[1], /display\s*:/);
});
