// The floating 📺 and 🐞 buttons stand at the end of the page: they never follow the screen over the content, on a computer as on a phone.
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

test('computer: in every Workbench layout the buttons lie under the page content and scroll with it', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  const pid = await W.makeProject(page, gw.base, 'buttons');
  await W.openWorkbench(page, pid);
  for (const name of ['classic', 'focus', 'studio', 'compact']) {
    await page.evaluate((n) => localStorage.setItem('nd-wb-layout-desktop', n), name);
    await page.reload();
    await page.waitForSelector('html[data-wb-layout="' + name + '"]');
    await page.waitForSelector('#project-chat-editor', { state: 'visible' });
    const at = () => page.evaluate(() => ['nd-stage-fab', 'nd-logger-toggle'].map((id) => { const r = document.getElementById(id).getBoundingClientRect(); return { doc: Math.round(r.top + scrollY), top: r.top, foot: document.querySelector('footer').getBoundingClientRect().top }; }));
    const before = await at();
    for (const b of before) assert.ok(b.top >= b.foot - 1, name + ': over the content ' + JSON.stringify(b));
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    assert.deepEqual((await at()).map((b) => b.doc), before.map((b) => b.doc), name + ': it followed the screen');
  }
});
