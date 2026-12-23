// TH-20: ambience moves behind the content, loops without a jump, stands still or goes away under reduced motion, is turned off by the person's World
// effects switch, and is not there on working pages.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const KINDS = ['embers', 'snow', 'rain', 'ash', 'fog', 'stars', 'fireflies', 'spores', 'petals', 'dust', 'data', 'scanlines'];
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const WORM = (extra) => ({
  v: 2, bg: '#14070c', text: '#f2e3d0', accent: '#e8b84a',
  hero: { min_height: 320, emblem: { place: 'around_title', size: 280, layers: [{ builtin: 'ouroboros', animate: { name: 'rotate', seconds: 40 } }] } },
  ambience: 'embers', ...extra,
});
const tiles = (page) => page.$$eval('.nd-ambience > i', (es) => es.map((e) => { const c = getComputedStyle(e); return { name: c.animationName, state: c.animationPlayState, translate: c.translate, opacity: Number(c.opacity), mask: c.maskImage }; }));

async function open(name, w, extra, look = {}) {
  const page = await T.openLook(browser, gw, { name, w, h: 760, theme: '', ...look });
  await T.importTheme(page, gw, WORM(extra));
  await page.goto('/');
  return page;
}

test('embers rise behind the Worm, at most two tiles, behind everything', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    const page = await open('e', w, {});
    await page.waitForSelector('.nd-ambience > i');
    assert.equal((await page.$$('.nd-ambience > i')).length, 2);
    const a = await tiles(page);
    await page.waitForTimeout(700);
    const b = await tiles(page);
    for (const i of [0, 1]) {
      assert.match(a[i].mask, /ambience\/embers\.svg/);
      assert.notEqual(a[i].translate, b[i].translate, 'moves');
      assert.ok(parseFloat(b[i].translate.split(' ')[1] || '0') < 0, 'upwards ' + b[i].translate);
      assert.ok(a[i].opacity <= (w <= 768 ? 0.36 : 0.71), 'half on a phone ' + a[i].opacity);
    }
    const box = await page.$eval('.nd-ambience', (e) => ({ z: getComputedStyle(e).zIndex, pe: getComputedStyle(e).pointerEvents, hidden: e.getAttribute('aria-hidden'), inHero: !!e.closest('.hero') }));
    assert.deepEqual(box, { z: '-1', pe: 'none', hidden: 'true', inHero: true });
    const o = await T.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1);
    await T.shot(page, `th20-embers-${w}`);
    await page.context().close();
  }
});

test('the first and the last frame of a loop are the same picture', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'l', w: 900, h: 700, theme: '' });
  for (const kind of KINDS) {
    await T.importTheme(page, gw, { v: 2, bg: '#101018', text: '#ffffff', hero: { min_height: 400 }, ambience: { kind, amount: 1 } });
    await page.goto('/');
    await page.waitForSelector('.nd-ambience > i');
    await page.waitForLoadState('networkidle').catch(() => {});
    const at = async (part) => {
      // only the movement is set to the point of the loop: the twinkle has its own period
      await page.evaluate((part) => {
        for (const a of document.getAnimations()) {
          a.pause();
          a.currentTime = a.animationName === 'nd-amb-move' ? a.effect.getTiming().duration * part : 0;
        }
      }, part);
      await page.waitForTimeout(100);
      return page.locator('.hero').screenshot();
    };
    const first = await at(0);
    const middle = await at(0.503125); // off every small period (scan lines repeat every 4 px)
    const last = await at(0.999999);
    const differ = await page.evaluate(async ([a, b, c]) => {
      const load = async (x) => { const i = new Image(); i.src = 'data:image/png;base64,' + x; await i.decode(); const k = document.createElement('canvas'); k.width = i.width; k.height = i.height; const g = k.getContext('2d'); g.drawImage(i, 0, 0); return g.getImageData(0, 0, k.width, k.height).data; };
      const [p, q, r] = [await load(a), await load(b), await load(c)];
      const count = (x, y) => { let n = 0; for (let i = 0; i < x.length; i += 4) if (Math.abs(x[i] - y[i]) + Math.abs(x[i + 1] - y[i + 1]) + Math.abs(x[i + 2] - y[i + 2]) > 24) n++; return n; };
      return { loop: count(p, r), half: count(p, q) };
    }, [first, middle, last].map((s) => s.toString('base64')));
    assert.ok(differ.loop <= 20 && differ.half > differ.loop, `${kind} ${JSON.stringify(differ)}`);
  }
  await page.context().close();
});

test('reduced motion: nothing for embers, a still picture for stars', { skip: pre.skip }, async () => {
  for (const look of [{ reducedMotion: true }, { motion: 'reduced' }]) {
    const page = await open('r', 900, {}, look);
    assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'none');
    await T.importTheme(page, gw, WORM({ ambience: 'stars' }));
    await page.goto('/');
    assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'block');
    assert.deepEqual((await tiles(page)).map((t) => t.name), ['none', 'none']);
    await page.context().close();
  }
});

test('World effects off hides it, from the account panel on; High contrast and print too', { skip: pre.skip }, async () => {
  const page = await open('f', 900, {});
  await page.evaluate(() => window.ndSite.set({ fx: 'off' }));
  assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'none');
  await page.waitForTimeout(800);
  await page.goto('/');
  assert.equal(await page.$eval('html', (e) => e.dataset.fx), 'off', 'saved to the account');
  assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'none');
  await page.evaluate(() => window.ndSite.set({ fx: 'on' }));
  assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'block');
  await page.emulateMedia({ media: 'print' });
  assert.equal(await page.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'none');
  await page.context().close();
  const hc = await open('h', 900, {}, { theme: 'contrast' });
  assert.equal(await hc.$eval('.nd-ambience', (e) => getComputedStyle(e).display), 'none');
  await hc.context().close();
});

test('a page ambience is on calm pages only', { skip: pre.skip }, async () => {
  const page = await open('p', 900, { ambience: { kind: 'snow', where: 'page' } });
  await page.waitForSelector('.nd-ambience--page');
  assert.equal(await page.$eval('.nd-ambience--page', (e) => getComputedStyle(e).position), 'fixed');
  for (const path of ['/maps', '/cockpit', '/new', '/combat', '/?embed=1']) {
    page.__requests.length = 0;
    await page.goto(path);
    await page.waitForLoadState('networkidle').catch(() => {});
    assert.equal(await page.$('.nd-ambience'), null, path);
    assert.deepEqual(page.__requests.filter((u) => u.includes('/static/theme/ambience/')), [], path);
  }
  await page.context().close();
});

test('it pauses when scrolled out of sight', { skip: pre.skip }, async () => {
  const page = await open('s', 900, {});
  await page.waitForSelector('.nd-ambience > i');
  await page.addStyleTag({ content: 'body{min-height:4000px}' });
  await page.evaluate(() => window.scrollTo(0, 3000));
  await page.waitForFunction(() => document.querySelector('.nd-ambience').classList.contains('is-paused'));
  assert.deepEqual((await tiles(page)).map((t) => t.state), ['paused', 'paused']);
  await page.context().close();
});
