// "Fill thin entries": the page's pure helpers (static/js/workbench-entities-thin.js).
const test = require('node:test');
const assert = require('node:assert');
const path = require('node:path');
const T = require(path.join(__dirname, '../../../static/js/workbench-entities-thin.js'));

const job = (status, states) => ({ status, result: { items: states.map((s, i) => ({ id: i + 1, name: 'E' + (i + 1), state: s, why: s === 'skipped' ? 'The sources say nothing to add' : undefined, error: s === 'error' ? 'boom' : undefined })) } });

test('the progress line counts the drafts made', () => {
  assert.strictEqual(T.progressLine(job('running', ['done', 'pending', 'pending'])), '1 of 3 filled · working…');
  assert.strictEqual(T.progressLine(job('completed', ['done', 'skipped'])), '1 of 2 filled · finished');
  assert.strictEqual(T.progressLine(null), '');
});

test('each entry says what became of it', () => {
  assert.deepStrictEqual(T.itemLines(job('error', ['done', 'skipped', 'error', 'pending'])), ['E1 — draft made', 'E2 — The sources say nothing to add', 'E3 — boom', 'E4 — waiting']);
});

test('Continue is offered when something is left and the job is not running', () => {
  assert.strictEqual(T.canContinue(job('cancelled', ['done', 'pending'])), true);
  assert.strictEqual(T.canContinue(job('interrupted', ['pending'])), true);
  assert.strictEqual(T.canContinue(job('completed', ['done', 'error'])), true);
  assert.strictEqual(T.canContinue(job('completed', ['done', 'skipped'])), false);
  assert.strictEqual(T.canContinue(job('running', ['pending'])), false);
});
