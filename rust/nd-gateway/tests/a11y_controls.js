const test = require("node:test");
const assert = require("node:assert/strict");
const a11y = require("../../../static/js/nd-a11y-controls.js");
const fs = require("node:fs");
const path = require("node:path");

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

test("source icon buttons and links have an accessible name", () => {
  const root = path.join(__dirname, "../../..");
  const missing = [];
  const files = (dir, extension) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    return entry.isDirectory() ? files(full, extension) : entry.name.endsWith(extension) ? [full] : [];
  });
  [...files(path.join(root, "assets/templates"), ".html"), ...files(path.join(root, "static/js"), ".js")].forEach((file) => {
    const source = fs.readFileSync(file, "utf8");
    const tags = /<(button|a)\b([^>]*)>([\s\S]*?)<\/\1>/gi;
    for (const match of source.matchAll(tags)) {
      const attrs = match[2];
      const text = match[3].replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim();
      if (!text || /[A-Za-z0-9]/.test(text)) continue;
      if (/(?:aria-label|aria-labelledby|title)\s*=/.test(attrs)) continue;
      missing.push(path.relative(root, file) + ": " + text.slice(0, 24));
    }
  });
  assert.deepEqual(missing, []);
});
