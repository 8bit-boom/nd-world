"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const c = require("../../../static/js/composer-memory.js");

function storage() {
  const values = new Map();
  return { getItem: (k) => values.has(k) ? values.get(k) : null, setItem: (k, v) => values.set(k, v), removeItem: (k) => values.delete(k) };
}

test("keys are separate per scope, user and project; no user means no key", () => {
  assert.notEqual(c.key("ai", 1), c.key("wb", 1));
  assert.notEqual(c.key("ai", 1), c.key("ai", 2));
  assert.notEqual(c.key("wb", 1, 5), c.key("wb", 1, 6));
  assert.equal(c.key("ai", ""), "");
  assert.equal(c.key("ai", null), "");
  const s = storage();
  assert.equal(c.save(s, "", "hello"), "");
  assert.equal(c.read(s, ""), "");
});

test("save trims, caps at 8000 and removes when empty", () => {
  const s = storage(), k = c.key("ai", 1);
  assert.equal(c.save(s, k, "  hi  "), "hi");
  assert.equal(c.read(s, k), "hi");
  assert.equal(c.save(s, k, "x".repeat(9000)).length, 8000);
  c.save(s, k, "   ");
  assert.equal(s.getItem(k), null);
  c.save(s, k, "again");
  c.clear(s, k);
  assert.equal(c.read(s, k), "");
});

test("lastUser skips assistant and attachment-only entries", () => {
  assert.equal(c.lastUser([{ role: "user", content: "first" }, { role: "assistant", content: "a" }, { role: "user", content: "second" }, { role: "assistant", content: "b" }]), "second");
  assert.equal(c.lastUser([{ role: "user", content: "q" }, { role: "user", content: [{ type: "image" }] }, { role: "user" }]), "q");
  assert.equal(c.lastUser([]), "");
  assert.equal(c.lastUser(null), "");
});

test("a throwing storage is safe", () => {
  const bad = { getItem() { throw new Error("x"); }, setItem() { throw new Error("x"); }, removeItem() { throw new Error("x"); } };
  assert.equal(c.read(bad, "k"), "");
  assert.equal(c.save(bad, "k", "t"), "");
  c.clear(bad, "k");
});
