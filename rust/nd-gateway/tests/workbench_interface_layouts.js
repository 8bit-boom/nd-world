// The Workbench's interface layouts (static/js/workbench-layout.js): four for a computer and four for a phone, one set of controls.
// CI has no browser, so the rules of the plan and the markup it needs are checked here; rust/nd-gateway/tests/browser/wb_layouts.test.js drives them.
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const repo = path.join(__dirname, '../../..');
const read = (f) => fs.readFileSync(path.join(repo, f), 'utf8');
const L = require(path.join(repo, 'static/js/workbench-layout.js'));
const html = read('assets/templates/workbench.html');
const panels = read('assets/templates/workbench/_panels.html');

test('four layouts for a computer and four for a phone, Classic unless chosen otherwise', () => {
  assert.deepEqual(L.LAYOUTS.desktop, ['classic', 'focus', 'studio', 'compact']);
  assert.deepEqual(L.LAYOUTS.phone, ['classic', 'menu', 'bottom', 'reader']);
  assert.deepEqual(L.DEFAULTS, { desktop: 'classic', phone: 'classic' });
  assert.notEqual(L.KEYS.desktop, L.KEYS.phone, 'the two are remembered apart');
  assert.equal(L.pick('desktop', 'studio'), 'studio');
  assert.equal(L.pick('desktop', 'menu'), 'classic', 'a phone layout is not a computer layout');
  assert.equal(L.pick('phone', 'nonsense'), 'classic');
  assert.equal(L.pick('phone', ''), 'classic');
});

test('every layout places every block, so nothing can be left unreachable', () => {
  for (const mode of ['desktop', 'phone']) {
    for (const name of L.LAYOUTS[mode]) {
      const p = L.plan(mode, name);
      assert.deepEqual(Object.keys(p.slots).sort(), [...L.BLOCKS].sort(), mode + ' ' + name);
      const used = Object.values(p.slots);
      if (used.includes('nav')) assert.ok(p.menu, name + ': blocks in the menu need its button');
      if (used.includes('set')) assert.ok(p.set, name + ': blocks in the settings drawer need its button');
      if (used.includes('botbar')) assert.ok(p.bar, name);
    }
  }
});

test('the phone Menu layout holds every setting behind its one button', () => {
  const p = L.plan('phone', 'menu');
  assert.deepEqual([...new Set(Object.values(p.slots))], ['nav']);
  assert.ok(p.menu && !p.set && !p.bar);
  assert.deepEqual([...L.ORDER.nav].sort(), [...L.BLOCKS].sort());
});

test('the line of what is switched on names only what is on', () => {
  const t = (s) => s;
  const off = { effort: 'Off', create: false, paste: false, askFirst: false, deep: false, variants: 1, options: 0 };
  assert.equal(L.modesLine(off, t), 'Effort: Off');
  assert.equal(L.modesLine(Object.assign({}, off, { effort: 'High', create: true, askFirst: true, variants: 3, options: 2 }), t), 'Effort: High · ✨ Create · ❓ Ask me first · Variants 3 · Text options 2');
});

test('the page has one of each control, and every slot, block and option the script uses', () => {
  const all = html.replace('{% include "workbench/_panels.html" %}', panels);
  const ids = [...all.matchAll(/\sid="([^"{]+)"/g)].map((m) => m[1]);
  const twice = ids.filter((id, i) => ids.indexOf(id) !== i);
  assert.deepEqual(twice, [], 'ids used twice');
  for (const s of ['side', 'top', 'inspector', 'nav', 'set', 'botbar', 'head', 'look', 'chathome']) assert.ok(ids.includes('wb-slot-' + s), 'slot ' + s);
  for (const id of ['wb-projects', 'project-workbench-tabs', 'wb-chat-bar', 'wb-answer', 'wb-look']) assert.ok(ids.includes(id), 'block ' + id);
  for (const mode of ['desktop', 'phone']) {
    const select = new RegExp('<select id="wb-look-' + mode + '">([\\s\\S]*?)</select>').exec(all)[1];
    assert.deepEqual([...select.matchAll(/value="(\w+)"/g)].map((m) => m[1]), L.LAYOUTS[mode]);
  }
  for (const d of ['wb-nav', 'wb-set']) assert.match(all, new RegExp('id="' + d + '" role="dialog" aria-modal="true" aria-labelledby="' + d + '-title" hidden'));
  assert.match(all, /keyboard-inset\.js[\s\S]*workbench-layout\.js/);
});

test('the style sheet honours reduced motion, safe areas and the keyboard', () => {
  const css = read('static/css/workbench-layout.css');
  assert.match(css, /prefers-reduced-motion:reduce\)\{\.wb-drawer\{animation:none\}/);
  assert.match(css, /env\(safe-area-inset-bottom\)/);
  assert.match(css, /html\[data-wb-kb\]\{--wb-kb:var\(--kb-inset,0px\)\}/);
  assert.doesNotMatch(css, /data-wb-panel=/, 'the tabs own that attribute');
  assert.match(css, /\.wb-hbtn\{min-height:44px/);
});

test('the built-in dictionaries name the layouts and their buttons', () => {
  const keys = ['Layout', 'Computer layout', 'Phone layout', 'Classic', 'Focus', 'Studio', 'Compact', 'Menu', 'Bottom bar', 'Reader', 'Workbench menu', 'Answer settings', 'Chat actions', 'Panels', 'More', 'Ask about your world…'];
  for (const code of ['ru', 'de', 'es', 'fr', 'ja', 'zh']) {
    const d = JSON.parse(read('static/i18n/' + code + '.json'));
    for (const k of keys) assert.ok(d[k], code + ': ' + k);
  }
});
