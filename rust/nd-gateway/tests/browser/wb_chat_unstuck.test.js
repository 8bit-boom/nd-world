// WB-29: the chat never stops working after a question card (the owner's "I couldn't answer the questions and the chat stopped working").
// Every way out of a card is tried in a real browser at 390 and 1280 px: a half answered card, an empty one (the problem is said inside the card), skip,
// dismiss, a new message while the card is open, a reload, and a card the server no longer waits for. After each step the composer must be usable.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const ASKING = 'Two things first.\n```nd-ask\n' + JSON.stringify({ questions: [
  { id: 'tone', header: 'Tone', question: 'How grim should it be?', options: [{ label: 'Grim', description: '' }, { label: 'Light', description: '' }] },
  { id: 'size', header: 'Size', question: 'How big is the guild?', options: [{ label: 'Small', description: '' }, { label: 'Large', description: '' }] },
] }) + '\n```';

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

async function asked(look, name) {
  studio.reset();
  studio.push({ match: 'guild', reply: ASKING });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name + ' ' + look.name);
  await W.openWorkbench(page, pid);
  await page.fill('#wb-chat-input', 'Describe the guild');
  await page.click('#wb-chat-send');
  await page.waitForSelector('.wb-ask:not(.wb-ask-done)');
  return { page, pid };
}
// the composer works: the box is enabled, Send is not stuck as Stop, and a message can be typed and sent
async function composerFree(page, what) {
  await page.waitForFunction(() => { const i = document.getElementById('wb-chat-input'), s = document.getElementById('wb-chat-send'); return i && !i.disabled && s && !s.disabled && !/stop/i.test(s.textContent); }, null, { timeout: 15000 });
  assert.equal(await page.locator('#wb-chat-input').isDisabled(), false, what + ': input');
}
async function inView(page, sel) {
  return page.evaluate((s) => { const r = document.querySelector(s).getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight && !document.querySelector(s).hidden; }, sel);
}

for (const look of [W.LOOKS[0], W.LOOKS[2]]) {
  test('a half answered card is sent, and the AI decides the rest, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await asked(look, 'half');
    studio.push({ match: 'decide yourself', reply: 'Going on with a grim guild.' });
    await page.locator('.wb-ask fieldset[data-q=tone] input[value=Grim]').check();
    await page.click('.wb-ask-send');
    await page.locator('#wb-chat-log', { hasText: 'Going on with a grim guild.' }).waitFor();
    await composerFree(page, 'after a half answer');
    assert.equal(await page.locator('.wb-ask.wb-ask-done').count(), 1);
    assert.deepEqual(page.__problems, []);
  });

  test('an empty card says why INSIDE the card; skipping then works, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await asked(look, 'empty');
    await page.click('.wb-ask-send');
    await page.waitForSelector('.wb-ask-error:not([hidden])');
    assert.match(await page.locator('.wb-ask-error').innerText(), /at least one answer/);
    assert.ok(await inView(page, '.wb-ask-error'), 'the message is on screen without scrolling to the composer');
    await W.shot(page, 'wb29-empty-card-' + look.name);
    studio.push({ match: 'Decide yourself', reply: 'I decided myself.' });
    await page.click('.wb-ask-skip');
    await page.locator('#wb-chat-log', { hasText: 'I decided myself.' }).waitFor();
    await composerFree(page, 'after skip');
  });

  test('Dismiss closes the card and the next message goes through, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await asked(look, 'dismiss');
    await page.click('.wb-ask-dismiss');
    await page.waitForSelector('.wb-ask.wb-ask-done');
    await composerFree(page, 'after dismiss');
    studio.push({ match: 'carry on', reply: 'Carrying on.' });
    await page.fill('#wb-chat-input', 'carry on please');
    await page.click('#wb-chat-send');
    await page.locator('#wb-chat-log', { hasText: 'Carrying on.' }).waitFor();
    await composerFree(page, 'after the next message');
  });

  test('a new message while the card is open replaces it, and a reload keeps working, ' + look.name, { skip: pre.skip }, async () => {
    const { page, pid } = await asked(look, 'supersede');
    // a reload with the card waiting: the card is still there and still answerable
    await page.reload();
    await page.waitForSelector('#wb-chat-input');
    await page.waitForSelector('.wb-ask:not(.wb-ask-done)', { timeout: 15000 }).catch(async () => {
      // the page opens the project's chat list first: open the latest chat
      await page.selectOption('#wb-chat-list', { index: 1 });
      await page.waitForSelector('.wb-ask:not(.wb-ask-done)');
    });
    await composerFree(page, 'after a reload with a card');
    studio.push({ match: 'never mind', reply: 'Then the guild holds the gate.' });
    await page.fill('#wb-chat-input', 'never mind, who holds the gate?');
    await page.click('#wb-chat-send');
    await page.locator('#wb-chat-log', { hasText: 'Then the guild holds the gate.' }).waitFor();
    assert.match(await page.locator('.wb-ask-done .wb-ask-summary').first().innerText(), /new message/);
    await composerFree(page, 'after superseding');
    await W.shot(page, 'wb29-superseded-' + look.name);
    assert.ok(pid);
  });

  test('a card the server no longer waits for is refreshed, not stuck, ' + look.name, { skip: pre.skip }, async () => {
    const { page, pid } = await asked(look, 'stale');
    // another tab stopped the turn: the server says cancelled while this page still shows the card
    const turns = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/chats')).json();
    const cid = (turns.chats || turns)[0].id;
    const chat = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/chats/' + cid)).json();
    const tid = chat.messages.find((m) => m.turn).turn;
    const c = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/turns/' + tid + '/cancel', { data: {} });
    assert.ok(c.ok());
    await page.locator('.wb-ask fieldset[data-q=tone] input[value=Grim]').check();
    page.__problems.length = 0; // the refused answer is a 409 the browser logs on purpose
    await page.click('.wb-ask-send');
    await page.waitForSelector('.wb-ask.wb-ask-done');
    await composerFree(page, 'after a stale card');
    assert.match(await page.locator('#wb-chat-note').innerText(), /no longer|already|waiting/i);
  });
}
