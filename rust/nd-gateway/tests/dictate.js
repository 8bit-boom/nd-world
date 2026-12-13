// The pure helper of static/js/nd-dictate.js (browser dictation for a text box): how spoken words are joined to what is already typed.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const D = require('../../../static/js/nd-dictate.js');

test('join adds one space and capitalises after a full stop', () => {
  assert.equal(D.join('', 'roll for initiative'), 'Roll for initiative');
  assert.equal(D.join('Hello there', 'general kenobi'), 'Hello there general kenobi');
  assert.equal(D.join('It ended. ', 'then we left'), 'It ended. Then we left');
  assert.equal(D.join('Is that so?', 'yes'), 'Is that so? Yes');
  assert.equal(D.join('line one\n', 'next'), 'line one\nNext');
  assert.equal(D.join('same', '   '), 'same');
  assert.equal(D.join('a', 'b   c\n d'), 'a b c d');
});
