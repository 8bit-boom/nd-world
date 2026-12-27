// TH-17 and the container rule of docs/WORLD_THEMES_PLAN.md (2.3): the *extreme theme* (every size at its maximum, every effect on) at four widths, in Dark,
// Light and Contrast, on the home page and on /search with the hero on every page. No sideways scroll; the app's controls are what a click finds and no
// theme box overlaps them; no request leaves the server; no console error; nothing moves under reduced motion. Also the layout repairs of TH-17: the ring
// and its glow share a centre, a side emblem has a size, and titles of any length stay inside the ring or over the emblem. Every pass adds to EXTREME.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const T = require('./theme_common.js');
// TH-08: the widest shipped letters, and a font file of the theme's own
const FONT = fs.readFileSync(path.join(T.H.REPO, 'static/theme/fonts/nosifer-latin-400-normal.woff2')).toString('base64');

const pre = T.H.prerequisites();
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

const SVG = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><circle cx='50' cy='50' r='46' fill='none' stroke='#e8b84a' stroke-width='6'/></svg>";

const emblem = (place, extra) => Object.assign({
  place, size: 640, size_phone: 360,
  glow: { color: '#e8b84a', size: 2, strength: 1, animate: { name: 'pulse', seconds: 2 } },
  layers: [
    { asset: 'ring', scale: 1.5, x: 50, y: -50, turn: 360, animate: [{ name: 'rotate', seconds: 8 }, { name: 'breathe', seconds: 3 }] },
    { builtin: 'star', scale: 1.5, x: -50, y: 50, tint: '#ff0000', blend: 'screen', animate: [{ name: 'orbit', seconds: 8 }, { name: 'sway', degrees: 15, seconds: 4 }] },
    { builtin: 'moon', scale: 1.4, delay: 1, animate: [{ name: 'float', seconds: 3 }, { name: 'fade', seconds: 4 }] },
    { builtin: 'eye', animate: [{ name: 'flicker', seconds: 4 }, { name: 'tick', steps: 60, seconds: 8 }] },
  ],
}, extra || {});

// TH-07: every area with every value at its end
const AREA = { bg: '#202030', text: '#f0f0ff', border: '#ff6040', radius: 24, border_width: 4, border_style: 'double', shadow: 'glow', alpha: 0.7, case: 'upper', weight: 900, spacing: 0.3 };
const AREAS = Object.fromEntries(['nav', 'card', 'panel', 'button', 'button_primary', 'input', 'tab', 'chip', 'heading', 'table', 'dialog', 'quote', 'link', 'scrollbar', 'selection']
  .map((a) => [a, a === 'heading' ? AREA : Object.fromEntries(Object.entries(AREA).filter(([k]) => !['case', 'weight', 'spacing'].includes(k)))]));

const EXTREME = (place) => ({
  shape: 'cut thick glow',
  areas: AREAS,
  kinds: { character: '#ff0000', location: '#00ff00', note: '#101010' },
  ornaments: { frame: { builtin: 'thorn', width: 32, slice: 45 }, divider: 'swords', heading: { builtin: 'eye', place: 'before' }, bullet: 'skull' },
  brand: { logo: 'ouroboros', text: 'The Great Golden Wyrm 24', tab_icon: true },
  v: 2, name: 'Extreme', accent: '#e8b84a', bg: '#101018', bg2: '#161620', bg3: '#1e1e2a', text: '#e8e8f0', text_dim: '#a0a0b0', hero_letter_spacing: '1em',
  hero: {
    min_height: 120, wide: true, emblem: emblem(place), divider: 'swords', subtitle: { style: 'spaced', color: '#ffffff' },
    title: { style: 'neon', colors: ['#ffd070', '#ff6040', '#ffffff'], glow: 1, case: 'upper', weight: 900, size: 1.6, align: 'right', place: 'bottom' },
  },
  ambience: { kind: 'embers', amount: 1, speed: 2, color: '#ffffff', where: place === 'around_title' ? 'page' : 'hero' },
  backgrounds: {
    hero: { layers: [{ asset: 'ring', fit: 'tile' }, { gradient: { type: 'conic', stops: ['#ff0000', '#0000ff'] } }, { pattern: 'nebula', scale: 3 }, { pattern: 'runes', fit: 'size', size: 2560, blend: 'screen' }] },
    page: { layers: [{ gradient: { type: 'radial', stops: ['#402000', '#000000'] } }, { pattern: 'stone', scale: 3 }, { pattern: 'stars', scale: 3 }, { asset: 'ring', fit: 'size', size: 2560, x: 100, y: 100 }] },
  },
  // TH-10: the home page and /search each with a look of their own, and a light side with its own backgrounds
  surfaces: {
    home: { backgrounds: { hero: { layers: [{ pattern: 'runes', scale: 3 }] }, page: { layers: [{ asset: 'ring', fit: 'tile' }] } }, areas: { card: AREAS.card, button: AREAS.button }, ambience: { kind: 'snow', amount: 1, speed: 2, where: 'hero' } },
    gm: { backgrounds: { page: { layers: [{ pattern: 'stars', scale: 3 }] } }, areas: { nav: AREAS.nav }, ambience: { kind: 'rain', amount: 1, where: 'page' } },
    entity: { kinds: { character: { emblem: { asset: 'ring' }, frame: { builtin: 'thorn', width: 32 }, background: 'hex' } } },
  },
  modes: { light: { bg: '#f4e9d0', backgrounds: { page: 'linen', hero: 'waves' } }, dark: { backgrounds: { page: 'leather' } } },
  // TH-22: a mood that changes everything a mood can, to its ends
  moods: { storm: { label: 'The Longest Possible Mood Name Here Ok', accent: '#88ccff', bg: '#02040a', text: '#ffffff', ambience: { kind: 'rain', amount: 1, speed: 2, where: 'hero' },
    hero: { emblem: emblem('around_title'), title: { style: 'neon', size: 1.6, case: 'upper', weight: 900 } },
    backgrounds: { hero: { layers: [{ pattern: 'waves', scale: 3 }, { asset: 'ring', fit: 'tile' }] }, page: { layers: [{ pattern: 'circuit', scale: 3 }] } } } },
  font: "'Michroma', sans-serif", font_heading: "'Zen Dots', sans-serif", font_display: 'blood, cursive',
  assets: { ring: { type: 'svg', svg: SVG }, blood: { type: 'font', data: FONT } },
});

async function importTheme(page, obj) {
  const r = await page.request.post(gw.base + '/worlds/1/theme/import', { multipart: { font_rights: '1', file: { name: 't.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(obj)) } }, maxRedirects: 0 });
  assert.ok([200, 303].includes(r.status()), 'import answered ' + r.status() + ' ' + (await r.text()));
}

async function setMood(page, mood) {
  const r = await page.request.post(gw.base + '/worlds/1/mood', { form: { mood }, headers: { accept: 'application/json' } });
  assert.equal(r.status(), 200, await r.text());
}

// the search box, the first nav link, the menu button and the Settings link (the first is there at every width; the links hide behind the button on a phone)
const controls = ['.search-form input', '.topbar .nav-kind[data-nav-id]', '#nav-toggle', '.topbar a[data-nav-id="settings"]'];

// Every theme box, cut to what its hero lets show, must not overlap a control; a control in view must be what a click at its middle finds.
async function controlsAreFree(page, label) {
  const bad = await page.evaluate(({ selectors, THEME_BOXES }) => {
    const out = [];
    // the page background covers the window, so it is checked for being behind and out of reach instead of for its box
    for (const e of document.querySelectorAll('.nd-bg, .nd-ambience')) {
      const c = getComputedStyle(e);
      if (c.zIndex !== '-1' || c.pointerEvents !== 'none' || e.getAttribute('aria-hidden') !== 'true') out.push('a background is in the way: ' + e.className);
    }
    const seen = [];
    const rect = (e) => e.getBoundingClientRect();
    const boxes = [];
    for (const e of document.querySelectorAll(THEME_BOXES)) {
      const hero = rect(e.closest('.hero'));
      const r = rect(e);
      const clipped = getComputedStyle(e.closest('.hero')).overflow === 'clip';
      const b = clipped ? { l: Math.max(r.left, hero.left), t: Math.max(r.top, hero.top), r: Math.min(r.right, hero.right), b: Math.min(r.bottom, hero.bottom) } : { l: r.left, t: r.top, r: r.right, b: r.bottom };
      if (b.r > b.l && b.b > b.t) boxes.push(b);
    }
    for (const sel of selectors) {
      const c = [...document.querySelectorAll(sel)].find((e) => { const r = rect(e); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden'; });
      if (!c) continue;
      seen.push(sel);
      c.scrollIntoView({ block: 'center' });
      const r = rect(c);
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      if (x < window.innerWidth && y < window.innerHeight && !(hit && (c === hit || c.contains(hit)))) out.push(sel + ' is covered by ' + (hit && (hit.className || hit.tagName)));
      // boxes were measured before scrolling: measure this pair again
      for (const e of document.querySelectorAll(THEME_BOXES)) {
        const h = rect(e.closest('.hero')), b0 = rect(e);
        const b = { l: Math.max(b0.left, h.left), t: Math.max(b0.top, h.top), r: Math.min(b0.right, h.right), b: Math.min(b0.bottom, h.bottom) };
        if (b.r - b.l > 1 && b.b - b.t > 1 && b.l < r.right - 1 && b.r > r.left + 1 && b.t < r.bottom - 1 && b.b > r.top + 1) { out.push('a theme box overlaps ' + sel); break; }
      }
    }
    return { out, seen };
  }, { selectors: controls, THEME_BOXES: '.hero-emblem, .hero-emblem *, .hero-divider, .nd-bg--hero, .nd-bg--hero *, .nd-ambience--hero' });
  assert.deepEqual(bad.out, [], label);
  assert.ok(bad.seen.includes(controls[0]) && (bad.seen.includes(controls[2]) || (bad.seen.includes(controls[1]) && bad.seen.includes(controls[3]))), label + ': the controls were found ' + bad.seen);
}

async function checkPage(page, path, label) {
  await page.goto(path);
  await page.waitForSelector('.hero .hero-emblem-layer--0');
  await page.waitForTimeout(150);
  const o = await T.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + label + ' ' + JSON.stringify(o));
  assert.equal(await page.$eval('.hero', (e) => getComputedStyle(e).overflow), 'clip', label);
  const css = await page.$eval('link[href*="theme.css"]', (l) => l.href);
  assert.ok((await (await page.request.get(css)).body()).length < 128 * 1024, label + ': the sheet is under its cap');
  await controlsAreFree(page, label);
  assert.deepEqual(T.outside(page, gw), [], label + ': a request left the server');
  assert.deepEqual(page.__problems, [], label + ': console errors');
}

for (const w of [360, 768, 900, 1280]) {
  for (const theme of ['', 'light', 'contrast']) {
    test('the extreme theme is contained at ' + w + ' px, ' + (theme || 'dark'), { skip: pre.skip }, async () => {
      T.sql(gw, "UPDATE worlds SET hero_style = 'everywhere' WHERE id = 1");
      const page = await T.openLook(browser, gw, { name: 'x', w, h: 760, theme });
      for (const place of ['around_title', 'above', 'behind', 'left', 'right']) {
        await importTheme(page, EXTREME(place));
        await checkPage(page, '/', `${w} ${theme} ${place} home`);
        if (place === 'behind' || place === 'left') {
          await setMood(page, 'storm');
          await checkPage(page, '/', `${w} ${theme} ${place} home in a mood`);
          if (theme === '' && place === 'left') await T.shot(page, `th22-extreme-mood-${w}`);
          for (const p of ['/campaign', '/cockpit']) {
            await page.goto(p);
            await page.waitForSelector('select[data-nd-mood]', { state: 'attached' });
            const o = await T.overflow(page);
            assert.ok(o.scrollWidth <= o.clientWidth + 1, `${w} ${p} sideways with the picker ${JSON.stringify(o)}`);
          }
          await setMood(page, '');
        }
        if (place === 'around_title' || place === 'above') await checkPage(page, '/search?q=a', `${w} ${theme} ${place} search`);
        if (theme === '' && (place === 'around_title' || place === 'left')) { await page.goto('/'); await page.waitForSelector('.hero'); await T.shot(page, `th17-extreme-${place}-${w}`); }
      }
      await page.context().close();
    });
  }
}

test('nothing of the extreme theme moves under reduced motion', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'r', w: 900, h: 760, theme: '', reducedMotion: true });
  await importTheme(page, EXTREME('around_title'));
  await page.goto('/');
  await page.waitForSelector('.hero-emblem-layer--0');
  assert.deepEqual(await page.$$eval('.hero-emblem *', (es) => es.map((e) => getComputedStyle(e).animationName).filter((n) => n !== 'none')), []);
  await page.context().close();
});

const centre = (page, sel) => page.$eval(sel, (e) => ({ x: e.offsetLeft + e.offsetWidth / 2, y: e.offsetTop + e.offsetHeight / 2 }));

test('the ring, its glow and a larger layer share one centre', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    const page = await T.openLook(browser, gw, { name: 'c', w, h: 760, theme: '' });
    await importTheme(page, { v: 2, hero: { emblem: emblem('around_title', { size: 420, size_phone: 300, layers: [{ builtin: 'ouroboros' }, { builtin: 'star', scale: 1.4 }] }) } });
    await page.goto('/');
    await page.waitForSelector('.hero-emblem-layer--0');
    // offsets are those of the layout: a running rotation does not change them
    const box = await page.$eval('.hero-emblem', (e) => ({ x: e.offsetWidth / 2, y: e.offsetHeight / 2 }));
    for (const sel of ['.hero-emblem-glow', '.hero-emblem-layer--0', '.hero-emblem-layer--1']) {
      const c = await centre(page, sel);
      assert.ok(Math.abs(c.x - box.x) <= 1 && Math.abs(c.y - box.y) <= 1, `${w} ${sel} ${JSON.stringify(c)} against ${JSON.stringify(box)}`);
    }
    await page.context().close();
  }
});

test('a side emblem has a size at every width, beside the title', { skip: pre.skip }, async () => {
  for (const place of ['left', 'right']) {
    for (const w of [660, 900, 1280]) {
      const page = await T.openLook(browser, gw, { name: 's', w, h: 760, theme: '' });
      await importTheme(page, { v: 2, hero: { emblem: { place, size: 420, layers: [{ builtin: 'ouroboros' }] } } });
      await page.goto('/');
      await page.waitForSelector('.hero-emblem-layer--0');
      const b = await page.evaluate(() => { const r = (s) => document.querySelector(s).getBoundingClientRect().toJSON(); return { ring: r('.hero-emblem'), h1: r('.hero h1') }; });
      assert.ok(b.ring.width >= (w >= 900 ? 200 : 150) && Math.abs(b.ring.width - b.ring.height) <= 1, `${place} ${w} ${JSON.stringify(b)}`);
      assert.ok(place === 'left' ? b.ring.right <= b.h1.left + 1 : b.ring.left >= b.h1.right - 1, `${place} ${w} beside the title ${JSON.stringify(b)}`);
      await T.shot(page, `th17-${place}-${w}`);
      await page.context().close();
    }
  }
});

const TITLES = [
  ['Wyrms', 'Wyrms'],
  ['22', 'Chronicles of the Worm'],
  ['60', 'The Long and Sorrowful Chronicles of the Great Golden Wyrm A'],
  ['92', 'The Long and Sorrowful Chronicles of the Great Golden Wyrm That Sleeps Beneath the Old City'],
];

test('titles of 5, 22, 60 and 92 characters stay inside the ring or over the emblem', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    for (const [n, title] of TITLES) {
      const page = await T.openLook(browser, gw, { name: 't', w, h: 760, theme: '' });
      await importTheme(page, { v: 2, hero: { emblem: { place: 'around_title', size: 420, size_phone: 300, layers: [{ builtin: 'ouroboros' }] } } });
      T.sql(gw, 'UPDATE worlds SET home_title = ? WHERE id = 1', [title]);
      await page.goto('/');
      await page.waitForSelector('.hero h1');
      const b = await page.evaluate(() => { const r = (s) => document.querySelector(s).getBoundingClientRect().toJSON(); return { cls: document.querySelector('.hero').className, ring: r('.hero-emblem'), h1: r('.hero h1'), sub: r('.hero-sub'), hero: r('.hero') }; });
      for (const k of ['h1', 'sub']) assert.ok(b[k].left >= b.hero.left - 1 && b[k].right <= b.hero.right + 1 && b[k].top >= b.hero.top - 1 && b[k].bottom <= b.hero.bottom + 1, `${w} ${n}: ${k} inside the hero ${JSON.stringify(b)}`);
      if (b.cls.includes('around_title')) {
        const inset = b.ring.width * 0.1;
        for (const k of ['h1', 'sub']) assert.ok(b[k].left >= b.ring.left + inset && b[k].right <= b.ring.right - inset && b[k].top >= b.ring.top + inset && b[k].bottom <= b.ring.bottom - inset, `${w} ${n}: ${k} inside the ring ${JSON.stringify(b)}`);
      } else {
        assert.ok(title.length > 60 && b.cls.includes('behind'), `${w} ${n}: only a title over 60 characters leaves the ring: ${b.cls}`);
      }
      await T.shot(page, `th17-title-${n}-${w}`);
      await page.context().close();
    }
  }
  T.sql(gw, 'UPDATE worlds SET home_title = NULL WHERE id = 1');
});

// TH-09: the extreme theme goes out as a bundle and comes back, still contained; the theme page with a long world name to copy from stays in its width
test('the extreme theme is contained after a round trip through a bundle', { skip: pre.skip }, async () => {
  T.sql(gw, "UPDATE worlds SET hero_style = 'everywhere' WHERE id = 1");
  const page = await T.openLook(browser, gw, { name: 'b', w: 360, h: 760, theme: '' });
  await importTheme(page, EXTREME('left'));
  const bundle = await (await page.request.get(gw.base + '/worlds/1/theme/export.ndtheme')).body();
  assert.equal(bundle.subarray(0, 2).toString(), 'PK');
  await importTheme(page, { v: 2, name: 'Plain', bg: '#000000' });
  const r = await page.request.post(gw.base + '/worlds/1/theme/import', { multipart: { font_rights: '1', file: { name: 't.ndtheme', mimeType: 'application/zip', buffer: bundle } }, maxRedirects: 0 });
  assert.equal(r.status(), 303, await r.text());
  await checkPage(page, '/', 'from a bundle');
  T.sql(gw, "INSERT OR IGNORE INTO worlds (id, name, slug, theme_json) VALUES (2, 'The Exceedingly Long Name Of Another World That Goes On And On And On', 'long', '{\"name\":\"Another look with a long name too\",\"bg\":\"#000000\"}')");
  await page.goto('/worlds/1/theme');
  await page.waitForSelector('#theme-copy-from');
  const o = await T.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, 'theme page ' + JSON.stringify(o));
  await page.context().close();
});

// TH-25: the editor, itself dressed in the extreme theme and editing it
test('the theme editor stays inside the page with the extreme theme live and as a draft', { skip: pre.skip }, async () => {
  for (const w of [360, 768, 900, 1280]) {
    const page = await T.openLook(browser, gw, { name: 'e', w, h: 760, theme: '' });
    await importTheme(page, EXTREME('around_title'));
    const r = await page.request.post(gw.base + '/worlds/1/theme/draft/import', { multipart: { font_rights: '1', file: { name: 't.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(EXTREME('left'))) } }, maxRedirects: 0 });
    assert.ok([200, 303].includes(r.status()));
    await page.goto('/worlds/1/theme');
    await page.waitForSelector('#theme-editor[data-ready]');
    for (const part of ['start', 'hero', 'background', 'atmosphere', 'shape', 'fonts', 'moods', 'json']) {
      await page.click(`#theme-editor [data-section=${part}]`);
      const o = await T.overflow(page);
      assert.ok(o.scrollWidth <= o.clientWidth + 1, `${w} ${part} sideways ${JSON.stringify(o)}`);
    }
    await controlsAreFree(page, `${w} theme editor`);
    // TH-13 and TH-14: the looks, the describe box with every button shown, and the prompt for a chat AI
    await page.evaluate(() => { document.getElementById('theme-describe-more').hidden = false; document.querySelector('.theme-chat').open = true; });
    assert.equal(await page.locator(".theme-look").count(), 10);
    for (const sel of ['#theme-describe', '.theme-chat', '#theme-gallery']) {
      await page.locator(sel).evaluate((e) => e.scrollIntoView());
      const o = await T.overflow(page);
      const b = await page.locator(sel).evaluate((e) => ({ inner: e.scrollWidth, own: e.clientWidth }));
      assert.ok(o.scrollWidth <= o.clientWidth + 1 && b.inner <= b.own + 1, `${w} ${sel} sideways ${JSON.stringify([o, b])}`);
    }
    await T.shot(page, `th13-extreme-looks-${w}`);
    await page.click('#theme-editor [data-section=hero]');
    await page.locator('#theme-editor').evaluate((e) => e.scrollIntoView());
    await T.shot(page, `th25-extreme-editor-${w}`);
    assert.deepEqual(T.outside(page, gw), [], `${w}: a request left the server`);
    assert.deepEqual(page.__problems, [], `${w}: console errors`);
    await page.request.post(gw.base + '/worlds/1/theme/draft/discard', { maxRedirects: 0 });
    await page.context().close();
  }
});
