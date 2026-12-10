const test = require("node:test");
const assert = require("node:assert");
const { formatSnapshots } = require("../../../static/js/export-snapshots.js");

test("a list of snapshots", () => {
  const r = formatSnapshots({
    backups: [{ name: "world-1.db", size_bytes: 2048, created_at: "x" }],
    last_run: { at: 1700000000, ok: true, name: "world-1.db", error: null },
  });
  assert.deepStrictEqual(r.items, [{ name: "world-1.db", sizeText: "2 KB" }]);
  assert.match(r.last, /succeeded/);
});

test("an empty list", () => {
  const r = formatSnapshots({ backups: [], last_run: null });
  assert.deepStrictEqual(r.items, []);
  assert.match(r.last, /No snapshot/);
});

test("a failed last run", () => {
  const r = formatSnapshots({ backups: [], last_run: { at: 1, ok: false, error: "disk full" } });
  assert.match(r.last, /failed/);
  assert.match(r.last, /disk full/);
});

test("a detail error", () => {
  assert.deepStrictEqual(formatSnapshots({ detail: "not configured" }), { error: "not configured" });
});
