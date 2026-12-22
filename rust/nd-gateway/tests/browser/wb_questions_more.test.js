// Pass 3 question features in a real browser (390 and 1280 px, light and dark): WB-19 "Answer as a card" on a plain answer with prose questions,
// WB-18 "Remember" ticks. Screenshots go to ND_SHOTS_DIR.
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
  test('WB-19 prose questions become a card on any answer, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Plan the heist', reply: 'The vault is old.\n\nQuestions:\n1. Who leads the crew?\n   a) A thief\n   b) A priest\n2. How dark should it be?' });
    studio.push({ match: 'My answers', reply: 'Understood, going with the thief.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Prose ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the heist');
    await page.click('#wb-chat-send');
    const btn = page.locator('.wb-msg-actions button', { hasText: 'Answer as a card' });
    await btn.waitFor({ timeout: 20000 });
    await btn.click();
    const card = page.locator('.wb-ask-wrap form.wb-ask');
    await card.waitFor();
    await W.shot(page, 'wb19-card-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('input[value="A thief"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'going with the thief' }).last().waitFor({ timeout: 20000 });
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('Who leads the crew? → A thief')), 'the answers were sent as a message');
  });
}

// WB-22: assume mode in the browser
const ASSUMING = 'The tavern is grim and small, run by Mara.\n```nd-ask\n{"questions": [{"id": "tone", "header": "Tone", "question": "How dark is the tavern?", "options": [{"label": "Grim", "recommended": true}, {"label": "Cosy"}]}, {"id": "size", "header": "Size", "question": "How big is it?", "options": [{"label": "Small", "recommended": true}, {"label": "Huge"}]}]}\n```';
for (const look of W.LOOKS) {
  test('WB-22 an answer with collapsed assumptions that can be changed, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Revise your last answer', reply: 'The tavern is cosy and small, run by Mara.' });
    studio.push({ match: 'Describe the tavern', reply: ASSUMING });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Assume ' + look.name);
    const saved = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/wb-settings', { data: { ask_mode: 'assume' } });
    assert.equal(saved.status(), 200);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Describe the tavern');
    await page.click('#wb-chat-send');
    const sum = page.locator('details.wb-assumed > summary');
    await sum.waitFor({ timeout: 20000 });
    assert.match(await sum.innerText(), /Assumed: Tone: Grim · Size: Small — change/);
    assert.ok(!(await page.locator('#wb-chat-log').innerText()).includes('nd-ask'), 'no raw block');
    assert.equal(await page.locator('#wb-chat-send').isDisabled(), false, 'the chat is not waiting');
    await W.shot(page, 'wb22-collapsed-' + look.name);
    await sum.click();
    const form = page.locator('details.wb-assumed form.wb-ask');
    await form.locator('input[value="Cosy"]').check();
    await W.shot(page, 'wb22-open-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await form.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'The tavern is cosy and small' }).last().waitFor({ timeout: 20000 });
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('How dark is the tavern? → Cosy')), 'only the change was sent');
  });
}

// WB-31: why and Optional folding
const WHY_CARD = 'Tell me.\n```nd-ask\n{"questions": [{"id": "a", "header": "Tone", "question": "How dark should it be?", "why": "It sets the voice of everything.", "options": [{"label": "Grim", "recommended": true}, {"label": "Warm"}]}, {"id": "b", "header": "Hobby", "question": "Does it have a hobby?", "optional": true, "options": [{"label": "Chess"}, {"label": "Fishing"}]}]}\n```';
for (const look of W.LOOKS) {
  test('WB-31 the important question is open and the minor one is folded, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Plan something', reply: WHY_CARD });
    studio.push({ match: 'My answers', reply: 'Planned.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Why ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan something');
    await page.click('#wb-chat-send');
    const card = page.locator('form.wb-ask');
    await card.waitFor({ timeout: 20000 });
    assert.ok(await card.locator('.wb-ask-why').isVisible(), 'the why line shows');
    // desktop folds the optional group; on a phone each question is its own step, so the group is open there (WB-38)
    if (look.width > 480) {
      assert.equal(await card.locator('details.wb-ask-optgroup').getAttribute('open'), null, 'the optional group is folded');
      assert.equal(await card.locator('details.wb-ask-optgroup input[value="Chess"]').isVisible(), false);
    }
    await card.scrollIntoViewIfNeeded();
    await W.shot(page, 'wb31-folded-' + look.name);
    if (process.env.ND_SHOTS_DIR) await card.screenshot({ path: require('node:path').join(process.env.ND_SHOTS_DIR, 'wb31-card-' + look.name + '.png') });
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Planned.' }).last().waitFor({ timeout: 20000 });
  });
}

// WB-34: change an answer after it was given
for (const look of W.LOOKS) {
  test('WB-34 an answered card can be changed and the answer is revised, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Revise your last answer', reply: 'Revised: a cosy tavern.' });
    studio.push({ match: 'My answers', reply: 'A grim tavern.' });
    studio.push({ match: 'Tell me about a feast', reply: 'Which tone?\n```nd-ask\n{"questions": [{"id": "tone", "header": "Tone", "question": "How dark should the tavern be?", "options": [{"label": "Grim"}, {"label": "Cosy"}]}]}\n```' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Change ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Tell me about a feast');
    await page.click('#wb-chat-send');
    const card = page.locator('form.wb-ask:not(.wb-ask-done)');
    await card.waitFor({ timeout: 20000 });
    await card.locator('input[value="Grim"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'A grim tavern.' }).last().waitFor({ timeout: 20000 });
    await page.locator('button.wb-ask-change').click();
    const edit = page.locator('form.wb-ask:not(.wb-ask-done)');
    assert.equal(await edit.locator('input[value="Grim"]').isChecked(), true, 'the earlier answer is shown');
    await W.shot(page, 'wb34-change-' + look.name);
    await edit.locator('input[value="Cosy"]').check();
    await edit.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Revised: a cosy tavern.' }).last().waitFor({ timeout: 20000 });
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('these answers changed') && JSON.stringify(r).includes('Cosy')));
    // the answer written for the old choice stays, greyed, and says it was replaced
    const old = page.locator('.wb-msg-replaced', { hasText: 'A grim tavern.' });
    assert.equal(await old.count(), 1);
    assert.match(await old.locator('.wb-msg-replaced-note').innerText(), /Replaced by the revised answer below/);
    assert.equal(await page.locator('.wb-msg-replaced', { hasText: 'Revised: a cosy tavern.' }).count(), 0, 'the new answer is not greyed');
    await W.shotOf(page, '.wb-msg-replaced', 'wb27-replaced-' + look.name);
  });
}

// WB-38: phone cards
const THREE = 'Three things.\n```nd-ask\n{"questions": [{"id": "a", "header": "Tone", "question": "How dark should the feast be?", "options": [{"label": "Grim", "recommended": true}, {"label": "Warm"}]}, {"id": "b", "header": "Size", "question": "How big is the feast?", "options": [{"label": "Small"}, {"label": "Huge", "recommended": true}]}, {"id": "c", "header": "Host", "question": "Who hosts the feast?", "options": [{"label": "A baron"}, {"label": "A guild"}]}]}\n```';
for (const look of W.LOOKS) {
  test('WB-38 a card on a phone shows one question at a time, big targets and a microphone, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'Feast planned.' });
    studio.push({ match: 'Tell me about the big feast', reply: THREE });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Steps ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Tell me about the big feast');
    await page.click('#wb-chat-send');
    const card = page.locator('form.wb-ask');
    await card.waitFor({ timeout: 20000 });
    const phone = look.name.startsWith('phone');
    assert.ok((await card.locator('.wb-ask-mic').count()) >= 1, 'a dictation button sits next to the text fields');
    const h = await card.locator('.wb-ask-opt').first().evaluate((e) => e.getBoundingClientRect().height);
    assert.ok(h >= 47, 'option targets are at least 48 px, got ' + h);
    if (phone) {
      assert.equal(await card.locator('fieldset.wb-ask-q:visible').count(), 1, 'one question at a time');
      assert.equal(await card.locator('.wb-ask-back').isDisabled(), true);
      await card.scrollIntoViewIfNeeded();
      await W.shot(page, 'wb38-step1-' + look.name);
      await card.locator('.wb-ask-next').click();
      assert.match(await card.locator('fieldset.wb-ask-q:visible legend').innerText(), /How big/);
      await card.locator('.wb-ask-next').click();
      assert.match(await card.locator('fieldset.wb-ask-q:visible legend').innerText(), /Who hosts/);
      assert.equal(await card.locator('.wb-ask-next').isDisabled(), true, 'the last step has no Next');
      await card.locator('.wb-ask-back').click();
      assert.match(await card.locator('fieldset.wb-ask-q:visible legend').innerText(), /How big/);
      await card.locator('.wb-ask-next').click();
      await W.shot(page, 'wb38-step3-' + look.name);
    } else {
      assert.equal(await card.locator('fieldset.wb-ask-q:visible').count(), 3, 'a wide screen shows the whole card');
      assert.equal(await card.locator('.wb-ask-steps').count(), 0);
    }
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Feast planned.' }).last().waitFor({ timeout: 20000 });
    // every question was answered by its preselected recommendation, hidden steps included
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('How big is the feast? → Huge')), 'hidden steps are still answered');
  });
}

// WB-18/39: tick "Always", see it in the settings list, delete it
for (const look of W.LOOKS) {
  test('WB-39 an Always tick is remembered and can be deleted from the list, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'Grim feast.' });
    studio.push({ match: 'Tell me about a banquet', reply: 'Tone?\n```nd-ask\n{"questions": [{"id": "tone", "header": "Tone", "question": "How dark should the banquet be?", "options": [{"label": "Grim"}, {"label": "Warm"}]}]}\n```' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Always ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Tell me about a banquet');
    await page.click('#wb-chat-send');
    const card = page.locator('form.wb-ask');
    await card.waitFor({ timeout: 20000 });
    await card.locator('input[value="Grim"]').check();
    await card.locator('input[name="r-tone"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Grim feast.' }).last().waitFor({ timeout: 20000 });
    let s = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json();
    assert.deepEqual(s.settings.prefs, ['Tone: Grim']);
    await page.reload();
    await W.openWorkbench(page, pid);
    await page.locator('summary', { hasText: 'Sampling' }).first().click();
    const row = page.locator('#wb-prefs-list .wb-prefs-row', { hasText: 'Tone: Grim' });
    await row.waitFor();
    await W.shot(page, 'wb39-list-' + look.name);
    await row.locator('button').click();
    await page.waitForFunction(() => !document.querySelector('#wb-prefs-list .wb-prefs-row'));
    await page.waitForTimeout(300);
    s = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json();
    assert.deepEqual(s.settings.prefs, [], 'deleted on the server too');
  });
}
