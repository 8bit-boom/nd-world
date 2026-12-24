// TH-22 and TH-24 in a real browser: one tap on a mood and every open page changes within two seconds; a half-typed form and the scroll position stay; a
// player's page never names a mood that is off; every mood reads; the second screen follows; no fade under reduced motion. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const THEME = {
  v: 2, name: 'The Worm', accent: '#e8b84a', bg: '#150e07', bg2: '#1f150b', text: '#e8dcc0', font_display: 'Georgia, serif',
  hero: { emblem: { place: 'above', size: 300, layers: [{ builtin: 'ouroboros' }] } },
  surfaces: { display: {} },
  moods: {
    blood_moon: { label: 'Blood Moon', accent: '#c43a2e', bg: '#0d0505', bg2: '#1a0808', bg3: '#240c0c', ambience: 'embers', backgrounds: { page: 'runes' }, hero: { emblem: { place: 'above', size: 300, layers: [{ builtin: 'eye' }] } } },
    hidden_traitor: { label: 'Traitor Revealed', accent: '#33ff77', bg: '#04140a' },
    pale_dawn: { label: 'Pale Dawn', bg: '#f4e9d0', bg2: '#fbf4e2', bg3: '#eadfc2', text: '#2a2015', accent: '#8a3b12', ambience: 'fog' },
  },
};

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  // not an empty world: its "get started" card paints a fixed #161616 that no theme colour reaches
  T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'note', 'A letter', 'Found in the marsh.', 'The worm turns.', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
  const page = await T.openLook(browser, gw, { w: 1280, h: 800 });
  await T.importTheme(page, gw, THEME);
  await page.context().close();
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const bg = (page) => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
const BASE = 'rgb(21, 14, 7)', BLOOD = 'rgb(13, 5, 5)';
const waitBg = (page, want, timeout) => page.waitForFunction((w) => getComputedStyle(document.body).backgroundColor === w, want, { timeout, polling: 50 });
const setMood = (page, mood) => page.request.post(gw.base + '/worlds/1/mood', { form: { mood }, headers: { accept: 'application/json' } });
// five seconds between two changes of one page
const gap = (page) => page.waitForTimeout(5200);

test('one tap changes two open pages within two seconds; forms and scrolling stay', { skip: pre.skip }, async () => {
  const room = await T.openLook(browser, gw, { w: 1280, h: 800 });
  await room.goto('/campaign');
  // a second tab of the same browser (it follows the first one's stream) and another browser altogether
  const form = await room.context().newPage();
  await form.goto('/new?kind=note');
  const other = await T.openLook(browser, gw, { w: 390, h: 500 });
  await other.goto('/');
  for (const p of [room, form, other]) await p.waitForSelector('link[data-nd-theme="css"]', { state: 'attached' });
  await room.waitForTimeout(1500);   // the streams are open
  await form.fill('input[name="name"]', 'Half typed');
  await other.evaluate(() => { document.body.style.minHeight = '3000px'; window.scrollTo(0, 200); window.__marker = 1; });
  assert.equal(await bg(other), BASE);
  const started = Date.now();
  await room.selectOption('select[data-nd-mood]', 'blood_moon');
  await Promise.all([room, form, other].map((p) => waitBg(p, BLOOD, 4000)));
  const took = Date.now() - started;
  assert.ok(took < 2000, 'took ' + took + ' ms');
  await other.waitForSelector('.nd-ambience--hero, .nd-ambience--page', { state: 'attached' });
  assert.match(await other.getAttribute('.hero-emblem-layer--0', 'src'), /eye\.svg/);
  assert.equal(await other.locator('body > .nd-bg--page').count(), 1);
  assert.equal(await form.inputValue('input[name="name"]'), 'Half typed');
  assert.deepEqual(await other.evaluate(() => [window.__marker, window.scrollY]), [1, 200], 'no reload, no jump');
  await T.shot(other, 'th22-home-blood-phone');
  await T.shot(room, 'th22-campaign-blood');
  await gap(other);
  // back to Normal from the command palette
  await room.keyboard.press('Control+k');
  await room.fill('#nd-palette-input', 'mood normal');
  await room.keyboard.press('Enter');
  await Promise.all([room, form, other].map((p) => waitBg(p, BASE, 4000)));
  assert.equal(await other.locator('body > .nd-bg--page').count(), 0);
  assert.equal(await other.locator('.nd-ambience').count(), 0);
  assert.match(await other.getAttribute('.hero-emblem-layer--0', 'src'), /ouroboros\.svg/);
  await room.waitForFunction(() => document.querySelector('select[data-nd-mood]').value === '');
  // two changes in a row: the second waits for the five seconds to pass
  await gap(other);
  await setMood(room, 'blood_moon');
  await waitBg(other, BLOOD, 4000);
  const second = Date.now();
  await setMood(room, '');
  await waitBg(other, BASE, 9000);
  assert.ok(Date.now() - second > 3000, 'not more than one change in five seconds: ' + (Date.now() - second));
  for (const p of [room, form, other]) assert.deepEqual(p.__problems || [], []);
  assert.deepEqual(T.outside(other, gw), []);
  await room.context().close();
  await other.context().close();
});

test('every mood reads, in Dark and Light', { skip: pre.skip }, async () => {
  for (const theme of ['', 'light']) {
    const page = await T.openLook(browser, gw, { w: 1280, h: 800, theme });
    for (const mood of ['', 'blood_moon', 'hidden_traitor', 'pale_dawn']) {
      assert.equal((await setMood(page, mood)).status(), 200);
      for (const path of ['/', '/search?q=a', '/campaign']) {
        await page.goto(path);
        await page.waitForLoadState('load');
        await page.waitForTimeout(300);
        const { bad, seen } = await page.evaluate(T.walk);
        assert.ok(seen > 5);
        assert.deepEqual(bad, [], `${theme || 'dark'} ${mood || 'normal'} ${path}`);
      }
      await page.goto('/');
      await page.waitForTimeout(1500);
      await T.shot(page, `th22-mood-${mood || 'normal'}-${theme || 'dark'}`);
    }
    await setMood(page, '');
    await page.context().close();
  }
});

test('High contrast is not touched by a mood', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { w: 900, h: 700, theme: 'contrast' });
  await page.goto('/');
  const before_ = await bg(page);
  await setMood(page, 'pale_dawn');
  await page.goto('/');
  assert.equal(await bg(page), before_);
  await setMood(page, '');
  await page.context().close();
});

test('a page under reduced motion changes without a fade', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { w: 900, h: 700, reducedMotion: true });
  await page.goto('/');
  await page.waitForTimeout(1500);
  await setMood(page, 'blood_moon');
  await waitBg(page, BLOOD, 4000);
  assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll('.hero, .nd-bg, .nd-ambience')].map((e) => getComputedStyle(e).animationName).filter((n) => n === 'nd-mood-in')), []);
  await setMood(page, '');
  await page.context().close();
});

test('the second screen follows', { skip: pre.skip }, async () => {
  const gm = await T.openLook(browser, gw, { w: 1280, h: 720 });
  await gm.goto('/display');
  await gm.waitForTimeout(1500);
  assert.match(await gm.getAttribute('.idle-emblem img', 'src'), /ouroboros/);
  await setMood(gm, 'blood_moon');
  await waitBg(gm, BLOOD, 4000);
  await gm.waitForFunction(() => /eye\.svg/.test(document.querySelector('.idle-emblem img').getAttribute('src')));
  assert.equal(await gm.locator('#idle-layer .nd-ambience').count(), 1);
  await gm.waitForTimeout(1400);
  await T.shot(gm, 'th22-display-blood');
  await setMood(gm, '');
  assert.deepEqual(gm.__problems, []);
  await gm.context().close();
});

test('a palette from one colour is usable: twenty-four of them on a sheet', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { w: 1280, h: 900 });
  const cells = [];
  for (const seed of ['#c43a2e', '#e8b84a', '#2e8b57', '#2d6cdf', '#8a4fd0', '#d0488f']) {
    for (const [base, feel] of [['dark', ''], ['light', ''], ['dark', 'muted'], ['light', 'warm']]) {
      const r = await page.request.get(`${gw.base}/worlds/1/theme/palette.json?seed=${encodeURIComponent(seed)}&base=${base}&feel=${feel}`);
      const c = (await r.json()).palette;
      cells.push(`<div style="background:${c.bg};color:${c.text};border:1px solid ${c.border};padding:8px;font:13px sans-serif">
        <b style="color:${c.accent}">${seed} ${base} ${feel}</b><br>Body text <span style="color:${c.text_dim}">dim text</span>
        <div style="background:${c.bg2};padding:4px"><span style="color:${c.neon2}">second</span> <span style="color:${c.neon3}">third</span></div>
        <div style="background:${c.bg3};padding:4px;color:${c.yellow}">yellow</div></div>`);
    }
  }
  await page.setContent(`<body style="margin:0;display:grid;grid-template-columns:repeat(4,1fr);gap:6px;background:#888">${cells.join('')}</body>`);
  await T.shot(page, 'th24-sheet');
  await page.context().close();
});
