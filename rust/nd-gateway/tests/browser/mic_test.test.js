// The pre-session mic test: the checklist after the test seconds, and the A/B of presets through the mock Studio.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio((call, calls) => ({ text: 'preset text ' + calls.length }));
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 40, maxHz: 7000 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('the test shows a checklist after the test seconds', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base, { tuning: { testSeconds: 3, abSeconds: 1, abLeadSeconds: 0 } });
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#nd-mic-device');
  await page.getByRole('button', { name: /Test microphone/ }).click();
  await page.waitForFunction(() => document.querySelectorAll('#nd-mic-summary li').length >= 2, null, { timeout: 15000 });
  const lines = await page.$$eval('#nd-mic-summary li', (ls) => ls.map((l) => l.textContent));
  assert.match(lines[0], /Opened/);
  assert.ok(lines.some((l) => /Noise floor|noisy/.test(l)), JSON.stringify(lines));
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('the A/B test transcribes three clips through the mock', { skip: pre.skip }, async () => {
  const before = studio.calls.length;
  const page = await H.openPage(browser, gw.base, { tuning: { testSeconds: 3, abSeconds: 1, abLeadSeconds: 0 } });
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#nd-mic-ab-btn');
  await page.click('#nd-mic-ab-btn');
  await page.waitForFunction(() => document.querySelectorAll('#nd-mic-ab-table button[data-preset]').length === 3, null, { timeout: 40000 });
  const rows = await page.$$eval('#nd-mic-ab-table tr', (trs) => trs.slice(1).map((t) => [...t.cells].map((c) => c.textContent)));
  assert.equal(rows.length, 3);
  for (const r of rows) assert.match(r[1], /^preset text \d$/);
  const seen = studio.calls.slice(before);
  assert.equal(seen.length, 3);
  assert.ok(seen.every((c) => c.model && c.filename), JSON.stringify(seen.map((c) => c.model)));
  // the winner is remembered
  await page.click('#nd-mic-ab-table button[data-preset="speakerphone"]');
  assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem('ndMic:v1')).preset), 'speakerphone');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('the session page has a Test mic link that opens the panel and starts the test', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base, { tuning: { testSeconds: 3 } });
  await page.goto('/sessions/701');
  await page.click('#live-test-mic-link');
  await page.waitForSelector('[aria-label="Microphone settings"] #nd-mic-summary');
  await page.waitForFunction(() => document.querySelectorAll('#nd-mic-summary li').length >= 2, null, { timeout: 15000 });
  await page.context().close();
});
