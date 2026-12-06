const test = require("node:test");
const assert = require("node:assert/strict");
const a11y = require("../../../static/js/nd-a11y-controls.js");

function control(attrs, text = "") {
  return {
    textContent: text,
    value: "",
    getAttribute(name) { return attrs[name] || null; },
    setAttribute(name, value) { attrs[name] = value; }
  };
}

test("icon controls inherit their existing tooltip as an accessible name", () => {
  const node = control({ title: "Refresh the source list" }, "↺");
  assert.equal(a11y.derivedLabel(node), "Refresh the source list");
  assert.equal(a11y.label(node), "Refresh the source list");
  assert.equal(node.getAttribute("aria-label"), "Refresh the source list");
});

test("explicit and visible names are not replaced, and unlabeled icons stay untouched", () => {
  assert.equal(a11y.derivedLabel(control({ title: "Close", "aria-label": "Dismiss dialog" }, "✕")), "");
  assert.equal(a11y.derivedLabel(control({ title: "Delete" }, "Delete item")), "");
  assert.equal(a11y.derivedLabel(control({}, "✕")), "");
});
