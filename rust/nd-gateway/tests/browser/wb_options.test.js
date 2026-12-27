// WB-42: the composer's options (✍ entity text, ❓ ask first, ✨ create, format, kind, creativity, length, takes) stay as the GM set them: after sending, after answering
// a question card, after regenerate, after reload and in another chat; "Reset options" puts them back. 1280 and 390 px, light and dark.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const ASKING = 'Two choices first.\n```nd-ask\n' + JSON.stringify({ questions: [{ id: 'tier', header: 'Tier', question: 'Which tier?', options: [{ label: 'Tier 1', description: 'Low' }, { label: 'Tier 2', description: 'Mid' }] }], reason: 'The tier changes the numbers.' }) + '\n```';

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

async function snapshot(page) {
  return page.evaluate(() => {
    const v = (id) => (document.getElementById(id) || {}).value;
    const p = (id) => (document.getElementById(id) || {}).getAttribute('aria-pressed');
    return { paste: p('wb-paste-ready'), ask: p('wb-ask-first'), create: p('wb-create'), format: v('wb-paste-format'), creativity: v('wb-creativity'), length: v('wb-length'), words: v('wb-length-words'), kind: v('wb-paste-kind') };
  });
}
const SET = { paste: 'true', ask: 'true', create: 'false', format: 'short', creativity: 'inventive', length: 'custom', words: '3000', kind: 'location' };

async function setOptions(page) {
  await page.click('#wb-paste-ready');
  await page.click('#wb-ask-first');
  await page.locator('#wb-opts > summary').click();
  await page.selectOption('#wb-paste-format', 'short');
  await page.selectOption('#wb-paste-kind', 'location');
  await page.selectOption('#wb-creativity', 'inventive');
  await page.selectOption('#wb-length', 'custom');
  await page.fill('#wb-length-words', '3000');
  await page.dispatchEvent('#wb-length-words', 'input');
}

for (const look of W.LOOKS) {
  test('options survive send, a question card, regenerate, a new chat, reload and are reset by Reset options, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Options ' + look.name);
    await W.openWorkbench(page, pid);
    await setOptions(page);
    assert.deepEqual(await snapshot(page), SET);
    await W.shot(page, 'wb42-options-set-' + look.name);
    // the controls are touch sized and the page does not scroll sideways
    if (look.name.startsWith('phone')) for (const id of ['#wb-paste-ready', '#wb-ask-first', '#wb-options-reset']) assert.ok((await page.locator(id).boundingBox()).height >= 44, id + ' is too small to tap');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    // 1. a message is sent: nothing resets (ask-first gets a card)
    studio.push({ match: 'Build me', reply: ASKING });
    await page.fill('#wb-chat-input', 'Build me a wolf');
    await page.click('#wb-chat-send');
    await page.waitForSelector('.wb-ask:not(.wb-ask-done)', { timeout: 20000 });
    assert.deepEqual(await snapshot(page), SET, 'after sending');
    // 2. answering the card: nothing resets
    studio.push({ match: 'My answers to your questions', reply: 'Done, a wolf.' });
    await page.locator('.wb-ask input[type=radio][value="Tier 2"]').check();
    await page.click('.wb-ask-send');
    await page.locator('#wb-chat-log', { hasText: 'Done, a wolf.' }).waitFor({ timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    assert.deepEqual(await snapshot(page), SET, 'after answering the card');
    // the request that writes carries them (the first request only asked the questions)
    const written = JSON.stringify(studio.requests.find((r) => JSON.stringify(r).includes('My answers to your questions')));
    assert.match(written, /PASTE-READY ENTITY TEXT/);
    assert.match(written, /3000/, 'the length target reached the prompt');
    // 3. regenerate
    studio.push({ match: 'Build me', reply: 'Another wolf.' });
    await page.getByRole('button', { name: /Regenerate/ }).last().click();
    await page.locator('#wb-chat-log', { hasText: 'Another wolf.' }).waitFor({ timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    assert.deepEqual(await snapshot(page), SET, 'after regenerate');
    // 4. a new chat
    await page.getByRole('button', { name: 'New chat' }).click();
    await page.waitForTimeout(400);
    assert.deepEqual(await snapshot(page), SET, 'in a new chat');
    // 5. reload: the project's saved copy (the browser copy is cleared to prove the server holds it)
    await page.waitForTimeout(900);
    const saved = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/wb-settings')).json();
    assert.equal(saved.settings.composer.creativity, 'inventive');
    assert.equal(saved.settings.composer.length_words, 3000);
    await page.evaluate(() => { try { localStorage.clear(); } catch (e) { /* none */ } });
    await page.goto('about:blank');
    await W.openWorkbench(page, pid);
    await page.waitForFunction(() => document.getElementById('wb-creativity').value === 'inventive', null, { timeout: 10000 });
    assert.deepEqual(await snapshot(page), SET, 'after a reload');
    await W.shot(page, 'wb42-options-reload-' + look.name);
    // 6. Reset options
    await page.locator('#wb-opts > summary').click().catch(() => {});
    await page.click('#wb-options-reset');
    const reset = await snapshot(page);
    assert.equal(reset.paste, 'false'); assert.equal(reset.ask, 'false'); assert.equal(reset.creativity, 'gaps'); assert.equal(reset.format, 'structured'); assert.equal(reset.length, '0');
    await page.waitForTimeout(900);
    await page.goto('about:blank');
    await W.openWorkbench(page, pid);
    await page.waitForTimeout(600);
    assert.equal((await snapshot(page)).creativity, 'gaps', 'the reset was saved too');
    assert.deepEqual(page.__problems, []);
  });
}

test('a long target shows the estimate, and the section job writes ONE draft with progress (mock model), 390 px', { skip: pre.skip }, async () => {
  studio.reset();
  const OUT = '{"items": ["Overview", "Structure", "Hooks", "Secrets"]}';
  const sec = (k) => '## Section ' + k + '\nThe text of section ' + k + ' goes on for a few words about the barracks and its garrison.';
  // the list asked for after each section and the last check are answered apart from the queued sections
  studio.push({ match: 'You note what one section', repeat: true, reply: { facts: ['The barracks hold forty.'], names: ['Orrin'] } }, { match: 'You proofread a long wiki text', repeat: true, reply: { issues: [] } });
  studio.push({ reply: OUT }, { reply: sec(1) }, { reply: sec(2) }, { reply: sec(3) }, { reply: sec(4) });
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  const pid = await W.makeProject(page, gw.base, 'Long job');
  await W.openWorkbench(page, pid);
  await page.locator('#wb-opts > summary').click();
  await page.selectOption('#wb-length', 'custom');
  await page.fill('#wb-length-words', '2400');
  await page.dispatchEvent('#wb-length-words', 'input');
  await page.selectOption('#wb-length-mode', 'sections');
  await page.waitForFunction(() => /words/.test(document.getElementById('wb-length-est').textContent) && /section/i.test(document.getElementById('wb-length-est').textContent), null, { timeout: 10000 });
  await W.shot(page, 'wb42-estimate-phone');
  const start = page.locator('#wb-long-start');
  await start.waitFor({ state: 'visible' });
  assert.ok((await start.boundingBox()).height >= 40);
  await page.fill('#wb-chat-input', 'the Barracks of Lattis');
  await start.click();
  await page.locator('.wb-long textarea').waitFor();
  await page.locator('.wb-long .wb-batch-go').click();
  await page.locator('.wb-long .wb-batch-status', { hasText: /4 of 4 sections written/ }).waitFor({ timeout: 40000 });
  await W.shot(page, 'wb42-long-progress-phone');
  const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
  const drafts = list.changes.filter((c) => c.action === 'create');
  assert.equal(drafts.length, 1, 'one draft');
  const b = drafts[0].payload.body;
  assert.ok(b.indexOf('## Section 1') < b.indexOf('## Section 4'));
  assert.notEqual(drafts[0].payload.visible_to_players, true);
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(page.__problems, []);
});

test('a cut-off entity text offers Continue writing; a text far from the target offers Shorter / Longer, 390 px', { skip: pre.skip }, async () => {
  studio.reset();
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  const pid = await W.makeProject(page, gw.base, 'Length bar');
  await W.openWorkbench(page, pid);
  await page.click('#wb-paste-ready');
  await page.locator('#wb-opts > summary').click();
  await page.selectOption('#wb-length', 'custom');
  await page.fill('#wb-length-words', '1000');
  await page.dispatchEvent('#wb-length-words', 'input');
  // a short answer (about 12 words against 1000)
  studio.push({ match: 'barracks', reply: '```nd-text field: description\n## Overview\nThe barracks hold forty soldiers who rotate at dusk.\n```' });
  await page.fill('#wb-chat-input', 'Write the barracks');
  await page.click('#wb-chat-send');
  const bar = page.locator('.wb-length-bar');
  await bar.waitFor({ timeout: 20000 });
  assert.match(await bar.innerText(), /shorter than the 1000/);
  assert.equal(await bar.getByRole('button', { name: 'Longer' }).count(), 1);
  assert.equal(await bar.getByRole('button', { name: 'Shorter' }).count(), 0);
  assert.ok((await bar.getByRole('button', { name: 'Longer' }).boundingBox()).height >= 44);
  await W.shot(page, 'wb42-length-bar-phone');
  // Longer: the target goes up (160%) and the answer is asked again
  studio.push({ match: 'barracks', reply: '```nd-text field: description\n## Overview\nA longer text.\n```' });
  await bar.getByRole('button', { name: 'Longer' }).click();
  await page.waitForFunction(() => document.getElementById('wb-length-words').value === '1600');
  await page.locator('#wb-chat-log', { hasText: 'A longer text.' }).waitFor({ timeout: 20000 });
  assert.ok(/about 1600 words/.test(JSON.stringify(studio.requests[studio.requests.length - 1])), 'the new target reached the prompt');
  await page.waitForSelector('#wb-chat-send:not([disabled])');
  // a cut-off block: Continue writing
  studio.push({ match: 'barracks', reply: '```nd-text field: description\n## Overview\nThe barracks hold forty soldiers who' });
  await page.fill('#wb-chat-input', 'Write the barracks again');
  await page.click('#wb-chat-send');
  const cont = page.getByRole('button', { name: 'Continue writing' });
  await cont.waitFor({ timeout: 20000 });
  studio.push({ match: 'Continue writing', reply: 'rotate at dusk.\n```' });
  await cont.click();
  await page.locator('#wb-chat-log', { hasText: 'rotate at dusk.' }).waitFor({ timeout: 20000 });
  assert.deepEqual(page.__problems, []);
});

test('WB-27: the options panel, estimate and long-text form fit 360x740 without sideways scroll and with 44 px targets', { skip: pre.skip }, async () => {
  studio.reset();
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  await page.setViewportSize({ width: 360, height: 740 });
  const pid = await W.makeProject(page, gw.base, 'Small phone');
  await W.openWorkbench(page, pid);
  await page.locator('#wb-opts > summary').click();
  await page.selectOption('#wb-length', 'custom');
  await page.fill('#wb-length-words', '6000');
  await page.dispatchEvent('#wb-length-words', 'input');
  await page.selectOption('#wb-length-mode', 'sections');
  await page.locator('#wb-long-start').waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('#wb-long-start').click();
  await page.locator('.wb-long textarea').waitFor();
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], 'something is wider than the screen');
  for (const sel of ['#wb-long-start', '#wb-options-reset', '#wb-paste-ready', '#wb-ask-first', '.wb-long .wb-batch-go']) assert.ok((await page.locator(sel).first().boundingBox()).height >= 44, sel + ' is under 44 px');
  assert.equal(await page.locator('.wb-long .wb-batch-status').getAttribute('aria-live'), 'polite');
  await W.shot(page, 'wb27-small-phone');
  assert.deepEqual(page.__problems, []);
});
