// The pure helpers of the segment review (static/js/live-review.js).
const { test } = require('node:test');
const assert = require('node:assert/strict');
const R = require('../../../static/js/live-review.js');

test('a suggestion replaces whole words only, in any case', () => {
  assert.equal(R.applySuggestion('warga orlof drew his blade', 'warga orlof', 'Varga Orlov'), 'Varga Orlov drew his blade');
  assert.equal(R.applySuggestion('Then Warga Orlof spoke. Warga Orlof left', 'warga orlof', 'Varga Orlov'), 'Then Varga Orlov spoke. Varga Orlov left');
  assert.equal(R.applySuggestion('the vargas came', 'varga', 'Varga Orlov'), 'the vargas came');
  assert.equal(R.applySuggestion('a (b+c) d', '(b+c)', 'X'), 'a X d', 'regex characters in the heard text are literal');
});

test('the piece being said is found by time', () => {
  const w = [[0, 2, 'a'], [2, 4.5, 'b'], [5, 6, 'c']];
  assert.equal(R.pieceAt(w, 0), 0);
  assert.equal(R.pieceAt(w, 2.1), 1);
  assert.equal(R.pieceAt(w, 4.8), 1, 'in the gap the last piece that began');
  assert.equal(R.pieceAt(w, 99), 2);
  assert.equal(R.pieceAt(null, 1), -1);
  assert.equal(R.pieceAt([[3, 4, 'x']], 1), -1);
});

test('rows come in transcript order with offsets, only done segments, edited text shown', () => {
  const segs = [
    { recording_id: 'b', index: 0, status: 'done', text: 'later', started_at_ms: 5000000, audio: true, tags: {} },
    { recording_id: 'a', index: 1, status: 'done', text: 'second', started_at_ms: 1065000, audio: true, tags: { text_edited: 'Second!', speaker: 'GM' } },
    { recording_id: 'a', index: 0, status: 'done', text: 'first', started_at_ms: 1000000, audio: false, tags: { words: [[0, 1, 'first']] } },
    { recording_id: 'a', index: 2, status: 'stored', text: '', started_at_ms: 1130000, tags: {} },
  ];
  const rows = R.reviewRows(segs);
  assert.deepEqual(rows.map((r) => [r.rid, r.index, r.at, r.text]), [['a', 0, '0:00:00', 'first'], ['a', 1, '0:01:05', 'Second!'], ['b', 0, '0:00:00', 'later']]);
  assert.equal(rows[1].edited, true);
  assert.equal(rows[1].original, 'second');
  assert.equal(rows[0].audio, false);
  assert.deepEqual(rows[0].words, [[0, 1, 'first']]);
});

test('an AI kind is a guess until the GM sets one', () => {
  assert.deepEqual(R.kindInfo({ kind: 'table', kind_source: 'ai' }), { value: 'table', label: '🤖 table talk (guess)', guess: true });
  assert.deepEqual(R.kindInfo({ kind: 'ic', kind_source: 'gm' }), { value: 'ic', label: 'in character', guess: false });
  assert.deepEqual(R.kindInfo({}), { value: '', label: '', guess: false });
  assert.deepEqual(R.kindInfo({ kind: 'nonsense' }), { value: '', label: '', guess: false });
  assert.deepEqual(R.speakerChoices(['Varga', 'GM', '', 'Kessa']), ['GM', 'Table', 'Varga', 'Kessa']);
  assert.equal(R.offsetLabel(3725000, 0), '1:02:05');
});
