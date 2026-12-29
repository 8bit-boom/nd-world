// A panel that reloads while another tab is open stays out of sight (an applied change once laid Drafts & Changes over the conversation).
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

test('reloading a panel does not show it over the chat', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  const pid = await W.makeProject(page, gw.base, 'panels');
  await W.openWorkbench(page, pid);
  await page.waitForSelector('#project-chat-editor', { state: 'visible' });
  const loaders = ['loadProjectChanges', 'loadProjectSources', 'loadProjectMedia', 'loadProjectSchedule', 'loadProjectReports'];
  const shown = () => page.evaluate(() => [...document.querySelectorAll('[data-wb-section]')].filter((e) => e.offsetParent).map((e) => e.dataset.wbSection));
  await page.evaluate(async ([names, id]) => { for (const n of names) if (typeof window[n] === 'function') await window[n](id); }, [loaders, pid]);
  assert.deepEqual([...new Set(await shown())], ['chat']);
  // on its own tab it is shown, and stays shown after a reload
  await page.click('#project-workbench-tabs [data-wb-panel="changes"]');
  await page.evaluate((id) => window.loadProjectChanges(id), pid);
  assert.deepEqual(await shown(), ['changes']);
});
