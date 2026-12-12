// The Campaign Room's ✨ Campaign summary box: how a run is shown, when it comes back, how often it is polled, what is sent.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const cs = require('../../../static/js/campaign-summary.js');

const running = { id: 4, status: 'running', phase: 'reading', total_chunks: 7, done_chunks: 2, reused_chunks: 0, elapsed: 83, detail: 'standard', language: 'English', pins: 40 };

test('progress is X of N chunks with the current step and the time so far', () => {
  const d = cs.describe(running);
  assert.equal(d.progress, '2 of 7 chunks');
  assert.match(d.line, /Reading part 3 of 7/);
  assert.match(d.line, /1 min 23 s/);
  assert.equal(d.canCancel, true);
  assert.equal(d.canContinue, false);
  assert.match(d.meta, /standard detail/);
  assert.match(d.meta, /40 pinned things/);
});

test('a run with names to check says so', () => {
  const done = { id: 5, status: 'done', phase: 'done', elapsed: 90, entity_url: '/entity/9', unsupported: 2, unsupported_names: ['Zorblax', 'Quill'] };
  assert.equal(cs.describe(done).warning, '2 name(s) to check: Zorblax, Quill');
  assert.equal(cs.describe(Object.assign({}, done, { unsupported: 0, unsupported_names: [] })).warning, undefined);
});

test('the estimate reads as parts, reuse and a rough time', () => {
  assert.equal(cs.estimateText({ chunks: 6, reusable_chunks: 5, est_seconds: 130 }), '6 parts, 5 already done from the last run, about 2 min 10 s (rough)');
  assert.equal(cs.estimateText({ chunks: 1, reusable_chunks: 0, est_seconds: 0 }), '1 part');
  assert.match(cs.estimateText({ chunks: 200, too_many_chunks: true }), /leave out some pins/);
  assert.equal(cs.changedText({ changed_since_last: null }), '');
  assert.equal(cs.changedText({ changed_since_last: { pins_added: 2, pins_removed: 1, entities_changed: [{ title: 'Mara' }] } }), 'Changed since the last summary: 2 pin(s) added; 1 removed; Mara edited');
  assert.equal(cs.changedText({ changed_since_last: { pins_added: 0, pins_removed: 0, entities_changed: [] } }), 'Nothing changed since the last summary.');
  assert.equal(cs.estimateQuery({ detail: 'x', media: false }), 'detail=standard&media=0');
});

test('a running job shows the time left when the server knows it', () => {
  assert.doesNotMatch(cs.describe(Object.assign({}, running, { eta: null })).line, /left/);
  assert.doesNotMatch(cs.describe(running).line, /left/);
  assert.match(cs.describe(Object.assign({}, running, { eta: 125 })).line, /1 min 23 s · about 2 min 5 s left/);
});

test('left-out pins go into the request and the estimate query', () => {
  assert.deepEqual(cs.requestBody({ exclude: [3, '4', -1, 'x', 2.5] }, 0).exclude, [3, 4]);
  assert.equal(cs.requestBody({}, 0).exclude, undefined);
  assert.equal(cs.estimateQuery({ exclude: [5, 6] }), 'detail=standard&media=1&exclude=5%2C6');
});

test('the percentage grows through reading, merging, writing and saving, and is 100 only when done', () => {
  const p = (o) => cs.percent(Object.assign({}, running, o));
  assert.equal(p({ done_chunks: 0, total_chunks: 0 }), 5);
  assert.ok(p({ done_chunks: 2 }) > p({ done_chunks: 1 }));
  assert.equal(p({ done_chunks: 7 }), 80);
  assert.ok(p({ phase: 'merging', done_chunks: 7, merge_total: 4, merge_done: 2 }) === 85);
  assert.equal(p({ phase: 'writing' }), 92);
  assert.equal(p({ phase: 'saving' }), 98);
  assert.equal(p({ status: 'done' }), 100);
  assert.equal(cs.percent(null), 0);
});

test('merging and writing steps are named', () => {
  assert.match(cs.stepText({ phase: 'merging', merge_round: 2, merge_total: 5, merge_done: 1 }), /round 2, group 2 of 5/);
  assert.match(cs.stepText({ phase: 'writing' }), /Writing the Campaign Summary/);
  assert.equal(cs.stepText({ phase: 'reading', total_chunks: 0 }), 'Preparing');
  assert.match(cs.stepText({ phase: 'reading', total_chunks: 3, done_chunks: 3 }), /part 3 of 3/, 'never "part 4 of 3"');
});

test('a finished run offers the link to the summary; a stopped one offers Continue with what is saved', () => {
  const done = cs.describe({ id: 4, status: 'done', entity_url: '/entity/77', elapsed: 40, skipped: ['quest “X” could not be read'] });
  assert.deepEqual(done.link, { href: '/entity/77', text: 'Open the summary' });
  assert.equal(done.canCancel, false);
  assert.equal(done.canRestart, true);
  assert.equal(done.skipped.length, 1);
  const err = cs.describe({ id: 5, status: 'error', error: 'Part 4 of 7: the model fell over', resumable: true, saved_chunks: 3 });
  assert.equal(err.canContinue, true);
  assert.match(err.line, /Part 4 of 7: the model fell over/);
  assert.match(err.line, /3 part\(s\) are saved/);
  assert.equal(err.link, null);
  const cut = cs.describe({ id: 6, status: 'cancelled', resumable: true, saved_chunks: 0 });
  assert.equal(cut.canContinue, true);
  assert.match(cut.title, /stopped/);
  assert.match(cs.describe({ id: 7, status: 'interrupted', saved_chunks: 2, resumable: true }).line, /server restarted/);
  assert.equal(cs.describe(null).visible, false);
});

test('the box comes back for a running job, and for a finished one for a day unless it was dismissed', () => {
  const now = 1_000_000;
  assert.equal(cs.shouldShow(running, now, null), true);
  assert.equal(cs.shouldShow(running, now, 4), true, 'a running job is never hidden for good');
  const done = { id: 9, status: 'done', finished_at: now - 3600, updated_at: now - 3600 };
  assert.equal(cs.shouldShow(done, now, null), true);
  assert.equal(cs.shouldShow(done, now, 9), false, 'dismissed');
  assert.equal(cs.shouldShow(done, now, 8), true, 'an older dismissal does not hide a newer run');
  assert.equal(cs.shouldShow(Object.assign({}, done, { finished_at: now - 90000 }), now, null), false, 'older than a day');
  assert.equal(cs.shouldShow(null, now, null), false);
});

test('polling backs off after failures and is capped', () => {
  assert.equal(cs.pollDelay(0), 1500);
  assert.ok(cs.pollDelay(1) > 1500 && cs.pollDelay(2) > cs.pollDelay(1));
  assert.equal(cs.pollDelay(20), 15000);
});

test('the request carries the level, the focus and the media choice, and nothing odd', () => {
  assert.deepEqual(cs.requestBody({ detail: 'detailed', focus: '  the red hand ', media: false }, 0), { detail: 'detailed', focus: 'the red hand', media: false });
  assert.equal(cs.requestBody({ detail: 'enormous' }, 0).detail, 'standard');
  assert.equal(cs.requestBody({}, 8192).window, 8192);
  assert.equal(cs.requestBody({ focus: 'x'.repeat(5000) }, 0).focus.length, 1500);
  assert.equal(cs.requestBody({}, 0).media, true);
});

test('the other kinds of note are named in the box and sent as kind', () => {
  const run = { status: 'running', phase: 'writing', kind: 'npcs', total_chunks: 2, done_chunks: 2, elapsed: 10 };
  assert.equal(cs.describe(run).title, 'Writing the NPC Cheat Sheet…');
  assert.equal(cs.describe(run).line.startsWith('Writing the NPC Cheat Sheet'), true);
  assert.equal(cs.describe(Object.assign({}, run, { status: 'done', entity_url: '/entity/4' })).title, 'NPC Cheat Sheet ready');
  assert.equal(cs.describe(Object.assign({}, run, { status: 'done', entity_url: '/entity/4' })).link.text, 'Open the NPC Cheat Sheet');
  assert.equal(cs.describe(Object.assign({}, run, { status: 'error', kind: 'secrets' })).title, 'Secrets failed');
  // the overview keeps the old words
  assert.equal(cs.describe({ status: 'done', kind: 'overview', entity_url: '/entity/4', elapsed: 3 }).title, 'Campaign Summary ready');
  assert.equal(cs.describe({ status: 'running', phase: 'reading', total_chunks: 1 }).title, 'Writing the Campaign Summary…');
  assert.equal(cs.requestBody({ detail: 'standard', kind: 'threads' }, 0).kind, 'threads');
  assert.equal('kind' in cs.requestBody({ detail: 'standard', kind: 'overview' }, 0), false, 'the overview is the default');
  assert.equal('kind' in cs.requestBody({ detail: 'standard', kind: 'gossip' }, 0), false, 'an unknown kind is not sent');
  assert.deepEqual(cs.KINDS.map((k) => k[0]), ['overview', 'threads', 'npcs', 'secrets']);
});

test('only the change from running to done or error is announced', () => {
  const done = { status: 'done', kind: 'overview' };
  const a = cs.announce('running', done);
  assert.equal(a.title, 'Campaign summary ready');
  assert.match(a.pageTitle, /^✓ Summary ready/);
  const bad = cs.announce('running', { status: 'error', error: 'The model fell over', kind: 'npcs' });
  assert.equal(bad.title, 'NPC Cheat Sheet failed');
  assert.equal(bad.body, 'The model fell over');
  assert.equal(cs.announce('running', { status: 'running' }), null, 'still running');
  assert.equal(cs.announce('running', { status: 'cancelled' }), null, 'you stopped it yourself');
  assert.equal(cs.announce('running', { status: 'interrupted' }), null);
  assert.equal(cs.announce(null, done), null, 'opening the page on a finished run is not news');
  assert.equal(cs.announce('done', done), null, 'nor is a run that was already done');
  assert.equal(cs.announce('running', null), null);
  assert.ok(cs.announce('running', { status: 'error' }).body.length > 0, 'an error without a message still says something');
});
