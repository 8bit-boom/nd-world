// Start at session time: off by default, turned on with the schedule, started once when the project is opened during a confirmed session.
// Desktop and phone. Run as wb_harness.js says.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();

test('the schedule starts once when the project is opened during a session', { skip: pre.skip }, async (t) => {
  const studio = await W.startChatStudio([]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  t.after(async () => { await browser.close(); await gw.stop(); await studio.stop(); });
  const sql = (q) => { const d = gw.db(); try { return d.prepare(q).all(); } finally { d.close(); } };
  let plan = 0;
  for (const look of W.LOOKS) {
    plan += 1;
    const page = await W.openLook(browser, gw, look);
    const project = await W.makeProject(page, gw.base, 'Live ' + look.name);
    await W.openWorkbench(page, project);
    await W.openPanel(page, 'audit');
    await page.waitForFunction(() => document.getElementById('project-schedule-mode'));
    assert.equal(await page.isChecked('#project-schedule-live'), false, look.name);
    assert.equal(await page.isVisible('#wb-live'), false, look.name);
    await page.selectOption('#project-schedule-mode', 'audit');
    await page.check('#project-schedule-live');
    await page.getByRole('button', { name: 'Save schedule' }).click();
    await page.waitForSelector('#wb-live', { state: 'visible' });
    const d = gw.db();
    try {
      d.exec('DELETE FROM session_plan_slots; DELETE FROM session_plans');
      d.exec(`INSERT INTO session_plans (id, world_id, title, notes, location, duration_min, status, confirmed_slot_id, created_at) VALUES (${plan}, 1, 'A session with a rather long title for a narrow phone screen ${plan}', '', '', 120, 'confirmed', ${plan}, datetime('now'))`);
      d.exec(`INSERT INTO session_plan_slots (id, plan_id, world_id, starts_at, created_at) VALUES (${plan}, ${plan}, 1, strftime('%Y-%m-%d %H:%M:%S.000000', 'now', '-5 minutes'), datetime('now'))`);
    } finally { d.close(); }
    await page.reload();
    await page.waitForSelector('.wb-toast', { timeout: 15000 });
    await W.openPanel(page, 'audit');
    await page.waitForFunction(() => /already started/.test(document.getElementById('wb-live-now').textContent));
    await page.locator('#wb-live').scrollIntoViewIfNeeded();
    const over = await W.overflow(page);
    assert.ok(over.scrollWidth <= over.clientWidth + 1 && !over.wide.length, look.name + ' ' + JSON.stringify(over));
    await W.shot(page, 'live-' + look.name);
    await page.reload();
    await page.waitForFunction(() => /already started/.test((document.getElementById('wb-live-now') || {}).textContent || ''));
    assert.equal(sql(`SELECT COUNT(*) AS n FROM ai_project_jobs WHERE project_id=${Number(project)}`)[0].n, 1, look.name);
    assert.deepEqual(page.__problems, [], look.name);
    await page.context().close();
  }
  assert.equal(studio.requests.length, 0);
});
