// Audit findings on the Audit tab: check now without the model, open the pages a finding names, dismiss and resolve, the schedule's model box.
// Desktop and phone, dark and light. Run as wb_harness.js says.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();

test('findings are listed with their pages, decided by the GM, and the model is not asked', { skip: pre.skip }, async (t) => {
  const studio = await W.startChatStudio([]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  t.after(async () => { await browser.close(); await gw.stop(); await studio.stop(); });
  const d = gw.db();
  try {
    d.exec('PRAGMA foreign_keys=OFF');
    d.exec("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'location', 'Harbour Gate', '', 'See [[The Sunken Archive of the Extremely Long Name That Has No Page]].', 0, '2026-12-20 10:00:00.000000', '2026-12-20 10:00:00.000000')");
    d.exec('INSERT INTO entity_links (source_id, target_id) VALUES (901, 901)');
  } finally { d.close(); }

  let project = 0;
  for (const look of W.LOOKS) {
    const page = await W.openLook(browser, gw, look);
    if (!project) project = await W.makeProject(page, gw.base, 'Audit project');
    await W.openWorkbench(page, project);
    await W.openPanel(page, 'audit');
    await page.click('#wb-find-run');
    await page.waitForFunction(() => /Audit done/.test(document.getElementById('wb-find-msg').textContent));
    const wiki = page.locator('.wb-find-card', { hasText: 'which has no page' });
    await wiki.waitFor();
    assert.equal(await wiki.locator('a[href="/entity/901"]').count(), 1, look.name);
    const over = await W.overflow(page);
    assert.ok(over.scrollWidth <= over.clientWidth + 1 && !over.wide.length, look.name + ' ' + JSON.stringify(over));
    await page.locator('#wb-find-list').scrollIntoViewIfNeeded();
    await W.shot(page, 'findings-' + look.name);

    const before = await page.locator('.wb-find-card').count();
    await wiki.getByRole('button', { name: 'Dismiss' }).click();
    await page.waitForFunction((n) => document.querySelectorAll('.wb-find-card').length === n - 1, before);
    await page.selectOption('#wb-find-status', 'dismissed');
    await page.locator('.wb-find-card').getByRole('button', { name: 'Reopen' }).click();
    await page.waitForFunction(() => !document.querySelector('.wb-find-card'));
    await page.selectOption('#wb-find-status', 'open');
    await page.waitForFunction((n) => document.querySelectorAll('.wb-find-card').length === n, before);
    await page.getByRole('button', { name: /Review audit findings/ }).waitFor();

    // the model box of the schedule shows only for audits
    await page.selectOption('#project-schedule-mode', 'refresh');
    assert.equal(await page.isVisible('#project-schedule-model'), false, look.name);
    await page.selectOption('#project-schedule-mode', 'audit');
    assert.equal(await page.isVisible('#project-schedule-model'), true, look.name);
    assert.equal(await page.isChecked('#project-schedule-model'), false, look.name);
    assert.deepEqual(page.__problems, [], look.name);
    await page.context().close();
  }
  assert.equal(studio.requests.length, 0, 'the model was not asked');
});
