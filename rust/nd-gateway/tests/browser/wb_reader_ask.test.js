// The owner: the phone is too cluttered when a question is asked. While a question waits, Menu, Bottom bar and Reader show the question: no "Continue work",
// no "Waiting for your answer" strip, no answer buttons or source tags; the card starts at its first line and the descriptions sit under their options.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const LONG = 'She can see in total darkness and read the lights of the upper tier, which gives her an edge in watching the city and ruling it quietly.';
const GOOD = { questions: [
  { question: 'What defines her current form and role in Lattis?', options: [{ label: 'Fungal Symbiote', description: LONG }, { label: 'Lattice Mind', description: LONG }] },
  { question: 'Who opposes her?', options: [{ label: 'The Guild', description: LONG }, { label: 'Nobody', description: '' }] },
] };

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio([], 'unsloth/Qwen3.8-27B-GGUF');
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

const seen = (page) => page.evaluate(() => {
  const shown = (s) => [...document.querySelectorAll(s)].some((e) => e.offsetParent && e.getBoundingClientRect().height > 2);
  const log = document.getElementById('wb-chat-log').getBoundingClientRect();
  const first = document.querySelector('.wb-ask legend').getBoundingClientRect();
  const label = document.querySelector('.wb-ask-opt .wb-ask-label').getBoundingClientRect();
  const desc = document.querySelector('.wb-ask-opt .wb-ask-desc').getBoundingClientRect();
  return {
    clutter: ['#wb-continue', '#wb-ask-strip', '#wb-chat-note', '#wb-modes', '#wb-tags', '.wb-msg-actions', '.wb-msg-meta', '.wb-evidence-check'].filter(shown),
    questionInView: first.top >= log.top - 1 && first.bottom <= log.bottom + 1,
    descUnder: desc.top >= label.bottom - 1,
  };
});

for (const [layout, look] of ['menu', 'bottom', 'reader'].flatMap((l) => [[l, W.LOOKS[2]], [l, W.LOOKS[3]]])) {
  test(layout + ' shows only the question while one waits, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Ask now', repeat: true, reply: JSON.stringify(GOOD) });
    const page = await W.openLook(browser, gw, look);
    await page.addInitScript((l) => localStorage.setItem('nd-wb-layout-phone', l), layout);
    await W.openWorkbench(page, await W.makeProject(page, gw.base, layout + ' ask ' + look.name));
    await page.evaluate(() => { const b = document.getElementById('wb-ask-first'); if (b.getAttribute('aria-pressed') !== 'true') b.click(); });
    await page.fill('#wb-chat-input', 'Write her entry');
    await page.click('#wb-chat-send');
    await page.locator('.wb-ask input[type=radio]').first().waitFor({ state: 'attached', timeout: 20000 });
    for (const when of ['asked', 'reopened']) {
      if (when === 'reopened') { await page.reload(); await page.locator('.wb-ask input[type=radio]').first().waitFor({ state: 'attached', timeout: 20000 }); }
      await page.waitForTimeout(1200);
      assert.deepEqual(await seen(page), { clutter: [], questionInView: true, descUnder: true }, when);
      await W.shot(page, layout + '-ask-' + look.name + '-' + when);
    }
    // dismissed: the rest of the page comes back
    await page.click('.wb-ask-dismiss');
    await page.waitForFunction(() => !document.querySelector('form.wb-ask:not(.wb-ask-done)'), null, { timeout: 20000 });
    await page.waitForFunction(() => { const a = document.querySelector('.wb-msg-actions'); return a && a.offsetParent; }, null, { timeout: 20000 });
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
