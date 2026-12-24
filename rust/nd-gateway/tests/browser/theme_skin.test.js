// TH-07 in a real browser: each area's computed style on the app's own pages, a focus ring that stays visible, boxes that keep their size but for
// the border a shape adds, a Contrast look that nothing changes, every text readable with each of the six shape words.
// The gateway runs on a temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const BODY = '## A heading\n\nSome **body** text with a [link](/entity/900) and `code`.\n\n> A quote.\n\n---\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- one\n- two';
const PAGES = [['home', '/'], ['list', '/kind/character'], ['entity', '/entity/900'], ['edit', '/entity/900/edit'], ['settings', '/settings'], ['search', '/search?q=Test']];
const PARCHMENT = { v: 2, bg: '#f4e9d0', bg2: '#efe2c2', text: '#3a2a18', accent: '#7a3b12', neon2: '#8a2b1e' };
const PLAYER = 'player@e2e.local';

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  const add = 'INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?, 1, ?, ?, ?, ?, ?, 1, \'2026-12-01 10:00:00\', \'2026-12-01 10:00:00\')';
  T.sql(gw, add, [900, 'character', 'Test entry', 'A short description of it.', BODY, 'alpha, beta']);
  T.sql(gw, add, [901, 'character', 'Long entry', Array(40).fill('A line of the long summary.').join(' '), BODY, 'alpha']);
  const gm = T.sql(gw, 'SELECT * FROM users WHERE email = ?', [T.H.GM.email])[0];
  const row = Object.assign({}, gm, { id: 901, email: PLAYER, is_gm: 0, display_name: 'Pip' });
  T.sql(gw, `INSERT INTO users (${Object.keys(row).join(', ')}) VALUES (${Object.keys(row).map(() => '?').join(', ')})`, Object.values(row));
  T.sql(gw, "INSERT INTO world_memberships (world_id, user_id, role) SELECT 1, id, 'player' FROM users WHERE email = ?", [PLAYER]);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const open = (w, theme, extra) => T.openLook(browser, gw, Object.assign({ name: 'x', w: w || 1280, h: 800, theme: theme || '' }, extra || {}));
const clear = (page) => page.request.post(gw.base + '/worlds/1/theme/clear', { maxRedirects: 0 });

async function playerPage(look) {
  const context = await browser.newContext({ baseURL: gw.base, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  const r = await page.request.post(gw.base + '/api/login', { data: { email: PLAYER, password: T.H.GM.password } });
  assert.ok(r.ok(), 'player login ' + r.status());
  await page.request.post(gw.base + '/api/view-prefs/site', { data: { options: { theme: look }, pins: [] } });
  return page;
}

// area, the page it is on, and one element of it
const PROBES = [
  ['nav', '/', '.topbar'],
  ['card', '/kind/character', '.entity-card'],
  ['panel', '/entity/900', '.prose'],
  ['button', '/entity/900', 'a.btn-edit:not([style])'],
  ['button_primary', '/kind/character', '.btn-new'],
  ['input', '/entity/900/edit', '.form-group input[name="name"]'],
  ['tab', '/settings', '.settings-tab:not(.active)'],
  ['chip', '/entity/900', '.tag'],
  ['heading', '/kind/character', '#main-content h1'],
  ['table', '/entity/900', '.prose table'],
  ['quote', '/entity/900', '.prose blockquote'],
  ['link', '/entity/900', '.prose a'],
];
const style = (page, sel) => page.$eval(sel, (e) => { const s = getComputedStyle(e); return Object.fromEntries(['color', 'backgroundColor', 'borderTopColor', 'borderTopWidth', 'borderTopStyle', 'borderTopLeftRadius', 'boxShadow', 'textTransform'].map((k) => [k, s[k]])); });

test('every area sets the computed style of its element, on the pages it is on', { skip: pre.skip }, async () => {
  const page = await open();
  const area = { bg: '#102030', text: '#ffffff', border: '#ff8000', radius: 9, border_width: 3, border_style: 'dashed', shadow: 'hard' };
  const areas = Object.fromEntries(PROBES.map(([a]) => [a, a === 'link' ? { text: '#8ecbff' } : a === 'heading' ? { text: '#ffd070', case: 'upper' } : area]));
  areas.selection = { bg: '#e8b84a' };
  await T.importTheme(page, gw, { v: 2, bg: '#0b0906', text: '#e8ddc4', areas, kinds: { character: '#ff8000' } });
  const wrong = [];
  for (const [name, path, sel] of PROBES) {
    await page.goto(path);
    await page.waitForTimeout(200);
    const s = await style(page, sel);
    if (name === 'link') { if (s.color !== 'rgb(142, 203, 255)') wrong.push(`link ${s.color}`); continue; }
    if (name === 'heading') { if (s.color !== 'rgb(255, 208, 112)' || s.textTransform !== 'uppercase') wrong.push(`heading ${s.color} ${s.textTransform}`); continue; }
    if (s.backgroundColor !== 'rgb(16, 32, 48)') wrong.push(`${name} background ${s.backgroundColor}`);
    if (s.borderTopLeftRadius !== '9px') wrong.push(`${name} radius ${s.borderTopLeftRadius}`);
    // the bar has its line below, a quote on its left
    const line = await page.$eval(sel, (e, side) => getComputedStyle(e)['border' + side + 'Style'], name === 'nav' ? 'Bottom' : name === 'quote' ? 'Left' : 'Top');
    if (line !== 'dashed') wrong.push(`${name} border ${line}`);
    if (name === 'card') {
      const left = await page.$eval(sel, (e) => getComputedStyle(e).borderLeftColor);
      if (left !== 'rgb(255, 128, 0)') wrong.push(`the card's stripe is its kind's colour: ${left}`);
    }
  }
  assert.deepEqual(wrong, []);
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

const FOCUS = ['.btn-new', '.filter-form input', '.entity-card', '.topbar a[data-nav-id="settings"]'];

async function rings(page) {
  const out = {};
  await page.goto('/kind/character');
  await page.waitForTimeout(200);
  for (const sel of FOCUS) {
    // reached from the keyboard, so `:focus-visible` holds
    await page.keyboard.press('Tab');
    await page.focus(sel);
    out[sel] = await page.$eval(sel, (e) => { const s = getComputedStyle(e); return [s.outlineStyle, s.outlineWidth, s.clipPath]; });
  }
  return out;
}

test('the focus ring is the same with a shape as without', { skip: pre.skip }, async () => {
  const page = await open();
  await clear(page);
  const plain = await rings(page);
  for (const shape of ['parchment', 'steel', 'cut thick']) {
    await T.importTheme(page, gw, { v: 2, shape });
    assert.deepEqual(await rings(page), plain, shape);
  }
  await page.context().close();
});

const SIZED = '.entity-card, .btn-new, .btn-edit, .prose, .filter-form input, .form-group input[type="text"], .tag, .topbar, .settings-tab';
async function sizes(page) {
  const out = {};
  for (const [name, path] of PAGES) {
    await page.goto(path);
    await page.waitForTimeout(200);
    out[name] = await page.$$eval(SIZED, (es) => es.filter((e) => e.offsetWidth).map((e) => { const s = getComputedStyle(e); return { tag: e.className, w: e.offsetWidth, h: e.offsetHeight, bx: parseFloat(s.borderLeftWidth) + parseFloat(s.borderRightWidth), by: parseFloat(s.borderTopWidth) + parseFloat(s.borderBottomWidth) }; }));
  }
  return out;
}

test('no box changes size by more than its border needs', { skip: pre.skip }, async () => {
  const page = await open();
  await clear(page);
  const plain = await sizes(page);
  for (const shape of ['soft thin soft', 'round thick glow', 'cut double hard']) {
    await T.importTheme(page, gw, { v: 2, shape });
    const got = await sizes(page);
    for (const [name] of PAGES) {
      assert.equal(got[name].length, plain[name].length, `${shape} ${name}`);
      got[name].forEach((b, i) => {
        const a = plain[name][i];
        // a box inside another also grows by its parent's border: 8 px in all
        assert.ok(Math.abs(b.w - a.w) <= Math.abs(b.bx - a.bx) + 8 && Math.abs(b.h - a.h) <= Math.abs(b.by - a.by) + 8, `${shape} ${name} ${b.tag}: ${JSON.stringify(a)} -> ${JSON.stringify(b)}`);
      });
    }
  }
  await page.context().close();
});

const everything = (page) => page.evaluate(() => [...document.querySelectorAll('.topbar, .topbar *, #main-content, #main-content *')].filter((e) => !e.matches('.logo, .logo *')).map((e) => {
  const s = getComputedStyle(e);
  return [e.tagName, s.color, s.backgroundColor, s.borderTopColor, s.borderTopWidth, s.borderTopStyle, s.borderImageSource, s.borderTopLeftRadius, s.boxShadow, s.textTransform, getComputedStyle(e, '::before').content, getComputedStyle(e, '::after').content].join('|');
}));

test('the Contrast look is not changed by shapes or areas', { skip: pre.skip }, async () => {
  const page = await open(1280, 'contrast');
  const settle = async () => { await page.goto('/entity/900'); await page.waitForTimeout(400); return everything(page); };
  await clear(page);
  const plain = await settle();
  await T.importTheme(page, gw, { v: 2, shape: 'cut thick glow', areas: { card: { bg: '#ff0000' }, panel: { bg: '#00ff00' }, link: { text: '#ff0000' } }, kinds: { character: '#ff0000' } });
  assert.deepEqual(await settle(), plain);
  await page.context().close();
});

for (const shape of ['parchment', 'terminal', 'steel', 'velvet', 'paper', 'glass']) {
  test(`all text reads with the shape word ${shape}`, { skip: pre.skip }, async () => {
    const theme = shape === 'terminal' ? { v: 2, bg: '#020a04', text: '#9dffb0', accent: '#33ff77' } : shape === 'parchment' || shape === 'paper' ? PARCHMENT : { v: 2, bg: '#140b0d', text: '#d9c8c0', accent: '#8b1e3f' };
    const failures = [];
    const page = await open();
    const player = await playerPage('');
    await T.importTheme(page, gw, Object.assign({ shape }, theme));
    for (const [name, path, p] of PAGES.map((x) => [x[0], x[1], page]).concat([['player-home', '/', player]])) {
      assert.equal((await p.goto(path)).status(), 200, name);
      await p.waitForTimeout(250);
      const { bad, seen } = await p.evaluate(T.walk);
      assert.ok(seen > 5, name + ': text was walked');
      failures.push(...bad.map((b) => name + ': ' + b));
      if (name === 'list' || name === 'entity') await T.shot(p, `th07-${shape}-${name}`);
    }
    await page.context().close();
    await player.context().close();
    assert.deepEqual([...new Set(failures)], []);
  });
}

