// TH-14: a theme file in a Workbench answer (```nd-theme) gets "Preview as theme": it becomes this person's draft, checked like any import; nothing is live.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const ANSWER = 'Here is a look.\n\n```nd-theme\n{"v": 2, "name": "Tide", "bg": "#04161a", "text": "#d6ecec", "ambience": "fog"}\n```';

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
  test('Preview as theme makes a draft and changes nothing live, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'sea theme', reply: ANSWER });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Theme ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Write a sea theme');
    await page.click('#wb-chat-send');
    const bar = page.locator('.wb-theme-bar');
    await bar.locator('button').click({ timeout: 20000 });
    await bar.locator('a', { hasText: 'Open the theme page' }).waitFor({ timeout: 20000 });
    await W.shot(page, 'th14-workbench-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    const d = gw.db();
    const draft = d.prepare('SELECT theme_json FROM world_theme_drafts').all();
    const live = d.prepare('SELECT theme_json FROM worlds WHERE id = 1').get();
    d.prepare('DELETE FROM world_theme_drafts').run();
    d.close();
    assert.equal(JSON.parse(draft[0].theme_json).name, 'Tide');
    assert.equal(live.theme_json, null);
    await page.context().close();
  });
}
