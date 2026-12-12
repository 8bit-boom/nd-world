const test = require("node:test");
const assert = require("node:assert/strict");
const u = require("../../../static/js/model-profile-ui.js");

test("the values in force are listed with where they come from", () => {
  const t = u.effectiveText({ temperature: { value: 1, source: "profile" }, top_k: { value: 40, source: "global" } });
  assert.match(t, /temperature 1 \(the profile\)/);
  assert.match(t, /top_k 40 \(your global setting\)/);
  assert.match(u.effectiveText({}), /model's own defaults/);
});

test("a Settings value the profile replaces is explained plainly", () => {
  assert.equal(u.conflictText([{ key: "top_k", value: 40, source: "global", recommended: 0 }]),
    "top_k 40 (your global setting) is overridden by the model profile (0) \u2014 switch the profile off to use this");
  assert.equal(u.conflictText([{ key: "top_p", value: 0.5, source: "model", recommended: 1, message: "the server's own words" }]), "the server's own words");
  assert.equal(u.conflictText([]), "");
});

test("what short steps use is stated per model, and effort none is never promised by default", () => {
  const ink = { none_supported: true, thinking_switch: false, effort_levels: ["minimal", "low"] };
  assert.match(u.shortStepsText(ink, false), /lowest effort level \(minimal\); effort none is never sent unless you switch it on/);
  assert.match(u.shortStepsText(ink, true), /use effort none \(experimental switch ON\)/);
  assert.match(u.shortStepsText({ none_supported: false, thinking_switch: true }, false), /thinking switched off .* effort none is never sent/);
  assert.equal(u.shortStepsText(null, false), "");
});

test("the estimate says it is an estimate and carries the warnings", () => {
  const t = u.estimateText({ gpu_weights_gb: 12.5, cpu_weights_gb: 5.1, n_cpu_moe: 8, moe_layers: 24, moe_layers_from: "assumed", headroom_gb: 3.5, warnings: ["Careful."] });
  assert.match(t, /^Rough estimate \(not a measurement\)/);
  assert.match(t, /layer count assumed/);
  assert.match(t, /Careful\./);
  assert.equal(u.estimateText(null), "");
});

test("a dense model's estimate speaks of layers, the computed cache and a guessed buffer", () => {
  const t = u.estimateText({ kind: "dense", gpu_weights_gb: 12.9, cpu_weights_gb: 4.8, gpu_layers: 47, layers: 64, kv_gb: 1.1, other_gb: 1.5, headroom_gb: 0.5, warnings: ["Slow."] });
  assert.match(t, /^Rough estimate \(not a measurement\)/);
  assert.match(t, /47 of 64 layers/);
  assert.match(t, /1\.1 GB of context cache \(computed from the model's layout\)/);
  assert.match(t, /about 1\.5 GB of buffers \(a guess\)/);
  assert.match(t, /Slow\./);
});
