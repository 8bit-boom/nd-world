// TH-01 in a real browser: a theme never beats the person's High contrast, a one-key theme stays readable in Light, a pasted background address cannot add a
// second picture, and a hero-everywhere banner stays out of embedded panels. The gateway runs on a temporary database.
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
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const theme = (obj, accent) => T.sql(gw, 'UPDATE worlds SET theme_json = ?, accent = ? WHERE id = 1', [obj ? JSON.stringify(obj) : null, accent || '#00f0ff']);
const bg = (page) => page.evaluate(() => getComputedStyle(document.body).backgroundColor);

test('High contrast beats the theme', { skip: pre.skip }, async () => {
  theme({ name: 'Blue', bg: '#102030', bg2: '#182838', bg3: '#203040', text: '#e8f0ff', text_dim: '#a8b8d0', border: '#304050' }, '#e8b84a');
  const page = await T.openLook(browser, gw, { name: 'contrast', w: 1280, h: 800, theme: 'contrast' });
  await page.goto('/');
  assert.equal(await bg(page), 'rgb(0, 0, 0)');
  assert.equal(await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--neon').trim()), '#4dfcff');
  await T.shot(page, 'th01-contrast-with-theme');
  await page.context().close();
});

for (const look of T.LOOKS) {
  test('a one-key theme is readable for everyone, ' + look.name, { skip: pre.skip }, async () => {
    theme({ name: 'One key', bg: '#102030' }, '#00f0ff');
    const page = await T.openLook(browser, gw, look);
    await page.goto('/');
    const [back, text, dim] = await page.evaluate(() => { const s = getComputedStyle(document.body); const r = getComputedStyle(document.documentElement); return [s.backgroundColor, s.color, r.getPropertyValue('--text-dim').trim()]; });
    assert.equal(back, 'rgb(16, 32, 48)');
    assert.ok(T.ratio(text, back) >= 4.5, 'body text ' + text + ' on ' + back);
    assert.ok(dim, 'dim text is set');
    const o = await T.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    assert.deepEqual(page.__problems, []);
    await T.shot(page, 'th01-onekey-' + look.name);
    await page.context().close();
  });
}

test('a pasted background address cannot add a second picture', { skip: pre.skip }, async () => {
  theme(null);
  T.sql(gw, "UPDATE worlds SET home_background_url = ? WHERE id = 1", ["/uploads/a.png'), url('/injected.png"]);
  const page = await T.openLook(browser, gw, { name: 'bg', w: 1280, h: 800, theme: '' });
  await page.goto('/');
  assert.ok(!page.__requests.some((u) => u.includes('injected')), 'no request for the injected picture: ' + page.__requests.join(' '));
  assert.ok(!page.__requests.some((u) => u.includes('a.png')), 'an unsafe address gives no picture');
  const style = await page.$eval('.hero', (e) => e.getAttribute('style') || '');
  assert.equal(style, '');
  await page.context().close();
  T.sql(gw, "UPDATE worlds SET home_background_url = NULL WHERE id = 1");
});

test('the hero banner of "everywhere" stays out of an embed window', { skip: pre.skip }, async () => {
  T.sql(gw, "UPDATE worlds SET hero_style = 'everywhere' WHERE id = 1");
  const page = await T.openLook(browser, gw, { name: 'embed', w: 800, h: 600, theme: '' });
  await page.goto('/search?q=x');
  assert.ok(await page.$('.hero'), 'the banner shows on a normal page');
  await page.goto('/search?q=x&embed=1');
  assert.equal(await page.$('.hero'), null, 'and not in an embed window');
  await page.context().close();
  T.sql(gw, "UPDATE worlds SET hero_style = 'home' WHERE id = 1");
});

test('entity-kind colours reach the style sheet', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'kinds', w: 1280, h: 800, theme: '' });
  const css = await (await page.request.get(gw.base + '/static/style.css')).text();
  assert.ok(!css.includes('{%'));
  assert.ok(css.includes('.dash-card.kind-location:hover { border-color: var(--kind-location); }'));
  await page.context().close();
});
