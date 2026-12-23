// TH-11 in a real browser: every visible text of six pages (home, list, entity page, settings, search, player home) is walked with a dark theme whose accent
// is weak, a parchment (light) theme and a one-key light theme, under each of the person's Dark, Light and Dim looks. Anything under 4.5:1 (3:1 for text of
// 24 px and more) fails and is listed. The gateway runs on a temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser, entity;
const PLAYER = 'player@e2e.local';

const THEMES = {
  dark: { theme: { name: 'Grave', bg: '#140b0d', bg2: '#1d1013', bg3: '#261519', border: '#3d2228', text: '#d9c8c0', text_dim: '#8a6a64', neon2: '#7a1f1f' }, accent: '#8b1e3f' },
  parchment: { theme: { name: 'Parchment', bg: '#f4e9d0', bg2: '#efe2c2', bg3: '#e8d9b4', border: '#b9a377', text: '#3a2a18', text_dim: '#6e5a3c', neon2: '#8a2b1e', neon3: '#5b3a8a', yellow: '#8a6a10' }, accent: '#2f6f6a' },
  onekey: { theme: { bg: '#f4e9d0' }, accent: '#00f0ff' },
};

const setTheme = (t) => T.sql(gw, 'UPDATE worlds SET theme_json = ?, accent = ? WHERE id = 1', [JSON.stringify(t.theme), t.accent]);

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  for (const [i, kind] of ['character', 'location', 'organization', 'creature', 'event', 'item', 'feat', 'note'].entries()) {
    T.sql(gw, 'INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?, 1, ?, ?, ?, ?, ?, 1, \'2026-12-01 10:00:00\', \'2026-12-01 10:00:00\')',
      [900 + i, kind, 'Test ' + kind, 'A short description of the test ' + kind + '.', '## A heading\n\nSome **body** text with a [link](/entity/900) and `code`.\n\n> A quote.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n### Smaller\n\n- one\n- two', 'alpha, beta']);
  }
  entity = 900;
  // a player of world 1 with the GM's password (the player's own home page)
  const gm = T.sql(gw, 'SELECT * FROM users WHERE email = ?', [T.H.GM.email])[0];
  const row = Object.assign({}, gm, { id: 901, email: PLAYER, is_gm: 0, display_name: 'Pip' });
  T.sql(gw, `INSERT INTO users (${Object.keys(row).join(', ')}) VALUES (${Object.keys(row).map(() => '?').join(', ')})`, Object.values(row));
  T.sql(gw, "INSERT INTO world_memberships (world_id, user_id, role) SELECT 1, id, 'player' FROM users WHERE email = ?", [PLAYER]);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

// Runs in the page: every element with its own text, its colour over the background it sits on.
function walk() {
  const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (c) => { ctx.clearRect(0, 0, 1, 1); ctx.fillStyle = 'rgba(0,0,0,0)'; ctx.fillStyle = c; ctx.fillRect(0, 0, 1, 1); const d = ctx.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat([1]);
  const background = (el) => {
    const chain = [];
    for (let e = el; e; e = e.parentElement) chain.unshift(e);
    let bg = [255, 255, 255, 1];
    for (const e of chain) bg = over(rgba(getComputedStyle(e).backgroundColor), bg);
    return bg;
  };
  const lum = (c) => { const f = c.slice(0, 3).map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }); return 0.2126 * f[0] + 0.7152 * f[1] + 0.0722 * f[2]; };
  const bad = [];
  let seen = 0;
  for (const el of document.body.querySelectorAll('*')) {
    const text = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join(' ').trim()
      || (el.matches('input:not([type=hidden]):not([type=checkbox]):not([type=radio]):not([type=range]):not([type=color]):not([type=file]), textarea') ? (el.value || el.placeholder) : '')
      || (el.matches('select') && el.selectedOptions[0] ? el.selectedOptions[0].textContent.trim() : '');
    // letters or digits: a lone emoji or symbol is not coloured by `color`
    if (!text || !/[\p{L}\p{N}]/u.test(text) || el.closest('script, style, noscript, option, [disabled], [aria-hidden="true"], .sr-only, .skip-link')) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.right <= 0 || r.bottom + window.scrollY <= 0) continue;
    const s = getComputedStyle(el);
    if (s.visibility === 'hidden') continue;
    let opacity = 1;
    for (let e = el; e; e = e.parentElement) opacity *= Number(getComputedStyle(e).opacity);
    if (opacity === 0) continue;
    const isPlaceholder = el.matches('input, textarea') && !el.value;
    const fg = rgba((isPlaceholder ? getComputedStyle(el, '::placeholder') : s).color);
    const bg = background(el);
    const shown = over([fg[0], fg[1], fg[2], fg[3] * opacity], bg);
    const [a, b] = [lum(shown), lum(bg)];
    const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    seen++;
    const need = parseFloat(s.fontSize) >= 24 ? 3 : 4.5;
    if (ratio < need) bad.push(`${ratio.toFixed(2)} ${el.tagName.toLowerCase()}${el.id ? '#' + el.id : ''}.${String(el.className).trim().split(/\s+/).join('.')} "${text.slice(0, 30)}" fg=${fg.slice(0, 3).join(',')} bg=${bg.slice(0, 3).map(Math.round).join(',')}`);
  }
  return { bad, seen };
}

const PAGES = [
  ['home', '/'],
  ['list', '/kind/character'],
  ['entity', '/entity/900'],
  ['settings', '/settings'],
  ['search', '/search?q=Test'],
];

async function playerPage(look) {
  const context = await browser.newContext({ baseURL: gw.base, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  const r = await page.request.post(gw.base + '/api/login', { data: { email: PLAYER, password: T.H.GM.password } });
  assert.ok(r.ok(), 'player login ' + r.status());
  await page.request.post(gw.base + '/api/view-prefs/site', { data: { options: { theme: look }, pins: [] } });
  return page;
}

for (const [name, theme] of Object.entries(THEMES)) {
  for (const look of ['', 'light', 'dim']) {
    test(`all text reads: ${name} theme, ${look || 'dark'} look`, { skip: pre.skip }, async () => {
      setTheme(theme);
      const failures = [];
      const page = await T.openLook(browser, gw, { name: 'x', w: 1280, h: 800, theme: look });
      const player = await playerPage(look);
      for (const [pname, path, p] of PAGES.map((x) => [x[0], x[1], page]).concat([['player-home', '/', player]])) {
        const res = await p.goto(path);
        assert.equal(res.status(), 200, pname);
        await p.waitForTimeout(250);
        const { bad, seen } = await p.evaluate(walk);
        assert.ok(seen > 5, pname + ': text was walked');
        failures.push(...bad.map((b) => pname + ': ' + b));
        if (look === '' || (name === 'parchment' && look === 'light')) await T.shot(p, `th11-${name}-${look || 'dark'}-${pname}`);
      }
      await page.context().close();
      await player.context().close();
      assert.deepEqual([...new Set(failures)], []);
    });
  }
}
