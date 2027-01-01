// WB-24: the pure helpers of the "Make several…" form (static/js/workbench-batch.js) and the batch grouping of Drafts & Changes.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const B = require(path.join(__dirname, '../../../static/js/workbench-batch.js'));
const D = require(path.join(__dirname, '../../../static/js/workbench-drafts.js'));

test('the form needs a brief and a count from 1 to 12', () => {
  assert.equal(B.check({ brief: '  ', count: 3 }).ok, false);
  assert.equal(B.check({ brief: 'six NPCs', count: 0 }).ok, false);
  assert.equal(B.check({ brief: 'six NPCs', count: 13 }).ok, false);
  assert.equal(B.check({ brief: 'six NPCs', count: 'x' }).ok, false);
  assert.equal(B.check({ brief: 'six NPCs', count: 2.5 }).ok, false);
  assert.equal(B.check({ brief: 'шесть горожан', count: '6' }).ok, true);
  assert.equal(B.MAX, 12);
});

test('the request keeps only what was filled in', () => {
  assert.deepEqual(B.body({ brief: ' six NPCs ', count: '6', kind: '', folder: '', tags: '' }), { brief: 'six NPCs', count: 6 });
  assert.deepEqual(B.body({ brief: 'x', count: 2, kind: 'character', folder: ' Harbour ', tags: 'port, ; крюк\n' }), { brief: 'x', count: 2, kind: 'character', folder: 'Harbour', tags: ['port', 'крюк'] });
  assert.equal(B.body({ brief: 'x'.repeat(5000), count: 1 }).brief.length, 2000);
});

const job = (status, items, total) => ({ id: 3, playbook: 'create_batch', status, result: { total, items } });
test('the progress line counts what is made and says why it stopped', () => {
  const items = [{ k: 1, state: 'done', name: 'Mara', kind: 'character', change_id: 5 }, { k: 2, state: 'error', error: 'no entry' }, { k: 3, state: 'pending' }];
  assert.equal(B.progressLine(job('running', items, 3)), '1 of 3 made · working…');
  assert.equal(B.progressLine(job('interrupted', items, 3)), '1 of 3 made · 1 failed · stopped by a restart');
  assert.equal(B.progressLine(job('completed', [{ k: 1, state: 'done' }], 1)), '1 of 1 made · finished');
  assert.equal(B.progressLine(null), '');
});

test('item lines name the draft, the failure or the wait', () => {
  const lines = B.itemLines(job('error', [{ k: 1, state: 'done', name: 'Мара Восс', kind: 'character', change_id: 5, flag: 'dup' }, { k: 2, state: 'error', error: 'The model gave no entry' }, { k: 3, state: 'pending' }], 3));
  assert.deepEqual(lines, ['1. Мара Восс (character) — draft #5 · probably already exists', '2. ⚠ The model gave no entry', '3. waiting']);
});

test('Continue is offered only for a batch that stopped with items missing', () => {
  const some = [{ k: 1, state: 'done' }, { k: 2, state: 'pending' }];
  assert.equal(B.canContinue(job('cancelled', some, 2)), true);
  assert.equal(B.canContinue(job('interrupted', some, 2)), true);
  assert.equal(B.canContinue(job('error', some, 2)), true);
  assert.equal(B.canContinue(job('running', some, 2)), false);
  assert.equal(B.canContinue(job('completed', [{ k: 1, state: 'done' }, { k: 2, state: 'done' }], 2)), false);
  assert.equal(B.canContinue({ playbook: 'agent', status: 'error', result: {} }), false);
});

test('Drafts & Changes keeps a batch together, newest batch first, before the other groups', () => {
  const mk = (id, batch) => ({ id, kind: 'entity', action: 'create', status: 'draft', checks: batch ? { batch } : {}, payload: { name: 'N' + id } });
  const g = D.groupChanges([mk(1, 0), mk(2, 7), mk(3, 7), mk(4, 9), mk(5, 0)]);
  assert.deepEqual(g.waiting.map((x) => x.key), ['batch:9', 'batch:7', 'entity:create']);
  assert.deepEqual(g.waiting[1].items.map((c) => c.id), [2, 3]);
  assert.equal(g.waiting[0].label, 'Batch #9');
  assert.equal(g.waitingCount, 5);
});

// (SM-19, LM-16) the sentences of the full audit, the long-text check and its form are in every built-in dictionary, and the check lines use it
{
  const assert = require('assert'), fs = require('fs');
  const root = path.join(__dirname, '../../..');
  const src = (f) => fs.readFileSync(path.join(root, f), 'utf8');
  const keys = [];
  for (const f of ['static/js/workbench-panels.js', 'static/js/workbench-batch.js', 'static/js/workbench-long.js']) {
    for (const m of src(f).matchAll(/(?:wbText|[^\w.]t)\(\s*(?:[\w.]+ \? )?'((?:[^'\\]|\\.)*)'(?: : '((?:[^'\\]|\\.)*)')?/g)) keys.push(m[1], m[2]);
    for (const m of src(f).matchAll(/[^\w.]t\((?:[\w.]+(?: === "\w+")? (?:\?|\|\|) )?"([^"]*)"(?: : "([^"]*)")?/g)) keys.push(m[1], m[2]);
  }
  const wanted = keys.filter(Boolean);
  assert.ok(wanted.length >= 14, wanted.join(' | '));
  for (const lang of ['de', 'es', 'fr', 'ja', 'ru', 'zh']) {
    const dict = JSON.parse(src('static/i18n/' + lang + '.json'));
    for (const k of wanted) assert.ok(dict[k], lang + ' has no translation of: ' + k);
  }
  const ru = JSON.parse(src('static/i18n/ru.json'));
  globalThis.ndI18n = { t: (s) => ru[s] || s };
  const lines = B.itemLines({ playbook: 'long_text', result: { check: { issues: [{ kind: 'name', detail: 'Odo / Otto', quote: 'Otto' }] } } });
  assert.strictEqual(lines[lines.length - 1], '⚠ Имя меняется: Odo / Otto “Otto”');
  delete globalThis.ndI18n;
}

test('the request takes the composer choices, and the writing model is said', () => {
  assert.deepEqual(B.body({ brief: 'x', count: 1, primary: [3], creativity: 'inventive', length_words: 250, look: 'off', light: 'on' }), { brief: 'x', count: 1, primary: [3], creativity: 'inventive', length_words: 250, look: 'off', light: 'on' });
  assert.deepEqual(B.body({ brief: 'x', count: 1, primary: [], creativity: undefined, length_words: 0 }), { brief: 'x', count: 1 });
  const say = (s) => s;
  assert.deepEqual(B.writerLines(undefined, say), []);
  assert.deepEqual(B.writerLines({ make: 'a', chat: 'a', differ: false }, say), ['Written by a.']);
  assert.match(B.writerLines({ make: 'b', chat: 'a', differ: true }, say)[1], /^The chat uses a\. /);
});
