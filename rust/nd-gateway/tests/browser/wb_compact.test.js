// WB-46: long chats in a real browser (390 and 1280 px, light and dark): the newest page first with "Load earlier", stars, Compact now with an editable
// summary and the originals under a fold, Undo last compaction, and the Auto-compact settings.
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
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

function seed(pid, n) {
  const msgs = [];
  for (let i = 0; i < n; i++) msgs.push({ role: i % 2 === 0 ? 'user' : 'assistant', content: 'Message number ' + i + '. The council of Lattis debated the harbour tax at length.' });
  const d = gw.db();
  const info = d.prepare("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, ?, 'Long chat', ?, 1, 1)").run(pid, JSON.stringify(msgs));
  d.close();
  return Number(info.lastInsertRowid);
}

for (const look of W.LOOKS) {
  test('a long chat opens on its newest page, compacts on request, can be edited and undone, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'TRANSCRIPT', reply: 'The council settled the harbour tax; the GM wants a heist next.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Compact ' + look.name);
    const cid = seed(pid, 100);
    await page.goto('/workbench?project=' + pid + '#chat');
    await page.waitForSelector('#wb-chat-input');
    await page.locator('#wb-chat-list').selectOption(String(cid));
    await page.locator('.wb-msg').first().waitFor();
    assert.equal(await page.locator('.wb-msg').count(), 60, 'the newest 60 messages first');
    const earlier = page.locator('#wb-load-earlier');
    assert.match(await earlier.textContent(), /Load earlier messages \(40 more\)/);
    await W.shot(page, 'wb46-paged-' + look.name);
    await earlier.click();
    await page.waitForFunction(() => document.querySelectorAll('.wb-msg').length === 100);
    assert.equal(await page.locator('#wb-load-earlier').count(), 0, 'nothing earlier any more');
    // a star keeps a message word for word
    await page.locator('.wb-msg', { hasText: 'Message number 3.' }).locator('.wb-star').first().click();
    await page.locator('.wb-msg', { hasText: 'Message number 3.' }).locator('.wb-star[aria-pressed=true]').waitFor();
    // Compact now
    await page.click('#wb-chat-compact');
    const summary = page.locator('.wb-msg-summary');
    await summary.waitFor({ timeout: 20000 });
    assert.match(await summary.locator('.wb-summary-title').textContent(), /Chat summary so far · 91 earlier messages/);
    assert.match(await summary.locator('.wb-summary-text').textContent(), /harbour tax; the GM wants a heist/);
    assert.ok(await page.locator('.wb-msg', { hasText: 'Message number 3.' }).count(), 'the starred message stayed');
    await W.shot(page, 'wb46-summary-' + look.name);
    // the originals are under a fold
    await summary.locator('.wb-summary-fold summary').click();
    await summary.locator('.wb-archived').first().waitFor();
    assert.match(await summary.locator('.wb-archived').first().textContent(), /Message number 0\./);
    await W.shot(page, 'wb46-fold-' + look.name);
    // edit the summary
    await summary.locator('button', { hasText: 'Edit summary' }).click();
    await summary.locator('textarea').fill('Edited: the tax is two silver.');
    await summary.locator('button', { hasText: 'Save summary' }).click();
    await page.locator('.wb-summary-text', { hasText: 'Edited: the tax is two silver.' }).waitFor();
    assert.match(await page.locator('.wb-summary-note').textContent(), /Edited by you/);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    // Undo last compaction
    await page.click('#wb-chat-undo-compact');
    await page.waitForFunction(() => !document.querySelector('.wb-msg-summary'));
    assert.ok(await page.locator('.wb-msg', { hasText: 'Message number 50.' }).count(), 'the originals are back');
    assert.equal(await page.locator('#wb-chat-undo-compact').isDisabled(), true, 'nothing left to undo');
    assert.deepEqual(page.__problems, []);
  });
}

for (const look of [W.LOOKS[0], W.LOOKS[3]]) {
  test('the Auto-compact settings are saved from the panel, per project, and shown again, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Compact settings ' + look.name);
    await W.openWorkbench(page, pid);
    await page.locator('summary', { hasText: 'Sampling' }).first().click();
    // the project's settings arrive after the page: a change made before them would be overwritten
    await page.waitForFunction(() => document.getElementById('wb-s-sum').textContent !== '');
    const box = page.locator('#wb-auto-compact');
    await box.waitFor();
    assert.equal(await box.isChecked(), true, 'on by default');
    assert.equal((await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json()).settings.auto_compact, true);
    await box.uncheck();
    await page.fill('#wb-compact-at', '70');
    await page.fill('#wb-compact-keep', '12');
    await page.click('#wb-ask-save');
    await page.locator('#wb-ask-msg', { hasText: 'Saved for this project' }).waitFor();
    await W.shot(page, 'wb46-settings-' + look.name);
    const s = (await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json()).settings;
    assert.deepEqual([s.auto_compact, s.compact_at, s.compact_keep], [false, 70, 12]);
    await W.openWorkbench(page, pid);
    await page.evaluate(() => { document.getElementById('wb-sampling').open = true; });
    await page.waitForFunction(() => document.getElementById('wb-compact-at').value === '70');
    assert.equal(await page.locator('#wb-auto-compact').isChecked(), false);
    // a value out of range is refused on the page, and by the server
    await page.fill('#wb-compact-at', '5');
    await page.click('#wb-ask-save');
    await page.locator('#wb-ask-msg', { hasText: 'Compact at is 40 to 100' }).waitFor();
    const bad = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/wb-settings', { data: { compact_at: 5 } });
    assert.equal(bad.status(), 422);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
  });
}
