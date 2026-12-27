// The owner: "there is only one profile, it also should try to identify the LLM model and change profiles accordingly". The Sampling panel names the model
// Studio has loaded, picks its profile (or says there is none), lets the GM pick one by hand, and its boxes are readable. Desktop and phone.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const LOADED = 'unsloth/Qwen3.8-27B-GGUF';

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio([], LOADED);
  gw = await W.startWorld(studio);
  // Settings still names another model: what Studio holds is what counts
  const d = gw.db();
  d.prepare("UPDATE app_settings SET llm_model = 'unsloth/Inkling-2-Mini-GGUF'").run();
  d.close();
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

const answered = (page, word) => page.locator('#wb-chat-log', { hasText: word }).waitFor({ timeout: 20000 });

for (const look of W.LOOKS) {
  test('the profile follows the loaded model and can be chosen, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.setFallback('first');
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Profile ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Who rules the gate?');
    await page.click('#wb-chat-send');
    await answered(page, 'first');
    await page.reload();
    await page.waitForSelector('#wb-chat-input');
    await page.locator('#wb-sampling > summary').click();
    await page.waitForFunction(() => /Profile: Qwen3\.8/.test(document.getElementById('wb-s-model').textContent), null, { timeout: 15000 });
    assert.match(await page.textContent('#wb-s-model'), /unsloth\/Qwen3\.8-27B-GGUF \(loaded in Studio/);
    const options = await page.locator('#wb-s-profile option').allTextContents();
    assert.match(options[0], /^Automatic \(Qwen3\.8\)/);
    assert.ok(options.length >= 6, options.join(', '));
    // every placeholder fits its box
    const cut = await page.$$eval('.wb-sampling-grid input', (inputs) => inputs.filter((i) => {
      const c = document.createElement('canvas').getContext('2d'); const s = getComputedStyle(i);
      c.font = s.font || (s.fontSize + ' ' + s.fontFamily);
      return c.measureText(i.placeholder).width > i.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) + 1;
    }).map((i) => i.id + ' ' + i.placeholder + ' ' + i.clientWidth));
    assert.deepEqual(cut, [], 'placeholders cut off');
    await W.shotOf(page, '#wb-sampling', 'profile-auto-' + look.name);
    const id = await page.locator('#wb-s-profile option', { hasText: 'Inkling' }).first().getAttribute('value');
    await page.selectOption('#wb-s-profile', id);
    await page.waitForFunction(() => /chosen by hand: Inkling/.test(document.getElementById('wb-s-model').textContent), null, { timeout: 15000 });
    await page.reload();
    await page.waitForSelector('#wb-chat-input');
    await page.locator('#wb-sampling > summary').click();
    await page.waitForFunction((v) => document.getElementById('wb-s-profile').value === v, id, { timeout: 15000 });
    studio.reset();
    studio.setFallback('second');
    await page.fill('#wb-chat-input', 'And who else?');
    await page.click('#wb-chat-send');
    await answered(page, 'second');
    assert.equal(studio.requests[studio.requests.length - 1].top_k, 0, "Inkling's sampling is sent");
    await page.selectOption('#wb-s-profile', 'auto');
    await page.waitForFunction(() => /Profile: Qwen3\.8/.test(document.getElementById('wb-s-model').textContent));
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    assert.deepEqual(page.__problems, []);
  });
}
