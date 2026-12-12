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

test('a card menu offers open-in-a-new-window only for a pin that has a page, then edit and remove', () => {
  assert.deepEqual(core.cardMenuItems({ url: '/entity/12' }).map((m) => m.key), ['new-window', 'edit', 'remove']);
  assert.equal(core.cardMenuItems({ url: '/entity/12' })[0].href, '/entity/12');
  assert.deepEqual(core.cardMenuItems({ url: '' }).map((m) => m.key), ['edit', 'remove'], 'a note has no page of its own');
  assert.deepEqual(core.cardMenuItems({}).map((m) => m.key), ['edit', 'remove']);
  assert.equal(core.cardMenuItems({ url: '/x' }).find((m) => m.key === 'remove').danger, true);
});

test('a card menu offers "Connected" for entities, parties and quests that still exist, and not for a note', () => {
  assert.deepEqual(core.cardMenuItems({ kind: 'entity', url: '/entity/12' }).map((m) => m.key), ['new-window', 'related', 'edit', 'remove']);
  assert.deepEqual(core.cardMenuItems({ kind: 'party', url: '/parties/2' }).map((m) => m.key), ['new-window', 'related', 'edit', 'remove']);
  assert.deepEqual(core.cardMenuItems({ kind: 'quest', url: '/quests/2' }).map((m) => m.key).includes('related'), true);
  assert.deepEqual(core.cardMenuItems({ kind: 'note', url: '' }).map((m) => m.key), ['edit', 'remove'], 'a note is connected to nothing');
  assert.deepEqual(core.cardMenuItems({ kind: 'map', url: '/maps/x' }).map((m) => m.key).includes('related'), false);
  assert.equal(core.hasRelated({ kind: 'entity', missing: true }), false, 'a gone pin has nothing to look up');
});

test('arrow keys move through the card menu, wrap, and ignore other keys', () => {
  assert.equal(core.menuKey(0, 3, 'ArrowDown'), 1);
  assert.equal(core.menuKey(2, 3, 'ArrowDown'), 0);
  assert.equal(core.menuKey(0, 3, 'ArrowUp'), 2);
  assert.equal(core.menuKey(-1, 3, 'ArrowDown'), 0, 'nothing focused yet: the first item');
  assert.equal(core.menuKey(-1, 3, 'ArrowUp'), 2, 'nothing focused yet: the last item');
  assert.equal(core.menuKey(1, 3, 'Home'), 0);
  assert.equal(core.menuKey(1, 3, 'End'), 2);
  assert.equal(core.menuKey(1, 3, 'a'), -1);
  assert.equal(core.menuKey(0, 0, 'ArrowDown'), -1);
});

test('the menu opens under its button, right edges together, and stays inside the window', () => {
  const view = { w: 390, h: 800 };
  const size = { w: 240, h: 140 };
  assert.deepEqual(core.menuPlace({ left: 300, right: 344, top: 100, bottom: 144 }, size, view), { left: 104, top: 148 }, 'under the button');
  assert.equal(core.menuPlace({ left: 0, right: 44, top: 100, bottom: 144 }, size, view).left, 8, 'not off the left edge');
  assert.equal(core.menuPlace({ left: 380, right: 424, top: 100, bottom: 144 }, size, view).left, 390 - 240 - 8, 'not off the right edge');
  assert.equal(core.menuPlace({ left: 300, right: 344, top: 700, bottom: 744 }, size, view).top, 700 - 140 - 4, 'above the button when there is no room below');
});

test('the touch query in the script is the one the page CSS uses, and the old always-visible 44px buttons are gone', () => {
  const fs = require('node:fs'), path = require('node:path');
  const html = fs.readFileSync(path.join(__dirname, '../../../assets/templates/campaign_room.html'), 'utf8');
  assert.ok(html.includes('@media ' + core.TOUCH_QUERY), 'same media query in the CSS');
  assert.ok(!/\.sr-k button, \.sr-k a \{ min-width: 44px/.test(html), 'the hover buttons are no longer made 44px on phones');
  assert.ok(/\.sr-cardmenu button, \.sr-cardmenu a \{[^}]*min-height: 44px/.test(html), 'menu items are at least 44px tall');
  assert.ok(/\.sr-card \.sr-more \{[^}]*width: 44px; height: 44px/.test(html));
});

test('a stale or foreign campaign id falls back to the first campaign', () => {
  assert.equal(core.pickCampaign('', '7'), 7);
  assert.equal(core.pickCampaign('x', ''), 0);
  assert.equal(core.pickCampaign('3', '7'), 3);
  assert.equal(core.pickCampaign('-2', null), 0);
  assert.equal(core.pickCampaign('1.5', '4'), 4);
  assert.equal(core.campaignKey('yorm'), 'nd_campaign_id:yorm');
  assert.equal(core.campaignKey(), 'nd_campaign_id:');
});

test('collapse state is kept per campaign', () => {
  assert.notEqual(core.collapseKey(3, 'NPCs'), core.collapseKey(4, 'NPCs'));
  assert.notEqual(core.collapseKey(3, 'NPCs'), core.collapseKey(3, 'Maps'));
  assert.equal(core.collapseKey(3, 'NPCs'), core.collapseKey(3, 'NPCs'));
});

test('the script touches localStorage only through its wrapper', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const src = fs.readFileSync(path.join(__dirname, '../../../static/js/session-room.js'), 'utf8');
  const rest = src.split('\n').filter((l) => !/^\s*const store = \{/.test(l)).join('\n');
  assert.ok(/const store = \{/.test(src), 'the wrapper exists');
  assert.ok(!/localStorage\./.test(rest), 'every other use goes through store.get/set/remove');
});

const pin = (id, kind, title, extra) => Object.assign({ id, kind, title, subtitle: '', note: '', section: '', label: '', missing: false }, extra || {});

test('the room filter matches title, note and section, ignores accents and case', () => {
  const items = [
    pin(1, 'entity', 'Mará the Smith', { section: 'NPCs', subtitle: 'npc · a forge-keeper' }),
    pin(2, 'note', 'Heist plan', { note: 'Meet the SMITH at dusk', section: 'Notes' }),
    pin(3, 'map', 'Harbour', { section: 'Maps', label: 'Docks at night' }),
  ];
  const ids = (f) => core.filterItems(items, f).map((i) => i.id);
  assert.deepEqual(ids({ q: 'mara' }), [1], 'accents and case do not matter');
  assert.deepEqual(ids({ q: 'SMITH' }), [1, 2], 'the title and the note are both searched');
  assert.deepEqual(ids({ q: 'forge' }), [1], 'the subtitle is searched');
  assert.deepEqual(ids({ q: 'notes' }), [2], 'the section is searched');
  assert.deepEqual(ids({ q: 'docks night' }), [3], 'every word must be found, in the label here');
  assert.deepEqual(ids({ q: 'smith dragon' }), [], 'a word that is nowhere finds nothing');
  assert.deepEqual(ids({ q: '   ' }), [1, 2, 3], 'blank means everything');
  assert.equal(core.filterActive({ q: ' ' }), false);
  assert.equal(core.filterActive({ q: 'x' }), true);
  assert.equal(core.filterCount(3, 12, true), '3 of 12');
  assert.equal(core.filterCount(12, 12, false), '12');
});

test('kind chips and the gone filter narrow the list', () => {
  const items = [pin(1, 'entity', 'A'), pin(2, 'note', 'B'), pin(3, 'entity', 'C', { missing: true }), pin(4, 'quest', 'D')];
  const info = core.kindChips(items);
  assert.deepEqual(info.chips.map((c) => [c.kind, c.label, c.count]), [['entity', 'Entities', 2], ['quest', 'Quests', 1], ['note', 'Notes', 1]], 'server kind order, only kinds that are pinned');
  assert.equal(info.gone, 1);
  const ids = (f) => core.filterItems(items, f).map((i) => i.id);
  assert.deepEqual(ids({ kinds: new Set(['entity']) }), [1, 3]);
  assert.deepEqual(ids({ kinds: ['note', 'quest'] }), [2, 4], 'a list works as well as a Set');
  assert.deepEqual(ids({ gone: true }), [3]);
  assert.deepEqual(ids({ gone: true, kinds: new Set(['note']) }), [], 'chips combine');
  assert.equal(core.filterActive({ gone: true }), true);
  assert.equal(core.filterActive({ kinds: new Set() }), false);
});

test('numbers follow the filtered order', () => {
  const items = [pin(1, 'entity', 'A', { section: 'NPCs' }), pin(2, 'note', 'B', { section: 'Notes' }), pin(3, 'entity', 'C', { section: 'Maps' }), pin(4, 'entity', 'D', { section: 'NPCs' })];
  assert.deepEqual(core.drawnOrder(items).map((i) => i.id), [1, 4, 2, 3]);
  const only = core.filterItems(items, { kinds: new Set(['entity']) });
  assert.deepEqual(core.drawnOrder(only).map((i) => i.id), [1, 4, 3], 'Alt+1 is the first card that is still shown');
});

test('prep progress counts done items', () => {
  assert.deepEqual(core.prepProgress([{ task: 'a', done: true }, { task: 'b', done: false }, { task: 'c', done: true }]), { done: 2, total: 3 });
  assert.deepEqual(core.prepProgress(null), { done: 0, total: 0 });
  assert.deepEqual(core.prepProgress([]), { done: 0, total: 0 });
});

test('the folded Tonight strip says the session, prep progress and log size', () => {
  const t = { session: { id: 3, num: 12, title: 'The Heist' }, prep: [{ done: true }, { done: true }, { done: true }, { done: false }, { done: false }, { done: false }, { done: false }], log: { lines: ['a', 'b', 'c', 'd', 'e'], count: 5 } };
  assert.equal(core.tonightSummary(t), 'Session #12 · 3 of 7 prep done · 5 log lines');
  assert.equal(core.tonightSummary({ session: { id: 1, num: null, title: 'Prologue' }, prep: [], log: { lines: ['x'] } }), 'Prologue · 1 log line', 'no number: the title; no prep: nothing said about it; the count falls back to the lines sent');
  assert.equal(core.tonightSummary({ session: null }), 'No session yet');
  assert.equal(core.tonightSummary(null), 'No session yet');
  assert.equal(core.tonightSummary({ session: { id: 1, num: 2 }, prep: [], log: { lines: [], count: 40 } }), 'Session #2 · 40 log lines', 'the real count, not the 20 lines sent');
});

test('undo records keep what is needed to put pins back in place', () => {
  const items = [
    { id: 1, kind: 'entity', ref: '7', section: 'NPCs', label: '', note: '', sort: 3, title: 'A' },
    { id: 2, kind: 'note', ref: 'n1', section: 'NPCs', label: 'Plan', note: 'the safe word', sort: 1, title: 'Plan' },
    { id: 3, kind: 'map', ref: 'cave', section: 'Maps', label: 'x', note: 'n', sort: 2, title: 'Cave' },
  ];
  assert.deepEqual(core.undoRecords(items, [1, 2]), [
    { kind: 'note', ref: 'n1', section: 'NPCs', label: 'Plan', note: 'the safe word', sort: 1 },
    { kind: 'entity', ref: '7', section: 'NPCs', label: '', note: '', sort: 3 },
  ], 'in their old order, with only the fields the server needs');
  assert.deepEqual(core.undoRecords(items, [99]), []);
  const prev = core.previousOrder(items);
  assert.deepEqual(prev, [{ id: 1, section: 'NPCs' }, { id: 2, section: 'NPCs' }, { id: 3, section: 'Maps' }]);
  assert.deepEqual(core.undoOrder(prev, items.filter((i) => i.id !== 2)), [{ id: 1, section: 'NPCs' }, { id: 3, section: 'Maps' }], 'a pin that is gone drops out');
  assert.deepEqual(core.undoOrder(prev, items.concat([{ id: 9, section: 'x' }])), prev, 'a new pin is not in the old arrangement (the server will answer 409)');
});

test('Alt+arrows move a card one place, and across sections with Shift', () => {
  const r = [it(1, 'NPCs'), it(2, 'NPCs'), it(3, 'NPCs'), it(4, 'Maps'), it(5, 'Maps')];
  const ids = (o) => o && o.map((x) => x.id);
  assert.equal(core.moveByStep(r, 1, -1, false), null, 'the first card up changes nothing');
  assert.equal(core.moveByStep(r, 3, 1, false), null, 'the last card of a section down changes nothing');
  assert.deepEqual(ids(core.moveByStep(r, 2, -1, false)), [2, 1, 3, 4, 5]);
  assert.deepEqual(ids(core.moveByStep(r, 2, 1, false)), [1, 3, 2, 4, 5]);
  assert.deepEqual(ids(core.moveByStep(r, 4, 1, false)), [1, 2, 3, 5, 4]);
  // Shift: to the end of the next / previous section
  const down = core.moveByStep(r, 3, 1, true);
  assert.deepEqual(down, [it(1, 'NPCs'), it(2, 'NPCs'), it(4, 'Maps'), it(5, 'Maps'), it(3, 'Maps')], 'the last card moves to the next section\'s end');
  const up = core.moveByStep(r, 4, -1, true);
  assert.deepEqual(up, [it(1, 'NPCs'), it(2, 'NPCs'), it(3, 'NPCs'), it(4, 'NPCs'), it(5, 'Maps')], 'to the previous section\'s end');
  assert.equal(core.moveByStep(r, 1, -1, true), null, 'no section before the first');
  assert.equal(core.moveByStep(r, 5, 1, true), null, 'no section after the last');
  assert.equal(core.moveByStep(r, 99, 1, false), null, 'an unknown card');
  assert.equal(core.moveByStep(r, 1, 0, false), null);
});

test('the printed run-sheet escapes what the room holds and honours the options', () => {
  const room = { campaign: { name: 'Salt <Wars> & "Co"' }, items: [
    { id: 1, section: 'NPCs', icon: '🧑', title: 'Mara <b>', subtitle: 'npc', note: 'a "note" & more', summary: 'Known <i>smith</i>' },
    { id: 2, section: 'Maps', icon: '🗺', title: 'Harbour', subtitle: '', note: '' },
  ] };
  const plain = core.printSections(room, {});
  assert.match(plain, /<h1>Salt &lt;Wars&gt; &amp; &quot;Co&quot;<\/h1>/);
  assert.ok(plain.includes('Mara &lt;b&gt;') && !plain.includes('<b>'), 'titles are escaped');
  assert.ok(plain.includes('a &quot;note&quot; &amp; more'));
  assert.ok(!plain.includes('smith'), 'no summaries unless asked');
  assert.ok(!plain.includes('Tonight'), 'no tonight section unless given');
  const full = core.printSections(room, { summaries: true });
  assert.ok(full.includes('<div class="s">Known &lt;i&gt;smith&lt;/i&gt;</div>'));
  // only the items given are printed (the filtered pins)
  const some = core.printSections(room, { items: [room.items[1]] });
  assert.ok(some.includes('Harbour') && !some.includes('Mara'));
  assert.ok(!some.includes('<h2>NPCs</h2>'), 'a section with nothing left is not printed');
  // tonight's session: prep with check marks, featured, open quests, the log, all escaped
  const tonight = { session: { id: 3, num: 12, title: 'The <Heist>', date: '2026-12-05' }, prep: [{ task: 'Draw & ink', done: true }, { task: 'Music', done: false }],
    featured: [{ title: 'Mara' }], open_quests: [{ title: 'Rob it', status: 'active' }], log: { lines: ['21:05 they <enter>'] } };
  const withTonight = core.printSections(room, { tonight });
  assert.ok(withTonight.includes('Tonight — Session #12 The &lt;Heist&gt; (2026-12-05)'), withTonight);
  assert.ok(withTonight.includes('☑ Draw &amp; ink') && withTonight.includes('☐ Music'));
  assert.ok(withTonight.includes('Rob it') && withTonight.includes('21:05 they &lt;enter&gt;'));
  assert.ok(core.printSections(room, { tonight: { session: null } }).indexOf('Tonight') < 0, 'no session, no tonight section');
  const doc = core.printDocument('A & B', plain);
  assert.ok(doc.startsWith('<!doctype html>') && doc.includes('<title>A &amp; B</title>') && doc.includes('break-after:avoid') && doc.includes('max-width:600px'));
});
