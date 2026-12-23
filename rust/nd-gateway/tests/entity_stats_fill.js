"use strict";
const test = require("node:test");
const assert = require("node:assert");
const { fillFrom } = require("../../../static/js/entity-stats.js");

test("only values the build has go into the boxes", () => {
  assert.deepStrictEqual(fillFrom({ health: "18 HP", armor: "", speed: " 2 ", abilities: [{ name: "Bite", effect: "1d6" }, {}] }),
    { health: "18", speed: "2", abilities: [{ name: "Bite", effect: "1d6" }] });
});

test("an empty answer fills nothing", () => {
  assert.deepStrictEqual(fillFrom({ health: "unknown", abilities: [] }), {});
  assert.deepStrictEqual(fillFrom(undefined), {});
});
