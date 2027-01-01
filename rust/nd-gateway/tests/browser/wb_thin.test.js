// "Fill thin entries" in the Entities tab, in a real browser against a fake model: list, tick, start, progress, and the draft in Drafts & Changes.
const test = require('node:test');
const assert = require('node:assert');
const W = require('./wb_harness.js');

const pre = W.prerequisites();

test('thin entries are ticked and filled into drafts', { skip: pre.skip, timeout: 300000 }, async () => {
  const studio = await W.startChatStudio([{ match: 'ENTRY TO FILL: Thin Tessa', reply: { summary: 'Thin Tessa keeps the ferry.', tags: ['harbour'] }, repeat: true }]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  try {
    const d = gw.db();
    try {
      d.prepare("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'character', 'Thin Tessa', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')").run();
    } finally { d.close(); }
    for (const look of W.LOOKS) {
      const page = await W.openLook(browser, gw, look);
      const pid = await W.makeProject(page, gw.base, 'Thin ' + look.name);
      await W.openWorkbench(page, pid);
      await page.locator('#project-workbench-tabs [data-wb-panel="entities"]').click();
      await page.locator('#wb-thin > summary').click();
      const row = page.locator('.wb-thin-row', { hasText: 'Thin Tessa' });
      await row.waitFor({ timeout: 60000 });
      assert.match(await row.innerText(), /no summary/);
      await row.locator('input[type=checkbox]').check();
      assert.match(await page.locator('#wb-thin-start').innerText(), /\(1\)/);
      const o = await W.overflow(page);
      assert.deepStrictEqual(o.wide, [], look.name + ': nothing is wider than the page');
      await page.locator('#wb-thin-start').click();
      await page.locator('#wb-thin-progress', { hasText: '1 of 1 filled · finished' }).waitFor({ timeout: 90000 });
      assert.match(await page.locator('#wb-thin-items').innerText(), /Thin Tessa — draft made/);
      await row.locator('.wb-sub', { hasText: 'a draft is waiting' }).waitFor({ timeout: 60000 });
      await W.shot(page, 'thin-' + look.name);
      await page.locator('#project-workbench-tabs [data-wb-panel="changes"]').click();
      await page.locator('text=Filled by AI').first().waitFor({ state: 'attached', timeout: 60000 });
      assert.deepStrictEqual(page.__problems, [], look.name);
      await page.context().close();
    }
    const d2 = gw.db();
    try {
      assert.strictEqual(d2.prepare("SELECT COALESCE(summary,'') AS s FROM entities WHERE name='Thin Tessa'").get().s, '', 'nothing was applied');
      assert.ok(d2.prepare("SELECT COUNT(*) AS n FROM ai_project_changes WHERE action='update' AND status='draft'").get().n >= 1);
    } finally { d2.close(); }
  } finally {
    await browser.close();
    await gw.stop();
    await studio.stop();
  }
});
