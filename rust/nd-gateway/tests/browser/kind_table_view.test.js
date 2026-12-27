// The card / table switch of a kind's page (/kind/{kind}): on the root too, with and without folders, at desktop and phone width.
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
  const db = gw.db();
  try {
    const world = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    const add = db.prepare("INSERT INTO entities (world_id, kind, name, folder, summary, body, visible_to_players) VALUES (?, ?, ?, ?, ?, ?, 1)");
    for (const [kind, folder] of [['character', null], ['organization', 'Docks'], ['creature', 'Deep/Reef']]) {
      for (const name of ['One', 'Two', 'Three']) add.run(world, kind, name + ' ' + kind, name === 'Three' ? folder : null, 'A short summary.', '## Attributes\nBody: 4\nStrength: 3');
    }
  } finally { db.close(); }
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

for (const look of W.LOOKS) {
  test('card and table switch on a kind page, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    for (const kind of ['character', 'organization', 'creature']) {
      await page.goto('/kind/' + kind);
      assert.equal(await page.isVisible('.view-toggle a[title="Table view"]'), true, kind);
      await page.click('.view-toggle a[title="Table view"]');
      await page.waitForSelector('table.stat-table');
      assert.equal(await page.locator('table.stat-table .row-cb').count(), 3, kind);
      assert.equal(await page.locator('#root-folders').count(), 0);
      // the page itself never scrolls sideways; the table scrolls inside its box
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), true, kind + ': sideways scroll');
      await page.check('table.stat-table .table-select-all-cb');
      assert.equal(await page.textContent('#bulk-count'), '3');
      assert.equal(await page.isEnabled('#bulk-delete-btn'), true);
      await W.shot(page, look.name + '-kind-' + kind + '-table');
      await page.click('.view-toggle a[title="Card view"]');
      await page.waitForSelector('.view-toggle a.active[title="Card view"]');
      assert.equal(await page.locator('table.stat-table').count(), 0);
    }
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
