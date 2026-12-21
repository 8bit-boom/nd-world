// Paste-ready entity text (static/js/workbench-paste.js): the cleaner must agree with world_workbench/paste.rs on the owner's exact Arena / Lattis text.
const test = require('node:test');
const assert = require('node:assert');
const P = require('../../../static/js/workbench-paste.js');

const ARENA = 'How it is **[Proposed]** to operate:**\nThe evidence [S1] states that the Arena sits under Lattis, and [S2, S3] that fights are held at dusk. [[S1|Lattis]]\n**[Open]** Who owns the Arena?\n**What it is:** a pit.';

test('the Arena example loses every leaked mark', () => {
  const c = P.clean(ARENA);
  for (const leak of ['**[', '[Proposed]', '[S1]', '[Open]', '[[']) assert.ok(!c.includes(leak), leak + ' in ' + c);
  assert.ok(c.startsWith('How it is to operate:'), c);
  assert.ok(c.includes('The evidence states that the Arena sits under Lattis, and that fights are held at dusk.'), c);
  assert.ok(c.includes('**What it is:** a pit.'), c);
  assert.ok(!c.includes('  '), c);
});

test('labels, Cyrillic, links and odd marks', () => {
  assert.equal(P.clean('Старый порт [Предложено] живёт ночью [S1].'), 'Старый порт живёт ночью.');
  assert.equal(P.clean('See [the map](https://x.test) [Inferred] now'), 'See [the map](https://x.test) now');
  assert.equal(P.clean('A **bold** claim, and a **stray'), 'A bold claim, and a stray');
  assert.equal(P.clean('x [S1][S2] y'), 'x y');
  assert.equal(P.clean('a\n\n\n\nb  \n'), 'a\n\nb');
  assert.equal(P.clean('Plain text stays.'), 'Plain text stays.');
  assert.equal(P.clean(null), '');
});

test('blocks are read by field and cleaned', () => {
  const a = 'Here.\n```nd-text field: summary\nA pit **[Proposed]** [S1].\n```\n```nd-text field: Description\nLong text.\n```\n```nd-text field: notes\n[Open] Who owns it?\n```\n```js\nnope\n```';
  const b = P.blocks(a);
  assert.deepEqual(b.map((x) => x.field), ['summary', 'description', 'notes']);
  assert.equal(b[0].text, 'A pit.');
  assert.equal(b[2].text, 'Who owns it?');
  assert.equal(P.fieldOf('nd-text'), '');
  assert.equal(P.fieldOf('nd-textual'), null);
  assert.equal(P.fieldOf('chart'), null);
});

test('payloads: description is the body, notes never go in, unknown fields are template fields, lists are split', () => {
  const b = [{ field: 'name', text: 'Арена' }, { field: 'summary', text: 'Яма.' }, { field: 'description', text: 'Текст.' }, { field: 'notes', text: 'Вопрос?' }, { field: 'tags', text: '#арена, бои' }, { field: 'mood', text: 'мрачно' }];
  assert.deepEqual(P.payloadFrom(b), { name: 'Арена', summary: 'Яма.', body: 'Текст.', tags: ['арена', 'бои'], custom_fields: { mood: 'мрачно' } });
  assert.deepEqual(P.payloadFrom(b, 'summary'), { summary: 'Яма.' });
  assert.equal(P.label('notes'), 'Notes for you (not part of the text)');
  assert.equal(P.label('core_function'), 'Core function');
});

test('requests for entity text are recognised in English and Russian', () => {
  for (const t of ['Write the description of the Arena under Lattis', 'Опиши гильдию воров', 'напиши текст для организации Арена', 'Придумай персонажа — трактирщика']) assert.ok(P.wantsEntityText(t), t);
  for (const t of ['What does the world say about the Arena?', 'Find contradictions', 'write a Python script']) assert.ok(!P.wantsEntityText(t), t);
});
