// The Export card, pass 4 (docs/IMPORT_PLAN.md IM-26): a Vault as a Player copy downloaded and unzipped (no GM-only text, a manifest that says players), the
// campaign book as a bare PDF and a Word file (EX-07), and an export made in the background that shows up in "Recent exports" with its download link
// (EX-08). The gateway runs on a temporary database. Phone (390 px) and desktop, dark and light. Skips without Playwright, Chromium or the binary (CI).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const W = require('./wb_harness.js');
const { unzip } = require('./zip.js');

const pre = W.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
  const db = gw.db();
  try {
    const wid = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    const ins = db.prepare("INSERT INTO entities (world_id, name, kind, summary, body, visible_to_players) VALUES (?, ?, ?, ?, ?, ?)");
    ins.run(wid, 'Мира', 'npc', 'Captain', 'Public text. [gmonly]The secret traitor.[/gmonly]', 1);
    ins.run(wid, 'Гавань', 'location', 'Port', 'A busy port.', 1);
    ins.run(wid, 'Hidden vault', 'location', '', 'secret room only the GM knows', 0);
  } finally { db.close(); }
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function ready(page) {
  await page.goto('/export');
  await page.waitForSelector('#ax-estimate:not(:empty)');
  await page.waitForFunction(() => !document.getElementById('ax-download').disabled);
}
async function fileOf(download) { return fs.readFileSync(await download.path()); }
async function clean(page, what) {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(page.__problems.filter((m) => !/Failed to load resource/.test(m)), [], what + ': console errors');
}

for (const look of W.LOOKS) {
  test('export: a player vault has no GM text, the book is one PDF / Word file, a background export is listed: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await ready(page);

    // Vault + Player copy: unzip it here, look for the secrets, read the manifest
    await page.check('[name=audience][value=players]');
    await page.waitForFunction(() => /^2 entities/.test(document.getElementById('ax-estimate').textContent));
    let [download] = await Promise.all([page.waitForEvent('download'), page.click('#ax-download')]);
    const files = unzip(await fileOf(download));
    const names = Object.keys(files);
    assert.ok(names.includes('manifest.json'), names.join(', '));
    const manifest = JSON.parse(files['manifest.json'].toString('utf8'));
    assert.equal(manifest.audience, 'players');
    const everything = Object.values(files).map((b) => b.toString('utf8')).join('\n');
    for (const secret of ['secret', 'traitor', 'Hidden vault', 'gmonly']) assert.ok(!everything.includes(secret), 'the player copy leaks "' + secret + '"');
    assert.ok(everything.includes('Public text.') && everything.includes('Мира'), 'the public text is there');
    await W.shotOf(page, '#archive-export-card', 'export4-' + look.name + '-1-player');

    // the campaign book is one bare file, not a zip
    await page.check('[name=layout][value=book_pdf]');
    await page.waitForFunction(() => !document.getElementById('ax-download').disabled);
    [download] = await Promise.all([page.waitForEvent('download'), page.click('#ax-download')]);
    assert.match(download.suggestedFilename(), /-book_pdf-\d{8}-\d{4}\.pdf$/);
    const pdf = await fileOf(download);
    assert.equal(pdf.slice(0, 4).toString(), '%PDF');
    await page.waitForTimeout(1600);
    await page.check('[name=layout][value=book_docx]');
    await page.waitForFunction(() => !document.getElementById('ax-download').disabled);
    [download] = await Promise.all([page.waitForEvent('download'), page.click('#ax-download')]);
    assert.match(download.suggestedFilename(), /\.docx$/);
    const docx = unzip(await fileOf(download));
    assert.match(docx['word/document.xml'].toString('utf8'), /Heading1/);
    assert.ok(!docx['word/document.xml'].toString('utf8').includes('traitor'), 'no GM text in the player book');
    await W.shotOf(page, '#archive-export-card', 'export4-' + look.name + '-2-book');

    // a background export: no download starts, the list shows it ready with a link that downloads the zip
    await page.check('[name=layout][value=vault]');
    await page.check('[name=audience][value=gm]');
    await page.check('[name=background]');
    await page.waitForFunction(() => !document.getElementById('ax-download').disabled);
    await page.waitForTimeout(1600);
    await page.click('#ax-download');
    await page.waitForFunction(() => /in the background/.test(document.getElementById('ax-estimate').textContent));
    await page.waitForFunction(() => /ready \(/.test((document.getElementById('ax-recent') || {}).innerText || ''), null, { timeout: 15000 });
    const link = page.locator('#ax-recent a', { hasText: 'Download' }).first();
    [download] = await Promise.all([page.waitForEvent('download'), link.click()]);
    assert.ok(Object.keys(unzip(await fileOf(download))).includes('manifest.json'));
    assert.match(await page.locator('#ax-recent').innerText(), /kept for 24 hours/);
    await W.shotOf(page, '#archive-export-card', 'export4-' + look.name + '-3-recent');
    await clean(page, look.name);
    await page.context().close();
  });
}
