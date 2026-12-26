// The Automatic backups page in a real browser, against the real gateway with the real restic and rclone (ND_RESTIC / ND_RCLONE or PATH): passphrase,
// a folder destination, test, back up now, list, restore a world as a new one. Desktop and phone, dark and light; no console errors, no sideways scroll.
// Skips where Playwright, Chromium, the gateway binary or the two programs are missing.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const W = require('./wb_harness.js');

function has(name) {
  try { execFileSync(process.env['ND_' + name.toUpperCase()] || name, ['version'], { stdio: 'ignore' }); return true; } catch (e) { return false; }
}
const pre = W.prerequisites();
const skip = pre.skip || (has('restic') && has('rclone') ? false : 'restic / rclone are not installed');
let studio, gw, browser, away;

before(async () => {
  if (skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  away = fs.mkdtempSync(path.join(os.tmpdir(), 'nd-ab-away-'));
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
  if (away) fs.rmSync(away, { recursive: true, force: true });
});

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
}

test('set up, back up and restore a world from the page', { skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/export');
  await page.click('a[href="/export/auto-backup"]');
  await page.waitForSelector('#ab-pass-make', { state: 'visible' });
  // the Export page before it asks for things this test world does not have (a snapshot folder, a Studio)
  page.__problems.length = 0;
  await page.click('#ab-pass-make');
  await page.waitForSelector('#ab-pass-value:not(:empty)');
  const secret = await page.locator('#ab-pass-value').innerText();
  assert.ok(await page.locator('#ab-pass-confirm').isDisabled(), 'confirm waits for the tick');
  await page.check('#ab-pass-saved');
  await page.click('#ab-pass-confirm');
  await page.waitForSelector('#ab-pass-done', { state: 'visible' });
  assert.ok(!(await page.content()).includes(secret), 'the passphrase is gone from the page');

  // the steps for the two services the owner uses are on the page
  assert.match(await page.locator('.ab-help[data-help="dropbox"]').innerText(), /rclone authorize "dropbox"/);
  await page.selectOption('#ab-kind', 'onedrive');
  assert.match(await page.locator('.ab-help[data-help="onedrive"]').innerText(), /rclone authorize "onedrive"/);
  assert.equal(await page.locator('#ab-fields [name="field:drive_id"]').count(), 1);
  assert.equal(await page.locator('#ab-fields [name="field:drive_type"]').count(), 1);
  await W.shot(page, 'autobackup-1-onedrive');

  await page.selectOption('#ab-kind', 'local');
  await page.fill('#ab-form [name="name"]', 'USB disk');
  await page.fill('#ab-form [name="path"]', path.join(away, 'repo'));
  await page.click('#ab-form button[type="submit"]');
  await page.waitForSelector('#ab-list li');
  await page.getByRole('button', { name: 'Test connection' }).click();
  await page.waitForFunction(() => /first run makes the repository/.test(document.querySelector('.ab-test').textContent));
  await page.click('#ab-run');
  await page.waitForFunction(() => /The backup finished/.test(document.getElementById('ab-result').textContent), null, { timeout: 90000 });
  await page.waitForFunction(() => /Last backup succeeded/.test(document.getElementById('ab-list').textContent));

  // a reduced copy says so everywhere
  await page.getByRole('button', { name: 'Change' }).click();
  await page.waitForFunction(() => /[0-9] (B|KB|MB|GB)/.test(document.getElementById('ab-estimate-size').textContent));
  await page.selectOption('#ab-content', 'data');
  assert.match(await page.locator('[data-content="data"]').innerText(), /Left out: all pictures/);
  assert.ok(await page.locator('#ab-content-changed').isVisible());
  await W.shot(page, 'autobackup-4-content');
  await page.click('#ab-form button[type="submit"]');
  await page.waitForSelector('#ab-no-complete', { state: 'visible' });
  await page.locator('#ab-list').getByRole('button', { name: 'Back up now' }).click();
  await page.waitForFunction(() => /Partial backup:/.test(document.getElementById('ab-list').textContent), null, { timeout: 90000 });
  assert.ok(!(await page.locator('#ab-list').innerText()).includes('Everything is backed up.'));
  assert.match(await page.locator('#ab-result').innerText(), /partial backup/);

  await page.getByRole('button', { name: 'Show backups' }).click();
  await page.waitForSelector('#ab-snapshots li');
  await page.getByRole('button', { name: 'Restore as a new world' }).first().click();
  await page.waitForFunction(() => /A new world was made/.test(document.getElementById('ab-result').textContent), null, { timeout: 90000 });
  assert.match(await page.locator('#ab-snapshots').innerText(), /Partial backup:/);
  await W.shot(page, 'autobackup-2-restored');
  await clean(page, 'desktop');
});

test('find a NAS on the network and fill the form from it', { skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  // the search itself is tested in Rust against real servers; here its answer is given, with a name that is not markup
  await page.route('**/api/backups/auto/discover', (route) => route.request().method() === 'POST'
    ? route.fulfill({ json: { ok: true, complete: true, searched: 254, found: [{ address: '192.168.1.10', port: 5005, name: '<img src=x>nas', service: 'WebDAV', confirmed: true, note: '', same_machine: true, fields: { url: 'http://192.168.1.10:5005' } }] } })
    : route.fulfill({ json: { ok: true, subnets: ['192.168.1.0/24'] } }));
  await page.goto('/export/auto-backup');
  await page.waitForSelector('#ab-list li');
  assert.ok(await page.locator('#ab-find').isHidden(), 'no search for a cloud service');
  await page.selectOption('#ab-kind', 'webdav');
  await page.waitForFunction(() => document.getElementById('ab-subnet').value === '192.168.1.0/24');
  await page.click('#ab-find-go');
  await page.waitForSelector('#ab-found li');
  assert.equal(await page.locator('#ab-found img').count(), 0, 'a name is text');
  await page.getByRole('button', { name: 'Use this' }).click();
  assert.equal(await page.inputValue('#ab-fields [name="field:url"]'), 'http://192.168.1.10:5005');
  assert.equal(await page.inputValue('#ab-form [name="name"]'), '<img src=x>nas');
  assert.ok(await page.locator('#ab-same').isVisible());
  await W.shot(page, 'autobackup-3-find');
  await clean(page, 'find');
});

for (const look of W.LOOKS.slice(1)) {
  test('the page fits: ' + look.name, { skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/export/auto-backup');
    await page.waitForSelector('#ab-list li');
    await W.shot(page, 'autobackup-' + look.name);
    await clean(page, look.name);
  });
}
