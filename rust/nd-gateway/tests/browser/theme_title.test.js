// TH-19: every title style at two widths in Dark, Light and Contrast; two animations on one layer both move; an orbit stays inside the hero; reduced motion shows
// the start position; a wide hero never scrolls sideways, with the side rail too.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  T.sql(gw, "UPDATE worlds SET home_title = 'Chronicles of the Worm' WHERE id = 1");
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const STYLES = ['plain', 'glow', 'gradient', 'outline', 'engraved', 'embossed', 'neon'];
const theme = (style, extra) => Object.assign({ v: 2, bg: '#0b0906', bg2: '#14100a', bg3: '#1d1710', text: '#efe6d2', text_dim: '#b5a88c', accent: '#e8b84a' },
  { hero: { title: Object.assign({ style, colors: ['#f6e27a', '#c8781e'] }, extra || {}), divider: 'vine', subtitle: { style: 'italic' }, min_height: 200 } });

for (const w of [360, 1280]) {
  for (const look of ['', 'light', 'contrast']) {
    test(`every title style at ${w} px, ${look || 'dark'}`, { skip: pre.skip }, async () => {
      const page = await T.openLook(browser, gw, { name: 't', w, h: 740, theme: look });
      for (const style of STYLES) {
        await T.importTheme(page, gw, theme(style));
        await page.goto('/');
        await page.waitForSelector('.hero--titled h1');
        const s = await page.$eval('.hero h1', (e) => { const c = getComputedStyle(e); return { text: e.textContent.trim(), color: c.color, shadow: c.textShadow, filter: c.filter, bg: c.backgroundImage, stroke: c.webkitTextStrokeWidth }; });
        assert.equal(s.text, 'Chronicles of the Worm', 'the title stays real text');
        const o = await T.overflow(page);
        assert.ok(o.scrollWidth <= o.clientWidth + 1, `${style}: sideways scroll`);
        if (look === 'contrast') {
          assert.equal(s.shadow, 'none', `${style}: plain in High contrast`);
          assert.equal(s.bg, 'none', `${style}: no gradient in High contrast`);
          assert.equal(s.filter, 'none', style);
          assert.equal(s.stroke, '0px', style);
        } else if (style === 'gradient') assert.match(s.bg, /linear-gradient/);
        else if (style === 'outline') assert.ok(parseFloat(s.stroke) > 0, 'outline: ' + s.stroke);
        else if (style !== 'plain') assert.notEqual(s.shadow, 'none', style);
        if (look !== 'contrast') await T.shot(page, `th19-${style}-${w}-${look || 'dark'}`);
      }
      // print is plain text on paper
      await page.emulateMedia({ media: 'print' });
      assert.equal(await page.$eval('.hero h1', (e) => getComputedStyle(e).textShadow), 'none');
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
}

const RINGS = { v: 2, bg: '#0b0906', bg2: '#14100a', bg3: '#1d1710', text: '#efe6d2', text_dim: '#b5a88c', accent: '#e8b84a', hero: {
  title: { style: 'engraved', colors: ['#e8b84a'] }, divider: 'vine', emblem: { place: 'around_title', size: 420, size_phone: 320, layers: [
    { builtin: 'thorn_ring', animate: { name: 'rotate', seconds: 120 } },
    { builtin: 'rune_ring', scale: 0.82, animate: { name: 'rotate', seconds: 90, direction: 'reverse' } }] } } };

test('the thorn ring and the rune ring turn opposite ways around an engraved gold title with a vine', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    const page = await T.openLook(browser, gw, { name: 'r', w, h: 800, theme: '' });
    await T.importTheme(page, gw, RINGS);
    await page.goto('/');
    await page.waitForSelector('.hero-divider');
    const dirs = await page.$$eval('.hero-emblem-layer', (es) => es.map((e) => getComputedStyle(e).animationDirection));
    assert.deepEqual(dirs, ['normal', 'reverse']);
    const b = await page.evaluate(() => { const r = (s) => document.querySelector(s).getBoundingClientRect().toJSON(); return { d: r('.hero-divider'), h: r('.hero h1'), s: r('.hero-sub') }; });
    assert.ok(b.d.width > 40 && b.d.height > 8 && b.d.top >= b.h.bottom - 1 && b.d.bottom <= b.s.top + 1, `divider between title and subtitle ${JSON.stringify(b)}`);
    await T.shot(page, `th19-rings-${w}`);
    await page.context().close();
  }
});

const MOTION = { v: 2, hero: { min_height: 300, emblem: { place: 'above', size: 240, layers: [
  { builtin: 'gear', animate: [{ name: 'rotate', seconds: 8 }, { name: 'breathe', seconds: 3 }] },
  { builtin: 'moon', scale: 0.25, x: 45, y: 0, animate: { name: 'orbit', seconds: 8 } },
  { builtin: 'eclipse', scale: 0.4, delay: 4, animate: { name: 'fade', seconds: 8 } }] } } };

// the values of a layer's animated properties at a time of its animations (milliseconds)
const at = (page, i, ms) => page.$eval(`.hero-emblem-layer--${i}`, (e, t) => {
  for (const a of e.getAnimations()) { a.pause(); a.currentTime = t; }
  const c = getComputedStyle(e);
  const box = e.getBoundingClientRect(), hero = e.closest('.hero').getBoundingClientRect();
  return { rotate: c.rotate, scale: c.scale, translate: c.translate, opacity: c.opacity, inside: box.left >= hero.left - 1 && box.right <= hero.right + 1 && box.top >= hero.top - 1 && box.bottom <= hero.bottom + 1 };
}, ms);

test('two animations both move, an orbit stays inside the hero and a delayed layer waits', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    const page = await T.openLook(browser, gw, { name: 'm', w, h: 800, theme: '' });
    await T.importTheme(page, gw, MOTION);
    await page.goto('/');
    await page.waitForSelector('.hero-emblem-layer--2');
    assert.equal((await page.$eval('.hero-emblem-layer--0', (e) => e.getAnimations().length)), 2);
    const a = await at(page, 0, 0), b = await at(page, 0, 1500);
    assert.notEqual(a.rotate, b.rotate, 'it turns');
    assert.notEqual(a.scale, b.scale, 'and breathes: ' + JSON.stringify([a, b]));
    const seen = new Set();
    for (let t = 0; t < 8000; t += 1000) {
      const o = await at(page, 1, t);
      seen.add(o.translate);
      assert.ok(o.inside, `the orbiting moon stays in the hero at ${t} ms, ${w} px`);
    }
    assert.ok(seen.size >= 6, 'it circles: ' + [...seen]);
    assert.equal((await at(page, 2, 1000)).opacity, '0.2', 'before its delay the layer shows its first frame');
    assert.equal((await at(page, 2, 8000)).opacity, '1', 'half a cycle after the delay it is at its brightest');
    await page.context().close();
  }
});

test('under reduced motion every layer is still at its start position', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'q', w: 900, h: 800, theme: '', reducedMotion: true });
  await T.importTheme(page, gw, MOTION);
  await page.goto('/');
  await page.waitForSelector('.hero-emblem-layer--2');
  const v = await page.$$eval('.hero-emblem-layer', (es) => es.map((e) => { const c = getComputedStyle(e); return [e.getAnimations().length, c.translate, c.rotate]; }));
  assert.deepEqual(v, [[0, 'none', 'none'], [0, 'none', 'none'], [0, 'none', 'none']]);
  await page.context().close();
});

test('a wide hero is as wide as the page and never scrolls sideways, with the side rail too', { skip: pre.skip }, async () => {
  for (const [w, nav] of [[360, 'top'], [900, 'rail'], [1600, 'top'], [1600, 'rail']]) {
    const page = await T.openLook(browser, gw, { name: 'w', w, h: 800, theme: '', nav });
    await T.importTheme(page, gw, { v: 2, bg: '#0b0906', hero: { wide: true, min_height: 260, title: 'glow' } });
    await page.goto('/');
    await page.waitForSelector('.hero--wide');
    const m = await page.evaluate(() => ({ hero: document.querySelector('.hero--wide').getBoundingClientRect().toJSON(), body: document.body.getBoundingClientRect().toJSON(), pad: parseFloat(getComputedStyle(document.body).paddingLeft), n: document.querySelectorAll('.hero').length }));
    assert.equal(m.n, 1);
    assert.ok(m.hero.width >= m.body.width - m.pad - 2, `${w} ${nav} full width ${JSON.stringify(m)}`);
    const o = await T.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, `${w} ${nav} sideways scroll ${JSON.stringify(o)}`);
    await T.shot(page, `th19-wide-${w}-${nav}`);
    await page.context().close();
  }
});
