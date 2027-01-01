const test = require("node:test");
const assert = require("node:assert/strict");
const p = require("../../../static/js/workbench-put.js");

test("the five modes and which ones each target allows", () => {
  assert.deepEqual(p.MODES.map((m) => m.id), ["replace", "after", "before", "section", "fill"]);
  assert.equal(p.MODES[3].label, "Add as new ## section");
  assert.ok(!p.modesFor("summary").some((m) => m.id === "section"));
  assert.ok(!p.modesFor("tags").some((m) => m.id === "section"));
  assert.deepEqual(p.modesFor("gm_note").map((m) => m.id), ["after", "replace", "fill"]);
  assert.equal(p.modesFor("description").length, 5);
  assert.equal(p.modesFor("field:history").length, 5);
});

test("a block's field becomes a target", () => {
  assert.equal(p.targetFor("summary"), "summary");
  assert.equal(p.targetFor("description"), "description");
  assert.equal(p.targetFor("tags"), "tags");
  assert.equal(p.targetFor("notes"), "gm_note");
  assert.equal(p.targetFor("field:history"), "field:history");
  assert.equal(p.targetFor(""), "description");
});

test("the project's write policy picks the main button", () => {
  assert.equal(p.policyOf(undefined), "ask");
  assert.equal(p.policyOf("propose_only"), "ask");
  assert.equal(p.policyOf("draft_on_approval"), "apply_buttons");
  assert.equal(p.policyOf("auto_apply"), "auto");
  assert.equal(p.primaryAction("ask"), "stage");
  assert.equal(p.primaryAction("apply_buttons"), "write");
  assert.equal(p.primaryAction("auto"), "write");
  assert.equal(p.WRITE_POLICY_FOR.auto, "auto_apply");
});

test("the composer shortcut in English", () => {
  assert.deepEqual(p.detectIntent("put this into Barracks"), { type: "put", name: "Barracks", target: "", mode: "" });
  assert.deepEqual(p.detectIntent("Please add it to the Iron Guild."), { type: "put", name: "Iron Guild", target: "", mode: "" });
  assert.deepEqual(p.detectIntent("put the summary into Barracks"), { type: "put", name: "Barracks", target: "summary", mode: "" });
  assert.deepEqual(p.detectIntent("put this into “Barracks” as a new section"), { type: "put", name: "Barracks", target: "", mode: "section" });
  assert.deepEqual(p.detectIntent("add this to Barracks at the end"), { type: "put", name: "Barracks", target: "", mode: "after" });
  assert.deepEqual(p.detectIntent("save the tags to Mara only if empty"), { type: "put", name: "Mara", target: "tags", mode: "fill" });
  assert.deepEqual(p.detectIntent("create it as a location"), { type: "create", kind: "location", name: "", word: "location" });
  assert.deepEqual(p.detectIntent("create this as a new NPC called Warden Rusk"), { type: "create", kind: "character", name: "Warden Rusk", word: "NPC" });
});

test("the composer shortcut in Russian", () => {
  assert.deepEqual(p.detectIntent("положи это в Казармы"), { type: "put", name: "Казармы", target: "", mode: "" });
  assert.deepEqual(p.detectIntent("Добавь описание в Железную Гильдию"), { type: "put", name: "Железную Гильдию", target: "description", mode: "" });
  assert.deepEqual(p.detectIntent("запиши краткое описание в Казармы в конец"), { type: "put", name: "Казармы", target: "summary", mode: "after" });
  assert.deepEqual(p.detectIntent("внеси теги в Мару если пусто"), { type: "put", name: "Мару", target: "tags", mode: "fill" });
  assert.deepEqual(p.detectIntent("создай это как локацию"), { type: "create", kind: "location", name: "", word: "локацию" });
  assert.deepEqual(p.detectIntent("сделай его как персонажа по имени Рэск"), { type: "create", kind: "character", name: "Рэск", word: "персонажа" });
});

test("ordinary questions are not shortcuts", () => {
  for (const t of ["Who rules the north gate?", "put together a plan for the heist", "add a twist to the story", "write a description of the Barracks", "create a new guild", "", "put this\ninto Barracks", "x".repeat(300)]) assert.equal(p.detectIntent(t), null, t);
});

test("pickers and reports say it plainly", () => {
  assert.equal(p.badgeOf({ about: true }), "this chat is about it");
  assert.equal(p.badgeOf({ recent: true }), "put into lately");
  assert.equal(p.badgeOf({ named: true }), "named in the text");
  assert.equal(p.badgeOf({}), "");
  assert.equal(p.rowLabel({ name: "Barracks", kind: "location" }), "Barracks · location");
  assert.equal(p.rowLabel({ name: "Mara", kind: "character", alias: "The Ferryman" }), "Mara (The Ferryman) · character");
  const list = [{ id: 1, name: "Barracks", exact: true }, { id: 2, name: "Barracks Annex" }];
  assert.equal(p.pickOne(list, "barracks").id, 1);
  assert.equal(p.pickOne([{ id: 5, name: "Only" }], "o").id, 5);
  assert.equal(p.pickOne([{ id: 1, name: "A" }, { id: 2, name: "B" }], "z"), null);
  assert.equal(p.bulkLine({ applied: 4, noop: 1, failed: 1 }), "Wrote 4, 1 had nothing to change, 1 failed.");
  assert.equal(p.bulkLine({}), "Nothing was written.");
  assert.equal(p.itemLine({ i: 0, ok: false, name: "Mara", detail: "No such entity" }), "Mara: not written — No such entity.");
  assert.equal(p.itemLine({ i: 1, ok: true, noop: true, name: "Mara" }), "Mara: nothing to change.");
  assert.equal(p.itemLine({ i: 2, ok: true, created: true, name: "Tower" }), "Created “Tower” (GM only).");
  assert.equal(p.itemLine({ i: 3, ok: true, applied: true, label: "Summary", name: "Barracks" }), "Summary of Barracks: written.");
  assert.deepEqual(p.undoOrder([1, 2, 3]), [3, 2, 1]);
  assert.equal(p.undoLine(3, 0), "Undid 3 writes.");
  assert.match(p.undoLine(2, 1), /1 could not be undone/);
});

test("a diff becomes rows and a size line", () => {
  assert.deepEqual(p.diffRows([{ t: "eq", x: "a" }, { t: "del", x: "b" }, { t: "add", x: "c" }, { t: "gap", n: 3 }]).map((r) => r.kind), ["eq", "del", "add", "gap"]);
  assert.equal(p.diffRows([{ t: "gap", n: 1 }])[0].text, "… 1 unchanged line …");
  assert.equal(p.sizeLine({ changed: true, added: 12, removed: 3 }), "+12 / −3 characters.");
  assert.equal(p.sizeLine({ changed: false }), "No change: the entity already has this.");
  assert.match(p.sizeLine({ changed: true, added_note: true, added: 30 }), /new GM note of 30/);
});

test("name, summary and description of one entity are one new entity", () => {
  const items = [{ field: "name", text: "Skardheim" }, { field: "summary", text: "The court town." }, { field: "description", text: "Snow-built." }, { field: "gm_note", text: "Secret." },
    { field: "name", text: "Erubos" }, { field: "description", text: "Another." }];
  const groups = p.groupBlocks(items);
  assert.equal(groups.length, 2);
  assert.deepEqual(p.entityOf(groups[0]), { name: "Skardheim", summary: "The court town.", body: "Snow-built.", tags: "", note: "Secret." });
  assert.equal(p.entityOf(groups[1]).name, "Erubos");
  // two descriptions are two entities; a heading names one that has no name block
  assert.equal(p.groupBlocks([{ field: "description", text: "a" }, { field: "body", text: "b" }]).length, 2);
  assert.equal(p.entityOf([{ field: "description", text: "## Skardheim\ntext" }]).name, "Skardheim");
});

test("name and other names have their own targets, and nothing is replaced unasked", () => {
  assert.equal(p.targetFor("name"), "name");
  assert.deepEqual(p.modesFor("name").map((m) => m.id), ["replace"]);
  assert.deepEqual(p.modesFor("aliases").map((m) => m.id), ["after", "replace"]);
  assert.deepEqual(p.modesFor("gm_note").map((m) => m.id), ["after", "replace", "fill"]);
  assert.equal(p.defaultMode("gm_note"), "after");
  assert.equal(p.defaultMode("aliases"), "after");
  assert.equal(p.defaultMode("summary"), "replace");
});

test("creating from text keeps every block in its own place", () => {
  const e = p.entityOf([{ field: "name", text: "Gull Tower" }, { field: "aliases", text: "The Gull" }, { field: "folder", text: "Coast" }, { field: "subtype", text: "Tower" },
    { field: "tags", text: "sea" }, { field: "notes", text: "Secret." }, { field: "field:history", text: "Built twice.", label: "History" }, { field: "smell", text: "Salt." }, { field: "description", text: "Tall." }]);
  assert.deepEqual([e.aliases, e.folder, e.subtype, e.note, e.body], ["The Gull", "Coast", "Tower", "Secret.", "Tall."]);
  assert.deepEqual(e.fields, { history: "Built twice.", smell: "Salt." });
  const made = p.createOf(e);
  assert.deepEqual(made, { name: "Gull Tower", body: "Tall.", tags: "sea", aliases: "The Gull", folder: "Coast", subtype: "Tower", gm_note: "Secret.", fields: { history: "Built twice.", smell: "Salt." } });
});
