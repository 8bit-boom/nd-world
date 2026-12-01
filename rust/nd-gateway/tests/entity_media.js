// The pure parts of the Media tab's AI rename: which tab items can be named, and which proposals are worth showing.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const core = require('../../../static/js/entity-media.js');

const rows = [
  { key: 'pic:abc', url: '/uploads/a.png', caption: 'IMG_0042' },
  { key: 'url:/uploads/text.png', url: '/uploads/text.png', caption: '' },
  { key: 'aud:7', url: '', caption: 'recording 3' },
  { key: 'vid:9', url: '', caption: 'Door scene' },
  { key: 'aud:x', url: '', caption: 'broken' },
];

test('only kept pictures and clips with a real id can be renamed', () => {
  const items = core.renameItems(rows);
  assert.deepEqual(items.map((i) => [i.kind, i.ref]), [['image', 'abc'], ['audio', '7'], ['video', '9']]);
  assert.deepEqual(items[0].ask, { kind: 'image', url: '/uploads/a.png' });
  assert.deepEqual(items[1].ask, { kind: 'audio', id: 7 });
});

test('proposals keep the changed, non-empty, first-for-an-item names', () => {
  const items = core.renameItems(rows);
  const props = core.proposals(items, [
    { kind: 'image', url: '/uploads/a.png', new: 'Warded Cellar Door', basis: ['usage'] },
    { kind: 'audio', id: 7, new: 'recording 3' },          // unchanged
    { kind: 'video', id: 9, new: '  ' },                   // nothing proposed
    { kind: 'image', url: '/uploads/a.png', new: 'Second try' }, // a repeat
    { kind: 'audio', id: 99, new: 'Not on the tab' },
  ]);
  assert.deepEqual(props.map((p) => [p.key, p.next, p.old]), [['pic:abc', 'Warded Cellar Door', 'IMG_0042']]);
  assert.deepEqual(props[0].basis, ['usage']);
});

test('a name two items got is flagged on both', () => {
  const items = core.renameItems(rows);
  const props = core.proposals(items, [
    { kind: 'image', url: '/uploads/a.png', new: 'Charcoal-Stag', seen: 'a stag' },
    { kind: 'audio', id: 7, new: 'charcoal-stag' },
    { kind: 'video', id: 9, new: 'Bark-Mimic Owl' },
  ]);
  assert.deepEqual(props.map((p) => [p.key, p.dup]), [['pic:abc', true], ['aud:7', true], ['vid:9', false]]);
  assert.equal(props[0].seen, 'a stag');
});
