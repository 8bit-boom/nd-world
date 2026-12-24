// TH-18 in a real browser: the answers of `fixtures/theme_ai/` pasted into the box of the theme page give a themed home page; hostile drawings cause
// no request and nothing runs; a turning ring with the largest blur the limits allow is watched for its frame rate. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
const DIR = path.join(__dirname, '..', 'fixtures', 'theme_ai');
let gw, browser, page;
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  page = await T.openLook(browser, gw, { name: 'ai', w: 1280, h: 800, theme: '' });
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

async function paste(text) {
  await page.goto('/worlds/1/theme');
  await page.fill('#theme-paste', text);
  await Promise.all([page.waitForNavigation(), page.click('.theme-import button[type=submit]')]);
  // the theme page makes a draft (TH-12); Apply makes it live
  if (await page.locator('#theme-draft .btn-primary').count()) await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-primary')]);
}

test('the pasted answers give themed pages with their drawings', { skip: pre.skip }, async () => {
  for (const name of ['03_class_styles', '04_filter_glow', '05_use_and_symbol', '08_camel_case', '09_animation_inside']) {
    await paste(fs.readFileSync(path.join(DIR, name + '.txt'), 'utf8'));
    assert.ok(page.url().includes('/worlds/1/theme'), name + ': ' + page.url());
    await page.goto('/');
    await page.waitForTimeout(400);
    assert.ok(await page.locator('.hero img, .hero .emblem-layer, .hero [class*=emblem]').count(), name + ': an emblem is on the page');
    await T.shot(page, 'th18-' + name);
  }
  assert.deepEqual(T.outside(page, gw).filter((u) => !u.startsWith('https://fonts.')), []);
});

test('a cut-off answer is refused with a clear reason', { skip: pre.skip }, async () => {
  await paste(fs.readFileSync(path.join(DIR, '10_cut_off.txt'), 'utf8'));
  assert.match(await page.locator('body').innerText(), /cut off/);
});

test('hostile drawings cause no request and run nothing', { skip: pre.skip }, async () => {
  const svg = (inner) => `<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'>${inner}</svg>`;
  const hostile = [
    "<style>@import url(http://evil.test/a.css);</style>", "<style>.a{fill:url(http://evil.test/a)}</style><rect class='a'/>",
    "<style>.a{fill:\\75rl(http://evil.test/b)}</style><rect class='a'/>", "<filter id='f'><feImage href='http://evil.test/c.png'/></filter><rect filter='url(#f)'/>",
    "<use href='http://evil.test/d.svg#a'/>", "<rect style='filter:url(http://evil.test/e.svg#f)'/>", "<image href='http://evil.test/f.png'/>",
    "<script>fetch('http://evil.test/g')</script>", "<rect onload=\"fetch('http://evil.test/h')\"/>", "<rect filter='url(http://evil.test/i#f)'/>",
  ];
  page.__requests.length = 0;
  let dialogs = 0;
  page.on('dialog', (d) => { dialogs++; d.dismiss(); });
  for (const inner of hostile) {
    await paste(JSON.stringify({ name: 'bad', hero: { emblem: { layers: [{ asset: 'a' }] } }, assets: { a: { type: 'svg', svg: svg(inner) } } }));
    await page.goto('/');
    await page.waitForTimeout(150);
  }
  assert.deepEqual(page.__requests.filter((u) => u.includes('evil')), []);
  assert.equal(dialogs, 0);
});

test('a turning layer with the largest blur keeps up', { skip: pre.skip }, async () => {
  const svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 400'><filter id='f' x='-50%' y='-50%' width='200%' height='200%'><feGaussianBlur stdDeviation='40'/></filter>"
    + "<circle cx='200' cy='200' r='150' fill='none' stroke='#e8b84a' stroke-width='30' filter='url(#f)'/><circle cx='200' cy='50' r='20' fill='#fff'/></svg>";
  await paste(JSON.stringify({ name: 'Turning', bg: '#101018', hero: { min_height: 600, emblem: { place: 'behind', size: 560, layers: [{ asset: 'a', animate: { name: 'rotate', seconds: 8 } }] } }, assets: { a: { type: 'svg', svg } } }));
  await page.goto('/');
  await page.waitForTimeout(800);
  const fps = await page.evaluate(() => new Promise((done) => {
    let n = 0;
    const start = performance.now();
    const step = () => { n++; if (performance.now() - start < 2000) requestAnimationFrame(step); else done(n / 2); };
    requestAnimationFrame(step);
  }));
  console.log('frames per second with a 40 blur turning (software rendering):', fps);
  await T.shot(page, 'th18-blur-turning');
  assert.ok(fps > 20, 'fps ' + fps);
});
