// WB-20: ✨ Create with 3 takes in a real browser: three entity cards in tabs, Stage this, Stage ticked, Mix, Edit then stage. 390 and 1280 px, light and dark.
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

const block = (o) => '```nd-draft\n' + JSON.stringify(o) + '\n```';

for (const look of W.LOOKS) {
  test('three takes of one entity: stage, tick, mix, edit, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const tag = look.name.replace(/[^a-z]/g, '');
    const names = ['Hale ' + tag, 'Sera ' + tag, 'Quill ' + tag];
    studio.push({ match: 'names for the entity', reply: { items: ['Fresh One ' + tag, 'Fresh Two ' + tag, 'Fresh Three ' + tag] } });
    studio.push({ match: 'harbour master', reply: block({ kind: 'character', name: names[0], summary: 'Gruff.', body: names[0] + ' keeps the docks.', secrets: 'Takes bribes.' }) });
    studio.push({ match: 'VARIANT 2', reply: block({ kind: 'character', name: names[1], summary: 'Warm.', body: names[1] + ' greets every ship.', secrets: 'Smuggles.' }) });
    studio.push({ match: 'VARIANT 3', reply: block({ kind: 'character', name: names[2], summary: 'Anxious.', body: names[2] + ' counts twice.', secrets: 'Owes the guild.' }) });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Takes ' + look.name);
    await W.openWorkbench(page, pid);
    await page.click('#wb-create');
    assert.equal(await page.inputValue('#wb-create-takes'), '3', 'three takes by default');
    await page.fill('#wb-chat-input', 'a harbour master');
    await page.click('#wb-chat-send');
    await page.locator('.wb-vtab').nth(2).waitFor({ timeout: 30000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    assert.equal(await page.locator('.wb-vtab').count(), 3);
    assert.ok((await page.locator('.wb-vtab').nth(1).innerText()).includes(names[1]), 'a tab is named after its entity');
    assert.ok(!(await page.locator('#wb-chat-log').innerText()).includes('nd-draft'), 'no raw block');
    await W.shot(page, 'wb20-takes-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    // Stage this (take A)
    await page.locator('.wb-vstage').click();
    await page.locator('.wb-take-staged .wb-draft-chip', { hasText: names[0] }).waitFor();
    // tick B and C, stage both
    await page.locator('.wb-vpicks input').nth(1).check();
    await page.locator('.wb-vpicks input').nth(2).check();
    await page.locator('.wb-vstage-ticked').click();
    await page.locator('.wb-take-staged .wb-draft-chip', { hasText: names[2] }).waitFor();
    // Mix: name from B, summary from A
    await page.locator('.wb-vmix').click();
    await page.locator('input[name$="-name"][value="2"]').check();
    await page.locator('.wb-take-panel button', { hasText: 'Stage the mix' }).click();
    await page.locator('.wb-take-staged .wb-draft-chip', { hasText: names[1] }).first().waitFor();
    await W.shot(page, 'wb20-mix-' + look.name);
    // Edit then stage take A
    await page.locator('.wb-vtab').nth(0).click();
    await page.locator('.wb-vedit').click();
    // ✨ suggestions fill the name
    await page.locator('.wb-take-panel .wb-sg-btn').first().click();
    await page.locator('.wb-sg-chip', { hasText: 'Fresh Two ' + tag }).click();
    assert.equal(await page.inputValue('input[name="edit-name"]'), 'Fresh Two ' + tag);
    await W.shot(page, 'wb21-suggest-' + look.name);
    await page.fill('input[name="edit-name"]', 'Edited ' + tag);
    await page.locator('.wb-take-panel button', { hasText: 'Stage the edited take' }).click();
    await page.locator('.wb-take-staged .wb-draft-chip', { hasText: 'Edited ' + tag }).waitFor();
    const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    const got = list.changes.map((c) => c.payload.name);
    assert.ok(got.includes(names[0]) && got.includes(names[2]) && got.includes('Edited ' + tag), JSON.stringify(got));
    assert.ok(list.changes.every((c) => c.status === 'draft'), 'only drafts');
    const d = gw.db(); const n = d.prepare('SELECT COUNT(*) c FROM entities WHERE name IN (?,?,?)').get(...names).c; d.close();
    assert.equal(n, 0, 'nothing became an entity');
  });
}
