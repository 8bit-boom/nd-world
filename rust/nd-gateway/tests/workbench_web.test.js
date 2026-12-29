"use strict";
// The pure parts of the Web feature on the page: the saved switch, the groups of the site list, the host of a link, the [W1] citation chip.
const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const js = (f) => require(path.join(__dirname, "../../../static/js", f));
const W = js("workbench-web.js");
const O = js("workbench-options.js");
const M = js("workbench-markdown.js");

test("the Web switch is off by default and kept like the other options", () => {
  assert.strictEqual(O.normalize({}).web, false);
  assert.strictEqual(O.normalize({ web: "yes" }).web, false);
  assert.strictEqual(O.normalize({ web: true }).web, true);
  assert.deepStrictEqual(O.changed({ web: true }), ["web"]);
});

test("sites are grouped, empty groups are left out, and a link's host loses www", () => {
  const g = W.byGroup([{ group: "own", domain: "a.example" }, { group: "info", domain: "wikipedia.org" }]);
  assert.deepStrictEqual(g.map((x) => x.key), ["info", "own"]);
  assert.strictEqual(W.hostOf("https://www.Example.com/x?y"), "example.com");
  assert.strictEqual(W.hostOf("nonsense"), "");
});

test("a [W1] citation is a chip that opens the page", () => {
  const html = M.render("Sealed with wax [W1].", [{ id: "W1", kind: "web", url: "https://a.example/x", title: "A page" }], {});
  assert.match(html, /<a class="wb-cite" data-cite="W1" href="https:\/\/a\.example\/x"[^>]*>W1<\/a>/);
});

test("every label of the Web panel is in the six dictionaries", () => {
  const root = path.join(__dirname, "../../..");
  const page = fs.readFileSync(path.join(root, "assets/templates/workbench.html"), "utf8");
  const panel = page.slice(page.indexOf('id="wb-web">'), page.indexOf('id="wb-sampling"'));
  const words = [...panel.matchAll(/>([^<>{}]*[A-Za-z]{2}[^<>{}]*)</g)].map((m) => m[1].trim()).filter(Boolean);
  const code = fs.readFileSync(path.join(root, "static/js/workbench-web.js"), "utf8");
  const said = [...code.matchAll(/\bt\("([^"]+)"/g), ...code.matchAll(/el\("(?:p|em|span|label|h4)", "[^"]*", "([^"]+)"\)/g), ...code.matchAll(/(?:button|check)\("([^"]+)"/g)].map((m) => m[1]);
  const wanted = [...new Set(words.concat(said))].filter((w) => /[A-Za-z]{2}/.test(w));
  assert.ok(wanted.length > 40, wanted.join(" | "));
  for (const lang of ["de", "es", "fr", "ja", "ru", "zh"]) {
    const dict = JSON.parse(fs.readFileSync(path.join(root, "static/i18n/" + lang + ".json"), "utf8"));
    assert.deepStrictEqual(wanted.filter((w) => !dict[w]), [], lang);
  }
});
