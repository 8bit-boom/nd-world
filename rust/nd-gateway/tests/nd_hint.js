// The Hint panel's pure helpers (static/js/nd-hint.js): which entry a page gets and what each role is shown.
// Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const hint = require('../../../static/js/nd-hint.js');

const root = path.join(__dirname, '../../../static/hints');
const pages = hint.FILES.reduce((all, name) => all.concat(JSON.parse(fs.readFileSync(path.join(root, name + '.json'), 'utf8')).pages), []);
const id = (p) => hint.findPage(pages, p).id;

test('every data file is in the list the script loads', () => {
  assert.deepEqual(fs.readdirSync(root).map((f) => f.replace('.json', '')).sort(), [...hint.FILES].sort());
});

test('a path finds its page, and a literal part wins over an id', () => {
  assert.equal(id('/'), 'home');
  assert.equal(id('/maps'), 'maps');
  assert.equal(id('/maps/'), 'maps');
  assert.equal(id('/maps/new'), 'map-new');
  assert.equal(id('/maps/old-town'), 'map-view');
  assert.equal(id('/maps/schematic/new'), 'schematic-new');
  assert.equal(id('/maps/schematic/cellar'), 'schematic');
  assert.equal(id('/maps/schematic/cellar/view'), 'schematic-view');
  assert.equal(id('/entity/42'), 'entity');
  assert.equal(id('/entity/42/edit'), 'entity-form');
  assert.equal(id('/pages/sheets'), 'sheets');
  assert.equal(id('/pages/7'), 'page-view');
  assert.equal(id('/characters/new'), 'character-new');
  assert.equal(id('/characters/3'), 'character');
  assert.equal(id('/sessions/3/room'), 'campaign');
  assert.equal(id('/settings?tab=system'), 'settings');
});

test('a page with no entry gets the general hint', () => {
  assert.equal(id('/no-such-page'), 'fallback');
  assert.equal(id('/entity/42/something/else'), 'fallback');
});

test('GM and editor items are not shown to players', () => {
  assert.equal(hint.allowed(undefined, {}), true);
  assert.equal(hint.allowed('gm', { edit: true }), false);
  assert.equal(hint.allowed('gm', { gm: true }), true);
  assert.equal(hint.allowed('edit', { edit: true }), true);
  assert.equal(hint.allowed('edit', { gm: true }), true);
  assert.equal(hint.allowed('edit', {}), false);
  assert.equal(hint.allowed('player', {}), true);
  assert.equal(hint.allowed('player', { edit: true }), false);
  assert.equal(hint.allowed('somebody', { gm: true }), false);
  const all = (p) => p.items.concat(...p.sections.map((s) => s.items));
  for (const page of pages) {
    const shown = hint.forRole(page, { gm: false, edit: false });
    for (const item of all(shown)) assert.ok(!item.who || item.who === 'player', `${page.id}: ${item.en}`);
    for (const item of all(hint.forRole(page, { gm: false, edit: true }))) assert.notEqual(item.who, 'gm', page.id);
  }
});

test('deleting, lower quality and what cannot be undone are marked as warnings', () => {
  const risky = /cannot be undone|for good|lowers? (the )?quality|lower quality|permanently/i;
  for (const page of pages) {
    const items = (page.items || []).concat(...(page.sections || []).map((s) => s.items));
    for (const item of items) if (risky.test(item.en)) assert.ok(item.warn, `${page.id}: ${item.en}`);
  }
});
