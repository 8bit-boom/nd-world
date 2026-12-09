const test = require("node:test");
const assert = require("node:assert/strict");
const memory = require("../../../static/js/workbench-input-memory.js");

function storage() {
  const values = new Map();
  return {
    getItem: (key) => values.has(key) ? values.get(key) : null,
    setItem: (key, value) => values.set(key, value),
    removeItem: (key) => values.delete(key)
  };
}

test("agent goals are isolated by user and project and survive switching", () => {
  const store = storage();
  memory.save(store, 7, 11, "Audit the harbor");
  memory.save(store, 7, 12, "Find missing NPC links");
  memory.save(store, 8, 11, "Different user's goal");
  assert.equal(memory.read(store, 7, 11), "Audit the harbor");
  assert.equal(memory.read(store, 7, 12), "Find missing NPC links");
  assert.equal(memory.read(store, 8, 11), "Different user's goal");
});

test("empty, malformed and cleared goals are safe", () => {
  const store = storage();
  assert.equal(memory.read(store, 7, 0), "");
  memory.save(store, 7, 11, "   ");
  assert.equal(memory.read(store, 7, 11), "");
  memory.save(store, 7, 11, "Keep this");
  memory.clear(store, 7, 11);
  assert.equal(memory.read(store, 7, 11), "");
  assert.equal(memory.read({ getItem() { throw new Error("blocked"); } }, 7, 11), "");
});

test("Deep read and Extra passes flags are per project and per name", () => {
  const store = storage();
  memory.saveFlag(store, "deep", 5, true);
  memory.saveFlag(store, "extra_passes", 5, true);
  memory.saveFlag(store, "deep", 6, false);
  assert.equal(memory.readFlag(store, "deep", 5), true);
  assert.equal(memory.readFlag(store, "extra_passes", 5), true);
  assert.equal(memory.readFlag(store, "deep", 6), false);
  memory.saveFlag(store, "deep", 5, false);
  assert.equal(memory.readFlag(store, "deep", 5), false);
  assert.equal(store.getItem("wb_flag:deep:5"), null);
  assert.equal(memory.readFlag(store, "extra_passes", 5), true);
  memory.saveFlag(store, "Bad Name!", 5, true);
  memory.saveFlag(store, "deep", "", true);
  assert.equal(memory.readFlag(store, "Bad Name!", 5), false);
  assert.equal(memory.readFlag(store, "deep", ""), false);
  assert.equal(store.getItem("wb_flag:deep:"), null);
  const bad = { getItem() { throw new Error("x"); }, setItem() { throw new Error("x"); }, removeItem() { throw new Error("x"); } };
  assert.equal(memory.readFlag(bad, "deep", 5), false);
  memory.saveFlag(bad, "deep", 5, true);
});
