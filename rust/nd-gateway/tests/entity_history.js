// The entity History panel's pure part: how the server's list and diff are drawn, the badge, what a restore sends and says.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const h = require('../../../static/js/entity-history.js');

const change = {
  field: 'body', label: 'Body', added: 12, removed: 5, cut: false,
  lines: [
    { t: 'gap', n: 3 },
    { t: 'eq', x: 'same line', a: 4, b: 4 },
    { t: 'del', x: 'old <b>line</b> & more', a: 5 },
    { t: 'add', x: 'new line', b: 5 },
    { t: 'add', x: '', b: 6 },
    { t: 'gap', n: 1 },
  ],
};

test('a diff marks added and removed lines, folds the rest and escapes the text', () => {
  const html = h.renderChange(change);
  assert.match(html, /class="eh-l eh-del"/);
  assert.match(html, /class="eh-l eh-add"/);
  assert.match(html, /class="eh-l eh-eq"/);
  assert.match(html, /3 unchanged lines/);
  assert.match(html, /1 unchanged line &hellip;/);
  assert.ok(!html.includes('<b>line</b>'), 'the text is escaped');
  assert.match(html, /old &lt;b&gt;line&lt;\/b&gt; &amp; more/);
  assert.match(html, /\+12/);
  assert.match(html, /&minus;5/);
  assert.match(html, /<span class="eh-vh">removed: <\/span>/, 'screen readers hear added / removed, not only colours');
  assert.match(html, /<span class="eh-t"><span class="eh-vh">added: <\/span>&nbsp;<\/span>/, 'an empty added line still shows');
});

test('an identical or empty diff says so', () => {
  assert.match(h.renderDiff({ same: true, changes: [] }), /Nothing differs/);
  assert.match(h.renderDiff(null), /Nothing differs/);
  const two = h.renderDiff({ same: false, changes: [change, Object.assign({}, change, { field: 'name', label: 'Name' })] });
  assert.equal((two.match(/<section class="eh-change">/g) || []).length, 2);
});

test('the list row shows the time, the source and the change, and marks the open one', () => {
  const row = h.renderRow({ rev: 7, created_at: '2026-12-12 17:53:46.547153', source: 'AI assist', change: 'body +120/-30 chars', truncated: false }, true);
  assert.match(row, /2026-12-12 17:53</);
  assert.match(row, /AI assist/);
  assert.match(row, /body \+120\/-30 chars/);
  assert.match(row, /is-on/);
  assert.match(row, /aria-pressed="true"/);
  assert.match(row, /data-rev="7"/);
  assert.match(h.renderRow({ rev: 8, created_at: 'x', source: 's', change: '', truncated: true }, false), /no visible change.*cut short/);
});

test('the badge is empty for none and capped at 99+', () => {
  assert.equal(h.badge(0), '');
  assert.equal(h.badge(7), '7');
  assert.equal(h.badge(100), '99+');
  assert.equal(h.badge(undefined), '');
});

test('a restore sends what the page was when the list was loaded, and force only when asked', () => {
  assert.deepEqual(h.restoreBody('2026-12-12 10:00:00.1', false), { expected: '2026-12-12 10:00:00.1' });
  assert.deepEqual(h.restoreBody('x', true), { expected: 'x', force: true });
});

test('restore answers are explained: done, nothing to do, conflict, error', () => {
  assert.match(h.restoreOutcome(200, { changed: true, new_revision: 4 }).text, /revision 4/);
  assert.equal(h.restoreOutcome(200, { changed: false }).kind, 'same');
  const c = h.restoreOutcome(409, { conflict: true, detail: 'This page was changed after you opened its history.' });
  assert.equal(c.kind, 'conflict');
  assert.match(c.text, /changed after you opened/);
  assert.equal(h.restoreOutcome(500, {}).kind, 'error');
  assert.equal(h.restoreOutcome(409, { detail: 'cut short' }).kind, 'error', 'a 409 that is not a conflict (a cut-short revision) is not offered "restore anyway"');
});
