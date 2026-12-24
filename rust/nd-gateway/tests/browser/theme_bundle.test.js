// TH-09 in a real browser: the theme page offers the bundle and the copy from another world at phone and desktop widths; a bundle chosen in the file field
// becomes a draft; the Export card has the box for the look; the archive import dialog offers the look of an archive. Temp database only.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const T = require('./theme_common.js');
const { zipStore } = require('./zip.js');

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

const SVG = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><circle cx='50' cy='50' r='44' fill='none' stroke='#e8b84a' stroke-width='6'/></svg>";
const THEME = { v: 2, name: 'Carried', accent: '#e8b84a', bg: '#141018', text: '#f0ecff', hero: { emblem: { layers: [{ asset: 'ring' }] } }, assets: { ring: { type: 'svg', svg: SVG } } };

async function clean(page, label) {
  const o = await T.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, label + ': sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(page.__problems, [], label + ': console errors');
  assert.deepEqual(T.outside(page, gw), [], label + ': a request left the server');
}

for (const look of [T.LOOKS[0], T.LOOKS[2]]) {
  test('bundle, copy, export box and archive offer: ' + look.name, { skip: pre.skip }, async () => {
    T.sql(gw, "INSERT OR IGNORE INTO worlds (id, name, slug) VALUES (2, 'Second world', 'second')");
    const page = await T.openLook(browser, gw, look);
    await T.importTheme(page, gw, THEME);
    T.sql(gw, 'DELETE FROM world_theme_drafts');
    T.sql(gw, "UPDATE worlds SET theme_json = (SELECT theme_json FROM worlds WHERE id = 1), accent = '#e8b84a' WHERE id = 2");

    await page.goto('/worlds/1/theme');
    const [download] = await Promise.all([page.waitForEvent('download'), page.click('a[href$="/theme/export.ndtheme"]')]);
    assert.match(download.suggestedFilename(), /\.ndtheme$/);
    const bundle = require('node:fs').readFileSync(await download.path());
    await page.locator('#theme-copy-from').scrollIntoViewIfNeeded();
    for (const sel of ['#theme-copy-from', '.theme-copy button']) assert.ok((await page.locator(sel).boundingBox()).height >= 40, sel);
    await clean(page, 'theme page');
    await T.shot(page, 'th09-theme-page-' + look.name);
    await page.selectOption('#theme-copy-from', '2');
    await Promise.all([page.waitForNavigation(), page.click('.theme-copy button')]);
    assert.equal(T.sql(gw, 'SELECT COUNT(*) AS n FROM world_theme_drafts WHERE world_id = 1')[0].n, 1, 'the copy is a draft');
    await T.shot(page, 'th09-copied-draft-' + look.name);

    T.sql(gw, 'DELETE FROM world_theme_drafts');
    await page.goto('/worlds/1/theme');
    await page.setInputFiles('.theme-import input[type=file]', { name: 'look.ndtheme', mimeType: 'application/zip', buffer: bundle });
    await Promise.all([page.waitForNavigation(), page.click('.theme-import button[type=submit]')]);
    assert.match(T.sql(gw, 'SELECT theme_json FROM world_theme_drafts WHERE world_id = 1')[0].theme_json, /Carried/);
    await clean(page, 'after the bundle import');

    // the export page estimates at once: give it something to export. Its other cards ask for backups and Studio jobs, which this test server has none of
    T.sql(gw, "INSERT INTO entities (world_id, kind, name, summary, body, folder, tags, visible_to_players, created_at, updated_at) SELECT 1, 'note', 'A note', '', 'x', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00' WHERE NOT EXISTS (SELECT 1 FROM entities WHERE name = 'A note')");
    await page.goto('/export');
    const box = page.locator('input[name="inc_theme"]');
    assert.equal(await box.isChecked(), false);
    await box.scrollIntoViewIfNeeded();
    page.__problems.length = 0;
    await clean(page, 'export hub');
    await T.shot(page, 'th09-export-hub-' + look.name);

    T.sql(gw, 'DELETE FROM world_theme_drafts');
    T.sql(gw, "UPDATE archive_imports SET status = 'discarded' WHERE status NOT IN ('applied', 'undone')");
    await page.goto('/kind/character');
    await page.click('#nd-ai-open');
    await page.locator('#nd-ai-dialog input[type=file]').setInputFiles({ name: 'world.zip', mimeType: 'application/zip', buffer: zipStore({ 'theme.ndtheme': bundle, 'note.md': '# Note\nText.' }) });
    await page.waitForSelector('#nd-ai-themego');
    await page.locator('#nd-ai-theme').scrollIntoViewIfNeeded();
    await T.shot(page, 'th09-archive-offer-' + look.name);
    await page.click('#nd-ai-themego');
    await page.waitForSelector('#nd-ai-themesaid a');
    assert.equal(await page.getAttribute('#nd-ai-themesaid a', 'href'), '/worlds/1/theme');
    await T.shot(page, 'th09-archive-taken-' + look.name);
    assert.equal(T.sql(gw, 'SELECT COUNT(*) AS n FROM world_theme_drafts WHERE world_id = 1')[0].n, 1);
    await clean(page, 'archive dialog');
    await page.context().close();
  });
}
