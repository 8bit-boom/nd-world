// TH-04 in a real browser: import the "Chronicles of the Worm" file once and look at the home page: a glowing ring that turns, the title inside it, no sideways
// scroll, a still emblem under reduced motion, and not one request that leaves the test server. The gateway runs on a temporary database.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
const WORM = fs.readFileSync(path.join(__dirname, '../fixtures/theme_worm.json'));
let gw, browser;
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

async function importWorm(page) {
  const r = await page.request.post(gw.base + '/worlds/1/theme/import', { multipart: { file: { name: 'worm.json', mimeType: 'application/json', buffer: WORM } }, maxRedirects: 0 });
  assert.ok([200, 303].includes(r.status()), 'import answered ' + r.status());
}

const matrix = (page) => page.$eval('.hero-emblem-layer--0', (e) => getComputedStyle(e).rotate);   // TH-19: each animation moves its own property

for (const look of T.LOOKS) {
  test('the Worm: ring turns, title sits inside, nothing leaves the server, ' + look.name, { skip: pre.skip }, async () => {
    const page = await T.openLook(browser, gw, look);
    await importWorm(page);
    await page.goto('/');
    await page.waitForSelector('.hero-emblem-layer--0');
    // the drawing really loaded as a picture
    assert.ok(await page.$eval('.hero-emblem-layer--0', (e) => e.complete && e.naturalWidth > 0), 'the ring picture loaded');
    assert.equal(await page.$eval('.hero-emblem-layer--0', (e) => e.tagName), 'IMG');
    // it turns: two samples a moment apart differ
    const a = await matrix(page);
    await page.waitForTimeout(700);
    const b = await matrix(page);
    assert.notEqual(a, 'none');
    assert.notEqual(a, b, 'the ring turned: ' + a + ' -> ' + b);
    // the glow pulses on its own layer
    assert.match(await page.$eval('.hero-emblem-glow', (e) => getComputedStyle(e).animationName), /nd-th-pulse/);
    // the title is inside the ring
    const box = await page.evaluate(() => {
      const r = (s) => { const e = document.querySelector(s).getBoundingClientRect(); return { x: e.x, y: e.y, w: e.width, h: e.height }; };
      return { ring: r('.hero-emblem'), h1: r('.hero h1'), sub: r('.hero-sub'), hero: r('.hero') };
    });
    const inset = box.ring.w * 0.14;
    for (const k of ['h1', 'sub']) {
      const e = box[k];
      assert.ok(e.x >= box.ring.x + inset - 1 && e.x + e.w <= box.ring.x + box.ring.w - inset + 1, k + ' is inside the ring horizontally ' + JSON.stringify(box));
      assert.ok(e.y >= box.ring.y + inset - 1 && e.y + e.h <= box.ring.y + box.ring.h - inset + 1, k + ' is inside the ring vertically ' + JSON.stringify(box));
    }
    assert.ok(box.ring.w <= box.hero.w * 0.82 + 1, 'the ring is at most 82% of the hero');
    assert.ok(Math.abs(box.ring.w - (look.w <= 640 ? 300 : 420)) <= 1 || box.ring.w < (look.w <= 640 ? 300 : 420), 'the ring has the size of the theme (or less on a narrow hero): ' + box.ring.w);
    const o = await T.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    assert.deepEqual(T.outside(page, gw), [], 'a request left the test server');
    assert.deepEqual(page.__problems, [], 'console errors');
    await T.shot(page, 'th04-worm-' + look.name);
    await page.context().close();
  });
}

test('the Worm stands still under reduced motion', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'reduced', w: 1280, h: 800, theme: '', reducedMotion: true });
  await importWorm(page);
  await page.goto('/');
  await page.waitForSelector('.hero-emblem-layer--0');
  assert.equal(await page.$eval('.hero-emblem-layer--0', (e) => getComputedStyle(e).animationName), 'none');
  assert.equal(await page.$eval('.hero-emblem-glow', (e) => getComputedStyle(e).animationName), 'none');
  const a = await matrix(page);
  await page.waitForTimeout(500);
  assert.equal(await matrix(page), a, 'a still emblem');
  await T.shot(page, 'th04-worm-reduced-motion');
  await page.context().close();
});

test('the person\'s own "reduced" choice stops it too, and "full" brings it back', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'm', w: 1280, h: 800, theme: '', motion: 'reduced' });
  await importWorm(page);
  await page.goto('/');
  await page.waitForSelector('.hero-emblem-layer--0');
  assert.equal(await page.$eval('.hero-emblem-layer--0', (e) => getComputedStyle(e).animationName), 'none');
  await page.context().close();
  const full = await T.openLook(browser, gw, { name: 'm2', w: 1280, h: 800, theme: '', reducedMotion: true, motion: 'full' });
  await full.goto('/');
  assert.match(await full.$eval('.hero-emblem-layer--0', (e) => getComputedStyle(e).animationName), /nd-th-rotate/);
  await full.context().close();
});

test('the emblem is paused while the tab is hidden', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'p', w: 1280, h: 800, theme: '' });
  await page.goto('/');
  await page.waitForSelector('.hero-emblem');
  await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }); document.dispatchEvent(new Event('visibilitychange')); });
  assert.ok(await page.$eval('.hero-emblem', (e) => e.classList.contains('is-paused')));
  assert.equal(await page.$eval('.hero-emblem-layer--0', (e) => getComputedStyle(e).animationPlayState), 'paused');
  await page.context().close();
});

test('High contrast drops the glow and keeps the page readable', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'c', w: 1280, h: 800, theme: 'contrast' });
  await page.goto('/');
  assert.equal(await page.$eval('.hero-emblem-glow', (e) => getComputedStyle(e).display), 'none');
  assert.equal(await page.evaluate(() => getComputedStyle(document.body).backgroundColor), 'rgb(0, 0, 0)');
  await T.shot(page, 'th04-worm-contrast');
  await page.context().close();
});
