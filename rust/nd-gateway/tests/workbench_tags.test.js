"use strict";
// The pure parts of tagging primary entries in the Workbench chat: the "@name" being typed, taking it out of the message, the list of tags.
const test = require("node:test");
const assert = require("node:assert");
const path = require("node:path");
const T = require(path.join(__dirname, "../../../static/js/workbench-tags.js"));
const at = (s) => T.mentionAt(s, s.length);

test("a mention is an @ at the start or after a space, with a short name", () => {
  assert.deepStrictEqual(at("@"), { start: 0, query: "" });
  assert.deepStrictEqual(at("tell me about @Iron Gu"), { start: 14, query: "Iron Gu" });
  assert.deepStrictEqual(at("про (@Мар"), { start: 5, query: "Мар" });
  for (const s of ["mail me at a@b", "see @Mara.", "@ Mara", "@one two three four five", "@Mara\nand", "no mention", "@" + "x".repeat(41)]) assert.strictEqual(at(s), null, s);
  assert.deepStrictEqual(T.mentionAt("@Ma and more", 3), { start: 0, query: "Ma" });
});

test("the typed mention leaves the message without a double space", () => {
  assert.deepStrictEqual(T.without("ask @Mar now", { start: 4 }, 8), { text: "ask now", caret: 4 });
  assert.deepStrictEqual(T.without("@Mar", { start: 0 }, 4), { text: "", caret: 0 });
});

test("an entry is tagged once, up to the limit", () => {
  let tags = T.add([], { id: 1, name: "A", kind: "npc", aliases: "x" });
  assert.deepStrictEqual(T.add(tags, { id: 1, name: "A" }), tags);
  assert.deepStrictEqual(tags, [{ id: 1, name: "A", kind: "npc" }]);
  for (let i = 2; i < 20; i++) tags = T.add(tags, { id: i, name: "n" + i, kind: "k" });
  assert.strictEqual(tags.length, T.MAX);
});
