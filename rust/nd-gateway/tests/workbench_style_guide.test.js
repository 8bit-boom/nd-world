"use strict";
// The pure parts of the world style guide on the Workbench page, and that every word the page shows is in the six dictionaries.
const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const root = path.join(__dirname, "../../..");
const S = require(path.join(root, "static/js/workbench-style.js"));

test("the progress line shows while the scan runs, and the buttons follow the job", () => {
  assert.strictEqual(S.progress(null), null);
  assert.strictEqual(S.progress({ status: "done" }), null);
  assert.deepStrictEqual(S.progress({ status: "running", phase: "merging", done: 2, total: 5 }), ["Putting the notes together", "2/5"]);
  assert.deepStrictEqual(S.progress({ status: "running" }), ["Reading the world", ""]);
  assert.deepStrictEqual(S.actions(null), { scan: true, stop: false, resume: false });
  assert.deepStrictEqual(S.actions({ status: "running" }), { scan: false, stop: true, resume: false });
  for (const status of ["cancelled", "interrupted", "error"]) assert.deepStrictEqual(S.actions({ status }), { scan: true, stop: false, resume: true }, status);
});

test("what was read and what changed is listed without the zeros", () => {
  assert.deepStrictEqual(S.report({ read: 4, entries: 6, hidden: 2, bare: 0, shortened: 0, failed: 0, pieces: 1 }), [["Entries read", 4], ["of", 6], ["Hidden entries left out", 2], ["Pieces", 1]]);
  assert.deepStrictEqual(S.changes({ added: 0, changed: 3, removed: 0 }), [["Changed", 3]]);
  assert.deepStrictEqual([S.changes(null), S.report(null)], [[], []]);
});

test("the line under an answer names the halves that were applied", () => {
  assert.deepStrictEqual(S.applied("writing,image"), ["writing", "pictures"]);
  assert.deepStrictEqual(S.applied("writing"), ["writing"]);
  assert.deepStrictEqual(S.applied(undefined), []);
});

test("hand edits, saved or not, are asked about before they are replaced", () => {
  assert.strictEqual(S.needsAsking({ edited_at: 0 }, false, "both"), false);
  assert.strictEqual(S.needsAsking({ edited_at: 5 }, false, "both"), true);
  assert.strictEqual(S.needsAsking({ edited_at: 0 }, true, "both"), true);
  assert.strictEqual(S.needsAsking(null, false, "both"), false);
});

test("every sentence of the panel is translated into the six languages", () => {
  const page = fs.readFileSync(path.join(root, "assets/templates/workbench.html"), "utf8");
  const from = page.indexOf('id="wb-sg"'), panel = page.slice(from, page.indexOf('id="wb-sampling"', from));
  const texts = [...panel.matchAll(/>([^<>{}]*[A-Za-z][^<>{}]*)</g)].map((m) => m[1].trim()).filter(Boolean);
  const js = fs.readFileSync(path.join(root, "static/js/workbench-style.js"), "utf8");
  texts.push(...[...js.matchAll(/(?:el\("span", "", |say\(|tr\()"([A-Z][^"]+)"/g)].map((m) => m[1]));
  texts.push("Scan the world again", "Reading the world", "Putting the notes together", "Writing the guide", "Guide saved.", "Guide deleted.", "Entries read", "Added", "Changed", "Removed", "writing", "pictures");
  assert.ok(texts.length > 30, String(texts.length));
  for (const lang of ["ru", "zh", "ja", "de", "es", "fr"]) {
    const dict = JSON.parse(fs.readFileSync(path.join(root, "static/i18n/" + lang + ".json"), "utf8"));
    assert.deepStrictEqual(texts.filter((t) => !(t in dict)), [], lang);
  }
});
