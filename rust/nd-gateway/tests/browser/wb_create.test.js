// WB-15: making entities from the chat in a real browser. ✨ Create sends a creation turn; the fake model answers with an nd-draft block; the page shows a chip,
// Create writes the entity GM-only; "Make drafts from this" turns a plain answer into drafts without the agent. 390 and 1280 px, light and dark.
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

for (const look of W.LOOKS) {
  test('create from the chat: chip, create GM-only, make drafts from an answer, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const tag = look.name.replace(/[^a-z]/g, '');
    const smith = 'Brokk ' + tag;
    const harbor = 'Mara ' + tag;
    studio.push({ match: 'dwarven smith', reply: 'I made him.\n\n```nd-draft\n{"kind":"npc","name":"' + smith + '","summary":"Dwarven smith of Ironhold.","body":"A broad dwarf with a burn-scarred apron.","tags":["smith"],"secrets":"Forges for the Iron Guild."}\n```\n\nDone.', delayMs: 100 });
    studio.push({ match: 'Who keeps the harbour', reply: harbor + ' keeps the harbour ledgers and trusts no one from the guild.' });
    studio.push({ match: 'turn a piece of text', reply: { entities: [{ name: harbor, kind: 'character', summary: 'Harbour master.', body: harbor + ' keeps the harbour ledgers.' }] } });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Create ' + look.name);
    await W.openWorkbench(page, pid);
    await page.click('#wb-create');
    await page.selectOption('#wb-create-takes', '1');
    assert.equal(await page.getAttribute('#wb-create', 'aria-pressed'), 'true');
    await page.fill('#wb-chat-input', 'a dwarven smith for Ironhold');
    await page.click('#wb-chat-send');
    const chip = page.locator('.wb-draft-chip', { hasText: smith });
    await chip.waitFor({ timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    assert.equal(await page.getAttribute('#wb-create', 'aria-pressed'), 'true', 'WB-42: the GM turned Create on, so it stays on until turned off');
    assert.ok(!(await page.locator('#wb-chat-log').innerText()).includes('nd-draft'), 'no raw block');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await W.shot(page, 'wb15-chip-' + look.name);
    // the model was given the brief
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('CREATION BRIEF') && JSON.stringify(r).includes('nd-draft')), 'the creation turn carried the brief');
    // a draft, not an entity
    let list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    assert.equal(list.changes.length, 1);
    assert.equal(list.changes[0].status, 'draft');
    let d = gw.db(); let n = d.prepare('SELECT COUNT(*) c FROM entities WHERE name=?').get(smith).c; d.close();
    assert.equal(n, 0);
    // Create from the chip: the entity exists and is hidden from players
    await chip.locator('[data-act=apply]').click();
    await chip.locator('.wb-draft-result', { hasText: 'hidden from players' }).waitFor();
    d = gw.db(); const row = d.prepare('SELECT visible_to_players v, body FROM entities WHERE name=?').get(smith); d.close();
    assert.ok(row, 'the entity was created');
    assert.equal(row.v, 0, 'GM-only');
    assert.ok(row.body.includes('[gmonly]'), 'secrets are in a closed GM-only block');
    await W.shot(page, 'wb15-created-' + look.name);
    // a plain answer becomes drafts without the agent
    await page.fill('#wb-chat-input', 'Who keeps the harbour?');
    await page.click('#wb-chat-send');
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    await page.locator('.wb-msg-assistant', { hasText: 'keeps the harbour ledgers' }).last().getByRole('button', { name: 'Make drafts from this' }).click();
    const chip2 = page.locator('.wb-from-text .wb-draft-chip', { hasText: harbor });
    await chip2.waitFor({ timeout: 20000 });
    list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    assert.ok(list.changes.some((c) => c.payload.name === harbor && c.status === 'draft'));
    await chip2.locator('[data-act=discard]').click();
    await chip2.locator('.wb-draft-result', { hasText: 'Discarded' }).waitFor();
    await W.shot(page, 'wb15-from-text-' + look.name);
    assert.deepEqual(page.__problems, []);
  });
}
