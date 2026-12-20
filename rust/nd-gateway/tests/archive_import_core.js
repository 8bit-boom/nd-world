// The pure helpers of the "Import from an archive" dialog (static/js/archive-import-core.js): the folder tree, folder choices, counts, the payload of changed
// choices, sizes and times in words. Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const core = require('../../../static/js/archive-import-core.js');

const items = () => [
  { idx: 0, path: 'Харбор/Мира.md', folder: 'Харбор', size: 100, class: 'prose', format: 'md', choice: '', allowed: ['skip', 'ai'] },
  { idx: 1, path: 'Харбор/Доки/Пирс.txt', folder: 'Харбор/Доки', size: 50, class: 'prose', format: 'txt', choice: '', allowed: ['skip', 'ai'] },
  { idx: 2, path: 'Харбор/pic.png', folder: 'Харбор', size: 2000, class: 'image', format: 'png', choice: '', allowed: ['skip'] },
  { idx: 3, path: 'readme.txt', folder: '', size: 10, class: 'prose', format: 'txt', choice: '', allowed: ['skip', 'ai'] },
  { idx: 4, path: 'inner.zip', folder: '', size: 900, class: 'archive', format: 'zip', choice: '', allowed: ['skip', 'open'] },
];

test('buildTree nests folders and sums sizes', () => {
  const t = core.buildTree(items());
  assert.equal(t.count, 5);
  assert.equal(t.size, 3060);
  assert.deepEqual(t.folders.map((f) => f.path), ['Харбор']);
  const h = t.folders[0];
  assert.equal(h.count, 3);
  assert.equal(h.size, 2150);
  assert.deepEqual(h.folders.map((f) => f.path), ['Харбор/Доки']);
  assert.equal(h.folders[0].files[0].path, 'Харбор/Доки/Пирс.txt');
  assert.equal(h.byClass.image, 1);
  assert.deepEqual(t.files.map((f) => f.path).sort(), ['inner.zip', 'readme.txt']);
  assert.equal(core.filesOf(t).length, 5);
  assert.equal(core.buildTree([]).count, 0);
});

test('folders that hold only junk are listed last', () => {
  const t = core.buildTree([{ idx: 0, path: '.obsidian/a.json', folder: '.obsidian', size: 1, class: 'ignored' }, { idx: 1, path: 'Zeta/a.md', folder: 'Zeta', size: 1, class: 'prose' }, { idx: 2, path: 'Alpha/a.md', folder: 'Alpha', size: 1, class: 'prose' }]);
  assert.deepEqual(t.folders.map((f) => f.name), ['Alpha', 'Zeta', '.obsidian']);
});

test('applyFolderChoice skips incompatible classes', () => {
  const its = items();
  const t = core.buildTree(its);
  const r = core.applyFolderChoice(t.folders[0], 'ai');
  assert.equal(r.changed.length, 2);
  assert.equal(r.skipped, 1, 'the picture cannot be read by the AI');
  assert.equal(its[0].choice, 'ai');
  assert.equal(its[2].choice, '');
  const r2 = core.applyFolderChoice(t.folders[0], 'skip');
  assert.equal(r2.changed.length, 3);
  assert.equal(its[2].choice, 'skip');
  // an empty choice takes back whatever was chosen
  core.applyFolderChoice(t, '');
  assert.ok(its.every((i) => i.choice === ''));
});

test('countsOf counts by choice', () => {
  const its = items();
  let c = core.countsOf(its, true);
  assert.deepEqual([c.files, c.byChoice.ai, c.byChoice.skip, c.byChoice.open], [5, 3, 2, 0]);
  assert.equal(c.bytesChosen, 160);
  assert.equal(c.byClass.prose, 3);
  c = core.countsOf(its, false);
  assert.equal(c.byChoice.ai, 0, 'no AI set up: documents are skipped by default');
  its[4].choice = 'open';
  its[3].choice = 'ai';
  c = core.countsOf(its, false);
  assert.deepEqual([c.byChoice.ai, c.byChoice.open], [1, 1]);
  // a choice the class does not allow is ignored
  its[2].choice = 'ai';
  assert.equal(core.effectiveOf(its[2], true), 'skip');
});

test('choicesPayload lists only changed rows', () => {
  const its = items();
  const original = { 0: '', 1: 'skip' };
  its[0].choice = 'skip';
  its[1].choice = 'skip';
  its[3].choice = '';
  assert.deepEqual(core.choicesPayload(its, original), { items: [{ idx: 0, choice: 'skip' }] });
  its[1].choice = '';
  assert.deepEqual(core.choicesPayload(its, original).items.map((i) => i.idx), [0, 1]);
});

test('formatEta says about N min', () => {
  assert.equal(core.formatEta(20), 'less than a minute');
  assert.equal(core.formatEta(1500), 'about 25 min');
  assert.equal(core.formatEta(60), 'about 1 min');
  assert.equal(core.formatEta(7800), 'about 2 h 10 min');
  assert.equal(core.formatEta(7200), 'about 2 h');
});

test('sizes, summary and status words', () => {
  assert.equal(core.formatSize(512), '512 B');
  assert.equal(core.formatSize(2048), '2 KB');
  assert.equal(core.formatSize(5 * 1048576), '5.0 MB');
  assert.equal(core.formatSize(3 * 1073741824), '3.0 GB');
  const its = items();
  its.push({ idx: 5, path: 'x/b.csv', folder: 'x', size: 5, class: 'structured', format: 'csv', allowed: ['skip'] });
  const s = core.summaryText(core.countsOf(its, true), { parts: 2, est_seconds: 240 });
  assert.match(s, /^6 files: 3 files for the AI \(2 parts, about 4 min of AI time, rough\)/);
  assert.match(s, /1 note or table as entities \(no AI\)/);
  const withPic = its.concat([{ idx: 9, path: 'x/p.png', folder: 'x', size: 5, class: 'image', format: 'png' }, { idx: 10, path: 'x/p.bmp', folder: 'x', size: 5, class: 'image', format: 'bmp' }]);
  assert.deepEqual(core.allowedChoices('audio', 'mp3'), ['skip', 'clip']);
  assert.equal(core.effectiveOf(withPic[6], true), 'picture');
  assert.equal(core.effectiveOf(withPic[7], true), 'skip');
  assert.match(core.summaryText(core.countsOf(withPic, true), null), /1 picture or clip to attach where they match/);
  assert.match(s, /2 skipped$/);
  assert.equal(core.statusText({ status: 'extracting', note: 'Unpacked 2 of 5' }), 'Unpacking… — Unpacked 2 of 5');
  assert.equal(core.statusText({ status: 'listed', note: 'x' }), 'Choose what to import');
  assert.deepEqual(core.allowedChoices('image', 'bmp'), ['skip']);
  assert.deepEqual(core.allowedChoices('image', 'png'), ['skip', 'picture']);
  assert.deepEqual(core.allowedChoices('structured', 'md'), ['skip', 'structured', 'ai']);
  assert.deepEqual(core.allowedChoices('structured', 'csv'), ['skip', 'structured']);
  assert.equal(core.classIcon('prose'), '📄');
  assert.equal(core.choiceLabel('ai'), 'Read with the AI');
  assert.equal(core.pollDelay(0), 1000);
  assert.equal(core.pollDelay(99), 6000);
});

test('the start options are capped and cleaned', () => {
  const o = core.startOptions({ kinds: ['character'], split: 'bogus', default_kind: ' note ', tags: ' Harbor, ,Session 4 ', folder: 'Imports', visibility: 'world', instruction: 'x'.repeat(2000), mode: 'create', think: 'extreme' });
  assert.deepEqual(o.tags, ['harbor', 'session 4']);
  assert.equal(o.split, 'ai');
  assert.equal(o.visibility, 'gm', 'GM only unless asked');
  assert.equal(o.instruction.length, 1500);
  assert.equal(o.mode, 'create');
  assert.equal(o.think, '');
  assert.equal(core.startOptions({ visibility: 'players', think: 'low' }).visibility, 'players');
  assert.equal(core.startOptions({ keep_visibility: true }).keep_visibility, true);
  assert.equal(core.startOptions({ keep_visibility: 'yes' }).keep_visibility, false);
});

test('video and map files have choices, defaults and a summary line', () => {
  assert.deepEqual(core.allowedChoices('video', 'mp4'), ['skip', 'clip']);
  assert.deepEqual(core.allowedChoices('video', 'avi'), ['skip']);
  assert.deepEqual(core.allowedChoices('map', 'dd2vtt'), ['skip', 'map']);
  assert.equal(core.effectiveOf({ class: 'video', format: 'mkv' }, false), 'clip');
  assert.equal(core.effectiveOf({ class: 'map', format: 'uvtt' }, false), 'map');
  assert.equal(core.effectiveOf({ class: 'map', format: 'uvtt', choice: 'skip' }, false), 'skip');
  assert.match(core.choiceLabel('map'), /map/i);
  const its = [{ idx: 0, class: 'map', format: 'dd2vtt', size: 5 }, { idx: 1, class: 'map', format: 'uvtt', size: 5 }, { idx: 2, class: 'video', format: 'mp4', size: 5 }];
  const text = core.summaryText(core.countsOf(its, false), null);
  assert.match(text, /2 maps to import \(GM-only\)/);
  assert.match(text, /1 picture or clip/);
  assert.doesNotMatch(text, /not read in this version/);
});

test('the options box says "for the AI" only while a file goes to the AI', () => {
  const doc = { idx: 0, class: 'prose', format: 'txt', size: 5 };
  assert.equal(core.optionsLabel(core.countsOf([doc], true)), 'Options for the AI');
  assert.equal(core.optionsLabel(core.countsOf([doc], false)), 'Import options');
  assert.equal(core.optionsLabel(core.countsOf([{ idx: 1, class: 'structured', format: 'csv', size: 5 }], true)), 'Import options');
});

test('a note the AI can read goes to the AI by default; tables and exports stay exact', () => {
  const note = { idx: 0, class: 'structured', format: 'md', size: 5 };
  assert.equal(core.effectiveOf(note, true), 'ai');
  assert.equal(core.effectiveOf(note, false), 'structured', 'without a model the note is read without one');
  assert.equal(core.effectiveOf({ idx: 1, class: 'structured', format: 'csv', size: 5 }, true), 'structured');
  assert.equal(core.effectiveOf({ idx: 2, class: 'ndexport', format: 'json', size: 5 }, true), 'structured');
  assert.equal(core.effectiveOf({ ...note, choice: 'structured' }, true), 'structured', 'a choice of the GM wins');
  const c = core.countsOf([note, { idx: 3, class: 'prose', format: 'txt', size: 5 }], true);
  assert.equal(c.byChoice.ai, 2, 'the estimate and the Start button count the note as an AI file');
});

test('"Set all files to…" changes what can use the method and counts what cannot', () => {
  const mk = () => [
    { idx: 0, class: 'structured', format: 'md', size: 1 }, { idx: 1, class: 'structured', format: 'md', size: 1 },
    { idx: 2, class: 'structured', format: 'csv', size: 1 }, { idx: 3, class: 'prose', format: 'txt', size: 1 },
    { idx: 4, class: 'image', format: 'png', size: 1 }, { idx: 5, class: 'audio', format: 'mp3', size: 1 },
    { idx: 6, class: 'video', format: 'mp4', size: 1 }, { idx: 7, class: 'map', format: 'dd2vtt', size: 1 }, { idx: 8, class: 'image', format: 'bmp', size: 1 },
  ];
  let its = mk();
  // notes -> no AI: both notes change
  let r = core.applyBulkChoice(its, 'notes', 'structured');
  assert.deepEqual([r.changed, r.couldNot], [2, 0]);
  assert.deepEqual(its.filter((i) => i.choice === 'structured').map((i) => i.idx), [0, 1]);
  // all -> AI: the notes, the document; the table, pictures, audio, video and maps cannot
  its = mk();
  r = core.applyBulkChoice(its, 'all', 'ai');
  assert.deepEqual([r.changed, r.couldNot], [3, 6]);
  assert.equal(core.bulkText(r), 'Changed 3, 6 could not use it');
  assert.equal(its[2].choice, undefined, 'a file that cannot use it is left as it was');
  // "attach" picks the picture or clip method of each file
  its = mk();
  r = core.applyBulkChoice(its, 'all', 'attach');
  assert.deepEqual(its.filter((i) => i.choice).map((i) => i.choice), ['picture', 'clip', 'clip']);
  assert.deepEqual([r.changed, r.couldNot], [3, 6], 'the bmp picture cannot be attached');
  // by kind
  its = mk();
  assert.deepEqual([core.applyBulkChoice(its, 'tables', 'skip').changed, core.applyBulkChoice(its, 'maps', 'skip').changed, core.applyBulkChoice(its, 'video', 'skip').changed], [1, 1, 1]);
  assert.equal(core.bulkText({ changed: 5, couldNot: 0 }), 'Changed 5');
  // back to the defaults clears the choices
  r = core.applyBulkChoice(its, 'all', 'default');
  assert.equal(r.changed, 9);
  assert.ok(its.every((i) => !i.choice));
  assert.equal(core.applyBulkChoice(its, 'nope', 'skip').changed, 0);
});

test('startOptions carries the chosen model', () => {
  assert.equal(core.startOptions({ model: '  m-1 ' }).model, 'm-1');
  assert.equal(core.startOptions({}).model, '');
});

test('startOptions carries the merge mode of an nd-world export', () => {
  assert.equal(core.startOptions({}).merge, 'update');
  assert.equal(core.startOptions({ merge: 'new_only' }).merge, 'new_only');
  assert.equal(core.startOptions({ merge: 'overwrite' }).merge, 'update');
});

test('the archive dialog sends the heading split option too', () => {
  const o = core.startOptions({ split: 'heading_noai', ai_fill: true, heading_level: '2' });
  assert.equal(o.split, 'heading_noai');
  assert.equal(o.ai_fill, true);
  assert.equal(o.heading_level, 2);
  assert.equal(core.startOptions({ split: 'ai', ai_fill: true }).ai_fill, false);
});

test('the archive dialog sends the near-name threshold', () => {
  assert.equal(core.startOptions({ similar_min: '0.8' }).similar_min, 0.8);
  assert.equal(core.startOptions({ similar_min: 'x' }).similar_min, 0.85);
});

// ── IM-24: presets and the folder mapping ───────────────────────────────────────────────────────────────────────
const vaultItems = () => [
  { idx: 0, path: 'Персонажи/Мира.md', folder: 'Персонажи', class: 'structured', format: 'md', choice: '', allowed: ['skip', 'structured', 'ai'] },
  { idx: 1, path: 'Notes/a.md', folder: 'Notes', class: 'structured', format: 'md', choice: 'skip', allowed: ['skip', 'structured', 'ai'] },
  { idx: 2, path: 'zoo.csv', folder: '', class: 'structured', format: 'csv', choice: '', allowed: ['skip', 'structured'] },
  { idx: 3, path: 'Персонажи/mira.png', folder: 'Персонажи', class: 'image', format: 'png', choice: '', allowed: ['skip', 'picture'] },
  { idx: 4, path: 'doc.pdf', folder: '', class: 'prose', format: 'pdf', choice: '', allowed: ['skip', 'ai'] },
  { idx: 5, path: 'export.json', folder: '', class: 'ndexport', format: 'json', choice: '', allowed: ['skip', 'structured'] },
];

test('presets set the expected choices and options', () => {
  const ob = core.presetChoices('obsidian', vaultItems());
  assert.deepEqual(ob.choices, { 0: 'structured', 1: 'structured', 2: 'structured', 3: 'picture', 4: '', 5: 'structured' });
  assert.equal(ob.changed, 5, 'the skipped note is set again; the pdf stays at its default');
  assert.deepEqual(ob.options, {});
  const se = core.presetChoices('session', vaultItems());
  assert.deepEqual(se.choices, { 0: 'ai', 1: 'ai', 2: '', 3: '', 4: 'ai', 5: '' });
  assert.deepEqual(se.options, { split: 'heading', default_kind: 'note', tags: 'session' });
  const be = core.presetChoices('bestiary', vaultItems());
  assert.deepEqual(be.choices, { 0: '', 1: '', 2: 'structured', 3: '', 4: '', 5: 'structured' });
  assert.equal(be.options.default_kind, 'creature');
  const nd = core.presetChoices('ndexport', vaultItems());
  assert.deepEqual(nd.choices, { 0: '', 1: '', 2: '', 3: 'picture', 4: '', 5: 'structured' });
  assert.equal(core.presetChoices('nope', vaultItems()), null);
  // a choice a file cannot take is left at its default
  const pdf = [{ idx: 0, path: 'a.png', folder: '', class: 'image', format: 'png', choice: '', allowed: ['skip'] }];
  assert.deepEqual(core.presetChoices('obsidian', pdf).choices, { 0: '' });
  assert.deepEqual(core.PRESETS.map((p) => p[0]), ['obsidian', 'session', 'bestiary', 'ndexport']);
});

test('the mapping rows are the folders with notes, filled in from the remembered profile', () => {
  const profile = [{ folder: 'Персонажи', kind: 'character', tags: ['npc'], to_folder: '' }, { folder: 'Old/Notes', kind: 'creature', tags: [], to_folder: 'Odds' }, { folder: 'Gone', kind: 'item', tags: [], to_folder: '' }];
  const rows = core.mappingRows(vaultItems(), profile, ['character', 'creature', 'note']);
  assert.deepEqual(rows.map((r) => r.folder), ['Notes', 'Персонажи']);
  assert.deepEqual(rows[1], { folder: 'Персонажи', count: 1, kind: 'character', tags: 'npc', to_folder: '', remembered: true });
  assert.equal(rows[0].kind, 'creature', 'the same folder name in another place is remembered when it is unique');
  assert.equal(rows[0].to_folder, 'Odds');
  // a remembered kind this world does not have any more is dropped
  assert.equal(core.mappingRows(vaultItems(), profile, ['note'])[1].kind, '');
  assert.deepEqual(core.mappingRows([], profile, []), []);
});

test('the folder map sent with Start keeps what is set and what was remembered for other folders', () => {
  const rows = [{ folder: 'Персонажи', kind: 'character', tags: 'NPC, #crew', to_folder: ' Cast ' }, { folder: 'Notes', kind: '', tags: '', to_folder: '' }];
  const profile = [{ folder: 'Notes', kind: 'creature', tags: [], to_folder: '' }, { folder: 'Gone', kind: 'item', tags: ['x'], to_folder: '' }];
  assert.deepEqual(core.folderMapPayload(rows, profile), [
    { folder: 'Персонажи', kind: 'character', tags: ['npc', 'crew'], to_folder: 'Cast' },
    { folder: 'Gone', kind: 'item', tags: ['x'], to_folder: '' },
  ]);
  assert.deepEqual(core.folderMapPayload([], []), []);
  assert.deepEqual(core.startOptions({ folder_map: [{ folder: 'A', kind: 'note' }] }).folder_map, [{ folder: 'A', kind: 'note' }]);
  assert.equal(core.startOptions({}).folder_map, undefined);
});
