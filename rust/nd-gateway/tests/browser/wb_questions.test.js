// AQ-10: the Workbench question card in a real browser, against the real gateway and a fake chat model.
// Covers: the card (options, multi-select, "Other"), Send, skip, a reload while the AI waits, answering after the reload, and the
// layout at 1280 px and 390 px in the dark and the light theme (no console errors, no sideways page scroll).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const ASKING = 'I need two choices before I build this.\n```nd-ask\n' + JSON.stringify({
  questions: [
    { id: 'tier', header: 'Tier', question: 'Which tier should this enemy be built for?', options: [{ label: 'Tier 1', description: 'Street level' }, { label: 'Tier 2', description: 'Veterans' }, { label: 'Tier 3', description: 'Elite crews' }] },
    { id: 'role', header: 'Role', question: 'What is its job in the fight?', multi: true, options: [{ label: 'Bruiser', description: 'Soaks hits' }, { label: 'Sniper', description: 'Range' }, { label: 'Controller', description: 'Moves people around' }] },
  ],
  reason: 'The rules define tiers, and the role changes the numbers.',
}) + '\n```';
const DONE = 'A tier 2 sniper that poisons its arrows, built as asked.';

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

// A look, a fresh project and the question on screen (the AI has asked and waits).
async function asked(look, name) {
  studio.reset();
  studio.push({ match: 'Build me a wolf', reply: ASKING });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name || 'Questions ' + look.name);
  await W.openWorkbench(page, pid);
  await page.fill('#wb-chat-input', 'Build me a wolf for the harbour');
  await page.click('#wb-chat-send');
  await page.waitForSelector('.wb-ask:not(.wb-ask-done)');
  return { page, pid };
}

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('the question card and its answer, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await asked(look);
    // the card: two questions, their options, the Other box, the buttons
    assert.equal(await page.locator('.wb-ask fieldset').count(), 2);
    assert.equal(await page.locator('.wb-ask input[type=radio]').count(), 3, 'a single choice question has radio buttons');
    assert.equal(await page.locator('.wb-ask input[type=checkbox][name^="q-"]').count(), 3, 'a multi-select has check boxes');
    assert.ok(await page.locator('.wb-ask-reason').isVisible());
    assert.match(await page.locator('.wb-ask').innerText(), /Which tier should this enemy be built for\?/);
    assert.ok(await page.locator('.wb-ask-send').isVisible() && await page.locator('.wb-ask-skip').isVisible());
    // the half-written JSON is never shown to the GM, only the words before it
    const bubble = await page.locator('#wb-chat-log').innerText();
    assert.ok(bubble.includes('I need two choices before I build this.') && !bubble.includes('"questions"'), bubble);
    const bg = await page.locator('.wb-ask input[name="o-tier"]').evaluate((e) => getComputedStyle(e).backgroundColor);
    const page_bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    const lum = (c) => { const m = c.match(/\d+/g).map(Number); return 0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2]; };
    assert.equal(lum(bg) < 128, lum(page_bg) < 128, look.name + ': the Other box (' + bg + ') follows the theme (' + page_bg + ')');
    await clean(page, look.name + ' card');
    await W.shot(page, 'questions-card-' + look.name);
    // sending with no answer at all is refused in words, inside the card (WB-29: one answer is enough, a question may stay open); nothing is sent
    await page.click('.wb-ask-send');
    assert.match(await page.locator('.wb-ask-error').innerText(), /at least one answer/);
    const before = studio.requests.length;
    // pick: one tier, two roles, and an Other text
    await page.locator('.wb-ask input[type=radio][value="Tier 2"]').check();
    if (await page.locator(".wb-ask-next").isVisible()) await page.click(".wb-ask-next"); // phones show one question per screen (WB-38)
    await page.locator('.wb-ask input[type=checkbox][value="Sniper"]').check();
    await page.locator('.wb-ask input[type=checkbox][value="Bruiser"]').check();
    await page.fill('.wb-ask input[name="o-role"]', 'and it poisons');
    await page.fill('.wb-ask input[name="note"]', 'keep it short');
    await W.shot(page, 'questions-answered-form-' + look.name);
    studio.push({ match: 'My answers to your questions', reply: DONE });
    await page.click('.wb-ask-send');
    await page.waitForFunction((t) => document.getElementById('wb-chat-log').innerText.includes(t), DONE);
    // the card becomes a summary of what was answered; the model saw the answers
    const log = await page.locator('#wb-chat-log').innerText();
    assert.match(log, /Tier: Tier 2/);
    assert.match(log, /Role: Bruiser, Sniper, Other — “and it poisons”/);
    assert.equal(await page.locator('.wb-ask:not(.wb-ask-done)').count(), 0, 'no live card is left');
    assert.equal(await page.locator('.wb-ask-done').count(), 1);
    // the continuing answer is ONE new bubble: no empty placeholder is left beside it (this was a bug: the saved running turn and the live one both drew a bubble)
    // the turn's final re-render may land a moment after the text first shows: wait for the count to settle, a real duplicate stays
    await page.waitForFunction(() => document.querySelectorAll('#wb-chat-log .wb-msg-assistant').length === 2, null, { timeout: 5000 }).catch(() => {});
    const bubbles = await page.locator('#wb-chat-log .wb-msg-assistant').evaluateAll((els) => els.map((e) => e.innerText.trim()));
    assert.equal(bubbles.length, 2, 'the question bubble and the answer bubble: ' + JSON.stringify(bubbles));
    assert.ok(bubbles.every((t) => t.replace(/Copy|Save to Reports|Make drafts from this|Give to the agent…|↻ Regenerate|↻ Think deeper \(low\)|0\.0 s/g, '').trim().length > 0), 'no empty bubble: ' + JSON.stringify(bubbles));
    const sent = JSON.stringify(studio.requests.slice(before));
    assert.ok(sent.includes('My answers to your questions') && sent.includes('Which tier should this enemy be built for?') && sent.includes('Tier 2') && sent.includes('and it poisons') && sent.includes('keep it short'), sent.slice(0, 600));
    await clean(page, look.name + ' answered');
    await W.shot(page, 'questions-done-' + look.name);
    await page.context().close();
  });
}

test('a reload while the AI waits keeps the card, and it can be answered afterwards', { skip: pre.skip }, async () => {
  const { page, pid } = await asked(W.LOOKS[0], 'Questions reload');
  await page.locator('.wb-ask input[type=radio][value="Tier 3"]').check();   // half answered, then the page is lost
  await page.reload();
  await page.waitForSelector('.wb-ask:not(.wb-ask-done)');
  assert.equal(await page.locator('.wb-ask fieldset').count(), 2, 'the same two questions are back');
  assert.equal(await page.locator('#wb-chat-log .wb-ask-pending').count(), 0);
  // the waiting question is also listed outside the chat (the strip at the top of the page)
  await page.waitForSelector('#wb-ask-strip .wb-ask-jump', { state: 'attached' });
  assert.ok(await page.locator('#wb-ask-strip').isVisible(), 'the Waiting for your answer strip shows it');
  await W.shot(page, 'questions-after-reload-desktop-dark');
  // answer after the reload
  await page.locator('.wb-ask input[type=radio][value="Tier 1"]').check();
  await page.locator('.wb-ask input[type=checkbox][value="Controller"]').check();
  studio.push({ match: 'My answers to your questions', reply: DONE });
  await page.click('.wb-ask-send');
  await page.waitForFunction((t) => document.getElementById('wb-chat-log').innerText.includes(t), DONE);
  assert.match(await page.locator('#wb-chat-log').innerText(), /Tier: Tier 1 · Role: Controller/);
  await page.reload();
  await page.waitForFunction((t) => document.getElementById('wb-chat-log').innerText.includes(t), DONE);
  assert.equal(await page.locator('.wb-ask:not(.wb-ask-done)').count(), 0, 'an answered question does not come back as a live card');
  assert.match(await page.locator('#wb-chat-log').innerText(), /Tier: Tier 1 · Role: Controller/, 'the summary survives a reload');
  assert.equal((await page.request.get(gw.base + '/api/ai/asks')).ok(), true);
  await clean(page, 'reload flow');
  assert.ok(pid > 0);
  await page.context().close();
});

test('skipping lets the AI decide, with a note to the model', { skip: pre.skip }, async () => {
  const { page } = await asked(W.LOOKS[2], 'Questions skip');
  studio.push({ match: 'Decide yourself', reply: 'Then I chose tier 2 myself.' });
  const before = studio.requests.length;
  await page.click('.wb-ask-skip');
  await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('Then I chose tier 2 myself.'));
  assert.match(await page.locator('#wb-chat-log').innerText(), /Skipped — the AI decided\./);
  const sent = JSON.stringify(studio.requests.slice(before));
  assert.match(sent, /rather not answer these questions\. Decide yourself/, 'the model is told the GM skipped: ' + sent.slice(0, 400));
  await clean(page, 'skip');
  await W.shot(page, 'questions-skipped-phone-dark');
  await page.context().close();
});

test('keys: a number picks an option, Ctrl+Enter sends', { skip: pre.skip }, async () => {
  const { page } = await asked(W.LOOKS[0], 'Questions keys');
  await page.locator('.wb-ask input[type=radio]').first().focus();
  await page.keyboard.press('2');
  assert.equal(await page.locator('.wb-ask input[type=radio][value="Tier 2"]').isChecked(), true);
  await page.locator('.wb-ask input[type=checkbox][name^="q-"]').first().focus();
  await page.keyboard.press('3');
  assert.equal(await page.locator('.wb-ask input[type=checkbox][value="Controller"]').isChecked(), true);
  studio.push({ match: 'My answers to your questions', reply: 'Keys worked.' });
  await page.keyboard.press('Control+Enter');
  await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('Keys worked.'));
  await page.context().close();
});

test('answer modes stay mutually consistent and preserve a constrained "you decide"', { skip: pre.skip }, async () => {
  const { page } = await asked(W.LOOKS[0], 'Question answer modes');
  const tier = page.locator('.wb-ask fieldset[data-q="tier"]');
  const several = tier.locator('.wb-ask-several input');
  const remember = tier.locator('.wb-ask-remember input');
  const decide = tier.locator('.wb-ask-decide input');

  await several.check();
  await tier.locator('input[value="Tier 2"]').check();
  await tier.locator('input[value="Tier 3"]').check();
  assert.equal(await tier.locator('input[name^="q-"]:checked').count(), 2);

  await several.uncheck();
  assert.equal(await tier.locator('input[name^="q-"]:checked').count(), 1, 'turning several off keeps one visible pick');
  assert.equal(await tier.locator('input[name^="q-"]:checked').getAttribute('value'), 'Tier 2');

  await remember.check();
  await decide.check();
  assert.equal(await tier.locator('input[name^="q-"]:checked').count(), 0, 'you decide clears ordinary choices');
  assert.equal(await remember.isChecked(), true, 'You decide keeps Remember');
  assert.equal(await several.isChecked(), false, 'You decide does not turn several answers back on');

  await tier.locator('input[value="Tier 1"]').focus();
  await page.keyboard.press('2');
  assert.equal(await decide.isChecked(), false, 'keyboard pick uses the same state reconciliation as a click');
  assert.equal(await tier.locator('input[value="Tier 2"]').isChecked(), true);

  await decide.check();
  await tier.locator('input[name="o-tier"]').fill('Keep it public-facing');
  studio.push({ match: 'use that as the constraint', reply: 'A public-facing Tier 2 answer.' });
  await page.click('.wb-ask-send');
  await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('A public-facing Tier 2 answer.'));
  const summary = await page.locator('#wb-chat-log').innerText();
  assert.match(summary, /Other — “Keep it public-facing”/);
  assert.match(summary, /the AI decides within that constraint/);
  assert.equal(await page.locator('.wb-ask:not(.wb-ask-done)').count(), 0);
  await clean(page, 'answer modes');
  await page.context().close();
});
