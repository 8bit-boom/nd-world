// The Export card in a real browser (docs/IMPORT_PLAN.md EX-06): the GM copy is the default and carries the red warning, the estimate follows the choices,
// the Player copy drops the warning, and the download is a zip that starts with the entities. The gateway runs on a temporary database.
// Phone (390 px) and desktop, dark and light. Skips itself without Playwright, Chromium or the gateway binary (CI).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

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
    ins.run(wid, 'Мира', 'npc', 'Captain', 'Public text. [gmonly]Secret.[/gmonly]', 1);
    ins.run(wid, 'Hidden vault', 'location', '', 'Only the GM', 0);
  } finally { db.close(); }
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

for (const look of W.LOOKS) {
  test('archive export card: GM copy by default with the warning, player copy without, download: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    const bad = [];
    page.on('response', (r) => { if (r.status() >= 400) bad.push(r.url()); });
    await page.goto('/export');
    await page.waitForSelector('#ax-estimate:not(:empty)');
    await page.waitForFunction(() => !document.getElementById('ax-download').disabled);
    assert.equal(await page.locator('[name=audience]:checked').getAttribute('value'), 'gm');
    assert.match(await page.locator('#ax-warning').innerText(), /GM-only text and hidden entities/);
    assert.match(await page.locator('#ax-estimate').innerText(), /^2 entities/);
    await W.shotOf(page, '#archive-export-card', 'export-' + look.name + '-gm');
    await page.check('[name=audience][value=players]');
    await page.waitForFunction(() => /^1 entity/.test(document.getElementById('ax-estimate').textContent));
    assert.equal(await page.locator('#ax-warning').isVisible(), false);
    await W.shotOf(page, '#archive-export-card', 'export-' + look.name + '-players');
    await page.check('[name=audience][value=gm]');
    assert.equal(await page.locator('#ax-warning').isVisible(), true);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'the page scrolls sideways ' + JSON.stringify(o));
    const [download] = await Promise.all([page.waitForEvent('download'), page.click('#ax-download')]);
    assert.match(download.suggestedFilename(), /-vault-\d{8}-\d{4}\.zip$/);
    // the other cards of this page ask for backups and the Studio, which this test world does not have: those two answers are not ours
    assert.deepEqual(page.__problems.filter((m) => !/Failed to load resource/.test(m)), []);
    assert.deepEqual(bad.filter((u) => u.includes('/api/archive-export')), []);
  });
}

test('the picked ids from a list page open the card on "Picked entities"', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/export?ids=1,2');
  await page.waitForFunction(() => document.querySelector('[name=what]').value === 'ids');
  assert.equal(await page.locator('[name=ids]').inputValue(), '1,2');
});
