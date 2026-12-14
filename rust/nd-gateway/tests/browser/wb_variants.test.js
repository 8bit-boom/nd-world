// AQ-10: answer variants in a real browser: three takes as tabs, keyboard navigation, Use this, Combine, Regenerate this one,
// Make more like this, at 1280 px and 390 px, dark and light (no console errors, no sideways page scroll).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const V1 = 'Label: Steady\nA shield wall at the gate.';
const V2 = 'Label: Sneaky\nAn ambush in the alley.';
const V3 = 'Label: Loud\nThe watch is called and bluffed.';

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

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

// Three takes on the screen.
async function threeTakes(look, name) {
  studio.reset();
  studio.push({ reply: V1 }, { reply: V2 }, { reply: V3 });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.selectOption('#wb-variants-pick', '3');
  await page.fill('#wb-chat-input', 'How do the guards hold the gate?');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.querySelectorAll('.wb-vtab').length === 3 && !document.querySelector('.wb-vtab[disabled]'), null, { timeout: 20000 });
  return { page, pid };
}

const tabs = (page) => page.locator('.wb-vtab').allInnerTexts();

for (const look of W.LOOKS) {
  test('three takes as tabs, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await threeTakes(look, 'Variants ' + look.name);
    assert.deepEqual(await tabs(page), ['A · Steady', 'B · Sneaky', 'C · Loud']);
    assert.equal(await page.locator('.wb-vtab[aria-selected=true]').count(), 1);
    assert.match(await page.locator('.wb-vpanel').innerText(), /A shield wall at the gate\./);
    assert.equal(await page.locator('.wb-vtab[role=tab]').count(), 3);
    assert.equal(await page.locator('.wb-vpanel[role=tabpanel]').count(), 1);
    await clean(page, look.name + ' tabs');
    await W.shot(page, 'variants-tabs-' + look.name);
    // the second tab, by click
    await page.click('.wb-vtab:nth-child(2)');
    assert.match(await page.locator('.wb-vpanel').innerText(), /An ambush in the alley\./);
    // Use this marks the tab and the button turns into "✓ Used"
    await page.getByRole('button', { name: 'Use this' }).click();
    await page.waitForFunction(() => /✓ Used/.test(document.querySelector('.wb-vactions').innerText));
    assert.deepEqual(await tabs(page), ['A · Steady', 'B · Sneaky ✓', 'C · Loud']);
    await clean(page, look.name + ' used');
    await W.shot(page, 'variants-used-' + look.name);
    await page.context().close();
  });
}

test('arrow keys, Home and End move between the tabs and keep focus on a tab', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[0], 'Variants keys');
  await page.locator('.wb-vtab[aria-selected=true]').focus();
  await page.keyboard.press('ArrowRight');
  assert.match(await page.locator('.wb-vpanel').innerText(), /ambush/);
  assert.equal(await page.evaluate(() => document.activeElement.className.includes('wb-vtab') && document.activeElement.textContent), 'B · Sneaky', 'focus follows');
  await page.keyboard.press('End');
  assert.match(await page.locator('.wb-vpanel').innerText(), /watch is called/);
  await page.keyboard.press('ArrowRight');   // wraps
  assert.match(await page.locator('.wb-vpanel').innerText(), /shield wall/);
  await page.keyboard.press('ArrowLeft');   // wraps back
  assert.match(await page.locator('.wb-vpanel').innerText(), /watch is called/);
  await page.keyboard.press('Home');
  assert.match(await page.locator('.wb-vpanel').innerText(), /shield wall/);
  // only the selected tab is in the tab order
  assert.equal(await page.locator('.wb-vtab[tabindex="0"]').count(), 1);
  await page.context().close();
});

test('the chosen take survives a reload and is what the next question builds on', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[0], 'Variants reload');
  await page.click('.wb-vtab:nth-child(3)');
  await page.getByRole('button', { name: 'Use this' }).click();
  await page.waitForFunction(() => /✓ Used/.test(document.querySelector('.wb-vactions').innerText));
  await page.reload();
  await page.waitForSelector('.wb-vtab');
  assert.deepEqual(await tabs(page), ['A · Steady', 'B · Sneaky', 'C · Loud ✓']);
  studio.push({ reply: 'The captain fears the loud plan.' });
  const before = studio.requests.length;
  await page.fill('#wb-chat-input', 'And what does the captain fear?');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('The captain fears the loud plan.'));
  const hist = JSON.stringify(studio.requests.slice(before)[0].messages);
  assert.ok(hist.includes('The watch is called and bluffed') && !hist.includes('shield wall'), 'the chosen take is the history: ' + hist.slice(0, 500));
  await page.context().close();
});

test('Regenerate this one rewrites only that tab', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[2], 'Variants regen');
  await page.click('.wb-vtab:nth-child(3)');
  studio.push({ reply: 'Label: Quieter\nSilent alarms, no watch called.' });
  await page.getByRole('button', { name: 'Regenerate this one' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.wb-vtab')].some((t) => /Quieter/.test(t.textContent)), null, { timeout: 20000 });
  assert.deepEqual(await tabs(page), ['A · Steady', 'B · Sneaky', 'C · Quieter']);
  assert.match(await page.locator('.wb-vpanel').innerText(), /Silent alarms/);
  await page.click('.wb-vtab:nth-child(2)');
  assert.match(await page.locator('.wb-vpanel').innerText(), /An ambush in the alley\./, 'the other tabs stay');
  assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('REWRITE ONE ANSWER')));
  await clean(page, 'regenerate');
  await W.shot(page, 'variants-regenerated-phone-dark');
  await page.context().close();
});

test('Combine joins the ticked takes into one new question', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[0], 'Variants combine');
  assert.equal(await page.locator('.wb-vcombine').isVisible(), false, 'no Combine button until two are ticked');
  await page.locator('.wb-vpicks label').nth(0).locator('input').check();
  assert.equal(await page.locator('.wb-vcombine').isVisible(), false, 'one tick is not enough');
  await page.locator('.wb-vpicks label').nth(2).locator('input').check();
  assert.equal(await page.locator('.wb-vcombine').innerText(), 'Combine A+C');
  await W.shot(page, 'variants-combine-desktop-dark');
  studio.push({ reply: 'A shield wall, and the watch bluffed from behind it.' });
  const before = studio.requests.length;
  await page.locator('.wb-vcombine').click();
  await page.waitForFunction(() => document.getElementById('wb-chat-log').innerText.includes('the watch bluffed from behind it'));
  const msgs = studio.requests[before].messages;
  const last = msgs[msgs.length - 1];   // the new question: only the ticked takes (the history may still show all three)
  assert.equal(last.role, 'user');
  assert.ok(last.content.includes('Combine these variants into one answer') && last.content.includes('Variant A — Steady') && last.content.includes('A shield wall at the gate') && last.content.includes('Variant C — Loud') && last.content.includes('The watch is called and bluffed') && !last.content.includes('An ambush in the alley'), last.content.slice(0, 500));
  await clean(page, 'combine');
  await page.context().close();
});

test('More like this asks for three more takes in the spirit of this one', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[0], 'Variants more');
  await page.click('.wb-vtab:nth-child(2)');
  studio.push({ reply: 'Label: Rooftops\nArchers wait on the roofs.' }, { reply: 'Label: Cellar\nThey come up through the cellar.' }, { reply: 'Label: Barge\nThey float in under the bridge.' });
  const before = studio.requests.length;
  await page.getByRole('button', { name: 'More like this' }).click();
  await page.waitForFunction(() => document.querySelectorAll('.wb-variants').length === 2 && [...document.querySelectorAll('.wb-variants')[1].querySelectorAll('.wb-vtab')].length === 3 && ![...document.querySelectorAll('.wb-vtab')].some((t) => t.disabled), null, { timeout: 20000 });
  const sent = JSON.stringify(studio.requests[before]);
  assert.ok(sent.includes('Write 3 more variants') && sent.includes('Sneaky') && sent.includes('An ambush in the alley'), sent.slice(0, 500));
  assert.equal(studio.requests.length - before, 3, 'three more requests, one per take');
  const second = await page.locator('.wb-variants').nth(1).locator('.wb-vtab').allInnerTexts();
  assert.deepEqual(second, ['A · Rooftops', 'B · Cellar', 'C · Barge']);
  await clean(page, 'more like this');
  await page.context().close();
});

test('a take that failed shows a warning on its tab, and the rest still work', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ reply: V1 }, { reply: { status: 500, body: { error: { message: 'the model fell over' } } } }, { reply: V3 });
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  const pid = await W.makeProject(page, gw.base, 'Variants error');
  await W.openWorkbench(page, pid);
  await page.selectOption('#wb-variants-pick', '3');
  await page.fill('#wb-chat-input', 'Hold the gate');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.querySelectorAll('.wb-vtab').length >= 2 && !document.querySelector('.wb-vtab[disabled]'), null, { timeout: 25000 });
  const t = await tabs(page);
  assert.ok(t.some((x) => x.includes('⚠')) || t.length === 2, 'the failed take is marked or left out: ' + t.join(' | '));
  assert.match(t[0], /Steady/);
  await page.context().close();
});
