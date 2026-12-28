// The "Automatic backup failed" banner: readable, and Dismiss removes it and keeps it away. Needs no restic: the failed run is written directly.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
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

test('Dismiss hides the failure banner, also after a reload', { skip: pre.skip }, async () => {
  const dir = path.join(gw.dir, 'auto_backup');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'config.json'), JSON.stringify({ destinations: [{ id: 'ab12', name: 'DESKTOP-TEST', kind: 'local', enabled: true }] }));
  for (const [i, look] of [W.LOOKS[0], W.LOOKS[W.LOOKS.length - 1]].entries()) {
    fs.writeFileSync(path.join(dir, 'state.json'), JSON.stringify({ destinations: { ab12: { at: 100 + i, failures: 1 } } }));
    const page = await W.openLook(browser, gw, look);
    await page.goto('/export/auto-backup');
    page.__problems.length = 0;
    await page.waitForSelector('.nd-backup-warning');
    await W.shot(page, 'backup-warning-' + i);
    await page.click('.nd-backup-dismiss');
    await page.waitForSelector('.nd-backup-warning', { state: 'detached' });
    await page.reload();
    assert.equal(await page.locator('.nd-backup-warning').count(), 0);
    await page.context().close();
  }
});
