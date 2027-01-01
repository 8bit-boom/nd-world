const test = require("node:test");
const assert = require("node:assert/strict");
const t = require("../../../static/js/workbench-turn.js");

test("retry delays: steady while it works, 1 s doubling to 15 s while it does not", () => {
  assert.equal(t.delay(0), 1000);
  assert.equal(t.delay(0, 400), 400);
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7].map((n) => t.delay(n)), [1000, 2000, 4000, 8000, 15000, 15000, 15000]);
});

test("the offset moves on with each answer and only new text is added", () => {
  let s = t.apply(null, { ok: true, from: 0, text: "Hello", offset: 5, citations: [{ id: "S1" }], notes: "" });
  assert.deepEqual(s, { text: "Hello", offset: 5, cites: 1, notes: 0 });
  s = t.apply(s, { ok: true, from: 5, text: " world", offset: 11 });
  assert.equal(s.text, "Hello world");
  assert.equal(s.offset, 11);
  assert.equal(s.cites, 1, "citations not sent are the ones already had");
  s = t.apply(s, { ok: true, from: 11, text: "", offset: 11 });
  assert.equal(s.text, "Hello world");
  // the server starting over (an offset past its end) replaces what was there
  s = t.apply(s, { ok: true, from: 0, reset: true, text: "Hi", offset: 2 });
  assert.equal(s.text, "Hi");
  // notes are counted in characters, as the server counts them
  s = t.apply(s, { ok: true, from: 2, text: "", offset: 2, notes: "ab😀" });
  assert.equal(s.notes, 3);
  assert.equal(t.apply(s, { ok: false }).text, "Hi", "a failed answer changes nothing");
});

test("the query asks from the offset and says what is already there", () => {
  assert.equal(t.query("/api/ai/projects/3/turns/9", { text: "x", offset: 7, cites: 4, notes: 20 }), "/api/ai/projects/3/turns/9?from=7&cites=4&notes=20");
  assert.equal(t.query("/u", null), "/u?from=0&cites=0&notes=0");
});

test("a chat's answer still being written is found from its saved state", () => {
  assert.equal(t.running([]), null);
  assert.deepEqual(t.running([{ role: "user" }, { role: "assistant", state: "running", turn: 12 }]), { index: 1, turn: 12 });
  assert.equal(t.running([{ role: "user" }, { role: "assistant", state: "done", turn: 12 }]), null);
  assert.equal(t.running([{ role: "assistant", state: "running", turn: 4 }, { role: "user" }, { role: "assistant", state: "done", turn: 5 }]), null, "only the last answer counts");
  assert.equal(t.running([{ role: "assistant", state: "running" }]), null, "without a turn id there is nothing to follow");
});

test("which failures are worth another try", () => {
  [0, 408, 429, 500, 502, 503, 504].forEach((s) => assert.equal(t.transient(s), true, String(s)));
  [200, 400, 401, 403, 404, 409].forEach((s) => assert.equal(t.transient(s), false, String(s)));
});

// a fake clock: timers run when the test says so
function clock() {
  const q = []; let id = 0;
  return { setTimer: (fn, ms) => { q.push({ id: ++id, fn, ms }); return id; }, clearTimer: (i) => { const k = q.findIndex((x) => x.id === i); if (k >= 0) q.splice(k, 1); },
    pending: () => q.map((x) => x.ms), async tick() { const x = q.shift(); if (x) await x.fn(); await new Promise((r) => setImmediate(r)); } };
}
const flush = () => new Promise((r) => setImmediate(r));

test("the follower resumes from the last offset after the connection drops, and says it is reconnecting", async () => {
  const c = clock();
  const asked = [], links = [], updates = [];
  const script = [
    { ok: true, status: 200, data: { status: "running", from: 0, text: "Hel", offset: 3, note: "Writing…" } },
    "drop", "drop",
    { ok: true, status: 200, data: { status: "running", from: 3, text: "lo", offset: 5 } },
    { ok: true, status: 200, data: { status: "done", from: 5, text: " there", offset: 11, message: { content: "Hello there" } } },
  ];
  let done = null;
  const f = t.follow({
    url: (st) => t.query("/turns/1", st),
    fetchJson: async (u) => { asked.push(u); const r = script.shift(); if (r === "drop") throw new TypeError("network"); return r; },
    onUpdate: (st) => updates.push(st.text), onLink: (ok) => links.push(ok), onDone: (d, st) => { done = { d, text: st.text }; },
    setTimer: c.setTimer, clearTimer: c.clearTimer,
  });
  f.start(); await flush();
  assert.deepEqual(c.pending(), [1000], "steady poll while it works");
  await c.tick();
  assert.deepEqual(links, [false], "the first drop says reconnecting");
  assert.deepEqual(c.pending(), [1000]);
  await c.tick();
  assert.deepEqual(c.pending(), [2000], "backing off");
  await c.tick();
  assert.deepEqual(links, [false, true], "and says it is back");
  await c.tick();
  assert.deepEqual(asked, ["/turns/1?from=0&cites=0&notes=0", "/turns/1?from=3&cites=0&notes=0", "/turns/1?from=3&cites=0&notes=0", "/turns/1?from=3&cites=0&notes=0", "/turns/1?from=5&cites=0&notes=0"]);
  assert.equal(done.text, "Hello there");
  assert.equal(done.d.message.content, "Hello there");
  assert.deepEqual(c.pending(), [], "nothing left to poll");
  assert.deepEqual(updates, ["Hel", "Hello", "Hello there"]);
});

test("the tab coming back polls at once; a server error is retried, a missing turn is not", async () => {
  const c = clock();
  let calls = 0, fatal = null;
  const f = t.follow({
    url: () => "/t", setTimer: c.setTimer, clearTimer: c.clearTimer,
    fetchJson: async () => { calls++; return calls < 3 ? { ok: false, status: 502, data: {} } : { ok: false, status: 404, data: { detail: "No such turn" } }; },
    onFatal: (s, d) => { fatal = [s, d.detail]; },
  });
  f.start(); await flush();
  assert.equal(calls, 1);
  assert.deepEqual(c.pending(), [1000]);
  f.kick(); await flush();
  assert.equal(calls, 2, "kick polls without waiting");
  assert.equal(f.failures(), 1, "and starts the retry delays again");
  await c.tick(); await flush();
  assert.equal(calls, 3);
  assert.deepEqual(fatal, [404, "No such turn"]);
  f.kick(); await flush();
  assert.equal(calls, 3, "a follower that ended stays ended");
});

test("a stopped follower ignores a late answer", async () => {
  const c = clock();
  let release, updates = 0;
  const f = t.follow({ url: () => "/t", setTimer: c.setTimer, clearTimer: c.clearTimer, onUpdate: () => { updates++; }, fetchJson: () => new Promise((r) => { release = r; }) });
  f.start();
  f.stop();
  release({ ok: true, status: 200, data: { status: "running", from: 0, text: "late", offset: 4 } });
  await flush();
  assert.equal(updates, 0);
  assert.deepEqual(c.pending(), []);
});

test("a pending submission survives a reload and is cleared only by the same client key", () => {
  const values = new Map();
  const storage = {
    getItem: (key) => values.get(key) || null,
    setItem: (key, value) => values.set(key, value),
    removeItem: (key) => values.delete(key),
  };
  const key = t.pendingKey(7, 11, "k-1");
  assert.equal(t.savePending(storage, key, { url: "/turns", body: { client_key: "k-1", text: "hello" } }), true);
  assert.equal(t.readPending(storage, key).body.text, "hello");
  assert.equal(t.clearPending(storage, key, "other"), false);
  assert.equal(t.clearPending(storage, key, "k-1"), true);
  assert.equal(t.readPending(storage, key), null);
});

test("pending submissions in separate chats of one project do not overwrite each other", () => {
  const values = new Map();
  const storage = {
    get length() { return values.size; },
    key: (i) => Array.from(values.keys())[i],
    getItem: (k) => values.get(k) || null,
    setItem: (k, v) => values.set(k, v),
    removeItem: (k) => values.delete(k),
  };
  const first = t.pendingKey(7, 11, "first"), second = t.pendingKey(7, 11, "second");
  t.savePending(storage, first, { url: "/a", body: { client_key: "first" }, saved_at: 1 });
  t.savePending(storage, second, { url: "/b", body: { client_key: "second" }, saved_at: 2 });
  assert.deepEqual(t.pendingList(storage, 7, 11).map((row) => row.value.body.client_key), ["first", "second"]);
});
