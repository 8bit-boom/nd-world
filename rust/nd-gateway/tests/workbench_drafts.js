// Draft cards, grouping, diffs, mixing and the edit form (static/js/workbench-drafts.js).
const test = require('node:test');
const assert = require('node:assert');
const D = require('../../../static/js/workbench-drafts.js');

const draft = (id, kind, action, payload, checks, extra) => Object.assign({ id, kind, action, status: 'draft', title: payload.name || payload.title || 't', payload, checks: checks || {} }, extra || {});

test('a card for a new entity says GM only and names its duplicates in words', () => {
  const m = D.cardModel(draft(3, 'entity', 'create', { name: 'Иван Петров', visible_to_players: false }, { dupes: [{ id: 901, name: 'Ivan Petrov', how: 'translit' }, { change_id: 4, name: 'Иван', how: 'exact' }], warnings: ['x'] }));
  assert.equal(m.label, 'New entity');
  assert.deepEqual(m.badges.map((b) => b.key), ['visibility', 'dupes', 'warnings']);
  assert.equal(m.badges[0].text, 'GM only');
  assert.equal(m.dupes[0].text, '“Ivan Petrov” is the same name in another spelling');
  assert.match(m.dupes[1].text, /^Another draft has the same name/);
  assert.equal(m.canMerge, true);
  assert.equal(m.mergeTarget, 901);
});

test('a visible draft is flagged and an applied one can be undone', () => {
  const m = D.cardModel(draft(1, 'entity', 'create', { name: 'A', visible_to_players: true }));
  assert.equal(m.badges[0].tone, 'warn');
  const a = D.cardModel(Object.assign(draft(2, 'quest', 'create', { title: 'Q' }), { status: 'applied' }));
  assert.equal(a.canUndo, true);
  assert.equal(a.canEdit, false);
  assert.equal(a.badges.some((b) => b.key === 'applied'), true);
});

test('only a sure duplicate is called probably existing', () => {
  const near = D.cardModel(draft(1, 'entity', 'create', { name: 'A' }, { dupes: [{ id: 2, name: 'Ab', how: 'similar' }] }));
  assert.equal(near.badges.find((b) => b.key === 'dupes').text, 'Looks like an existing one');
  const sure = D.cardModel(draft(1, 'entity', 'create', { name: 'A' }, { dupes: [{ id: 2, name: 'A', how: 'alias' }] }));
  assert.equal(sure.badges.find((b) => b.key === 'dupes').tone, 'danger');
});

test('groups: waiting by kind (new first), then applied, then errors; discarded are dropped', () => {
  const list = [
    draft(5, 'entity', 'update', { summary: 's' }),
    draft(2, 'entity', 'create', { name: 'B' }),
    draft(1, 'entity', 'create', { name: 'A' }),
    draft(3, 'quest', 'create', { title: 'Q' }),
    Object.assign(draft(6, 'fact', 'create', { content: 'f' }), { status: 'applied' }),
    Object.assign(draft(7, 'fact', 'create', { content: 'g' }), { status: 'error', error: 'boom' }),
    Object.assign(draft(8, 'fact', 'create', { content: 'h' }), { status: 'discarded' }),
    Object.assign(draft(9, 'fact', 'create', { content: 'i' }), { status: 'undone' }),
  ];
  const g = D.groupChanges(list);
  assert.deepEqual(g.waiting.map((x) => x.label), ['New entities', 'New quests', 'Changes to entities']);
  assert.deepEqual(g.waiting[0].items.map((c) => c.id), [1, 2]);
  assert.equal(g.waitingCount, 4);
  assert.deepEqual(g.applied.map((c) => c.id), [6]);
  assert.deepEqual(g.errors.map((c) => c.id), [7]);
});

test('diffLines marks added and removed lines; foldDiff folds the quiet stretches', () => {
  const d = D.diffLines('a\nb\nc', 'a\nB\nc\nd');
  assert.deepEqual(d.map((x) => x.t + ':' + x.text), ['same:a', 'del:b', 'add:B', 'same:c', 'add:d']);
  assert.deepEqual(D.diffLines('', 'x'), [{ t: 'add', text: 'x' }]);
  const long = Array.from({ length: 20 }, (_, i) => 'l' + i).join('\n');
  const f = D.foldDiff(D.diffLines(long, long.replace('l10', 'X')), 1);
  assert.deepEqual(f.map((x) => x.t), ['gap', 'same', 'del', 'add', 'same', 'gap']);
});

test('mix takes single fields from other variants', () => {
  const v = [{ name: 'A', summary: 'one', body: 'b1' }, { name: 'B', summary: 'two', body: 'b2' }];
  assert.deepEqual(D.mix(v, { summary: 1 }), { name: 'A', summary: 'two', body: 'b1' });
  assert.deepEqual(D.mix(v, {}), v[0]);
  assert.deepEqual(D.mix([], { a: 0 }), {});
});

test('the form: fields per kind, Cyrillic lists, custom fields, booleans', () => {
  const fields = D.fieldsFor('entity', { fields: [{ key: 'health', label: 'Здоровье' }] }, 'create');
  assert.equal(fields[0].key, 'name');
  assert.equal(fields[fields.length - 1].key, 'fields.health');
  assert.equal(D.fieldsFor('entity', null, 'update').some((f) => f.key === 'name'), false);
  const values = { name: 'Иван', tags: '#шпион, лис\nвор', aliases: 'Лис', visible_to_players: 'on', 'fields.health': '18' };
  const p = D.payloadFromForm(values, fields, { body: 'kept', custom_fields: { armor: '2' } });
  assert.deepEqual(p.tags, ['шпион', 'лис', 'вор']);
  assert.equal(p.visible_to_players, true);
  assert.equal(p.body, 'kept');
  assert.deepEqual(p.fields, { armor: '2', health: '18' });
  assert.equal(p.custom_fields, undefined, 'one name for template fields; the old one is still read');
  assert.equal(D.formValue(p, fields.find((f) => f.key === 'tags')), 'шпион, лис, вор');
  assert.equal(D.formValue(p, fields.find((f) => f.key === 'fields.health')), '18');
});

test('escaping and the result words', () => {
  assert.equal(D.esc('<b onclick="x">&\'</b>'), '&lt;b onclick=&quot;x&quot;&gt;&amp;&#39;&lt;/b&gt;');
  assert.equal(D.resultText([{ id: 1, ok: true }]), '1 change applied.');
  assert.equal(D.resultText([{ id: 1, ok: true }, { id: 2, ok: false, detail: 'No such entity' }]), '1 applied, 1 did not: #2 No such entity');
});

test('WB-26: lore hints become badges and plain data; a check with no sources says so; only entity drafts can be checked', () => {
  const m = D.cardModel(draft(1, 'entity', 'create', { name: 'Hale' }, { lore: { unknown_names: ['Salt Door'], unresolved_relations: ['X'], unclosed_hiding: true } }));
  assert.deepEqual(m.badges.map((b) => b.key), ['visibility', 'names']);
  assert.equal(m.badges[1].text, 'New names (1)');
  assert.deepEqual([m.lore.names, m.lore.relations, m.lore.hiding, m.lore.checked], [['Salt Door'], ['X'], true, false]);
  assert.equal(m.canCheck, true);
  const k = D.cardModel(draft(2, 'entity', 'create', { name: 'M' }, { lore_check: { passages: 3, conflicts: [{ claim: 'c', passage_label: 'S1', title: 'Guild', quote: 'led by Odo' }] } }));
  const bk = k.badges.find((b) => b.key === 'conflicts');
  assert.equal(bk.text, '1 conflict');
  assert.equal(bk.tone, 'danger');
  assert.deepEqual(k.lore.conflicts[0], { claim: 'c', label: 'S1', title: 'Guild', quote: 'led by Odo' });
  const none = D.cardModel(draft(3, 'entity', 'create', { name: 'M' }, { lore_check: { passages: 3, conflicts: [] } }));
  assert.equal(none.badges.find((b) => b.key === 'checked').text, 'Checked: no conflicts');
  const nosrc = D.cardModel(draft(4, 'entity', 'create', { name: 'M' }, { lore_check: { passages: 0, conflicts: [], note: 'The project has no sources to check against: add some in Sources.' } }));
  assert.equal(nosrc.badges.some((b) => b.key === 'checked'), false, 'nothing was checked, so no green badge');
  assert.match(nosrc.lore.note, /no sources/);
  assert.equal(D.cardModel(draft(5, 'quest', 'create', { title: 'Q' })).canCheck, false);
  assert.equal(D.cardModel(Object.assign(draft(6, 'entity', 'create', { name: 'A' }), { status: 'applied' })).canCheck, false);
});

test('an update changes visibility only when the GM picks it', () => {
  for (const kind of ['entity', 'quest', 'fact']) {
    const fields = D.fieldsFor(kind, null, 'update');
    const vis = fields.find((f) => f.key === 'visible_to_players');
    assert.equal(vis.type, 'tri', kind);
    assert.deepEqual(vis.options.map((o) => o[1]), ['Leave as is', 'Players can see', 'GM only']);
    const base = { summary: 's' };
    assert.equal(D.formValue(base, vis), '');
    const values = {};
    fields.forEach((f) => { values[f.key] = D.formValue(base, f); });
    const saved = D.payloadFromForm(values, fields, base);
    assert.equal('visible_to_players' in saved, false, kind + ': an untouched control changes nothing');
    assert.equal('body' in saved, false, kind + ': an empty box does not blank a field the draft never had');
    assert.equal(D.payloadFromForm({ visible_to_players: 'true' }, fields, base).visible_to_players, true);
    assert.equal(D.payloadFromForm({ visible_to_players: 'false' }, fields, base).visible_to_players, false);
    assert.equal('visible_to_players' in D.payloadFromForm({ visible_to_players: '' }, fields, { visible_to_players: true }), false);
  }
  const m = D.cardModel(draft(1, 'entity', 'update', { visible_to_players: true }));
  assert.equal(m.badges[0].text, 'Players will see it');
});

test('what was not applied is put in words, and unused text can be added below', () => {
  const m = D.cardModel(draft(1, 'entity', 'update', { summary: 's' }, { retargeted: { strategy: 'fill' }, not_applied: [{ code: 'rel_unknown', name: 'Nobody' }, { code: 'body_kept', value: 'New text.' }] }));
  assert.equal(m.notApplied.length, 2);
  assert.match(m.notApplied[0], /Nobody/);
  assert.match(m.notApplied[1], /description was not used/);
  assert.equal(m.canAddBelow, true);
  assert.equal(D.notAppliedText({ code: 'rel_exists', name: 'Ivo' }, (s) => s.replace('Connection already there', 'Уже есть')), 'Уже есть: Ivo.');
});
