"use strict";
// The pure parts of the image-prompt guides on the Workbench page, and that the saved options keep the choice.
const test = require("node:test");
const assert = require("node:assert");
const path = require("node:path");
const js = (f) => require(path.join(__dirname, "../../../static/js", f));
const I = js("workbench-image.js");
const O = js("workbench-options.js");

test("the list starts with Automatic and marks guides the GM added", () => {
  const list = I.options([{ id: "krea-2", name: "Krea 2" }, { id: "mine", name: "Mine", custom: true }]);
  assert.deepStrictEqual(list, [{ value: "auto", label: "Automatic" }, { value: "krea-2", label: "Krea 2" }, { value: "mine", label: "Mine *" }]);
});

test("the editor sends other names as a list", () => {
  const p = I.payload({ name: " X ", aliases: "one, two\n three,, ", negative: true, short: "s" }, "");
  assert.deepStrictEqual(p.aliases, ["one", "two", "three"]);
  assert.deepStrictEqual([p.id, p.name, p.negative, p.short, p.full], ["", "X", true, "s", ""]);
});

test("every way a guide is chosen has words for it, and every state", () => {
  for (const how of ["named", "picker", "last", "default"]) assert.ok(I.howLabel(how).length > 0, how);
  assert.strictEqual(I.state({}), "Built in.");
  assert.match(I.state({ edited: true, updated: true }), /updated since/);
  assert.strictEqual(I.state({ custom: true }), "Added by you.");
});

test("the Image prompt switch and the chosen model are saved options; rubbish falls back", () => {
  const s = O.normalize({ image_mode: true, image_model: "krea-2" });
  assert.deepStrictEqual([s.image_mode, s.image_model], [true, "krea-2"]);
  assert.deepStrictEqual([O.normalize({ image_model: "../x" }).image_model, O.normalize({}).image_mode], ["auto", false]);
});

test("every choice of the Small model list is kept", () => {
  const page = require("node:fs").readFileSync(path.join(__dirname, "../../../assets/templates/workbench.html"), "utf8");
  const list = page.slice(page.indexOf('id="wb-light"'), page.indexOf("</select>", page.indexOf('id="wb-light"')));
  const values = [...list.matchAll(/value="([^"]+)"/g)].map((m) => m[1]);
  assert.ok(values.includes("compact"), values.join());
  for (const v of values) assert.strictEqual(O.normalize({ light: v }).light, v);
});
