// TH-25: the editor's document work (static/js/theme-editor-core.js). A theme file goes to the controls and back without losing anything the editor does not
// know; short forms are opened only when written into; undo, redo and the names of new files.
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const C = require('../../../static/js/theme-editor-core.js');

const worm = JSON.parse(fs.readFileSync(path.join(__dirname, '../../../static/theme/samples/worm.json'), 'utf8'));

// keys the editor knows nothing about, at every level it walks through
const strange = () => ({
  v: 9, future: { a: [1, 2, { b: null }] },
  hero: { later: true, title: { style: 'glow', shimmer: 3 }, emblem: { wobble: 'x', layers: [{ builtin: 'moon', sparkle: 1, animate: { name: 'rotate', ease: 'odd' } }, { asset: 'a', odd: [] }] } },
  backgrounds: { page: { layers: [{ pattern: 'stars', drift: 4 }], extra: 1 } },
  surfaces: { gm: { emblem: false } }, assets: { a: { type: 'svg', stored: true, note: 'mine' } },
});

test('reading changes nothing, and writing one setting leaves every unknown key where it was', () => {
  const doc = strange(), before = JSON.stringify(doc);
  for (const p of [['hero', 'title', 'style'], ['hero', 'emblem', 'layers', 0, 'animate', 0, 'name'], ['backgrounds', 'page', 'layers', 0, 'pattern'], ['moods', 'x', 'accent'], ['shape', 'set']]) C.read(doc, p);
  assert.equal(JSON.stringify(doc), before);
  const out = C.write(C.write(doc, ['hero', 'emblem', 'layers', 0, 'scale'], 1.2), ['hero', 'title', 'weight'], 800);
  const expected = strange();
  expected.hero.emblem.layers[0].scale = 1.2;
  expected.hero.emblem.layers[0].animate = [expected.hero.emblem.layers[0].animate];
  expected.hero.title.weight = 800;
  // the layer on the way was opened: its one animation is a list of one now, which the file format reads the same
  assert.deepEqual(C.write(doc, ['hero', 'emblem', 'layers', 0, 'animate', 0, 'seconds'], 30).hero.emblem.layers[0].animate, [{ name: 'rotate', ease: 'odd', seconds: 30 }]);
  expected.hero.emblem.layers[0].animate = strange().hero.emblem.layers[0].animate;
  assert.deepEqual(out, expected);
  assert.equal(JSON.stringify(doc), before, 'the original is not touched');
});

test('a short form is read as its long form and opened only when something is written into it', () => {
  const doc = { shape: 'cut thick glow', ambience: 'embers', hero: { title: 'engraved', divider: 'vine' }, backgrounds: { page: 'parchment', hero: { layers: ['waves'] } }, ornaments: { frame: 'iron' }, brand: { logo: 'eye' } };
  assert.equal(C.read(doc, ['shape', 'corners']), 'cut');
  assert.equal(C.read(doc, ['shape', 'depth']), 'glow');
  assert.equal(C.read(doc, ['ambience', 'kind']), 'embers');
  assert.equal(C.read(doc, ['hero', 'title', 'style']), 'engraved');
  assert.equal(C.read(doc, ['hero', 'divider', 'builtin']), 'vine');
  assert.equal(C.read(doc, ['backgrounds', 'page', 'layers', 0, 'pattern']), 'parchment');
  assert.equal(C.read(doc, ['backgrounds', 'hero', 'layers', 0, 'pattern']), 'waves');
  assert.equal(C.read(doc, ['ornaments', 'frame', 'builtin']), 'iron');
  assert.equal(C.read(doc, ['brand', 'logo', 'builtin']), 'eye');
  assert.deepEqual(C.write(doc, ['ambience', 'amount'], 0.8).ambience, { kind: 'embers', amount: 0.8 });
  assert.deepEqual(C.write(doc, ['hero', 'title', 'colors', 0], '#ffffff').hero.title, { style: 'engraved', colors: ['#ffffff'] });
  assert.deepEqual(C.write(doc, ['shape', 'lines'], 'double').shape, { corners: 'cut', lines: 'double', depth: 'glow' });
  assert.equal(C.write(doc, ['name'], 'x').hero.title, 'engraved', 'what is not written into stays short');
});

test('taking a setting away also takes away what it leaves empty, and nothing else', () => {
  const doc = { hero: { emblem: { layers: [{ builtin: 'moon' }] } }, keep: {} };
  assert.deepEqual(C.write(doc, ['hero', 'emblem', 'layers', 0], undefined), { keep: {} });
  assert.deepEqual(C.write(doc, ['hero', 'title', 'weight'], undefined), doc);
  const two = C.write(doc, ['hero', 'emblem', 'layers', 1], { builtin: 'star' });
  assert.equal(two.hero.emblem.layers.length, 2);
  assert.deepEqual(C.move(two, ['hero', 'emblem', 'layers'], 1, -1).hero.emblem.layers.map((l) => l.builtin), ['star', 'moon']);
  assert.equal(C.move(two, ['hero', 'emblem', 'layers'], 0, -1), two);
  // the whole sample survives a change and its undoing
  const changed = C.write(C.write(worm, ['hero', 'emblem', 'size'], 300), ['hero', 'emblem', 'size'], 420);
  assert.deepEqual(changed, worm);
});

test('undo and redo; a dragged slider is one step', () => {
  const h = C.history(10);
  h.record({ n: 0 }, 'size', 1000);
  h.record({ n: 1 }, 'size', 1500);
  h.record({ n: 2 }, 'name', 1600);
  assert.deepEqual(h.undo({ n: 3 }), { n: 2 });
  assert.deepEqual(h.undo({ n: 2 }), { n: 0 });
  assert.equal(h.undo({ n: 0 }), null);
  assert.deepEqual(h.redo({ n: 0 }), { n: 2 });
  h.record({ n: 2 }, 'x', 9000);
  assert.equal(h.redo({ n: 5 }), null);
});

test('files the server keeps are named instead of carried, unless replaced meanwhile', () => {
  const sent = { assets: { a: { type: 'svg', svg: '<a/>' }, b: { type: 'image', data: 'QQ==' }, c: { type: 'svg', svg: '<c/>' } } };
  const now = { assets: { a: { type: 'svg', svg: '<a/>' }, b: { type: 'image', data: 'Qg==' }, c: { type: 'svg', svg: '<c/>' } } };
  const out = C.markStored(now, sent, { a: { type: 'svg' }, b: { type: 'image' } });
  assert.deepEqual(out.assets, { a: { type: 'svg', stored: true }, b: { type: 'image', data: 'Qg==' }, c: { type: 'svg', svg: '<c/>' } });
});

test('names, colours and font lists', () => {
  assert.equal(C.assetName('My Worm (2).SVG', []), 'my-worm-2');
  assert.equal(C.assetName('worm.svg', ['worm', 'worm-2']), 'worm-3');
  assert.equal(C.assetName('Червь.png', []), 'file');
  assert.equal(C.hex6('#ABC'), '#aabbcc');
  assert.equal(C.hex6('rgb(1,2,3)'), null);
  assert.equal(C.fontStack('Philosopher', 'serif'), "'Philosopher', Georgia, serif");
  assert.equal(C.fontStack('Exo 2', 'sans-serif'), "'Exo 2', sans-serif");
});
