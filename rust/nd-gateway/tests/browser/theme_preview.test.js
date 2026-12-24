// TH-12 in a real browser: a theme pasted on the theme page is a draft that the frame shows (and players do not), in each tab, width and look; forms inside the
// frame are switched off and its links stay on the preview; Apply makes it live. At 360 and 1280 px. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
const THEME = { name: 'Green draft', accent: '#66ff99', bg: '#06200f', bg2: '#0a2a16', text: '#e8fff0', v: 2, hero: { emblem: { place: 'above', size: 220, size_phone: 140, layers: [{ builtin: 'ouroboros' }] } } };

before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'character', 'Preview entry', 'Short.', 'Body text.', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const bg = (target) => target.evaluate(() => getComputedStyle(document.body).backgroundColor);
async function frameOf(page, want) {
  await page.waitForFunction((w) => { const d = document.getElementById('theme-frame').contentDocument; return d && d.querySelector('.nd-preview-bar') && d.location.href.includes(w); }, want);
  const f = await (await page.$('#theme-frame')).contentFrame();
  await f.waitForLoadState('load');
  return f;
}

for (const w of [360, 1280]) {
  test('import, preview and apply at ' + w + ' px', { skip: pre.skip }, async () => {
    const page = await T.openLook(browser, gw, { name: 'p', w, h: 800, theme: '' });
    await page.request.post(gw.base + '/worlds/1/theme/clear', { maxRedirects: 0 });
    await page.goto('/worlds/1/theme');
    await page.fill('#theme-paste', JSON.stringify(THEME));
    await Promise.all([page.waitForNavigation(), page.click('.theme-import button[type=submit]')]);
    assert.match(await page.locator('#theme-draft').innerText(), /Green draft[\s\S]*Players do not see it yet[\s\S]*Applies to 1 person/);
    // a phone starts on the phone width, a desktop on the desktop width
    assert.equal(await page.getAttribute('button[data-width=' + (w < 640 ? 'phone' : 'desktop') + ']', 'aria-pressed'), 'true');
    let f = await frameOf(page, 'theme_preview=1');
    assert.equal(await bg(f), 'rgb(6, 32, 15)', 'the frame shows the draft');
    assert.notEqual(await bg(page), 'rgb(6, 32, 15)', 'the theme page keeps the live look');
    let o = await T.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await T.shot(page, `th12-theme-page-${w}`);
    await page.locator('.theme-preview').scrollIntoViewIfNeeded();
    await T.shot(page, `th12-preview-home-${w}`);
    // width
    for (const [name, px] of [['phone', 390], ['desktop', 1280]]) {
      await page.click(`button[data-width=${name}]`);
      assert.equal(await (await frameOf(page, 'theme_preview=1')).evaluate(() => window.innerWidth), px);
      await T.shot(page, `th12-preview-${name}-${w}`);
    }
    // tabs
    for (const [tab, part] of [['/?as=player', 'as=player'], ['/entity/900', '/entity/900'], ['/campaign', '/campaign'], ['/', '/?w=']]) {
      await page.click(`button[data-tab="${tab}"]`);
      f = await frameOf(page, part);
      assert.equal(await bg(f), 'rgb(6, 32, 15)', tab);
      if (tab === '/entity/900') assert.match(await f.locator('h1').last().innerText(), /Preview entry/i);
      await page.locator('.theme-stage').scrollIntoViewIfNeeded();
      await T.shot(page, `th12-tab-${tab.replace(/\W+/g, '') || 'home'}-${w}`);
    }
    // looks: the draft has its own palette, so the person's look shows in the attribute
    for (const look of ['light', 'contrast', 'dark']) {
      await page.click(`button[data-look=${look}]`);
      f = await frameOf(page, 'pv_look=' + look);
      assert.equal(await f.evaluate(() => document.documentElement.dataset.theme), look);
      if (look === 'contrast') assert.notEqual(await bg(f), 'rgb(6, 32, 15)', 'High contrast wins');
      await T.shot(page, `th12-look-${look}-${w}`);
    }
    // forms are switched off and links stay on the preview
    f = await frameOf(page, 'theme_preview=1');
    const posts = [];
    page.on('request', (r) => { if (r.method() !== 'GET') posts.push(r.url()); });
    const before = f.url();
    await f.evaluate(() => { const form = document.querySelector('.search-form'); form.querySelector('input').value = 'x'; form.requestSubmit(); form.submit(); form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
    await page.waitForTimeout(300);
    assert.equal(f.url(), before);
    await f.evaluate(() => document.querySelector('a[href="/kind/character"], a[href^="/kind/character"]').click());
    f = await frameOf(page, '/kind/character');
    assert.match(f.url(), /theme_preview=1/);
    assert.equal(await bg(f), 'rgb(6, 32, 15)');
    assert.deepEqual(posts.filter((u) => !u.includes('/api/')), [], 'no form was sent');
    // nobody else sees it: the live home page of this same person has no draft
    const other = await T.openLook(browser, gw, { name: 'o', w, h: 800, theme: '' });
    await other.goto('/');
    assert.notEqual(await bg(other), 'rgb(6, 32, 15)');
    // Apply
    await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-primary')]);
    assert.equal(await page.locator('#theme-draft').count(), 0);
    await other.goto('/');
    assert.equal(await bg(other), 'rgb(6, 32, 15)');
    assert.deepEqual(T.outside(page, gw), []);
    assert.deepEqual(page.__problems, [], 'console errors');
    await other.context().close();
    await page.context().close();
  });
}

test('Discard forgets the draft and Apply asks when the live theme changed meanwhile', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'd', w: 1280, h: 800, theme: '' });
  await page.goto('/worlds/1/theme');
  await Promise.all([page.waitForNavigation(), page.click('.theme-presets button >> nth=0')]);
  assert.equal(await page.locator('#theme-draft').count(), 1);
  await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-cancel')]);
  assert.equal(await page.locator('#theme-draft').count(), 0);
  await Promise.all([page.waitForNavigation(), page.click('.theme-presets button >> nth=0')]);
  await T.importTheme(page, gw, { name: 'Meanwhile', bg: '#101010' });
  await page.goto('/worlds/1/theme');
  assert.match(await page.locator('#theme-draft').innerText(), /changed after this draft/);
  await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-primary')]);
  assert.match(await page.locator('body').innerText(), /changed meanwhile/);
  await T.shot(page, 'th12-conflict');
  await Promise.all([page.waitForNavigation(), page.click('button:has-text("Apply anyway")')]);
  assert.match(await page.locator('#theme').innerText(), /Current theme/);
  await page.context().close();
});
