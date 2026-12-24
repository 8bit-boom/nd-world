const test = require("node:test");
const assert = require("node:assert/strict");
const E = require("../../../static/js/effort-levels.js");
const ui = require("../../../static/js/model-profile-ui.js");

const STUDIO = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

test("none is the Off entry: one Off first, no duplicate, Studio's order after it", () => {
  assert.deepEqual(E.normalize(STUDIO), ["off", "minimal", "low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(E.normalize(["off", "none", "low", "LOW", ""]), ["off", "low"]);
  assert.deepEqual(E.normalize(null), ["off"]);
});

test("labels are Studio's names", () => {
  assert.deepEqual(["off", "minimal", "low", "medium", "high", "xhigh", "max"].map(E.label), ["Off", "Minimal", "Low", "Medium", "High", "XHigh", "Max"]);
  assert.equal(E.label("none"), "Off");
  assert.equal(E.label("deep-think"), "Deep think");
});

test("tiers cut the on-levels into thirds, like the server", () => {
  const six = E.normalize(STUDIO);
  assert.deepEqual(["minimal", "low", "medium", "high", "xhigh", "max"].map((l) => E.tier(l, six)), ["low", "low", "medium", "medium", "high", "high"]);
  assert.equal(E.tier("off", six), "off");
  assert.equal(E.tier("none", six), "off");
  assert.equal(E.tier("nope", six), "off");
  assert.deepEqual(["low", "medium", "high"].map((l) => E.tier(l, ["off", "low", "medium", "high"])), ["low", "medium", "high"]);
  assert.deepEqual(["low", "medium", "high", "xhigh"].map((l) => E.tier(l, ["off", "low", "medium", "high", "xhigh"])), ["low", "medium", "medium", "high"]);
  assert.deepEqual([E.tierOf(0, 1), E.tierOf(0, 2), E.tierOf(1, 2)], ["medium", "low", "high"]);
});

test("hints say what Off does and that xhigh and max are the same", () => {
  const ctx = { off_sends: "minimal", same_strength: ["xhigh", "max"] };
  assert.match(E.hint("off", ctx), /lowest level \(Minimal\).*still thinks a little/);
  assert.match(E.hint("max", ctx), /XHigh and Max are the same strength \(0\.99\)/);
  assert.match(E.hint("xhigh", ctx), /same strength/);
  assert.equal(E.hint("low", ctx), "");
  assert.equal(E.hint("off", {}), "Thinking off.");
  assert.match(E.hint("off", { off_sends: "none" }), /effort none/);
});

test("Off carries its meaning on the button when the model has no real off", () => {
  assert.equal(E.levelLabel("off", { off_sends: "minimal" }), "Off (minimal)");
  assert.equal(E.levelLabel("none", { off_sends: "low" }), "Off (low)");
  // Off really is off: plain Off (no report, no off_sends, or the experimental none switch)
  assert.equal(E.levelLabel("off", {}), "Off");
  assert.equal(E.levelLabel("off"), "Off");
  assert.equal(E.levelLabel("off", { off_sends: null }), "Off");
  assert.equal(E.levelLabel("off", { off_sends: "none" }), "Off");
  // the other levels are not touched
  assert.equal(E.levelLabel("xhigh", { off_sends: "minimal" }), "XHigh");
  assert.equal(E.levelLabel("minimal", { off_sends: "minimal" }), "Minimal");
});

test("a saved level the model lacks becomes the nearest one, higher on a tie", () => {
  const q4 = ["off", "low", "high", "xhigh"];
  assert.deepEqual(["medium", "minimal", "max", "low", "off", "none"].map((l) => E.nearest(l, q4)), ["high", "low", "xhigh", "low", "off", "off"]);
  assert.equal(E.nearest("extreme", q4), "");
  assert.equal(E.nearest("xhigh", ["off", "low", "medium", "high"]), "high");
});

test("an on/off model shows On with the level that chooses how much is read", () => {
  const ctx = { switch_only: true };
  assert.deepEqual(["off", "low", "medium", "high"].map((l) => E.levelLabel(l, ctx)), ["Off", "On · Low", "On · Medium", "On · High"]);
  assert.match(E.hint("medium", ctx), /only on or off/);
  assert.equal(E.hint("off", ctx), "Thinking off.");
  assert.equal(ui.effortListText({ thinking_switch: true, effort_levels: [] }), "Off or on (this model's thinking has no levels).");
});

test("the profile panel lists the effort levels the same way", () => {
  const t = ui.effortListText({ effort_only: true, effort_levels: ["minimal", "low", "medium", "high", "xhigh", "max"] });
  assert.match(t, /^Off, Minimal, Low, Medium, High, XHigh, Max\. /);
  assert.match(t, /Off means the model's lowest level \(Minimal\)/);
  assert.match(t, /same strength \(0\.99\)/);
  const q = ui.effortListText({ thinking_switch: true, effort_levels: ["low", "medium", "xhigh"] });
  assert.match(q, /^Off, Low, Medium, XHigh\. Thinking off\.$/);
});
