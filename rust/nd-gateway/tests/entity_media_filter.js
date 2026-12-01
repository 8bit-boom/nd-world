// The Media tab's filter: what passes, and the folders and tags offered.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const f = require('../../../static/js/entity-media-filter.js');

const it = (type, name, folder, tags, hidden) => ({ type, name, folder, tags, hidden: !!hidden });
const items = [
  it('image', 'Warded cellar door', 'Maps/Handouts', ['door', 'night']),
  it('image', 'Tavern sign', 'Props', ['sign']),
  it('audio', 'Tavern crowd murmur', '', ['ambient', 'Night'], true),
  it('video', 'Door scene', 'Maps', []),
];
const pick = (flt) => items.filter((i) => f.matches(i, Object.assign({ q: '', type: '', folder: '', tags: [], vis: '' }, flt))).map((i) => i.name);

test('text filter looks at name, folder and tags, every word', () => {
  assert.deepEqual(pick({ q: 'tavern' }), ['Tavern sign', 'Tavern crowd murmur']);
  assert.deepEqual(pick({ q: 'door night' }), ['Warded cellar door']);
  assert.deepEqual(pick({ q: 'handouts' }), ['Warded cellar door']);
});

test('type, visibility and tags (all of them, ignoring case)', () => {
  assert.deepEqual(pick({ type: 'audio' }), ['Tavern crowd murmur']);
  assert.deepEqual(pick({ vis: 'gm' }), ['Tavern crowd murmur']);
  assert.deepEqual(pick({ vis: 'players' }).length, 3);
  assert.deepEqual(pick({ tags: ['night'] }), ['Warded cellar door', 'Tavern crowd murmur']);
  assert.deepEqual(pick({ tags: ['night', 'door'] }), ['Warded cellar door']);
});

test('a folder includes what is nested in it, and "not in a folder" is its own choice', () => {
  assert.deepEqual(pick({ folder: 'Maps' }), ['Warded cellar door', 'Door scene']);
  assert.deepEqual(pick({ folder: 'Maps/Handouts' }), ['Warded cellar door']);
  assert.deepEqual(pick({ folder: f.NONE }), ['Tavern crowd murmur']);
  assert.deepEqual(pick({ folder: 'Map' }), [], 'a prefix of a name is not the folder');
});

test('facets list every level of a nested folder and tags by use', () => {
  const x = f.facets(items);
  assert.deepEqual(x.folders, ['Maps', 'Maps/Handouts', 'Props']);
  assert.equal(x.unfiled, 1);
  assert.deepEqual(x.tags.map((t) => [t.tag, t.count]), [['night', 2], ['ambient', 1], ['door', 1], ['sign', 1]]);
});
