// The Entities tab's pure logic (static/js/workbench-entities.js): the save queue, conflicts with another device, what is missing, the unsaved copy.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const E = require('../../../static/js/workbench-entities.js');

// a queue with hand-driven timers and a server that answers when told to
function rig(draft) {
  const timers = [];
  const sent = [];
  const queue = E.createQueue(draft || { fields: {} }, {
    timers: { set: (fn, ms) => { const t = { fn, ms, on: true }; timers.push(t); return t; }, clear: (t) => { t.on = false; } },
    send: (body) => new Promise((resolve) => sent.push({ body, resolve })),
  });
  const fire = () => { const t = timers.filter((x) => x.on).pop(); if (!t) return null; t.on = false; t.fn(); return t.ms; };
  const settle = () => new Promise((r) => setImmediate(r));
  const ok = (saved, extra) => Object.assign({ ok: true, saved, conflicts: {}, errors: {} }, extra || {});
  return { queue, sent, fire, settle, ok, waiting: () => timers.filter((x) => x.on).map((x) => x.ms) };
}

test('typing is saved after a pause, one request at a time, and what was typed meanwhile is not lost', async () => {
  const r = rig();
  r.queue.set('name', 'M');
  r.queue.set('name', 'Mara');
  assert.deepEqual(r.waiting(), [800]);
  r.fire();
  await r.settle();
  assert.equal(r.sent.length, 1);
  assert.deepEqual(r.sent[0].body, { set: { name: { v: 'Mara', rev: 0 } } });
  r.queue.set('name', 'Mara Voss');
  r.queue.set('summary', 'A smith');
  r.fire();
  await r.settle();
  assert.equal(r.sent.length, 1, 'no second request while the first is on its way');
  r.sent[0].resolve(r.ok({ name: 1 }));
  await r.settle();
  assert.equal(r.queue.status(), 'waiting');
  r.fire();
  await r.settle();
  assert.deepEqual(r.sent[1].body.set, { name: { v: 'Mara Voss', rev: 1 }, summary: { v: 'A smith', rev: 0 } });
  r.sent[1].resolve(r.ok({ name: 2, summary: 1 }));
  await r.settle();
  assert.equal(r.queue.status(), 'saved');
  assert.equal(r.queue.unsaved(), false);
  assert.deepEqual(r.queue.revs(), { name: 2, summary: 1 });
});

test('a failed save is tried again, later each time', async () => {
  const r = rig();
  r.queue.set('name', 'Ilse');
  r.fire();
  await r.settle();
  r.sent[0].resolve(null);
  await r.settle();
  assert.equal(r.queue.status(), 'retry');
  assert.equal(r.fire(), 2000);
  await r.settle();
  r.sent[1].resolve({ ok: false });
  await r.settle();
  assert.equal(r.fire(), 4000);
  await r.settle();
  assert.deepEqual(r.sent[2].body.set.name, { v: 'Ilse', rev: 0 });
  r.sent[2].resolve(r.ok({ name: 1 }));
  await r.settle();
  assert.equal(r.queue.status(), 'saved');
});

test('a draft that is gone or already made stops the queue', async () => {
  const r = rig();
  r.queue.set('name', 'x');
  r.fire();
  await r.settle();
  r.sent[0].resolve({ ok: false, fatal: true, detail: 'Gone' });
  await r.settle();
  assert.equal(r.queue.status(), 'stopped');
  assert.equal(r.queue.stoppedWhy(), 'Gone');
  assert.deepEqual(r.waiting(), []);
});

test('flush saves now and says whether everything is on the server', async () => {
  const r = rig();
  r.queue.set('name', 'x');
  r.queue.setStep('form');
  const done = r.queue.flush();
  await r.settle();
  assert.equal(r.sent[0].body.step, 'form');
  r.sent[0].resolve(r.ok({ name: 1 }));
  assert.equal(await done, true);
  r.queue.set('name', 'y');
  const not = r.queue.flush();
  await r.settle();
  r.sent[1].resolve(null);
  assert.equal(await not, false);
});

test('a field changed elsewhere waits for a choice; the others are saved', async () => {
  const draft = { fields: { summary: { v: 'old', rev: 1 }, tags: { v: '', rev: 0 } } };
  for (const choice of ['keepMine', 'takeTheirs']) {
    const r = rig(draft);
    r.queue.set('summary', 'mine');
    r.queue.set('tags', 'a');
    r.fire();
    await r.settle();
    r.sent[0].resolve(r.ok({ tags: 1 }, { conflicts: { summary: { v: 'theirs', rev: 3 } } }));
    await r.settle();
    assert.equal(r.queue.status(), 'conflict');
    assert.equal(r.queue.value('summary'), 'mine');
    assert.deepEqual(r.waiting(), [], 'a conflict is not sent again by itself');
    r.queue[choice]('summary');
    if (choice === 'keepMine') {
      r.fire();
      await r.settle();
      assert.deepEqual(r.sent[1].body.set, { summary: { v: 'mine', rev: 3 } });
    } else {
      assert.equal(r.queue.value('summary'), 'theirs');
      assert.equal(r.queue.unsaved(), false);
    }
  }
});

test('a draft read again brings in only what has nothing unsaved here', () => {
  const r = rig({ fields: { name: { v: 'a', rev: 1 }, summary: { v: 's', rev: 1 } }, idea: '' });
  r.queue.set('name', 'typed here');
  const changed = r.queue.merge({ fields: { name: { v: 'there', rev: 2 }, summary: { v: 'there too', rev: 2 } }, idea: 'new idea' });
  assert.deepEqual(changed, ['summary', 'idea']);
  assert.equal(r.queue.value('name'), 'typed here');
  assert.equal(r.queue.revs().name, 1, 'so the save still finds the conflict');
});

test('name and kind are what is missing', () => {
  assert.deepEqual(E.missing({}), ['name', 'kind']);
  assert.deepEqual(E.missing({ name: '  ', kind: 'character' }), ['name']);
  assert.deepEqual(E.missing({ name: 'A', kind: 'item' }), []);
});

test('unsaved text is kept in the browser and offered only when the server differs', async () => {
  const mem = new Map();
  const storage = { getItem: (k) => (mem.has(k) ? mem.get(k) : null), setItem: (k, v) => mem.set(k, v), removeItem: (k) => mem.delete(k) };
  const r = rig();
  r.queue.set('body', 'typed, then the tab closed');
  r.queue.setIdea('an idea');
  E.writeCopy(storage, 'k', r.queue.copy());
  const copy = E.readCopy(storage, 'k');
  assert.deepEqual(E.restorable(copy, { fields: {}, idea: '' }), { set: { body: 'typed, then the tab closed' }, idea: 'an idea' });
  assert.equal(E.restorable(copy, { fields: { body: { v: 'typed, then the tab closed', rev: 1 } }, idea: 'an idea' }), null);
  // once saved, nothing is left behind
  r.fire();
  await r.settle();
  r.sent[0].resolve(r.ok({ body: 1 }));
  await r.settle();
  E.writeCopy(storage, 'k', r.queue.copy());
  assert.equal(mem.has('k'), false);
  // a browser with no storage, or a broken copy, is no error
  E.writeCopy({ setItem: () => { throw new Error('full'); }, removeItem: () => {} }, 'k', { set: { a: 1 } });
  mem.set('k', '{not json');
  assert.equal(E.readCopy(storage, 'k'), null);
});

test('the line over the form: what runs, why it failed, and nothing when there is nothing to say', () => {
  assert.equal(E.runView({}), null);
  assert.equal(E.runView(undefined), null);
  assert.deepEqual(E.runView({ job_id: 1, state: 'running', step: 'write', seconds: 7 }), { kind: 'running', text: 'Writing the text…', seconds: 7, buttons: ['stop'] });
  assert.equal(E.runView({ job_id: 1, state: 'running', step: 'write', phase: 'facts' }).text, 'Reading tags and fields…');
  assert.equal(E.runView({ job_id: 1, state: 'running', step: 'field', waiting: true }).text, 'Waiting for the chat');
  assert.deepEqual(E.runView({ job_id: 1, state: 'failed', error: 'The model gave an empty answer' }).buttons, ['retry', 'without']);
  assert.deepEqual(E.runView({ job_id: 1, state: 'stopped' }).buttons, ['retry', 'close']);
  assert.deepEqual(E.runView({ job_id: 1, state: 'done', cut: true }).buttons, ['continue', 'close']);
  assert.equal(E.runView({ job_id: 1, state: 'done', cut: false, note: '' }), null);
  assert.equal(E.runView({ job_id: 3, state: 'failed', error: 'x' }, 3), null, 'closed once, it stays closed');
  assert.ok(E.runView({ job_id: 3, state: 'running', step: 'write' }, 3), 'a running step is always shown');
});

test('what the AI wrote carries its mark until it is edited, template fields one by one', () => {
  const r = rig({ fields: { name: { v: 'Mara', rev: 1, by: 'ai' }, summary: { v: 'mine', rev: 1, by: 'gm' }, fields: { v: { title: 'Smith', age: '40' }, rev: 1, by: 'ai', ai: ['title'] } } });
  assert.equal(r.queue.byAi('name'), true);
  assert.equal(r.queue.byAi('summary'), false);
  assert.equal(r.queue.byAi('tf:title'), true);
  assert.equal(r.queue.byAi('tf:age'), false);
  r.queue.set('fields', { title: 'Smith', age: '41' });
  assert.equal(r.queue.byAi('tf:title'), true);
  r.queue.set('fields', { title: 'Cooper', age: '41' });
  assert.equal(r.queue.byAi('tf:title'), false);
  r.queue.set('name', 'Mara Voss');
  assert.equal(r.queue.byAi('name'), false);
});

test('a step that wrote meanwhile is taken in; typing and an older answer are not overwritten', () => {
  const r = rig({ fields: { summary: { v: '', rev: 0 } } });
  r.queue.set('name', 'Typed');
  assert.deepEqual(r.queue.merge({ fields: { name: { v: 'AI name', rev: 1, by: 'ai' }, summary: { v: 'AI summary', rev: 1, by: 'ai' } } }), ['summary']);
  assert.equal(r.queue.value('name'), 'Typed');
  assert.equal(r.queue.value('summary'), 'AI summary');
  assert.equal(r.queue.byAi('summary'), true);
  assert.deepEqual(r.queue.merge({ fields: { summary: { v: '', rev: 0 } } }), [], 'an answer from before the step');
  assert.equal(r.queue.value('summary'), 'AI summary');
});

// ── pass 3: questions ──
const A = require('../../../static/js/workbench-ask.js');

// a card as the page has it, as far as `values` reads it: which inputs are ticked, what is typed
function fakeForm(state) {
  const input = (value) => ({ value, checked: true });
  return {
    querySelectorAll: (sel) => { const id = /data-q="([^"]+)"/.exec(sel)[1]; return ((state[id] || {}).picked || []).map(input); },
    querySelector: (sel) => {
      const m = /name="([odr])-([^"]+)"/.exec(sel);
      if (!m) return null;
      const s = state[m[2]] || {};
      return m[1] === 'o' ? { value: s.other || '' } : { checked: !!(m[1] === 'd' ? s.decide : s.remember) };
    },
  };
}

test('values reads radio, several, own text and "you decide" off a card', () => {
  const ask = { questions: ['one', 'many', 'text', 'you', 'none'].map((id) => ({ id })) };
  const got = A.values(fakeForm({ one: { picked: ['A'] }, many: { picked: ['A', 'B'] }, text: { other: 'my own' }, you: { decide: true, picked: ['A'] } }), ask);
  assert.deepEqual(got.map((v) => v.choices), [['A'], ['A', 'B'], [], ['A'], []]);
  assert.equal(got[2].other, 'my own');
  const body = A.collect(got, ' short ');
  assert.deepEqual(body.answers[1].choices, ['A', 'B']);
  assert.deepEqual(body.answers[3], { id: 'you', choices: [], other: '', decide: true });
  assert.equal(body.note, 'short');
});

test('a card drawn again keeps several answers ticked', () => {
  const ask = { questions: [{ id: 'q', header: 'h', question: 'Which?', multi: false, options: [{ label: 'A', recommended: true }, { label: 'B' }] }] };
  const html = A.cardHtml(ask, { answers: { items: [{ id: 'q', choices: ['A', 'B'], other: '' }] }, change: true, noRemember: true });
  assert.equal((html.match(/type="checkbox" name="q-q" value="[AB]" data-n="\d" checked/g) || []).length, 2);
  assert.ok(!html.includes('name="r-q"'), 'no "remember" on the Entities tab');
  assert.match(A.cardHtml(ask, { skipLabel: 'Skip questions' }), /wb-ask-skip">Skip questions</);
});

test('where the Questions step stands', () => {
  const card = { ask: { questions: [{ id: 'q' }] }, status: 'open' };
  const running = { state: 'running', step: 'questions' };
  assert.equal(E.askState(undefined, {}), 'none');
  assert.equal(E.askState({}, running), 'thinking');
  assert.equal(E.askState({}, { state: 'running', step: 'write' }), 'none');
  assert.equal(E.askState(card, running), 'open', 'the old card stays while others are thought of');
  assert.equal(E.askState(Object.assign({}, card, { status: 'answered' }), {}), 'answered');
  assert.equal(E.askState({ status: 'skipped' }, {}), 'skipped');
  assert.equal(E.askState({}, { state: 'failed', step: 'questions' }), 'none');
  assert.equal(E.runView({ state: 'running', step: 'questions', seconds: 3 }).text, 'Thinking of questions…');
});

test('"Ask others" keeps what the GM picked, not what was only preselected', () => {
  const values = [{ id: 'a', choices: ['X', 'Y'], other: '' }, { id: 'b', choices: ['preselected'], other: '' }, { id: 'c', choices: ['preselected'], other: '' }];
  const got = E.picks(values, { a: true }, { items: [{ id: 'c', choices: ['sent'], other: '' }] });
  assert.deepEqual(got, [values[0], { id: 'c', choices: ['sent'], other: '' }]);
});

test('a warning of an edit is a sentence with its parts', () => {
  assert.deepEqual(E.warningLine({ code: 'links', n: 2, list: ['/entity/1', 'Iron Guild'] }).vars.list, '/entity/1, Iron Guild');
  assert.equal(E.warningLine({ code: 'headings', n: 9, list: ['A'] }).vars.list, 'A …');
  assert.equal(E.warningLine({ code: 'hidden', n: 1 }).text, 'This would drop GM-only or hidden blocks: {n}.');
  assert.equal(E.warningLine({ code: 'something new' }).text, 'Check this change.');
});

test('the review ticks only what drops and reveals nothing, and sends only what is ticked', () => {
  const item = (key, extra) => Object.assign({ key, mode: 'replace', hash: 'h-' + key, warnings: [], leak: false, conflict: false, blocked: null }, extra);
  const items = [item('summary'), item('body', { warnings: [{ code: 'links' }] }), item('tags', { conflict: true }), item('name', { blocked: 'Too long' }), item('folder', { leak: true })];
  assert.deepEqual(items.map(E.startsPicked), [true, false, false, false, false]);
  const sent = E.savePayload(items, { summary: true, tags: true, name: true, folder: true }, { folder: true, body: true });
  assert.deepEqual(sent, { fields: { summary: { mode: 'replace', hash: 'h-summary' }, folder: { mode: 'replace', hash: 'h-folder' } }, reveal: ['folder'] });
  assert.deepEqual(E.savePayload(items, {}, {}), { fields: {}, reveal: [] });
});
