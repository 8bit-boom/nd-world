// Sources, citations and the options used: an answer lists what it was given and warns about what it cannot support, the question shows what was
// applied, and the Chronicler shows the sources it cites. 1280 and 390 px, light and dark.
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
  const d = gw.db();
  try {
    d.prepare("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate.', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00')").run();
  } finally { d.close(); }
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

const noSideways = async (page) => { const o = await W.overflow(page); assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o)); };

for (const look of W.LOOKS) {
  test('sources, warnings and the options used are shown, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.setFallback('The Iron Guild rules the north gate [S1]. The Iron Guild also owns a ship. It was said [S9].');
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Sources ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Who rules the north gate? The Iron Guild?');
    await page.press('#wb-chat-input', 'Enter');
    await page.waitForSelector('.wb-sources');
    const warning = await page.locator('.wb-evidence-check').innerText();
    assert.match(warning, /cite none: 1/);
    assert.match(warning, /S9/);
    await page.locator('.wb-sources > summary').click();
    assert.match(await page.locator('.wb-sources li').first().innerText(), /Iron Guild[\s\S]*players see it/);
    await page.reload();
    await page.waitForSelector('.wb-used');
    assert.match(await page.locator('.wb-used').first().innerText(), /^Used: Think: Off/);
    await noSideways(page);
    await page.locator('.wb-sources > summary').click();
    await W.shotOf(page, '.wb-msg-assistant', 'sources-workbench-' + look.name);
    await W.shotOf(page, '.wb-msg-user', 'sources-used-' + look.name);
    await page.goto('/chronicler');
    await page.fill('#chron-input', 'Iron Guild');
    await page.press('#chron-input', 'Enter');
    await page.waitForSelector('.chron-sources a[href^="/entity/"]');
    assert.match(await page.locator('.chron-sources > summary').innerText(), /Sources cited \(1\)/);
    await noSideways(page);
    await W.shot(page, 'sources-chronicler-' + look.name);
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
