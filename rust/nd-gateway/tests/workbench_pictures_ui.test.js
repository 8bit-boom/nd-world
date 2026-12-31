"use strict";
const test = require("node:test");
const assert = require("node:assert");
const p = require("../../../static/js/workbench-pictures.js");
const tags = require("../../../static/js/workbench-tags.js");

test("pictures that were looked at are listed first, and every state has a word", () => {
  const list = [{ state: "limit", url: "a" }, { state: "looked", url: "b" }, { state: "failed", url: "c" }, { state: "known", url: "d" }];
  assert.deepStrictEqual(p.sorted(list).map((x) => x.url), ["b", "d", "a", "c"]);
  ["looked", "known", "limit", "blind", "skipped", "failed", "off"].forEach((s) => assert.ok(p.STATE[s], s));
  ["portrait", "text", "kept", "note"].forEach((s) => assert.ok(p.PLACE[s], s));
  assert.ok(tags.mentionAt("@Ma", 3));
});
