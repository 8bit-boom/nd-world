// WB-21: the pure parts of the ✨ suggestion chips.
const test = require('node:test');
const assert = require('node:assert');
const S = require('../../../static/js/workbench-suggest.js');

test('body builds a request for a known field only and clips the draft', () => {
  const b = S.body('name', { name: 'Hale', kind: 'character', summary: ' ', body: 'x'.repeat(5000), junk: 1 }, 'character', 'cyrillic');
  assert.equal(b.field, 'name');
  assert.equal(b.style, 'cyrillic');
  assert.deepEqual(Object.keys(b.draft).sort(), ['body', 'kind', 'name']);
  assert.equal(b.draft.body.length, 1500);
  assert.equal(S.body('body', {}, '', ''), null);
  assert.equal(S.body('summary', {}, '', 'latin').style, undefined, 'style is for names');
});

test('chips keep only usable suggestions', () => {
  assert.deepEqual(S.chips([{ text: ' Mara ', note: 'x' }, { text: '' }, null, { text: 5 }]), [{ text: 'Mara', note: 'x' }]);
  assert.deepEqual(S.chips(null), []);
});
