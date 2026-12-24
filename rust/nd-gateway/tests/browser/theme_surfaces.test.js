// TH-10 in a real browser: one theme with a lively home page, a calm session room and a parchment entry page; its light and dark pair in the person's four
// looks; paper printing; a room where nothing moves. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const THEME = {
  v: 2, name: 'Pair', accent: '#e8b84a', bg: '#14100c', bg2: '#1e1812', text: '#f0e6d2',
  modes: { light: { bg: '#f4e9d0', accent: '#7a4a10' } },
  hero: { emblem: { place: 'above', size: 200, size_phone: 140, layers: [{ builtin: 'ouroboros', animate: { name: 'rotate', seconds: 60 } }] } },
  ambience: { kind: 'embers', amount: 0.8, where: 'hero' },
  surfaces: {
    home: { backgrounds: { hero: { layers: [{ gradient: { type: 'radial', stops: ['#5a2c08', '#14100c'] } }] } } },
    entity: { backgrounds: { page: 'parchment' }, areas: { panel: { bg: '#2a2016', border: '#8a6a3a', radius: 4 } }, kinds: { creature: { background: 'runes', emblem: { builtin: 'eye' } } } },
    room: { motion: false, emblem: false, ambience: false, backgrounds: { page: { layers: [{ gradient: { stops: ['#101820', '#14100c'] } }] } } },
  },
};

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'creature', 'Marsh beast', 'A short summary.', 'Body text of the entry, long enough to read.', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
  const page = await T.openLook(browser, gw, { w: 1280, h: 800, theme: '' });
  await T.importTheme(page, gw, THEME);
  await page.context().close();
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const styleOf = (page, sel, prop) => page.evaluate(([s, p]) => { const e = document.querySelector(s); return e && getComputedStyle(e)[p]; }, [sel, prop]);
const moving = (page) => page.evaluate(() => document.getAnimations().filter((a) => a.playState === 'running' && a.animationName && a.animationName.startsWith('nd-')).length);

for (const look of ['', 'dim', 'light', 'contrast']) {
  for (const [w, h] of [[1280, 800], [360, 740]]) {
    test(`the pair and the three pages in ${look || 'dark'} at ${w} px`, { skip: pre.skip }, async () => {
      const page = await T.openLook(browser, gw, { w, h, theme: look });
      for (const [path, surface] of [['/', 'home'], ['/entity/900', 'entity'], ['/campaign', 'room']]) {
        await page.goto(path);
        await page.waitForLoadState('load');
        assert.equal(await page.getAttribute('body', 'data-surface'), surface);
        const bg = await styleOf(page, 'body', 'backgroundColor');
        if (look === 'light') assert.equal(bg, 'rgb(244, 233, 208)', 'the light side');
        else if (look === '') assert.equal(bg, 'rgb(20, 16, 12)', 'the dark side is the theme itself');
        else if (look === 'dim') assert.equal(bg, 'rgb(20, 16, 12)', 'no dark side of its own: the theme keeps its palette');
        else assert.notEqual(bg, 'rgb(20, 16, 12)', 'High contrast wins');
        assert.ok(T.ratio(await styleOf(page, 'body', 'color'), bg) >= 4.5, 'text reads');
        const o = await T.overflow(page);
        assert.ok(o.scrollWidth <= o.clientWidth + 1, path + ' sideways scroll ' + JSON.stringify(o));
        await page.waitForTimeout(250);
        await T.shot(page, `th10-${surface}-${look || 'dark'}-${w}`);
        if (surface === 'home' && look !== 'contrast') {
          assert.ok(await moving(page) >= 1, 'a lively home page');
          assert.match(await styleOf(page, '.nd-bg--hero .nd-bg-l', 'backgroundImage') || '', /radial-gradient/);
        }
        if (surface === 'entity' && look !== 'contrast') {
          assert.match(await styleOf(page, '.nd-bg--page .nd-bg-l', 'maskImage') || '', /runes/, 'a creature has its own page');
          assert.equal(await page.locator('.nd-kind-emblem').isVisible(), true);
        }
        if (surface === 'room') {
          assert.equal(await moving(page), 0, 'a calm room');
          assert.equal(await page.locator('.hero-emblem, .nd-ambience').count(), 0);
        }
      }
      assert.deepEqual(T.outside(page, gw), []);
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
}

test('paper is white with black letters and no drawing', { skip: pre.skip }, async () => {
  for (const look of ['', 'light']) {
    const page = await T.openLook(browser, gw, { w: 1280, h: 800, theme: look });
    for (const path of ['/', '/entity/900']) {
      await page.goto(path);
      await page.emulateMedia({ media: 'print' });
      assert.equal(await styleOf(page, 'body', 'backgroundColor'), 'rgb(255, 255, 255)', path);
      assert.equal(await styleOf(page, 'body', 'color'), 'rgb(0, 0, 0)', path);
      for (const sel of ['.nd-bg', '.nd-ambience', '.hero-emblem', '.nd-kind-emblem']) {
        const shown = await page.evaluate((s) => Array.from(document.querySelectorAll(s)).filter((e) => e.getClientRects().length).length, sel);
        assert.equal(shown, 0, sel + ' on ' + path);
      }
      await T.shot(page, `th10-print-${path === '/' ? 'home' : 'entity'}-${look || 'dark'}`);
      await page.emulateMedia({ media: 'screen' });
    }
    await page.context().close();
  }
});
