// Output language: "Answer in" stays after sending and after a reload, "This message only" goes back once sent, the chip by Send says which; the Entities
// tab has the same choice. 1280 and 390 px.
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
  test('the language choice is kept, sent and shown, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Language ' + look.name);
    await W.openWorkbench(page, pid);
    const openSettings = async () => {
      const set = page.locator('#wb-set-btn');
      if ((await set.isVisible()) && (await set.getAttribute('aria-expanded')) !== 'true') await set.click();
    };
    const closeSettings = async () => { if (await page.locator('.wb-drawer:not([hidden]) .wb-drawer-close').count()) await page.locator('.wb-drawer:not([hidden]) .wb-drawer-close').click(); };
    await openSettings();
    await page.selectOption('#wb-lang', 'de');
    await page.selectOption('#wb-lang-once', 'fr');
    await closeSettings();
    await page.waitForSelector('#wb-lang-chip:not([hidden])');
    assert.equal(await page.textContent('#wb-lang-chip'), 'FR');
    studio.push({ match: 'gate', reply: 'La porte.' });
    await page.fill('#wb-chat-input', 'Who holds the gate?');
    await page.click('#wb-chat-send');
    await page.locator('#wb-chat-log', { hasText: 'La porte.' }).waitFor({ timeout: 20000 });
    assert.match(JSON.stringify(studio.requests[studio.requests.length - 1]), /Write in French\./);
    assert.equal(await page.inputValue('#wb-lang-once'), '', 'one message only');
    assert.equal(await page.inputValue('#wb-lang'), 'de');
    assert.equal(await page.textContent('#wb-lang-chip'), 'DE');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await W.shot(page, 'language-' + look.name);
    await page.reload();
    await W.openWorkbench(page, pid);
    await page.waitForFunction(() => (document.getElementById('wb-lang') || {}).value === 'de');
    // the Entities tab shows and saves the same choice
    await page.goto('about:blank');
    await page.goto('/workbench?project=' + pid + '#entities');
    await page.click('#wb-ent-new');
    await page.click('#wb-ent-settings-line');
    assert.equal(await page.inputValue('#wb-ent-set-language'), 'de');
    await page.selectOption('#wb-ent-set-language', 'ru');
    await page.waitForFunction(() => document.getElementById('wb-lang').value === 'ru');
    await page.close();
  });
}
