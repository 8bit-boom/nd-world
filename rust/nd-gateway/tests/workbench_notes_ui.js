// Notes on entries, the page's own logic: the chat chip, the composer shortcut that must leave "add a note" to the chat, the draft card and form,
// and the text box of the Entities tab. node --test rust/nd-gateway/tests/workbench_notes_ui.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const js = (name) => require(path.join(__dirname, '../../../static/js', name));

test('asking for a note goes to the chat, not into the put shortcut', () => {
  const put = js('workbench-put.js');
  for (const text of ['add notes to Mara about the debt', 'Add note to Mara', 'please write notes for the Guild', 'добавь заметку к Маре о долге', 'Запиши заметку для гильдии']) assert.equal(put.detectIntent(text), null, text);
  // putting the last answer somewhere still works
  assert.equal(put.detectIntent('put the notes into Barracks').target, 'gm_note');
  assert.equal(put.detectIntent('add this into Barracks').name, 'Barracks');
  assert.equal(put.detectIntent('добавь это в Казармы').name, 'Казармы');
});

test('a draft card says who sees the note, and its form edits only the note', () => {
  const D = js('workbench-drafts.js');
  const m = D.cardModel({ id: 3, kind: 'entity_note', action: 'create', status: 'draft', title: 'Note for Mara', payload: { name: 'Mara', text: 'x', visible_to_players: false }, checks: {} });
  assert.equal(m.label, 'New note');
  assert.deepEqual(m.badges.map((b) => b.text), ['GM only']);
  const shown = D.cardModel({ kind: 'entity_note', action: 'create', status: 'draft', payload: { visible_to_players: true }, checks: { warnings: ['careful'] } });
  assert.deepEqual(shown.badges.map((b) => b.text), ['Players can see it', '1 warning']);
  assert.deepEqual(D.fieldsFor('entity_note', null, 'create').map((f) => f.key), ['text', 'visible_to_players']);
});

test('the chat chip of a note offers Add note, or says it was added', () => {
  const md = js('workbench-markdown.js');
  const render = md.render || md.toHtml || md.markdown;
  const waiting = render('[[draft:7|Mara|note|]]');
  assert.match(waiting, /data-kind="note"/);
  assert.match(waiting, /data-act="apply">Add note/);
  assert.match(waiting, /GM only/);
  assert.match(render('[[draft:7|Mara|note|shown]]'), /Players will see it/);
  const done = render('[[draft:8|<b>|note|done]]');
  assert.doesNotMatch(done, /data-act="apply"/);
  assert.match(done, /Added\./);
  assert.doesNotMatch(done, /<b>/);
});

test("the model's text goes under what the GM typed", () => {
  const { merged } = js('workbench-entities-notes.js');
  assert.equal(merged('', 'New', ''), 'New');
  assert.equal(merged('Old', 'New', 'Old'), 'New');
  assert.equal(merged('Mine', 'New', 'Old'), 'Mine\n\nNew');
});
