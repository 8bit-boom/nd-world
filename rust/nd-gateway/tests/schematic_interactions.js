const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");

const script = fs.readFileSync(path.join(__dirname, "../../../static/js/schematic-interactions.js"), "utf8");
const sandbox = { module: { exports: {} }, exports: {}, console };
vm.runInNewContext(script, sandbox);
const interactions = sandbox.module.exports;

test("schematic interactions accept only the fixed action enum", () => {
  assert.equal(interactions.actionFromString("door"), "door");
  assert.equal(interactions.actionFromString("move-element"), "move-element");
  assert.equal(interactions.actionFromString("eval"), null);
  assert.equal(interactions.actionFromString("javascript"), null);
});

test("operation ids and scene revisions are strict", () => {
  assert.equal(interactions.operationId("op-1"), "op-1");
  assert.throws(() => interactions.operationId("not safe "), /invalid/);
  assert.equal(interactions.sceneRevision({ scene_rev: 4 }), 4);
  assert.throws(() => interactions.sceneRevision({ scene_rev: "4" }), /integer/);
  assert.equal(interactions.staleScene(3, 4), true);
  assert.equal(interactions.staleScene(4, 4), false);
  assert.equal(interactions.staleScene(null, 4), false);
});

test("fixed target checks do not fall through to arbitrary targets", () => {
  assert.deepEqual(
    JSON.parse(JSON.stringify(interactions.targetFor("door", { wall_id: "door-a" }))),
    { kind: "wall", id: "door-a" },
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(interactions.targetFor("move-element", { element_id: "box-a" }))),
    { kind: "element", id: "box-a" },
  );
  assert.equal(interactions.targetFor("move-element", {}), null);
  assert.deepEqual(
    JSON.parse(JSON.stringify(interactions.targetFor("buy-item", { token_id: "merchant-a", stock_id: "stock-a" }))),
    { kind: "merchant", id: "merchant-a:stock-a" },
  );
  assert.equal(interactions.finitePosition({ x: 12, y: 20 }).y, 20);
  assert.equal(interactions.finitePosition({ x: Infinity, y: 20 }), null);
});
