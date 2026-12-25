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

test("saved settings win over a preset, and saved placement replaces the preset's as a whole", () => {
  const preset = { gpu_memory_mode: "auto", max_seq_length: 65536, cache_type_kv: "q8_0", disable_vision: false };
  assert.deepEqual(u.applySaved(preset, { checked: true, settings: {}, placement: false }), preset);
  const own = { checked: true, placement: true, settings: { max_seq_length: 32768, gpu_memory_mode: "manual", gpu_layers: 30 }, sources: { max_seq_length: "nd-world" } };
  assert.deepEqual(u.applySaved(preset, own), { max_seq_length: 32768, cache_type_kv: "q8_0", disable_vision: false, gpu_memory_mode: "manual", gpu_layers: 30 });
  assert.equal(u.applySaved(preset, { checked: true, settings: {}, placement: true }).gpu_memory_mode, undefined, "placement Studio holds that the form cannot carry is left unsent");
  assert.deepEqual(u.applySaved(preset, null), preset);
  assert.match(u.savedNote(own), /Kept your own settings.*max_seq_length 32768 \(your Unsloth context window setting\).*placement as you saved it/);
  assert.equal(u.savedNote({ checked: true, settings: {} }), "");
  assert.match(u.savedNote({ checked: false, settings: {} }), /could not be read/);
  assert.match(u.savedNote(null), /could not be read/);
});

test("an automatic load's estimate speaks of the card's room and the experts that stay", () => {
  const t = u.estimateText({ kind: "auto", file_gb: 19.36, kv_gb: 0.7, mmproj_gb: 0.9, room_gb: 15.2, headroom_gb: -5.8, expert_share_on_gpu: 0.67, warnings: [] });
  assert.match(t, /^Rough estimate \(not a measurement\)/);
  assert.match(t, /0\.7 GB of context cache, 0\.9 GB for pictures against about 15\.2 GB/);
  assert.match(t, /about 67 % of the experts stay on the GPU/);
  assert.match(u.estimateText({ kind: "auto", file_gb: 13.6, kv_gb: null, room_gb: 15.2, headroom_gb: 0.9, expert_share_on_gpu: 1 }), /unknown size.*0\.9 GB left/);
});

test("a dense model's estimate speaks of layers, the computed cache and a guessed buffer", () => {
  const t = u.estimateText({ kind: "dense", gpu_weights_gb: 12.9, cpu_weights_gb: 4.8, gpu_layers: 47, layers: 64, kv_gb: 1.1, other_gb: 1.5, headroom_gb: 0.5, warnings: ["Slow."] });
  assert.match(t, /^Rough estimate \(not a measurement\)/);
  assert.match(t, /47 of 64 layers/);
  assert.match(t, /1\.1 GB of context cache \(computed from the model's layout\)/);
  assert.match(t, /about 1\.5 GB of buffers \(a guess\)/);
  assert.match(t, /Slow\./);
});

test("a generic preset button keeps the values it exists to set", () => {
  const saved = { checked: true, placement: true, settings: { max_seq_length: 32768, cache_type_kv: "f16", gpu_memory_mode: "manual", gpu_layers: 30, n_parallel: 2 } };
  assert.deepEqual(u.withoutOwn(saved, ["max_seq_length", "cache_type_kv"]).settings, { gpu_memory_mode: "manual", gpu_layers: 30, n_parallel: 2 });
  const moe = u.withoutOwn(saved, ["gpu_memory_mode", "gpu_layers", "n_cpu_moe"]);
  assert.equal(moe.placement, false);
  assert.deepEqual(moe.settings, { max_seq_length: 32768, cache_type_kv: "f16", n_parallel: 2 });
  assert.equal(u.withoutOwn(saved, []), saved);
  assert.equal(u.withoutOwn(null, ["cache_type_kv"]), null);
});

// (LM-24) measured speeds: nothing until there is a figure, and only what there is
{
  const { measuredText } = require("../../../static/js/model-profile-ui.js");
  const assert = require("assert");
  assert.strictEqual(measuredText(null), "");
  assert.strictEqual(measuredText({ prompt: null, answer: null }), "");
  assert.strictEqual(measuredText({ prompt: 300, answer: 14 }), "Measured here since nd-world started, tokens a second: writing 14, reading 300.");
  assert.strictEqual(measuredText({ prompt: null, answer: 14 }, (s) => (s === "writing {n}" ? "запись {n}" : s)), "Measured here since nd-world started, tokens a second: запись 14.");
}
