// TH-25 in a real browser: the Worm is built on the theme page by clicks and typing into its controls, never as JSON, and is the same theme as the sample
// file; the editor works with the keyboard alone, at 360 px (the preview stays above the controls), from a colour or a picture, keeps settings it does not
// show, brings a removed file back, and speaks Russian. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const WORM = JSON.parse(fs.readFileSync(path.join(T.H.REPO, 'static/theme/samples/worm.json'), 'utf8'));

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

async function open(look, discard) {
  const page = await T.openLook(browser, gw, Object.assign({ w: 1280, h: 800, theme: '' }, look));
  if (discard !== false) await page.request.post(gw.base + '/worlds/1/theme/draft/discard', { maxRedirects: 0 });
  await page.goto('/worlds/1/theme');
  await page.waitForSelector('#theme-editor[data-ready]');
  return page;
}
const k = (name) => `#theme-editor [data-k="${name}"]`;
const tab = (page, name) => page.click(`#theme-editor [data-section=${name}]`);
// longer than the 600 ms the editor waits before saving
const saved = async (page) => { await page.waitForTimeout(800); await page.waitForFunction(() => document.querySelector('.te-status').textContent === 'Saved as your draft', null, { timeout: 15000 }); };
const draft = () => JSON.parse(T.sql(gw, 'SELECT theme_json FROM world_theme_drafts WHERE world_id = 1')[0].theme_json);
const accentOfDraft = () => T.sql(gw, 'SELECT accent FROM world_theme_drafts WHERE world_id = 1')[0].accent;
async function num(page, name, value) {
  await page.fill(k(name), String(value));
  await page.dispatchEvent(k(name), 'change');
}
async function fine(page, label) {
  assert.deepEqual(page.__problems, [], label);
  assert.deepEqual(T.outside(page, gw), [], label);
  const o = await T.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, label + ': sideways scroll ' + JSON.stringify(o));
}
// a canonical copy: the order of keys does not matter
const sorted = (v) => (Array.isArray(v) ? v.map(sorted) : v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map((x) => [x, sorted(v[x])])) : v);

test('the Worm is built by clicks, without JSON, and is the sample file', { skip: pre.skip }, async () => {
  const page = await open();
  await tab(page, 'start');
  await page.fill(k('name'), WORM.name);
  await page.dispatchEvent(k('name'), 'change');
  for (const key of ['accent', 'bg', 'bg2', 'bg3', 'border', 'neon2', 'neon3', 'yellow', 'text', 'text_dim', 'hero_glow_color']) await page.fill(k(key), WORM[key]);
  await tab(page, 'fonts');
  await page.selectOption(k('font_heading'), 'Philosopher');
  await tab(page, 'hero');
  await page.click(k('add-layer'));
  await page.setInputFiles(k('new-layer.upload'), { name: 'worm.svg', mimeType: 'image/svg+xml', buffer: Buffer.from(WORM.assets.worm.svg) });
  await page.waitForSelector('#theme-editor [data-layer="0"]');
  await page.click(k('hero.emblem.place=around_title'));
  await num(page, 'hero.emblem.size', 420);
  await num(page, 'hero.emblem.size_phone', 300);
  await page.check(k('hero.emblem.glow'));
  await page.fill(k('hero.emblem.glow.color'), '#e8b84a');
  await num(page, 'hero.emblem.glow.size', 1.3);
  await num(page, 'hero.emblem.glow.strength', 0.5);
  await page.selectOption(k('hero.emblem.glow.animate'), 'pulse');
  await num(page, 'hero.emblem.glow.animate.seconds', 9);
  await page.selectOption(k('hero.emblem.layers.0.animate.0'), 'rotate');
  await num(page, 'hero.emblem.layers.0.animate.0.seconds', 120);
  await page.selectOption(k('hero.emblem.layers.0.animate.0.direction'), 'reverse');
  await num(page, 'hero.min_height', 525);
  await page.selectOption(k('hero_graphic'), 'circle');
  await saved(page);
  await saved(page);
  const built = draft(), accent = accentOfDraft();
  await fine(page, 'building');
  // the preview shows it
  await page.waitForFunction(() => { const d = document.getElementById('theme-frame').contentDocument; return d && d.querySelector('.hero-emblem img, .hero-emblem [style]') && d.querySelector('.nd-preview-bar'); });
  await page.waitForTimeout(600);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.locator('.theme-work').evaluate((e) => e.scrollIntoView());
  await T.shot(page, 'th25-worm-1280');
  // the same theme as the sample file, imported
  const r = await page.request.post(gw.base + '/worlds/1/theme/draft/import', { multipart: { file: { name: 'w.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(WORM)) } }, maxRedirects: 0 });
  assert.ok([200, 303].includes(r.status()));
  const imported = draft();
  // the asset's row may differ (a discarded draft frees it), its file does not
  for (const d of [built, imported]) delete d.assets.worm.id;
  assert.deepEqual(sorted(built), sorted(imported));
  assert.equal(accent, accentOfDraft());
  // and Apply makes the built one live
  await page.reload();
  await page.waitForSelector('#theme-editor[data-ready]');
  await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-primary')]);
  assert.match(T.sql(gw, 'SELECT theme_json FROM worlds WHERE id = 1')[0].theme_json, /around_title/);
  await page.request.post(gw.base + '/worlds/1/theme/clear', { maxRedirects: 0 });
  await page.context().close();
});

test('the keyboard alone: tabs, choices, numbers, undo, and the focus stays', { skip: pre.skip }, async () => {
  const page = await open();
  await page.focus(k('tab.start'));
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.getAttribute(k('tab.hero'), 'aria-selected'), 'true');
  const press = async (name, key) => { await page.focus(k(name)); await page.keyboard.press(key); };
  const focused = () => page.evaluate(() => document.activeElement.dataset.k);
  await press('add-layer', 'Enter');
  await press('new-layer=builtin:moon', 'Enter');
  await press('hero.emblem.place=left', 'Space');
  assert.equal(await focused(), 'hero.emblem.place=left', 'the focus stays on the choice');
  await page.focus(k('hero.emblem.size'));
  await page.keyboard.press('Control+A');
  await page.keyboard.type('300');
  await page.keyboard.press('Tab');
  await page.focus(k('hero.emblem.size.range'));
  await page.keyboard.press('ArrowRight');
  await saved(page);
  assert.equal(draft().hero.emblem.size, 301);
  assert.equal(draft().hero.emblem.place, 'left');
  await page.focus(k('tab.hero'));
  await page.keyboard.press('Control+z');
  await page.keyboard.press('Control+z');
  await saved(page);
  assert.equal(draft().hero.emblem.size, 240);
  await press('redo', 'Enter');
  await saved(page);
  assert.equal(draft().hero.emblem.size, 300);
  await fine(page, 'keyboard');
  await page.context().close();
});

test('360 px: one column, the preview above the controls and in view, nothing sideways, targets 44 px', { skip: pre.skip }, async () => {
  const page = await open({ w: 360, h: 740 });
  await tab(page, 'hero');
  await page.click(k('add-layer'));
  await page.click(k('new-layer=builtin:thorn_ring'));
  await page.click(k('hero.title.style=engraved'));
  await tab(page, 'background');
  await page.click(k('add-bg-page.pattern'));
  await page.click(k('add-bg-hero.gradient'));
  await tab(page, 'moods');
  await page.fill(k('mood-name'), 'Blood Moon');
  await page.click(k('mood-add'));
  await saved(page);
  assert.equal(draft().moods['blood-moon'].label, 'Blood Moon');
  for (const name of ['start', 'hero', 'background', 'atmosphere', 'shape', 'fonts', 'moods', 'json']) {
    await tab(page, name);
    // every section, with what can be opened in it
    for (const d of await page.locator('#theme-editor details summary').all()) await d.click();
    await fine(page, name);
    const small = await page.evaluate(() => [...document.querySelectorAll('#theme-editor button, #theme-editor select, #theme-editor input:not([type=checkbox]):not([type=file])')]
      .filter((e) => { const r = e.getBoundingClientRect(); return r.height > 0 && r.height < 43.5; }).map((e) => e.dataset.k));
    assert.deepEqual(small, [], name);
    // the preview stays in view over the controls
    await page.locator('#te-panel').evaluate((e) => window.scrollTo(0, window.scrollY + e.getBoundingClientRect().top - 420));
    const box = await page.locator('.theme-stage').boundingBox();
    assert.ok(box.y >= 0 && box.y + box.height <= 740 * 0.55 && box.height > 150, name + ' ' + JSON.stringify(box));
    await T.shot(page, `th25-${name}-360`);
  }
  await page.uncheck(k('pin'));
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
  assert.ok((await page.locator('.theme-stage').boundingBox()).y < 0, 'unpinned, the preview scrolls away');
  await page.context().close();
});

test('one colour, a picture, the JSON tab, unknown settings, a file taken out and brought back', { skip: pre.skip }, async () => {
  const page = await open();
  // a picture of the world, mostly red
  const png = await page.evaluate(() => { const c = document.createElement('canvas'); c.width = 60; c.height = 40; const g = c.getContext('2d'); g.fillStyle = '#c43a2e'; g.fillRect(0, 0, 60, 40); g.fillStyle = '#e6b84a'; g.fillRect(0, 0, 20, 40); return c.toDataURL('image/png').split(',')[1]; });
  const up = await page.request.post(gw.base + '/api/upload-image', { multipart: { file: { name: 'red.png', mimeType: 'image/png', buffer: Buffer.from(png, 'base64') } } });
  assert.ok(up.ok(), await up.text());
  const url = (await up.json()).url;
  T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, image_url, created_at, updated_at) VALUES (910, 1, 'character', 'P', '', '', '', 1, ?, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", [url]);
  await page.reload();
  await page.waitForSelector('#theme-editor[data-ready]');
  await page.fill(k('seed'), '#2080c0');
  await page.click(k('seed-make'));
  await saved(page);
  const cold = draft();
  assert.match(cold.bg, /^#[0-9a-f]{6}$/);
  assert.ok(cold.text && cold.bg3);
  await page.click(k('seed-picture'));
  await page.click(k('seed-pic0'));
  await page.click(k('seed-of0'));
  await saved(page);
  assert.notEqual(draft().bg, cold.bg, 'the picture gave other colours');
  // the JSON tab is the same file, and a setting the editor does not show stays
  await tab(page, 'json');
  const doc = JSON.parse(await page.inputValue('#te-json'));
  assert.equal(doc.bg, draft().bg);
  doc.surfaces = { gm: { emblem: false } };
  doc.wobble = 1;
  await page.fill('#te-json', JSON.stringify(doc));
  await saved(page);
  assert.match(await page.locator('.te-problems').innerText(), /^$/);
  assert.match(await page.locator('#theme-draft').innerText(), /wobble/);
  await page.fill('#te-json', '{ not json');
  await page.waitForSelector('#theme-editor .te-error[role=alert]:not([hidden])');
  await page.fill('#te-json', JSON.stringify(doc));
  // a drawing from the gallery, copied into the theme; removed; undone
  await tab(page, 'hero');
  await page.click(k('add-layer'));
  await page.click(k('new-layer.gallery'));
  await page.click(k('new-layer.pic0'));
  await page.waitForSelector('#theme-editor [data-layer="0"]');
  await saved(page);
  const kept = draft().assets;
  assert.equal(Object.keys(kept).length, 1);
  assert.match(Object.values(kept)[0].url, /^\/uploads\/themes\/1\//);
  await page.click(k('hero.emblem.layers.0.remove'));
  await saved(page);
  assert.equal(draft().assets, undefined);
  await page.click(k('undo'));
  await saved(page);
  assert.deepEqual(draft().assets, kept);
  const file = await page.request.get(gw.base + Object.values(kept)[0].url);
  assert.equal(file.status(), 200);
  await tab(page, 'json');
  const after = JSON.parse(await page.inputValue('#te-json'));
  assert.equal(after.wobble, 1);
  assert.deepEqual(after.surfaces, { gm: { emblem: false } });
  await fine(page, 'files');
  await page.context().close();
});

test('Russian: the theme page and every part of the editor', { skip: pre.skip }, async () => {
  const page = await open({ w: 390, h: 800 }, false);
  await page.context().addCookies([{ name: 'nd_lang', value: 'ru', url: gw.base }]);
  await page.reload();
  await page.waitForSelector('#theme-editor[data-ready]');
  await page.waitForFunction(() => document.querySelector('#theme-editor h2').textContent === 'Редактор');
  const left = new Set();
  for (const name of ['start', 'hero', 'background', 'atmosphere', 'shape', 'fonts', 'moods', 'json']) {
    await tab(page, name);
    for (const d of await page.locator('#theme-editor details summary').all()) await d.click();
    if (name === 'hero' && await page.locator(k('add-layer')).count()) await page.click(k('add-layer'));
    await page.waitForTimeout(100);
    for (const s of await page.evaluate(() => {
      const skip = '[data-i18n-skip], textarea, code, script, style, template, iframe';
      const out = [];
      for (const root of document.querySelectorAll('.theme-page')) {
        for (const e of root.querySelectorAll('*')) {
          if (e.closest(skip) || !e.getClientRects().length && e.tagName !== 'OPTION') continue;
          const texts = [...e.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).concat(['title', 'aria-label', 'placeholder'].map((a) => e.getAttribute(a) || ''));
          for (const t of texts) if (/[A-Za-z]{3}/.test(t.replace(/\b(JSON|ndtheme|json|font_display|hero_graphic|hero\.emblem|SVG|woff2?|ttf|otf|World|Worm|Gothic Moonlight)\b/g, ''))) out.push(t.trim());
        }
      }
      return out;
    })) left.add(s);
  }
  await tab(page, 'hero');
  await T.shot(page, 'th25-ru-390');
  assert.deepEqual([...left], []);
  await fine(page, 'russian');
  await page.context().addCookies([{ name: 'nd_lang', value: 'en', url: gw.base }]);
  await page.context().close();
});

test('a refused save keeps Apply from publishing the older draft; a look applied meanwhile is noticed', { skip: pre.skip }, async () => {
  const page = await open();
  const live = () => T.sql(gw, 'SELECT theme_json FROM worlds WHERE id = 1')[0].theme_json || '';
  // someone else applies a look after this editor loaded and before its first save
  T.sql(gw, "UPDATE worlds SET theme_json = '{\"bg\": \"#222222\"}' WHERE id = 1");
  await tab(page, 'start');
  await page.fill(k('accent'), '#123456');
  await saved(page);
  assert.equal(await page.locator('#theme-draft .td-stale').isVisible(), true);

  const before = live();
  await page.route('**/theme/draft/save', (r) => r.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ ok: false, detail: 'Refused for the test.', notes: [] }) }));
  await page.fill(k('accent'), '#654321');
  await page.waitForFunction(() => document.querySelector('.te-status').textContent === 'Refused for the test.');
  await page.click('#theme-draft .btn-primary');
  await page.waitForTimeout(800);
  assert.equal(live(), before, 'Apply did not publish the older draft');
  assert.match(page.url(), /\/worlds\/1\/theme$/);
  assert.equal(await page.evaluate(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; }), true, 'still unsaved');
  // Discard replaces the refused change, so it goes through
  await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-cancel')]);
  assert.equal(T.sql(gw, 'SELECT COUNT(*) AS n FROM world_theme_drafts WHERE world_id = 1')[0].n, 0);
  await page.request.post(gw.base + '/worlds/1/theme/clear', { maxRedirects: 0 });
  await page.context().close();
});
