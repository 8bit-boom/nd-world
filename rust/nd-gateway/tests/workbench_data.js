'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const D = require('../../../static/js/workbench-data.js');

const tick = () => new Promise((resolve) => setImmediate(resolve));

test('a panel loads once per project and failures stay retryable', async () => {
  let pid = 7, calls = 0, ok = true;
  const data = D.create({
    sources: async (id) => { calls++; await tick(); assert.equal(id, pid); return ok; },
  }, () => pid);

  assert.equal(await Promise.all([data.load('sources'), data.load('sources')]).then((r) => r.every(Boolean)), true);
  assert.equal(calls, 1, 'concurrent opens share one request');
  await data.load('sources');
  assert.equal(calls, 1, 'a loaded panel is cached');

  data.invalidate('sources');
  await data.load('sources');
  assert.equal(calls, 2, 'mutations can invalidate one panel');

  ok = false;
  data.invalidate('sources');
  assert.equal(await data.load('sources'), false);
  assert.equal(await data.load('sources'), false);
  assert.equal(calls, 4, 'a failed panel is tried on the next open');

  ok = true;
  data.reset();
  pid = 8;
  assert.equal(await data.load('sources'), true);
  assert.equal(calls, 5, 'a project switch gets its own cache');
});

test('an old project load cannot fill the new project cache', async () => {
  let pid = 1, calls = 0;
  const waits = [];
  const data = D.create({ plan: () => {
    calls++;
    return new Promise((resolve) => { waits.push(resolve); });
  } }, () => pid);
  const old = data.load('plan');
  await tick();
  data.reset();
  pid = 2;
  waits[0](true);
  assert.equal(await old, true);
  const fresh = data.load('plan');
  await tick();
  assert.equal(calls, 2, 'the replacement project loads again');
  waits[1](true);
  assert.equal(await fresh, true);
  await data.load('plan');
  assert.equal(calls, 2, 'the completed replacement project is cached');
});

test('A to B to A keeps the old generation invalid', async () => {
  let pid = 1, release, calls = 0;
  const data = D.create({ reports: (id, valid) => {
    calls++;
    if (calls > 1) return true;
    return new Promise((resolve) => { release = () => resolve(valid()); });
  } }, () => pid);
  const old = data.load('reports');
  await tick();
  data.reset(); pid = 2;
  data.reset(); pid = 1;
  release();
  assert.equal(await old, false, 'the old loader cannot claim the revisited project');
  assert.equal(await data.load('reports'), true, 'the revisited project can retry with fresh data');
});

test('panels without a loader are immediate no-ops', async () => {
  const data = D.create({}, () => 4);
  assert.equal(await data.load('chat'), true);
});

test('force refresh shares an in-flight request instead of racing it', async () => {
  let calls = 0, finish;
  const data = D.create({ plan: () => {
    calls++;
    return new Promise((resolve) => { finish = resolve; });
  } }, () => 3);
  const first = data.load('plan', true);
  await tick();
  const second = data.load('plan', true);
  assert.equal(calls, 1);
  finish(true);
  assert.deepEqual(await Promise.all([first, second]), [true, true]);
});

// What a loader drew has buttons that redraw it later (Review drafts): the draw stays current until a newer load, another project or a reset.
test('a finished load stays current for its own buttons until it is replaced', async () => {
  const checks = [];
  let pid = 5;
  const data = D.create({ changes: (_, valid) => { checks.push(valid); return true; } }, () => pid);
  await data.load('changes');
  assert.equal(checks[0](), true, 'after the load has finished');
  data.invalidate('changes');
  assert.equal(checks[0](), true, 'stale data, but still the view on screen');
  await data.load('changes');
  assert.deepEqual([checks[0](), checks[1]()], [false, true], 'a newer load replaces it');
  pid = 6;
  assert.equal(checks[1](), false, 'another project');
  pid = 5;
  data.reset();
  assert.equal(checks[1](), false, 'after a reset');
});
