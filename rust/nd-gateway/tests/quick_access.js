const test = require("node:test");
const assert = require("node:assert");
const qa = require("../../../static/js/quick-access.js");

test("quick actions are hidden from viewers without edit permission", () => {
  assert.deepEqual(qa.actions(false, false), []);
  assert.deepEqual(qa.actions(true, false).map((action) => action.id), ["new-npc", "new-note", "new-quest", "new-session", "import"]);
  const ids = qa.actions(true, true).map((action) => action.id);
  assert.deepEqual(ids, ["new-npc", "new-note", "new-quest", "new-session", "import", "session-room",
    "studio-settings", "studio-memory", "studio-caps", "studio-export", "background-jobs", "workbench"]);
  qa.actions(true, true).slice(5).forEach((action) => assert.ok(action.href.startsWith("/"), action.id));
});

test("recent destinations are bounded, deduplicated and moved to the front", () => {
  let recent = [];
  for (let i = 1; i <= 15; i++) recent = qa.remember(recent, { href: "/entity/" + i, label: "Entity " + i, at: i });
  assert.equal(recent.length, qa.LIMIT);
  assert.equal(recent[0].href, "/entity/15");
  recent = qa.remember(recent, { href: "/entity/10", label: "Entity 10 again", at: 99 });
  assert.equal(recent[0].href, "/entity/10");
  assert.equal(recent[0].label, "Entity 10 again");
  assert.equal(recent.filter((item) => item.href === "/entity/10").length, 1);
});

test("recent state is isolated by user and world and rejects unsafe targets", () => {
  assert.notEqual(qa.storageKey(1, 2), qa.storageKey(1, 3));
  assert.notEqual(qa.storageKey(1, 2), qa.storageKey(2, 2));
  assert.equal(qa.cleanHref("https://example.com/entity/1", "https://nd.example"), "");
  assert.equal(qa.cleanHref("https://example.com/entity/1"), "");
  assert.equal(qa.cleanHref("//evil.example/x", "https://nd.example"), "");
  assert.equal(qa.cleanHref("/api/entities/1", "https://nd.example"), "");
  assert.equal(qa.cleanHref("/sessions/42/edit", "https://nd.example"), "");
  assert.equal(qa.cleanHref("/worlds/switch/other", "https://nd.example"), "");
  assert.equal(qa.cleanHref("/entity/7?tab=notes&w=world", "https://nd.example"), "/entity/7");
});

test("stored recent state tolerates malformed storage and stale entries", () => {
  const values = new Map([["broken", "{"]]);
  const broken = { getItem: (key) => values.get(key) || null };
  assert.deepEqual(qa.read(broken, "broken"), []);
  values.set("valid", JSON.stringify([{ href: "/entity/2", label: "Two", at: 2 }, { href: "/api/private", label: "No" }]));
  assert.deepEqual(qa.read(broken, "valid"), [{ href: "/entity/2", label: "Two", at: 2 }]);
});
