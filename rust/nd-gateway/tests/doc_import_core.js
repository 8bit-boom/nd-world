// The pure helpers of the "Import from a document" dialog (static/js/doc-import-core.js): the start payload, the progress and result words, the review-list
// state (ticking, filtering, choices) and the apply payload. Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const core = require('../../../static/js/doc-import-core.js');

const rows = () => core.reviewState([
  { id: 'r1', name: 'Captain Mira', kind: 'character', subtype: 'NPC', aliases: ['Cap'], tags: ['ship'], summary: 'Commands the Gull.', body: 'Text.', body_chars: 5, pages: [2], sections: ['Harbor > Crew'], quote: 'q', confidence: 'high', warnings: [], tick: true, candidates: [{ id: 701, name: 'Mira', kind: 'character', how: 'exact' }], decision: { action: 'merge', target_id: 701 }, relations: [{ to: 'Pier 9', type: 'docks at' }] },
  { id: 'r2', name: 'Pier 9', kind: 'location', tags: [], summary: '', body: 'Where the ferry ends.', body_chars: 21, confidence: 'low', warnings: ['The model is not sure about this one.'], tick: false, candidates: [], decision: { action: 'create', target_id: 0 } },
  { id: 'r3', name: 'Rusty Blade', kind: 'item', tags: ['weapon'], summary: 'A sword.', body: 'It rusts.', confidence: 'medium', warnings: [], tick: true, candidates: [], decision: { action: 'create', target_id: 0 } },
]);

test('the start payload is capped and cleaned', () => {
  const p = core.startPayload([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], { kinds: ['character', 'note'], split: 'bogus', default_kind: ' note ', tags: ' Harbor, ,Session 4 ', folder: 'Imports/Harbor', visibility: 'world', instruction: 'x'.repeat(2000), mode: 'create', keep_file: 1 });
  assert.equal(p.file_ids.length, 10);
  assert.deepEqual(p.options.tags, ['harbor', 'session 4']);
  assert.equal(p.options.split, 'ai');
  assert.equal(p.options.visibility, 'gm', 'the default is GM only');
  assert.equal(p.options.instruction.length, 1500);
  assert.equal(p.options.mode, 'create');
  assert.equal(p.options.keep_file, true);
  assert.equal(core.startPayload([1], { visibility: 'players' }).options.visibility, 'players');
  assert.equal(core.startPayload([1], {}).options.mode, 'update');
});

test('progress and file lines say what happened', () => {
  assert.equal(core.progressText({ status: 'running', done: 2, total: 9, found_so_far: 12 }), 'Part 3 of 9 · 12 found so far');
  assert.equal(core.progressText({ status: 'running', done: 0, total: 0, note: 'Reading the documents…' }), 'Reading the documents…');
  assert.equal(core.progressText({ status: 'done', done: 8, total: 9, failed: 1 }), '8 of 9 parts read · 1 failed');
  assert.equal(core.fileLine({ format: 'pdf', size: 2 * 1048576, pages: 12, chars: 34567 }), 'PDF · 2.0 MB · 12 pages · 34,567 characters');
  assert.equal(core.fileLine({ format: 'md', size: 100, pages: 0, chars: 5 }), 'MD · 1 KB · 5 characters');
});

test('the review state is what the page edits, and counts follow the ticks and choices', () => {
  const s = rows();
  assert.equal(s[0].tags, 'ship');
  let c = core.counts(s);
  assert.deepEqual([c.total, c.ticked, c.merge, c.create, c.warn], [3, 2, 1, 1, 1]);
  core.setChoice(s[0], 'create');
  assert.equal(core.choiceValue(s[0]), 'create');
  c = core.counts(s);
  assert.deepEqual([c.merge, c.create], [0, 2]);
  core.setChoice(s[1], 'merge:42');
  assert.equal(s[1].tick, true, 'choosing a merge ticks the row');
  assert.equal(core.counts(s).merge, 1);
  core.setChoice(s[2], 'skip');
  assert.equal(s[2].tick, false);
  assert.equal(core.counts(s).ticked, 2);
  assert.deepEqual(core.choices(rows()[0]).map((x) => x.value), ['create', 'merge:701', 'skip']);
  assert.match(core.choices(rows()[0])[1].label, /same name/);
});

test('filters by kind, text and "only ones to look at"; select all and none act on what is shown', () => {
  const s = rows();
  assert.deepEqual(core.filterRows(s, { kind: 'item' }).map((r) => r.id), ['r3']);
  assert.deepEqual(core.filterRows(s, { text: 'ferry' }).map((r) => r.id), ['r2']);
  assert.deepEqual(core.filterRows(s, { text: 'SHIP' }).map((r) => r.id), ['r1'], 'tags are searched too');
  assert.deepEqual(core.filterRows(s, { onlyWarn: true }).map((r) => r.id), ['r1', 'r2'], 'a merge hint and a warning are things to look at');
  assert.equal(core.filterRows(s, {}).length, 3);
  core.setAll(s, false, ['r3']);
  assert.deepEqual(s.map((r) => r.tick), [true, false, false]);
  core.setAll(s, true);
  assert.equal(core.counts(s).ticked, 3);
});

test('the apply payload has only the ticked rows with the GM\'s edits and decisions', () => {
  const s = rows();
  s[0].name = 'Cpt. Mira';
  s[0].tags = 'ship, crew , ';
  s[1].tick = true;
  s[2].tick = false;
  const p = core.applyPayload(s);
  assert.deepEqual(p.rows.map((r) => r.id), ['r1', 'r2']);
  assert.equal(p.rows[0].name, 'Cpt. Mira');
  assert.deepEqual(p.rows[0].tags, ['ship', 'crew']);
  assert.deepEqual([p.rows[0].action, p.rows[0].target_id], ['merge', 701]);
  assert.deepEqual(p.rows[0].relations, [{ to: 'Pier 9', type: 'docks at' }]);
  assert.deepEqual([p.rows[1].action, p.rows[1].target_id], ['create', 0]);
  core.setChoice(s[1], 'skip');
  assert.deepEqual(core.applyPayload(s).rows.map((r) => r.id), ['r1']);
});

test('the result and undo lines count what happened', () => {
  assert.equal(core.resultText({ created: [{}, {}], merged: [{}], skipped: 3, failed: [], relations: 2 }), '2 created · 1 merged · 3 skipped · 2 relations');
  assert.equal(core.resultText({ created: [], merged: [], skipped: 0, failed: [{}] }), '0 created · 0 merged · 0 skipped · 1 failed');
  assert.equal(core.undoText({ removed: [{}], restored: [{}], kept: [{ name: 'Pier 9', why: 'it was edited after the import' }] }), '1 removed, 1 put back, 1 left as they are (Pier 9: it was edited after the import)');
});

test('text from a document is escaped before it goes into the page', () => {
  assert.equal(core.esc('<img src=x onerror=alert(1)> & "q"'), '&lt;img src=x onerror=alert(1)&gt; &amp; &quot;q&quot;');
  assert.equal(core.escAttr("a'b"), 'a&#39;b');
  assert.deepEqual([0, 1, 2, 3, 4, 5, 6].map((n) => core.pollDelay(n)), [1000, 1500, 2500, 4000, 6000, 6000, 6000]);
  assert.equal(core.pollDelay(0), 1000);
});

test('the model picker shows the default and its source, and the chosen model is sent', () => {
  assert.equal(core.modelDefaultLabel({ model: 'm-import', source: 'import' }), 'Use the Import default (m-import)');
  assert.equal(core.modelDefaultLabel({ model: 'm-a', source: 'assist' }), 'Use the Assist default (m-a)');
  assert.equal(core.modelDefaultLabel({ model: 'q', source: 'system' }), 'Use the system default (q)');
  assert.equal(core.modelDefaultLabel(null), 'Use the system default');
  const html = core.modelOptionsHtml([{ id: 'a<b', label: 'A' }, { id: 'c' }, { label: 'no id' }], { model: 'm', source: 'import' }, 'c');
  assert.match(html, /^<option value="">Use the Import default \(m\)<\/option>/);
  assert.match(html, /<option value="a&lt;b">A<\/option>/);
  assert.match(html, /<option value="c" selected>c<\/option>/);
  assert.equal((html.match(/<option/g) || []).length, 3, 'a model with no id is not listed');
  assert.equal(core.startPayload([1], { model: ' m-x ' }).options.model, 'm-x');
  assert.equal(core.modelLine({ model_used: 'm-x' }), 'Read with the model m-x');
  assert.equal(core.modelLine({}), '');
});

test('the heading split without AI is a start option with a level and an optional AI step', () => {
  const p = core.startPayload([1], { split: 'heading_noai', ai_fill: true, heading_level: '3' }).options;
  assert.equal(p.split, 'heading_noai');
  assert.equal(p.ai_fill, true);
  assert.equal(p.heading_level, 3);
  const q = core.startPayload([1], { split: 'heading_noai', heading_level: 'nine' }).options;
  assert.equal(q.ai_fill, false);
  assert.equal(q.heading_level, 0, 'automatic');
  const other = core.startPayload([1], { split: 'heading', ai_fill: true, heading_level: 2 }).options;
  assert.equal(other.ai_fill, false, 'the tick only means something with the heading split');
  assert.equal(other.heading_level, 0);
  assert.match(core.headingOptionsHtml('nd-di'), /id="nd-di-hlevel"[\s\S]*id="nd-di-aifill"/);
});

test('near names: the threshold is one of three, the choice shows its score and the transliteration level has words', () => {
  assert.equal(core.startPayload([1], { similar_min: '0.9' }).options.similar_min, 0.9);
  assert.equal(core.startPayload([1], { similar_min: '0.5' }).options.similar_min, 0.85);
  assert.equal(core.startPayload([1], {}).options.similar_min, 0.85);
  assert.match(core.similarOptionsHtml('nd-di'), /id="nd-di-similar"[\s\S]*0\.80[\s\S]*0\.85 \(default\)[\s\S]*0\.90/);
  const labels = core.choices({ candidates: [{ id: 7, name: 'Halid', how: 'translit', score: 0.93 }, { id: 8, name: 'Harbor Master', how: 'similar', score: 0.8666 }] }).map((c) => c.label);
  assert.match(labels[1], /same name, other transliteration/);
  assert.match(labels[2], /similar name \(0\.87\)/);
});

test('merge strategies: a row keeps its strategy only while it merges, and replacing needs the second confirmation', () => {
  const st = rows();
  assert.equal(st[0].strategy, 'fill', 'the default is today\'s behaviour');
  st[0].strategy = 'replace';
  assert.equal(core.replaceCount(st), 1);
  st[0].tick = false;
  assert.equal(core.replaceCount(st), 0, 'an unticked row replaces nothing');
  st[0].tick = true;
  const p = core.applyPayload(st, true);
  assert.equal(p.confirm_replace, true);
  assert.equal(p.rows.find((r) => r.id === 'r1').strategy, 'replace');
  assert.equal(p.rows.find((r) => r.id === 'r3').strategy, 'fill', 'a row that creates has no strategy');
  assert.equal(core.applyPayload(st).confirm_replace, false);
  core.setChoice(st[0], 'create');
  assert.equal(core.replaceCount(st), 0, 'choosing a new entity is not a replace');
  assert.equal(core.strategyValue('delete everything'), 'fill');
  assert.deepEqual(core.STRATEGIES.map((s) => s.value), ['fill', 'append', 'replace']);
});

test('the diff of a strategy is shown field by field, escaped, and says so when nothing changes', () => {
  const d = { target: { id: 7, name: 'Mira <b>' }, strategies: {
    fill: { changed: false, fields: [] },
    replace: { changed: true, fields: [
      { field: 'summary', before: 'Old.', after: 'New <i>.', added: 8, removed: 4, lines: [] },
      { field: 'body', before: null, after: null, added: 20, removed: 10, lines: [{ t: 'eq', x: 'same', a: 1, b: 1 }, { t: 'del', x: 'old line', a: 2 }, { t: 'add', x: 'new line', b: 2 }, { t: 'gap', n: 3 }] },
    ] } } };
  assert.match(core.diffHtml(d, 'fill'), /Nothing would change in “Mira &lt;b&gt;”/);
  const html = core.diffHtml(d, 'replace');
  assert.match(html, /<strong>summary<\/strong>[\s\S]*- Old\.[\s\S]*\+ New &lt;i&gt;\./);
  assert.match(html, /<strong>body<\/strong>[\s\S]*- old line[\s\S]*\+ new line[\s\S]*… 3 unchanged lines/);
  assert.ok(!html.includes('<i>'));
  assert.deepEqual(core.diffLines(d.strategies.replace.fields[1]).map((l) => l.cls), ['eq', 'del', 'add', 'gap']);
});

// ── IM-22: a long review list ─────────────────────────────────────────────────────────────────────────────────────────

const many = () => core.reviewState([
  { id: 'a1', name: 'Капитан Мира', kind: 'character', tags: ['флот'], summary: 'Командует «Чайкой».', body: 'text', confidence: 'high', warnings: [], tick: true, candidates: [{ id: 5, name: 'Мира', how: 'exact', score: 1 }], decision: { action: 'create', target_id: 0 }, source: { path: 'Харбор/crew.md' } },
  { id: 'a2', name: 'Pier 9', kind: 'location', tags: [], summary: 'Docks.', body: 'b', confidence: 'high', warnings: ['No quote'], tick: true, candidates: [], decision: { action: 'create', target_id: 0 }, source: { path: 'Харбор/crew.md' } },
  { id: 'b1', name: 'Neon Wolf', kind: 'creature', tags: [], summary: '', body: 'chrome', confidence: 'high', warnings: [], tick: false, candidates: [], decision: { action: 'create', target_id: 0 }, source: { path: 'bestiary.md' }, reimport: { state: 'changed' } },
  { id: 'b2', name: 'Gull', kind: 'creature', tags: ['bird'], summary: '', body: 'loud', confidence: 'high', warnings: [], tick: true, candidates: [], decision: { action: 'create', target_id: 0 }, source: { path: 'bestiary.md' }, reimport: { state: 'unchanged' } },
]);

test('groupRows by file and kind keeps the order of first appearance and labels the groups', () => {
  const byFile = core.groupRows(many(), 'file');
  assert.deepEqual(byFile.map((g) => [g.label, g.rows.length]), [['Харбор/crew.md', 2], ['bestiary.md', 2]]);
  const byKind = core.groupRows(many(), 'kind');
  assert.deepEqual(byKind.map((g) => [g.key, g.rows.length]), [['character', 1], ['location', 1], ['creature', 2]]);
  assert.equal(core.groupRows(many(), 'none').length, 1);
  assert.equal(core.groupRows(core.reviewState([{ id: 'x', name: 'N', kind: 'note' }]), 'file')[0].label, '(no file)');
  assert.equal(core.defaultGroup(many()), 'file', 'several files: by file');
  const one = core.reviewState([{ id: 'x', name: 'N', kind: 'note', source: { path: 'a.md' } }]);
  assert.equal(core.defaultGroup(one), 'none');
  const long = Array.from({ length: 201 }, (_, i) => ({ id: 'r' + i, name: 'N' + i, kind: 'note', source: { path: 'a.md' } }));
  assert.equal(core.defaultGroup(core.reviewState(long)), 'kind', 'one file but long: by kind');
  const manyFiles = Array.from({ length: 160 }, (_, i) => ({ id: 'r' + i, name: 'n' + i, kind: 'note', source: { path: 'Notes/n' + i + '.md' } }));
  assert.equal(core.defaultGroup(core.reviewState(manyFiles)), 'kind', 'a hundred files of one note each are not a hundred groups: by kind');
});

test('applyBulk changes only ticked rows', () => {
  const st = many();
  const ids = st.map((r) => r.id);
  let res = core.applyBulk(st, ids, { kind: 'item' });
  assert.deepEqual(st.map((r) => r.kind), ['item', 'item', 'creature', 'item']);
  assert.deepEqual(res, { changed: 3, untouched: 0 });
  res = core.applyBulk(st, ids, { addTag: ' Harbor ' });
  assert.equal(st[0].tags, 'флот, harbor');
  assert.equal(st[2].tags, '', 'the unticked row is untouched');
  core.applyBulk(st, ids, { addTag: 'harbor' });
  assert.equal(st[0].tags, 'флот, harbor', 'a tag is never added twice');
  core.applyBulk(st, ids, { folder: ' /Imports\\Harbor/ ' });
  assert.deepEqual(st.map((r) => r.folder), ['Imports/Harbor', 'Imports/Harbor', '', 'Imports/Harbor']);
  // merge goes to the best match and says who had none; skip unticks; create undoes a merge
  res = core.applyBulk(st, ids, { action: 'merge' });
  assert.deepEqual(res, { changed: 1, untouched: 2 });
  assert.equal(st[0].action, 'merge'); assert.equal(st[0].target, 5);
  core.applyBulk(st, ids, { action: 'skip' });
  assert.ok(st.filter((r, i) => i !== 2).every((r) => r.action === 'skip' && !r.tick));
  assert.equal(st[2].action, 'create', 'untouched');
  assert.deepEqual(core.applyBulk(st, ['nope'], { kind: 'note' }), { changed: 0, untouched: 0 });
});

test('filterRows matches Cyrillic case-insensitively, searches the file, and the flags narrow the list', () => {
  const st = many();
  assert.deepEqual(core.filterRows(st, { text: 'КАПИТАН' }).map((r) => r.id), ['a1']);
  assert.deepEqual(core.filterRows(st, 'чайкой').map((r) => r.id), ['a1'], 'the summary, in the plain (rows, text) form');
  assert.deepEqual(core.filterRows(st, { text: 'BESTIARY.md' }).map((r) => r.id), ['b1', 'b2'], 'the file counts');
  assert.deepEqual(core.filterRows(st, '', { onlyWarn: true }).map((r) => r.id), ['a1', 'a2'], 'a duplicate candidate is something to look at too');
  assert.deepEqual(core.filterRows(st, { onlyDupes: true }).map((r) => r.id), ['a1']);
  assert.deepEqual(core.filterRows(st, { onlyChanged: true }).map((r) => r.id), ['b1']);
  assert.deepEqual(core.filterRows(st, { kind: 'creature', text: 'loud' }).map((r) => r.id), ['b2']);
  assert.equal(core.filterRows(st, {}).length, 4);
});

test('the keys act only outside input fields, and the cursor stays inside the list', () => {
  assert.equal(core.keyCommand('j', 'DIV', false, false), 'next');
  assert.equal(core.keyCommand('k', 'LI', false, false), 'prev');
  assert.equal(core.keyCommand(' ', 'DIV', false, false), 'tick');
  assert.equal(core.keyCommand('e', 'DIV', false, false), 'expand');
  assert.equal(core.keyCommand('/', 'BODY', false, false), 'search');
  for (const tag of ['INPUT', 'TEXTAREA', 'SELECT', 'input']) { assert.equal(core.keyCommand('j', tag, false, false), '', tag); }
  assert.equal(core.keyCommand('j', 'DIV', true, false), '', 'an editable region is a field too');
  assert.equal(core.keyCommand('j', 'DIV', false, true), '', 'Ctrl+J is the browser\'s');
  assert.equal(core.keyCommand('x', 'DIV', false, false), '');
  const ids = ['a', 'b', 'c'];
  assert.equal(core.moveCursor(ids, '', 1), 'a');
  assert.equal(core.moveCursor(ids, '', -1), 'c');
  assert.equal(core.moveCursor(ids, 'a', -1), 'a');
  assert.equal(core.moveCursor(ids, 'b', 1), 'c');
  assert.equal(core.moveCursor(ids, 'c', 1), 'c');
  assert.equal(core.moveCursor([], 'a', 1), '');
});

test('the apply payload carries the folder the GM set', () => {
  const st = many();
  core.applyBulk(st, ['a1'], { folder: 'Imports/Harbor' });
  const p = core.applyPayload(st);
  assert.equal(p.rows.find((r) => r.id === 'a1').folder, 'Imports/Harbor');
  assert.equal(p.rows.find((r) => r.id === 'a2').folder, '');
});
