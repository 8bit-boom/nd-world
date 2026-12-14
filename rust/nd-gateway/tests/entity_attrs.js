// The entity editor's Attributes block: only the `## Attributes` block is the editor's, and writing it
// back never moves or deletes the rest of the body (docs/AI_STATS_AND_QUESTIONS_PLAN.md §1.3, B1).
const test = require('node:test');
const assert = require('node:assert');
const A = require('../../../static/js/entity-attrs.js');

const STATS_BODY = 'A wolf.\n\n## Stats\n* **Health**: 18\n* **Armor**: 2\n\n## Lore\nBig and grey.\n';

test('a Stats section is never copied into Attributes', () => {
  const p = A.parse(STATS_BODY);
  assert.deepEqual(p.rows, []);
  assert.equal(p.range, null);
  assert.equal(A.write(STATS_BODY, p.rows), STATS_BODY);
});

test('text before an Attributes block survives two saves', () => {
  const body = '## Attributes\n* **Health**: 18\n\nA wolf. It lives in the north.\n';
  const once = A.write(body, A.parse(body).rows);
  const twice = A.write(once, A.parse(once).rows);
  assert.ok(once.includes('A wolf. It lives in the north.'), once);
  assert.equal(twice, once);
  assert.equal((once.match(/## Attributes/g) || []).length, 1);
  assert.ok(once.startsWith('## Attributes\n* **Health**: 18\n'));
});

test('a mid-body Attributes block is replaced in place, not duplicated', () => {
  const body = '# History\nGrown from a hound.\n\n## Attributes\n* **Damage**: 1d6\n* **Cost**: 400\n\n## Tactics\nAmbushes.\n';
  const p = A.parse(body);
  assert.deepEqual(p.rows, [['Damage', '1d6'], ['Cost', '400']]);
  const out = A.write(body, [['Damage', '2d6'], ['Cost', '900'], ['Rarity', 'rare']]);
  assert.equal(out, '# History\nGrown from a hound.\n\n## Attributes\n* **Damage**: 2d6\n* **Cost**: 900\n* **Rarity**: rare\n\n## Tactics\nAmbushes.\n');
  assert.equal((out.match(/## Attributes/g) || []).length, 1);
});

test('empty rows remove the block and nothing else', () => {
  const body = 'Intro text.\n\n## Attributes\n* **Damage**: 1d6\n\n## Lore\nMore text.\n';
  const out = A.write(body, []);
  assert.equal(out, 'Intro text.\n\n## Lore\nMore text.\n');
  assert.ok(!out.includes('Attributes'));
  assert.ok(out.includes('Intro text.') && out.includes('More text.'));
});

test('a ## Attributes inside a code fence is ignored', () => {
  const body = 'Real prose.\n\n```md\n## Attributes\n* **Damage**: 1d6\n```\n\n## Attributes\n* **Cost**: 10\n';
  const p = A.parse(body);
  assert.deepEqual(p.rows, [['Cost', '10']]);
  const out = A.write(body, [['Cost', '20']]);
  assert.ok(out.includes('```md\n## Attributes\n* **Damage**: 1d6\n```'), out);
  assert.ok(out.includes('* **Cost**: 20'));
  assert.ok(!out.includes('* **Cost**: 10'));
});

test('round trip without edits is byte-identical', () => {
  for (const body of [
    '## Attributes\n* **Damage**: 2d6+2\n* **Cost**: 4000\n\n## Lore\nA gun.\n',
    '# Top\n\n## Attributes\n* **A**: 1\n* **B**: 2\n',
    '## Attributes\n* **A**: 1\n',
    'Nothing here at all.\n',
    'Line one\r\n\r\n## Attributes\r\n* **A**: 1\r\n\r\nLine two\r\n',
  ]) {
    assert.equal(A.write(body, A.parse(body).rows), body, JSON.stringify(body));
  }
});

test('rows without a key or a value are dropped, newlines in a value are flattened', () => {
  const out = A.write('', [['Damage', '2d6'], ['', 'x'], ['Cost', '  '], ['Rarity', 'rare\nand loud'], ['a * b', '1']]);
  assert.equal(out, '## Attributes\n* **Damage**: 2d6\n* **Rarity**: rare and loud\n* **a b**: 1\n');
});

test('the block we write is what the page reads back', () => {
  const out = A.write('Body text.\n', [{ key: 'Health', val: '18' }, { key: 'Armor', val: '2' }]);
  assert.equal(out, '## Attributes\n* **Health**: 18\n* **Armor**: 2\n\nBody text.\n');
  assert.deepEqual(A.parse(out).rows, [['Health', '18'], ['Armor', '2']]);
});
