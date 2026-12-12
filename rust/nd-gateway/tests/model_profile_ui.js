const test = require("node:test");
const assert = require("node:assert/strict");
const u = require("../../../static/js/model-profile-ui.js");

test("the values in force are listed with where they come from", () => {
  const t = u.effectiveText({ temperature: { value: 1, source: "profile" }, top_k: { value: 40, source: "global" } });
  assert.match(t, /temperature 1 \(the profile\)/);
  assert.match(t, /top_k 40 \(your global setting\)/);
  assert.match(u.effectiveText({}), /model's own defaults/);
});

test("a user setting that differs from the recommendation is explained", () => {
  assert.equal(u.conflictText([{ key: "top_k", value: 40, source: "global", recommended: 0 }]), "top_k is 40 from your global setting, the recommendation is 0");
  assert.equal(u.conflictText([]), "");
});

test("the estimate says it is an estimate and carries the warnings", () => {
  const t = u.estimateText({ gpu_weights_gb: 12.5, cpu_weights_gb: 5.1, n_cpu_moe: 8, moe_layers: 24, moe_layers_from: "assumed", headroom_gb: 3.5, warnings: ["Careful."] });
  assert.match(t, /^Rough estimate \(not a measurement\)/);
  assert.match(t, /layer count assumed/);
  assert.match(t, /Careful\./);
  assert.equal(u.estimateText(null), "");
});
