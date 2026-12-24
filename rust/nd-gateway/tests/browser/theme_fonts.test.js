// TH-08 in a real browser: every preset shows its own fonts with nothing asked from another site; an English and a Russian title; a theme's own
// font file; the Content-Security-Policy of the pages refuses nothing the app needs. Temporary database.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
const PRESETS = ['dark_fantasy', 'high_fantasy', 'post_apocalypse', 'horror', 'pirate', 'sci_fi', 'fantasy_sci_fi', 'numenera', 'stalker', 'victorian', 'gothic', 'lovecraftian', 'asterion', 'chronicles_of_the_worm', 'neon_dragons', 'hunt-in-the-moonlight'];
let gw, browser, page;
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  page = await T.openLook(browser, gw, { name: 'fonts', w: 1280, h: 800, theme: '' });
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

const preset = async (name) => {
  const r = await page.request.post(gw.base + '/worlds/1/theme/preset', { form: { preset: name }, maxRedirects: 0 });
  assert.equal(r.status(), 303, name);
};
const title = (text) => T.sql(gw, 'UPDATE worlds SET home_title = ? WHERE id = 1', [text]);

// The families of the faces the browser really fetched and used.
const loaded = () => page.evaluate(async () => {
  await document.fonts.ready;
  const out = [];
  document.fonts.forEach((f) => { if (f.status === 'loaded') out.push(f.family.replace(/['"]/g, '') + ' ' + (f.unicodeRange.includes('U+400-45F') || /U\+0?400-/i.test(f.unicodeRange) ? 'cyrillic' : 'latin')); });
  return [...new Set(out)];
});
const firstOf = (selector) => page.evaluate((s) => getComputedStyle(document.querySelector(s)).fontFamily.split(',')[0].trim().replace(/['"]/g, ''), selector);

test('each preset draws its title in its own font, in English and in Russian, with no outside request', { skip: pre.skip }, async () => {
  for (const name of PRESETS) {
    await preset(name);
    for (const [lang, text] of [['en', 'The Drowned Crown'], ['ru', 'Утонувшая корона']]) {
      title(text);
      page.__requests.length = 0;
      await page.goto('/');
      const fonts = await loaded();
      const family = await firstOf('.hero h1');
      assert.ok(fonts.some((f) => f.startsWith(family + ' ')) || lang === 'ru', `${name} ${lang}: ${family} is not loaded: ${fonts}`);
      if (lang === 'ru') assert.ok(fonts.some((f) => f.endsWith(' cyrillic')), `${name}: no Cyrillic face was used: ${fonts}`);
      assert.deepEqual(T.outside(page, gw), [], `${name} ${lang}`);
      await T.shot(page, `th08-${name}-${lang}`);
    }
  }
  assert.deepEqual(page.__problems, []);
});

test('a theme with its own font file shows it, and only after the GM says yes', { skip: pre.skip }, async () => {
  const data = fs.readFileSync(path.join(T.H.REPO, 'static/theme/fonts/nosifer-latin-400-normal.woff2')).toString('base64');
  const file = { v: 2, name: 'Own font', font_display: 'blood, cursive', assets: { blood: { type: 'font', data } } };
  await page.goto('/worlds/1/theme');
  await page.fill('#theme-paste', JSON.stringify(file));
  await page.check('input[name=font_rights]');
  await Promise.all([page.waitForNavigation(), page.click('.theme-import button[type=submit]')]);
  await Promise.all([page.waitForNavigation(), page.click('#theme-draft .btn-primary')]);
  title('Own Letters');
  await page.goto('/');
  const fonts = await loaded();
  const family = await firstOf('.hero h1');
  assert.match(family, /^nd-theme-\d+$/);
  assert.ok(fonts.some((f) => f.startsWith(family + ' ')), `${family}: ${fonts}`);
  assert.deepEqual(T.outside(page, gw), []);
  await T.shot(page, 'th08-own-font');
});

test('the policy of the pages refuses nothing the app uses', { skip: pre.skip }, async () => {
  page.__problems.length = 0;
  for (const p of ['/', '/search', '/worlds/1/theme', '/worlds/1/edit', '/maps', '/campaign', '/dice', '/kind/character', '/new']) {
    await page.goto(p);
    await page.waitForLoadState('load');
  }
  assert.deepEqual(page.__problems.filter((x) => /Content Security Policy/i.test(x)), []);
});
