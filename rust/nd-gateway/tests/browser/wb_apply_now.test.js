// WB-43 (part): "Put into…" with Apply now writes the text into an existing entity at once (GM-only, hidden from players as before, undo left in Drafts & Changes).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const ANSWER = 'Here is the text.\n\n```nd-text field: summary\nThe Arena under Lattis hosts duels at dusk.\n```';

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

for (const look of W.LOOKS.filter((l) => l.name === 'desktop-dark' || l.name === 'phone-light')) {
  test('Apply now writes the block into the entity and keeps it GM-only, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Arena', reply: ANSWER });
    const eid = 8100 + W.LOOKS.indexOf(look);
    const d = gw.db();
    d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'organization', ?, '', 'Old.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(eid, 'Arena ' + look.name);
    d.close();
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Apply now ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Write the summary of the Arena under Lattis');
    await page.click('#wb-chat-send');
    const summary = page.locator('.wb-paste[data-field=summary]');
    await summary.waitFor({ timeout: 20000 });
    await summary.locator('[data-paste=put]').click();
    await summary.locator('.wb-paste-put input[name=apply-now]').check();
    await summary.locator('.wb-paste-put input[type=search]').fill('Arena ' + look.name);
    await summary.locator('.wb-paste-opt', { hasText: 'Arena ' + look.name }).click();
    await summary.locator('.wb-paste-status', { hasText: 'Written now' }).waitFor({ timeout: 20000 });
    await W.shot(page, 'wb43-applied-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    const s = gw.db();
    const row = s.prepare('SELECT summary, visible_to_players FROM entities WHERE id=?').get(eid);
    s.close();
    assert.equal(row.summary, 'The Arena under Lattis hosts duels at dusk.');
    assert.equal(row.visible_to_players, 0, 'never changes visibility');
  });
}
