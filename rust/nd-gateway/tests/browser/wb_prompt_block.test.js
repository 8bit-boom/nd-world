// The owner asked the Workbench for an image prompt: it came as one endless scrolling line, and a "Karlund · possible duplicate · Create" card was offered.
// Code blocks wrap and have a Copy button, and a request for a prompt stages no entity. Desktop and phone.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const PROMPT = 'Karlund, a vertical city that grows level upon level into the sky, terraces of rusted iron and lantern light, ' .repeat(5).trim() + ' --ar 2:3';
const ANSWER = 'Here is the prompt.\n\n```text\n' + PROMPT + '\n```\n```nd-draft\n{"kind":"location","name":"Karlund","body":"A city."}\n```';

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
  test('an image prompt wraps, can be copied and makes no draft, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'krea', reply: ANSWER });
    const page = await W.openLook(browser, gw, look);
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']).catch(() => {});
    const pid = await W.makeProject(page, gw.base, 'Prompt ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'give me krea 2 prompt of Karlund, but make it a city that grows by levels into sky');
    await page.click('#wb-chat-send');
    await page.waitForSelector('.wb-code-copy', { timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    assert.equal(await page.locator('.wb-draft-chip').count(), 0, 'no entity card');
    const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    assert.deepEqual(list.changes, []);
    const size = await page.locator('.wb-code pre').first().evaluate((e) => ({ scroll: e.scrollWidth, width: e.clientWidth, height: e.getBoundingClientRect().height, line: parseFloat(getComputedStyle(e).lineHeight) || 20 }));
    assert.ok(size.scroll <= size.width + 1, 'the block scrolls sideways ' + JSON.stringify(size));
    assert.ok(size.height > size.line * 3, 'the long line wrapped ' + JSON.stringify(size));
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await W.shot(page, 'prompt-block-' + look.name);
    await page.locator('.wb-code-copy').first().click();
    await page.waitForFunction(() => document.querySelector('.wb-code-copy').textContent === 'Copied');
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), PROMPT);
    assert.deepEqual(page.__problems, []);
  });
}
