// QC-1 in a real browser (390 and 1280 px): questions the model wrote as plain text (the owner's screenshot: Great Laboratory of Lattis) become a card
// that can be answered and the chat goes on; text that cannot be read shows a visible "Make this a question card" button and a clear inline error.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const GOLD = fs.readFileSync(path.join(__dirname, '..', 'fixtures', 'wb_great_laboratory_prose.txt'), 'utf8');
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

for (const look of W.LOOKS.filter((l) => l.name === 'desktop-dark' || l.name === 'phone-light')) {
  test('QC-1 the screenshot text becomes an answerable card and the chat continues, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'The Great Laboratory hums above Lattis.' });
    studio.push({ match: 'Great Laboratory', reply: GOLD });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Prose cards ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Write about Great Laboratory Place of flashwarping and research. HQ of Bringers of Change. Upper tier of Lattis');
    await page.click('#wb-chat-send');
    const card = page.locator('.wb-ask-wrap form.wb-ask');
    await card.waitFor({ timeout: 30000 });
    assert.equal(await card.locator('fieldset.wb-ask-q').count(), 5);
    const log = await page.locator('#wb-chat-log').innerText();
    assert.ok(!log.includes('I asked the GM') && !log.includes('Options:'), 'no meta text or inline option list: ' + log.slice(0, 300));
    assert.ok(await page.locator('details.wb-ask-diag').count() >= 1, 'the diagnostics say why the server built the card');
    await W.shot(page, 'wb44-card-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('input[value="A spire above the upper tier"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'hums above Lattis' }).last().waitFor({ timeout: 30000 });
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('A spire above the upper tier')), 'the answer reached the model');
    assert.equal(await page.locator('#wb-chat-send').isDisabled(), false, 'the chat goes on');
    await W.shot(page, 'wb44-continued-' + look.name);
  });

  test('QC-1 unreadable questions show the button and a clear error, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'nd-ask block), not into plain text', reply: 'Thanks, going on.' });
    studio.push({ match: 'Plan the vault', reply: 'I need more first.\nOptions: none of these apply to the vault yet.\n\nTell me when ready.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Prose error ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the vault');
    await page.click('#wb-chat-send');
    const btn = page.locator('.wb-msg-actions button', { hasText: 'Make this a question card' });
    await btn.waitFor({ timeout: 30000 });
    await btn.click();
    const err = page.locator('.wb-ask-fail');
    await err.waitFor();
    assert.match(await err.innerText(), /could not find questions/);
    await W.shot(page, 'wb44-error-' + look.name);
    await err.locator('button.wb-ask-fail-ask').click();
    await page.locator('.wb-msg', { hasText: 'Thanks, going on.' }).last().waitFor({ timeout: 30000 });
  });

  test('QC-1 questions in the middle of a text are read by the button, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'Grim it is.' });
    studio.push({ match: 'Plan the keep', reply: 'Before I write:\n\n1. Which tone? Options: Grim (dark); Warm (kind)\n\nI will wait for you here.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Prose middle ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the keep');
    await page.click('#wb-chat-send');
    const btn = page.locator('.wb-msg-actions button', { hasText: 'Make this a question card' });
    await btn.waitFor({ timeout: 30000 });
    await btn.click();
    const card = page.locator('.wb-ask-wrap form.wb-ask');
    await card.waitFor();
    await W.shot(page, 'wb44-loose-' + look.name);
    await card.locator('input[value="Grim"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Grim it is.' }).last().waitFor({ timeout: 30000 });
  });

  test('QC-2 round 1 does not promise round 2, and the page says when no more questions were needed, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'A grim keep, as chosen.' });
    studio.push({ match: 'Plan the tower', reply: 'One choice.\n```nd-ask\n{"questions": [{"id": "tone", "header": "Tone", "question": "How dark is the tower?", "options": [{"label": "Grim"}, {"label": "Warm"}]}]}\n```' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Rounds ' + look.name);
    const saved = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/wb-settings', { data: { max_asks: 2 } });
    assert.equal(saved.status(), 200);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the tower');
    await page.click('#wb-chat-send');
    const card = page.locator('.wb-ask-wrap form.wb-ask');
    await card.waitFor({ timeout: 30000 });
    assert.match(await card.locator('.wb-ask-round').textContent(), /Round 1 of up to 2 — a short follow-up comes only if your answers open something new/);
    await W.shot(page, 'qc2-round1-' + look.name);
    await card.locator('input[value="Grim"]').check();
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'A grim keep' }).last().waitFor({ timeout: 30000 });
    const note = page.locator('.wb-ask-nomore');
    await note.waitFor({ timeout: 10000 });
    assert.match(await note.innerText(), /No more questions needed/);
    await W.shot(page, 'qc2-nomore-' + look.name);
  });

  test('WB-46 a chat that is too long shows a banner, keeps the typed message and goes on after compaction, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Next step please', reply: 'On we go.' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Long chat ' + look.name);
    const msgs = [];
    for (let n = 0; n < 40; n++) {
      msgs.push({ role: 'user', content: 'Question ' + n });
      msgs.push({ role: 'assistant', content: 'Answer ' + n + ' ' + 'w '.repeat(55000), state: 'done', turn: 5000 + n });
    }
    const d = gw.db();
    try {
      d.prepare("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, ?, 'Long', ?, 1, 9999999999)").run(pid, JSON.stringify(msgs));
    } finally { d.close(); }
    await W.openWorkbench(page, pid);
    await page.locator('.wb-msg', { hasText: 'Answer 39' }).last().waitFor({ timeout: 20000 });
    await page.fill('#wb-chat-input', 'Next step please');
    await page.click('#wb-chat-send');
    const banner = page.locator('#wb-chat-banner');
    await banner.waitFor({ timeout: 20000 });
    assert.match(await banner.innerText(), /too long/);
    assert.equal(await page.inputValue('#wb-chat-input'), 'Next step please', 'the typed message is not lost');
    assert.ok(await banner.locator('button', { hasText: 'Start a new chat with a summary of this one' }).count() === 1);
    await W.shot(page, 'wb46-banner-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await banner.locator('button', { hasText: 'Compact old messages and continue' }).click();
    await page.locator('.wb-msg', { hasText: 'On we go.' }).last().waitFor({ timeout: 30000 });
    assert.equal(await page.locator('#wb-chat-banner').count(), 0);
    await W.shot(page, 'wb46-continued-' + look.name);
  });

  test('WB-44 the GM can tick several options on a single-choice question, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'My answers', reply: 'Grim and warm, then.' });
    studio.push({ match: 'Plan the inn', reply: 'One choice.\n```nd-ask\n{"questions": [{"id": "tone", "header": "Tone", "question": "What tone should the inn have?", "options": [{"label": "Grim"}, {"label": "Warm"}, {"label": "Odd"}]}]}\n```' });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Several ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Plan the inn');
    await page.click('#wb-chat-send');
    const card = page.locator('.wb-ask-wrap form.wb-ask');
    await card.waitFor({ timeout: 30000 });
    assert.equal(await card.locator('input[name="q-tone"]').first().getAttribute('type'), 'radio');
    await card.locator('.wb-ask-several input').check();
    assert.equal(await card.locator('input[name="q-tone"]').first().getAttribute('type'), 'checkbox');
    await card.locator('input[value="Grim"]').check();
    await card.locator('input[value="Warm"]').check();
    assert.match(await card.locator('.wb-ask-count').innerText(), /Selected 2 of 3/);
    await W.shot(page, 'wb44-several-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await card.locator('button.wb-ask-send').click();
    await page.locator('.wb-msg', { hasText: 'Grim and warm, then.' }).last().waitFor({ timeout: 30000 });
    assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('Selected: Grim, Warm')), 'the model saw the list');
  });
}
