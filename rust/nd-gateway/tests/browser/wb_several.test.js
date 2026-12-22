// WB-44 verification in a real browser (390 and 1280 px, light and dark): several picks on one question, "Remember" with several picks, the saved chat
// reloaded with its picks, and "Change answers" starting from every pick (the same picks changes nothing; a different set revises the answer).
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

const ASKING = 'Who is in it?\n```nd-ask\n{"questions": [{"id": "f", "header": "Factions", "question": "Which factions take part?", "multi": true, "options": [{"label": "Guild"}, {"label": "Church"}, {"label": "Crown"}, {"label": "Thieves"}]}]}\n```';

for (const look of W.LOOKS) {
  test('several picks: remembered, reloaded and changed, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Revise your last answer', reply: 'Revised with the thieves.' });
    studio.push({ match: 'My answers', reply: 'A story with three factions.' });
    studio.push({ match: 'Plan the story', reply: ASKING });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Several ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the story');
    await page.click('#wb-chat-send');
    const card = page.locator('form.wb-ask:not(.wb-ask-done)');
    await card.waitFor({ timeout: 20000 });
    for (const v of ['Guild', 'Church', 'Crown']) await card.locator('input[value="' + v + '"]').check();
    assert.match(await card.innerText(), /Selected 3 of 4/);
    await card.locator('input[name="r-f"]').check();
    await W.shot(page, 'wb44-picks-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'A story with three factions.' }).last().waitFor({ timeout: 20000 });
    // remembered with every pick
    const s = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json();
    assert.deepEqual(s.settings.prefs, ['Factions: Guild, Church, Crown']);
    // reload the page and open the saved chat: the answered card lists every pick
    const chats = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/chats')).json();
    const cid = (chats.chats || chats)[0].id;
    await page.goto('about:blank');
    await page.goto('/workbench?project=' + pid + '#chat');
    await page.waitForSelector('#wb-chat-input');
    await page.locator('#wb-chat-list').selectOption(String(cid));
    await page.locator('.wb-ask-done').waitFor();
    assert.match(await page.locator('#wb-chat-log').innerText(), /Factions: Guild, Church, Crown/);
    await W.shot(page, 'wb44-reloaded-' + look.name);
    // Change answers: all three picks are ticked; submitting the same picks sends nothing
    await page.locator('button.wb-ask-change').click();
    const edit = page.locator('form.wb-ask:not(.wb-ask-done)');
    for (const v of ['Guild', 'Church', 'Crown']) assert.equal(await edit.locator('input[value="' + v + '"]').isChecked(), true, v);
    assert.equal(await edit.locator('input[value="Thieves"]').isChecked(), false);
    await edit.locator('fieldset').first().scrollIntoViewIfNeeded();
    await W.shot(page, 'wb44-change-' + look.name);
    const before = studio.requests.length;
    await edit.locator('button.wb-ask-send').click();
    await page.waitForTimeout(800);
    assert.equal(studio.requests.length, before, 'the same picks are no change');
    // a different set revises the answer
    const edit2 = page.locator('form.wb-ask:not(.wb-ask-done)');
    if (await edit2.count() === 0) await page.locator('button.wb-ask-change').click();
    const f = page.locator('form.wb-ask:not(.wb-ask-done)');
    await f.locator('input[value="Church"]').uncheck();
    await f.locator('input[value="Thieves"]').check();
    await f.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Revised with the thieves.' }).last().waitFor({ timeout: 20000 });
    const sent = JSON.stringify(studio.requests.slice(before));
    assert.ok(sent.includes('Selected: Guild, Crown, Thieves'), sent.slice(0, 500));
    assert.match(await page.locator('#wb-chat-log').innerText(), /Factions: Guild, Crown, Thieves/);
    await W.shot(page, 'wb44-revised-' + look.name);
    assert.deepEqual(page.__problems, []);
  });
}
