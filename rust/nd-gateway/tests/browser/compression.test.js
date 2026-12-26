// What the compression plan added to pages, in a real browser against the real gateway: the storage card, the cold-storage archive (made and deleted), the
// earlier-conversions list on Import and the settings page. Desktop and phone; no console errors, no sideways scroll. Skips like the other browser tests.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
const skip = pre.skip || false;
let studio, gw, browser;

before(async () => {
  if (skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function fits(page, selector, what) {
  const box = await page.locator(selector).boundingBox();
  assert.ok(box && box.x >= -1 && box.x + box.width <= page.viewportSize().width + 1, what + ' is wider than the screen ' + JSON.stringify(box));
}

for (const [i, look] of [[0, W.LOOKS[0]], [1, W.LOOKS[W.LOOKS.length - 1]]]) {
  test(`export, import and settings (${i})`, { skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/export');
    await page.waitForSelector('#cold-make:not([disabled])');
    await page.waitForSelector('#cold-source', { state: 'visible' });
    page.__problems.length = 0;
    await page.selectOption('#cold-part', 'custom');
    assert.ok(await page.locator('#cold-custom').isVisible());
    await page.selectOption('#cold-part', '0');
    await page.click('#cold-make');
    await page.waitForSelector('#cold-archive', { state: 'visible', timeout: 60000 });
    assert.ok((await page.locator('#cold-parts a').count()) >= 2);
    await page.click('#cold-check');
    await page.waitForFunction(() => /unchanged/.test(document.getElementById('cold-message').textContent));
    await fits(page, '#cold-card', 'the archive card');
    await page.locator('#cold-card').scrollIntoViewIfNeeded();
    await W.shot(page, `cold-${i}`);
    let asked = '';
    page.once('dialog', (d) => { asked = d.message(); d.accept(); });
    await page.click('#cold-delete');
    await page.waitForSelector('#cold-form', { state: 'visible' });
    assert.match(asked, /cannot be undone here\. \(/);
    assert.deepEqual(page.__problems, [], 'export: console errors');

    for (const url of ['/import', '/settings']) {
      await page.goto(url);
      await page.waitForLoadState('networkidle');
      const o = await W.overflow(page);
      assert.ok(o.scrollWidth <= o.clientWidth + 1, url + ' scrolls sideways ' + JSON.stringify(o));
    }
    assert.deepEqual(page.__problems, [], 'import and settings: console errors');
  });
}
