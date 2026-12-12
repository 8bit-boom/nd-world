const test = require("node:test");
const assert = require("node:assert/strict");
const s = require("../../../static/js/workbench-sampling.js");

test("empty fields are left out of what is saved", () => {
  assert.deepEqual(s.payload({ temperature: " 0.7 ", top_p: "", top_k: "40", min_p: null }), { temperature: "0.7", top_k: "40" });
  assert.deepEqual(s.payload({}), {});
});

test("a value the server would refuse is named before it is sent", () => {
  assert.equal(s.problem({ temperature: "0.7", top_k: "" }), "");
  assert.match(s.problem({ temperature: "2.5" }), /Temperature must be between 0 and 2/);
  assert.match(s.problem({ top_p: "-1" }), /Top P/);
  assert.match(s.problem({ top_k: "1.5" }), /whole number/);
  assert.match(s.problem({ min_p: "x" }), /must be a number/);
  assert.match(s.problem({ seed: "-3" }), /Seed/);
});

test("the effective values are listed with the layer they came from", () => {
  const eff = { temperature: { value: 1, source: "profile" }, top_k: { value: 40, source: "global" }, top_p: { value: 0.9, source: "project" } };
  const r = s.rows(eff);
  assert.deepEqual(r.map((x) => x.key), ["temperature", "top_p", "top_k"]);
  assert.equal(r[0].from, "the model profile's recommendation");
  assert.match(s.summary(eff), /Top K 40 \(your global AI setting\)/);
  assert.equal(s.summary({}), "the model's own defaults");
});
