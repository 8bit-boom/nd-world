// LM-15: the two audit buttons. The full one says how many pieces and how long before it starts, and starts nothing when the GM says no.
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

for (const look of [W.LOOKS[0], W.LOOKS[2]]) {
  test('full audit: the estimate is asked first, then it runs, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.setFallback('{"findings":[]}');
    const d = gw.db();
    try {
      d.prepare("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'location', ?, 'A quay.', 'The quay floods every spring.', 0, '2026-12-03 10:00:00', '2026-12-03 10:00:00')").run('Quay ' + look.name);
    } finally { d.close(); }
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Audit ' + look.name);
    await W.openWorkbench(page, pid);
    const button = page.locator('button', { hasText: 'Full audit' });
    // the Audit panel is behind "More", and its scripts load when it is first opened
    await W.openPanel(page, 'audit');
    await button.waitFor();
    await page.waitForFunction(() => typeof runProjectFullAudit === 'function');
    let asked = '';
    page.once('dialog', (dlg) => { asked = dlg.message(); dlg.dismiss(); });
    await button.click();
    await page.waitForFunction(() => !/Measuring the world/.test(document.getElementById('project-audit-list').textContent));
    assert.match(asked, /reads \d+ piece\(s\): about \d+ requests, roughly [\d.]+ minutes/);
    assert.equal(studio.requests.length, 0, 'nothing is read when the GM says no');
    page.once('dialog', (dlg) => dlg.accept());
    await button.click();
    await page.waitForFunction(() => /Full audit done: \d+ finding/.test(document.getElementById('project-audit-list').textContent), null, { timeout: 20000 });
    assert.ok(studio.requests.length >= 1);
    assert.equal(await button.count(), 1);
    assert.deepEqual(page.__problems, []);
  });
}
