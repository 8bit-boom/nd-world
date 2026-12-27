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

test("notices about overridden values are shown as the server worded them", () => {
  const lines = s.noticeLines([
    { key: "top_k", value: 40, source: "global", by: "profile", by_value: 0, message: "top_k 40 (your global Settings value) is overridden by the model profile (0) \u2014 switch the profile off to use this" },
    { key: "top_p", value: 0.5, source: "model", by: "profile", by_value: 1 },
  ]);
  assert.match(lines[0], /switch the profile off to use this/);
  assert.equal(lines[1], "Top P 0.5 (the model's override in Settings) is replaced by the model profile's recommendation (1)");
  assert.deepEqual(s.noticeLines(null), []);
});

test("the sources read in the new order of strength", () => {
  const r = s.rows({ temperature: { value: 1, source: "profile" }, top_k: { value: 0, source: "profile" }, top_p: { value: 0.9, source: "project" } });
  assert.deepEqual(r.map((x) => x.key + ":" + x.from), ["temperature:the model profile's recommendation", "top_p:this project", "top_k:the model profile's recommendation"]);
});

test("the panel has a field for every setting it saves, presence penalty included", () => {
  const fs = require("node:fs"), path = require("node:path");
  const html = fs.readFileSync(path.join(__dirname, "../../../assets/templates/workbench.html"), "utf8");
  for (const f of s.FIELDS) assert.ok(html.includes("('" + f.key + "',"), f.key + " has no input");
  assert.deepEqual(s.payload({ presence_penalty: "1.5", temperature: "0.7" }), { temperature: "0.7", presence_penalty: "1.5" });
  assert.equal(s.problem({ presence_penalty: "-1.5" }), "");
  assert.match(s.problem({ presence_penalty: "3" }), /Presence penalty must be between -2 and 2/);
});

test("the panel says which model is loaded and which profile that gives", () => {
  const auto = { model: "unsloth/Inkling-2-Mini-GGUF", detected: "unsloth/Qwen3.8-27B-GGUF", choice: "auto", profile: { name: "Qwen3.8" }, automatic: "Qwen3.8" };
  assert.equal(s.modelLine(auto), "Model: unsloth/Qwen3.8-27B-GGUF (loaded in Studio; Settings names unsloth/Inkling-2-Mini-GGUF). Profile: Qwen3.8.");
  const none = { model: "gemma", detected: "gemma", choice: "auto", profile: null, automatic: null };
  assert.match(s.modelLine(none), /There is no profile for this model/);
  assert.equal(s.head(none), "No profile for gemma. ");
  assert.match(s.modelLine({ model: "gemma", detected: "gemma", choice: "qwen4-35b", profile: { name: "Qwen4 35B" }, automatic: null }), /chosen by hand: Qwen4 35B\. There is no automatic profile/);
  assert.match(s.modelLine({}), /No AI model is set up/);
});

test("the placeholder of a sampling box is short enough to read", () => {
  assert.equal(s.placeholder({ value: 0.95, source: "profile" }), "0.95 · profile");
  assert.equal(s.placeholder({ value: 40, source: "global" }), "40 · Settings");
  assert.equal(s.placeholder(undefined), "default");
});
