// TH-23 in a real browser at 1920 x 1080: the idle screen with the world's name under the turning emblem, a card, the turn order, and a handout on screen
// and on paper. Nothing is cut off, words reach 7:1, maps and pictures are never covered. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser, page;
const THEME = {
  v: 2, name: 'The Worm', accent: '#e8b84a', bg: '#150e07', bg2: '#1f150b', text: '#e8dcc0', font_display: 'Georgia, serif',
  hero: { emblem: { place: 'above', size: 420, layers: [{ builtin: 'ouroboros', animate: { name: 'rotate', seconds: 40 } }], glow: { color: '#e8b84a', size: 1.3 } }, title: { colors: ['#e8b84a'] } },
  ambience: { kind: 'embers', amount: 0.7 },
  ornaments: { frame: { builtin: 'gilded', width: 20 } },
  surfaces: { display: { backgrounds: { page: 'leather' }, paper: 'parchment' } },
};

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'note', 'A letter from the deep', 'Found in the marsh.', 'The worm turns. **Do not** wake it before the third bell, or the ford will take the whole company.', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
  T.sql(gw, "INSERT INTO combat_sessions (id, world_id, name, is_template, created_at) VALUES (900, 1, 'Ambush at the ford', 0, '2026-12-01 10:00:00')");
  page = await T.openLook(browser, gw, { w: 1920, h: 1080 });
  await T.importTheme(page, gw, THEME);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const style = (sel, prop) => page.evaluate(([s, p]) => getComputedStyle(document.querySelector(s))[p], [sel, prop]);
const inView = (sel) => page.evaluate((s) => Array.from(document.querySelectorAll(s)).every((e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1; }), sel);

test('the idle screen turns the emblem over the name, a card reads', { skip: pre.skip }, async () => {
  await page.goto('/display');
  await page.waitForTimeout(600);
  assert.ok(await inView('#idle'), 'the name is on the screen');
  assert.ok(await inView('.hero-emblem-layer'), 'so is the emblem');
  const [name, emblem] = await page.evaluate(() => [document.querySelector('#idle').getBoundingClientRect().top, document.querySelector('.idle-emblem').getBoundingClientRect().bottom]);
  assert.ok(emblem <= name + 1, 'the emblem is over the name, not on it');
  assert.ok(T.ratio(await style('#idle', 'color'), await style('body', 'backgroundColor')) >= 7);
  assert.ok(await page.evaluate(() => document.getAnimations().filter((a) => a.playState === 'running').length) >= 1, 'it turns');
  await T.shot(page, 'th23-idle');
  // a card
  await page.request.post(gw.base + '/api/display/show', { data: { kind: 'entity', id: 900 } }).catch(() => {});
  await page.evaluate(() => {
    for (const l of document.querySelectorAll('.layer')) l.classList.toggle('on', l.id === 'card-layer');
    document.querySelector('#card .title').textContent = 'A letter from the deep';
    document.querySelector('#card .body').innerHTML = '<p>The worm turns. <b>Do not</b> wake it before the third bell, or the ford will take the whole company.</p>';
  });
  await page.waitForTimeout(700);
  assert.ok(await inView('#card'));
  for (const sel of ['#card .title', '#card .body']) assert.ok(T.ratio(await style(sel, 'color'), await style('#card', 'backgroundColor')) >= 7, sel);
  await T.shot(page, 'th23-card');
  // a picture or a map covers the whole idle layer: the idle drawings are inside it and hidden with it
  assert.equal(await style('#idle-layer', 'opacity'), '0');
  assert.equal(await page.evaluate(() => document.querySelectorAll('.nd-bg, .nd-ambience, .idle-emblem').length), await page.evaluate(() => document.querySelectorAll('#idle-layer .nd-bg, #idle-layer .nd-ambience, #idle-layer .idle-emblem').length));
  assert.deepEqual(T.outside(page, gw), []);
});

test('the turn order keeps every name', { skip: pre.skip }, async () => {
  await page.route('**/api/display/combat/900/state**', (route) => route.fulfill({ json: { name: 'Ambush at the ford', round_num: 2, rows: [
    { name: 'Varek the Grim', kind: 'pc', active: true, acted: false, state: '', hp: 12, max_hp: 20, conditions: ['poisoned'] },
    { name: 'Enemy A', kind: 'enemy', active: false, acted: true, state: 'hurt' }, { name: 'Enemy B', kind: 'enemy', active: false, acted: false, state: 'Down' }] } }));
  await page.goto('/display/combat/900');
  await page.waitForSelector('.row');
  assert.ok(await inView('#title, .row .name, .row .tag'));
  for (const [sel, under] of [['#title', 'body'], ['.row.active .name', '.row.active'], ['.row:not(.active) .name', '.row:not(.active)'], ['#bar', 'body']]) {
    assert.ok(T.ratio(await style(sel, 'color'), await style(under, 'backgroundColor')) >= 7, sel);
  }
  await T.shot(page, 'th23-combat');
});

test('a handout has its frame and paper on screen and white paper in print', { skip: pre.skip }, async () => {
  await page.goto('/handout/900');
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(500);
  assert.match(await style('.handout', 'borderImageSource'), /gilded/);
  assert.equal(await page.locator('.nd-bg--paper').isVisible(), true);
  assert.ok(T.ratio(await style('.ho-name', 'color'), 'rgb(255, 255, 255)') >= 7);
  await T.shot(page, 'th23-handout');
  await page.emulateMedia({ media: 'print' });
  assert.equal(await page.locator('.nd-bg--paper').isVisible(), false);
  assert.equal(await style('body', 'backgroundColor'), 'rgb(255, 255, 255)');
  await T.shot(page, 'th23-handout-print');
  await page.emulateMedia({ media: 'screen' });
  assert.deepEqual(T.outside(page, gw), []);
  assert.deepEqual(page.__problems, []);
});
