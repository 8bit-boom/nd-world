// Each entity remembers its own layout and tab (in this browser), the most recent few hundred.
const test = require('node:test');
const assert = require('node:assert');
const core = require('../../../static/js/entity-page.js');

test('an entity recalls what was remembered for it, and only that', () => {
  let m = {};
  m = core.remember(m, 12, { t: 'media' }, 100);
  m = core.remember(m, 12, { m: 'tabs' }, 200);
  m = core.remember(m, 13, { t: 'notes' }, 300);
  assert.deepEqual(core.recall(m, 12), { t: 'media', m: 'tabs', at: 200 });
  assert.equal(core.recall(m, 13).t, 'notes');
  assert.equal(core.recall(m, 14).t, undefined, 'an entity never opened has nothing remembered');
  assert.deepEqual(core.recall(null, 1), {});
});

test('the oldest are forgotten past the limit, and remembering never changes the map it was given', () => {
  let m = {};
  for (let i = 1; i <= 6; i++) m = core.remember(m, i, { t: 'media' }, i, 4);
  assert.deepEqual(Object.keys(m).sort(), ['3', '4', '5', '6']);
  const before = JSON.stringify(m);
  core.remember(m, 99, { t: 'notes' }, 10, 4);
  assert.equal(JSON.stringify(m), before);
});

test('a remembered tab that is not on this page falls back, a saved one wins over the kind default', () => {
  const tabs = ['overview', 'notes', 'media'];
  assert.equal(core.pickTab('', 'media', tabs), 'media');
  assert.equal(core.pickTab('', 'ai', tabs), 'overview');
  assert.equal(core.pickTab('notes', 'media', tabs), 'notes', 'an address wins');
});

test('a Location page has a Maps tab between Connections and Media', () => {
  assert.deepEqual(core.ORDER, ['overview', 'stats', 'details', 'notes', 'links', 'maps', 'media', 'ai']);
  assert.equal(core.LABEL.maps, 'Maps');
  assert.deepEqual(core.tabsFor(['overview', 'maps', 'media']), ['overview', 'maps', 'media']);
  assert.ok(core.columnsOf(['overview', 'maps']).side.includes('maps'), 'in two columns / the reader, maps sit beside the text');
});
