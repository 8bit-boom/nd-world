// The browser-side copy of unsent live chunks (static/js/live-store.js), against an in-memory fake IndexedDB.
const { test } = require('node:test');
const assert = require('node:assert/strict');
require('../../../static/js/live-store.js');
const S = globalThis.ndLiveStore;

function fakeIndexedDB() {
  const rows = new Map();
  const db = {
    objectStoreNames: { contains: () => false },
    createObjectStore() {},
    transaction() {
      const tx = {};
      tx.objectStore = () => ({
        put(r) { rows.set(r.key, r); setTimeout(() => tx.oncomplete && tx.oncomplete(), 0); },
        delete(k) { rows.delete(k); setTimeout(() => tx.oncomplete && tx.oncomplete(), 0); },
        getAll() {
          const req = {};
          setTimeout(() => { req.result = [...rows.values()]; req.onsuccess && req.onsuccess(); }, 0);
          return req;
        },
      });
      return tx;
    },
  };
  return {
    open() {
      const req = { result: db };
      setTimeout(() => { req.onupgradeneeded && req.onupgradeneeded(); req.onsuccess && req.onsuccess(); }, 0);
      return req;
    },
  };
}

test('put, list by session in recording/segment order, remove', async () => {
  const store = S.create(fakeIndexedDB());
  assert.equal(await store.put({ key: 'a', sessionId: 1, recordingId: 'r2', index: 0, savedAt: 200 }), true);
  assert.equal(await store.put({ key: 'b', sessionId: 1, recordingId: 'r1', index: 1, savedAt: 100 }), true);
  assert.equal(await store.put({ key: 'c', sessionId: 1, recordingId: 'r1', index: 0, savedAt: 100 }), true);
  assert.equal(await store.put({ key: 'd', sessionId: 2, recordingId: 'r9', index: 0, savedAt: 1 }), true);
  assert.deepEqual((await store.list(1)).map((r) => r.key), ['c', 'b', 'a']);
  assert.equal(await store.count(1), 3);
  assert.equal(await store.remove('b'), true);
  assert.deepEqual((await store.list(1)).map((r) => r.key), ['c', 'a']);
  assert.equal(await store.put({}), false);
});

test('no indexedDB resolves false and empty lists', async () => {
  const store = S.create(undefined);
  assert.equal(await store.put({ key: 'x', sessionId: 1 }), false);
  assert.deepEqual(await store.list(1), []);
  assert.equal(await store.count(1), 0);
  assert.equal(await store.remove('x'), false);
});
