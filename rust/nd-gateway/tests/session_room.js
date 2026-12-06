// The Session Room's pure parts: grouping cards, the order sent after a drag, the keys.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const core = require('../../../static/js/session-room.js');

const it = (id, section) => ({ id, section });
const room = [it(1, 'Opening'), it(2, 'Scenes'), it(3, 'Opening'), it(4, ''), it(5, 'Scenes')];

test('cards are grouped by section, sections in the order they first appear', () => {
  const g = core.groupBySection(room);
  assert.deepEqual(g.map((x) => [x.name, x.items.map((i) => i.id)]), [['Opening', [1, 3]], ['Scenes', [2, 5]], ['', [4]]]);
  assert.deepEqual(core.drawnOrder(room).map((i) => i.id), [1, 3, 2, 5, 4]);
});

test('dragging a card puts it before another, or at the end, of any section', () => {
  assert.deepEqual(core.moveItem(room, 5, 'Opening', 3), [it(1, 'Opening'), it(5, 'Opening'), it(3, 'Opening'), it(2, 'Scenes'), it(4, '')]);
  assert.deepEqual(core.moveItem(room, 1, 'Scenes', null).map((x) => x.id), [3, 2, 5, 1, 4]);
  assert.deepEqual(core.moveItem(room, 4, 'New', null).slice(-1), [it(4, 'New')], 'a new section is made');
  assert.deepEqual(core.moveItem(room, 99, 'Opening', null).length, 5, 'an unknown card changes nothing');
});

test('result selection wraps', () => {
  assert.equal(core.step(0, 3, -1), 2);
  assert.equal(core.step(2, 3, 1), 0);
  assert.equal(core.step(0, 0, 1), -1);
});

test('sections can be dragged before another, sorted A-Z, and many pins moved at once', () => {
  const t = (id, section, title) => ({ id, section, title });
  const r = [t(1, 'NPCs', 'Zed'), t(2, 'Maps', 'Cave'), t(3, 'NPCs', 'Amy'), t(4, 'Items', 'Gem')];
  assert.deepEqual(core.reorderSections(r, 'Items', 'NPCs').map((x) => x.id), [4, 1, 3, 2], 'Items goes before NPCs');
  assert.deepEqual(core.reorderSections(r, 'NPCs', null).map((x) => x.id), [2, 4, 1, 3], 'to the end');
  assert.deepEqual(core.reorderSections(r, 'Nope', 'NPCs').map((x) => x.id), [1, 2, 3, 4], 'an unknown section changes nothing');
  assert.deepEqual(core.sortSection(r, 'NPCs').map((x) => x.id), [3, 1, 2, 4], 'only that section is sorted');
  const moved = core.moveMany(r, [1, 4], 'Cast');
  assert.deepEqual(moved.filter((x) => x.section === 'Cast').map((x) => x.id), [1, 4], 'both land in the new section, in their old order');
  assert.equal(moved.length, 4);
});

test('the viewer allows a larger open-tab limit', () => {
  assert.equal(core.MAX_VIEWER_TABS, 16);
});

test('the room continues the current session or starts the first one', () => {
  assert.deepEqual(core.sessionAction(null), {
    href: '/sessions/new',
    label: '＋ Start first session',
    title: 'Create the first session for this world'
  });
  assert.deepEqual(core.sessionAction({ id: 12, num: 2, title: 'The Aftermath' }), {
    href: '/sessions/12',
    label: '▶ Continue #2',
    title: 'Continue session #2: The Aftermath'
  });
  assert.deepEqual(core.sessionAction({ id: 9, num: null, title: 'Pilot' }), {
    href: '/sessions/9',
    label: '▶ Continue session',
    title: 'Continue session: Pilot'
  });
});
