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

// ── WB-41: markdown descriptions ──────────────────────────────────────────────────────────────────────────────

const GOLDEN = '# The Arena\n*Blood, coin and a crowd that never sleeps.*\n\n**Type:** Location · **Region:** Lattis\n\n---\n\n## Overview\nThe **Arena** lies under Lattis.\n\n## Ranks\n| Rank | Purse |\n|---|---|\n| Pit | 2 sp |\n\n1. Sign.\n- **Rule:** no blades\n\n> "Dusk comes." — a regular';

test('the cleaner keeps headings, lists, tables, rules, quotes and links, and still strips the artifacts', () => {
  assert.equal(P.clean(GOLDEN), GOLDEN);
  const dirty = GOLDEN.replace('## Overview', '## Overview **[Proposed]**').replace('The **Arena** lies', 'The **Arena lies') + ' [S2] [Open]\nSee [the map](/map).';
  const c = P.clean(dirty);
  assert.ok(!/\[Proposed\]|\[S2\]|\[Open\]/.test(c), c);
  assert.ok(c.includes('## Overview\n') && c.includes('The Arena lies under Lattis.') && c.includes('| Pit | 2 sp |') && c.includes('[the map](/map)'), c);
});

test('a block with structure gets a preview slot and a view switch; a plain one does not; the raw text stays for Copy', () => {
  const M = require('../../../static/js/workbench-markdown.js');
  const h = M.render('```nd-text field: description\n' + GOLDEN + '\n```\n\n```nd-text field: summary\nA pit under Lattis.\n```', []);
  assert.match(h, /wb-paste-md/);
  assert.match(h, /class="wb-paste-preview md" hidden/);
  assert.match(h, /data-paste="view"/);
  assert.match(h, /<div class="wb-paste-text"># The Arena\n\*Blood/, 'the raw markdown (escaped) is still in the block, for Copy');
  assert.equal((h.match(/wb-paste-preview/g) || []).length, 1, 'only the structured block has a preview');
  assert.equal(P.looksStructured('Just a sentence.'), false);
  assert.equal(P.looksStructured('A **bold** word.'), true);
  assert.equal(P.looksStructured('line\n- one\n- two'), true);
});

test('the preview is asked for once per text, cached, and falls back to nothing on failure', async () => {
  P.clearPreviews();
  let calls = 0;
  const ok = async (t) => { calls++; return '<h1>' + t.length + '</h1>'; };
  const [a, b] = await Promise.all([P.preview('# A', ok), P.preview('# A', ok)]);
  assert.equal(a, '<h1>3</h1>'); assert.equal(b, a); assert.equal(calls, 1);
  assert.equal(await P.preview('# A', ok), a); assert.equal(calls, 1, 'cached');
  assert.equal(await P.preview('   ', ok), null);
  let n = 0;
  const flaky = async () => { n++; if (n === 1) throw new Error('down'); return '<p>x</p>'; };
  assert.equal(await P.preview('# B', flaky), null, 'a failure shows the raw text');
  assert.equal(await P.preview('# B', flaky), '<p>x</p>', 'and is not cached');
});

test('a theme file in an answer is the last closed nd-theme block', () => {
  const a = 'Here:\n```nd-theme\n{"name": "Old"}\n```\nand better:\n  ```nd-theme\n{"name": "New",\n "shape": "sharp"}\n  ```\n';
  assert.strictEqual(P.themeBlock(a), '{"name": "New",\n "shape": "sharp"}');
  assert.strictEqual(P.themeBlock('```json\n{"name": "x"}\n```'), '');
  assert.strictEqual(P.themeBlock('```nd-theme\n{"name": "cut off"'), '');
  assert.strictEqual(P.themeBlock(''), '');
});

test('the tags that hide secrets are not labels', () => {
  const t = 'Open.\n\n[gmonly]\nHe sells names.\n[/gmonly]';
  assert.equal(P.clean(t), t);
  assert.equal(P.clean('**[spoiler]** x [/spoiler]'), '**[spoiler]** x [/spoiler]');
});
