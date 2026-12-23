// The Stats tab of a creature page in a real browser (desktop and phone, dark and light): type, save, reload, and let the (fake) AI fill the boxes
// from the page's text without saving them.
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

const ANSWER = JSON.stringify({ label: 'Tank', fields: { health: '24', armor: '3', speed: '2', abilities: [{ name: 'Web', effect: 'Holds a target for a round.' }] }, lines: [{ key: 'Health', value: '24', cite: 'R1' }], sections: [] });
let counter = 0;

for (const look of W.LOOKS) {
  test('stats tab: save, reload, AI fill, ' + look.name, { skip: pre.skip }, async () => {
    const id = 9700 + (++counter);
    const d = gw.db();
    d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'creature', ?, 'A big spider', 'It waits under the pier.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(id, 'Widow ' + look.name);
    d.close();
    const stored = () => { const db = gw.db(); const r = db.prepare('SELECT custom_fields_json AS f FROM entities WHERE id=?').get(id); db.close(); return JSON.parse(r.f || '{}'); };
    const page = await W.openLook(browser, gw, look);
    await page.goto('/entity/' + id + '?layout=tabs#tab-stats');
    const tab = page.locator('.nd-stat-tab');
    await tab.waitFor();
    await tab.locator('[name=health]').fill('12');
    await tab.locator('[data-add=extra_stats]').click();
    await tab.locator('[data-rows=extra_stats] .nd-st-a').fill('Strength');
    await tab.locator('[data-rows=extra_stats] .nd-st-b').fill('14');
    await tab.locator('button[type=submit]').click();
    await tab.locator('.nd-st-note', { hasText: 'Saved.' }).waitFor();
    assert.equal(stored().health, '12');
    await page.reload();
    await tab.waitFor();
    assert.equal(await tab.locator('[name=health]').inputValue(), '12');
    assert.equal(await tab.locator('[data-rows=extra_stats] .nd-st-b').inputValue(), '14');
    studio.push({ reply: ANSWER });
    await tab.locator('[data-st-ai]').click();
    await tab.locator('.nd-st-note', { hasText: 'Filled' }).waitFor({ timeout: 30000 });
    assert.equal(await tab.locator('[name=health]').inputValue(), '24');
    assert.equal(await tab.locator('[data-rows=abilities] .nd-st-a').inputValue(), 'Web');
    assert.equal(stored().health, '12', 'filling saves nothing');
    await W.shot(page, 'stats-tab-' + look.name);
    await tab.locator('button[type=submit]').click();
    await tab.locator('.nd-st-note', { hasText: 'Saved.' }).waitFor();
    assert.equal(stored().health, '24');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'no sideways scroll: ' + o.wide.join(', '));
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
