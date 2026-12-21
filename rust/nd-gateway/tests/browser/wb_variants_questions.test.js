// WB-01: variants and questions in one answer, in a real browser (the owner's "stuck" report).
// The fake model answers exactly the shape of the screenshot: three inline takes, the second with its questions as prose.
// Checks: tabs with plain letters (never "A · A"), no raw `:::` while streaming or after, ONE card under the tabs with the Take question
// first, answering continues from the chosen take, and the composer is usable again at every point. Screenshots at 390 and 1280 px.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const SCREENSHOT = 'Here are three:\n\n::: variant A\nThe guild is old money.\n:::\n\n::: variant B\nA feud in the harbor.\n\nQuestions:\n1. Who leads the guild?\n2. How dark should it be?\n:::\n\n::: variant C\nA guild of smugglers.\n:::';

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

const tabs = (page) => page.locator('.wb-vtab').allInnerTexts();
async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('variants with questions: tabs, one card, continue from the take, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'variants with questions', reply: SCREENSHOT, delayMs: 300 });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Variants with questions ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Give me variants with questions about the guild');
    await page.click('#wb-chat-send');
    await page.waitForSelector('.wb-ask:not(.wb-ask-done)', { timeout: 20000 });
    // the plain letters, no "A · A"
    assert.deepEqual(await tabs(page), ['A · The guild is old money.', 'B · A feud in the harbor.', 'C · A guild of smugglers.']);
    const log = await page.locator('#wb-chat-log').innerText();
    assert.ok(!log.includes(':::') && !log.includes('Questions:'), 'no raw markup and no questions inside the take: ' + log);
    // the card is under the tabs and its first question is the Take question
    const order = await page.evaluate(() => { const t = document.querySelector('.wb-vtabs'), c = document.querySelector('.wb-ask'); return !!(t.compareDocumentPosition(c) & Node.DOCUMENT_POSITION_FOLLOWING); });
    assert.ok(order, 'the card comes after the tabs');
    assert.match(await page.locator('.wb-ask fieldset').first().innerText(), /Which take should I continue from/);
    // the open tab is preselected, and follows the GM to another tab
    assert.equal(await page.locator('.wb-ask fieldset[data-q="take"] input:checked').count(), 1);
    await page.click('.wb-vtab:nth-child(2)');
    assert.equal(await page.locator('.wb-ask fieldset[data-q="take"] input:checked').getAttribute('value').then((v) => v[0]), 'B');
    // the composer is not stuck
    assert.equal(await page.locator('#wb-chat-input').isDisabled(), false);
    await clean(page, look.name);
    await page.locator('.wb-ask').scrollIntoViewIfNeeded();
    await W.shot(page, 'wb01-variants-with-questions-' + look.name);
    await page.locator('.wb-vtabs').scrollIntoViewIfNeeded();
    await W.shot(page, 'wb01-variants-tabs-' + look.name);
    // answer: pick B (already ticked), the two questions with a typed answer each
    while (await page.locator(".wb-ask-next").isVisible() && !(await page.locator(".wb-ask input[name=\"o-q1\"]").isVisible())) await page.click(".wb-ask-next"); // phones: one question per screen (WB-38)
    await page.fill('.wb-ask input[name="o-q1"]', 'The harbor master');
    while (await page.locator(".wb-ask-next").isVisible() && !(await page.locator(".wb-ask input[name=\"o-q2\"]").isVisible())) await page.click(".wb-ask-next");
    await page.fill('.wb-ask input[name="o-q2"]', 'Very dark');
    studio.push({ match: 'Continue from take B', reply: 'Continuing with the harbor feud: the master leads it.' });
    await page.click('.wb-ask-send');
    await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('Continuing with the harbor feud'), null, { timeout: 20000 });
    const req = JSON.stringify(studio.requests[studio.requests.length - 1].messages);
    assert.ok(req.includes('Continue from take B') && req.includes('A feud in the harbor'), req.slice(0, 600));
    // the chosen take shows its tick and the composer works
    assert.match((await tabs(page))[1], /^B · .*✓/);
    assert.equal(await page.locator('#wb-chat-send').innerText(), 'Send');
    studio.push({ reply: 'Fine.' });
    await page.fill('#wb-chat-input', 'Thanks');
    await page.click('#wb-chat-send');
    await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('Fine.'), null, { timeout: 20000 });
    await page.context().close();
  });
}

test('inline takes fill in as they close and never show raw markup while streaming', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ match: 'slow takes', reply: 'Intro.\n\n::: variant Wall\nShields locked.\n:::\n\n::: variant Gate\nLet them come in.\n:::', delayMs: 100 });
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  const pid = await W.makeProject(page, gw.base, 'Streaming takes');
  await W.openWorkbench(page, pid);
  let sawRaw = false;
  const watcher = setInterval(async () => { try { const t = await page.locator('#wb-chat-log').innerText(); if (t.includes(':::')) sawRaw = true; } catch (e) { /* page closing */ } }, 30);
  await page.fill('#wb-chat-input', 'slow takes of the gate');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.querySelectorAll('.wb-vtab').length === 2 && !document.querySelector('.wb-vtab[disabled]'), null, { timeout: 20000 });
  clearInterval(watcher);
  assert.equal(sawRaw, false, 'raw ::: markup was on screen while the answer streamed');
  assert.deepEqual(await tabs(page), ['A · Wall', 'B · Gate']);
  await page.context().close();
});
