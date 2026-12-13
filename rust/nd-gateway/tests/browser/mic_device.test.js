// Device choice: the panel lists the fake inputs and remembers the choice by label; the live recorder opens the chosen device.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio();
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 20, maxHz: 7000 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('the panel lists the fake inputs and remembers the choice by label', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base);
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#nd-mic-device');
  // labels are empty until the microphone has been allowed once
  const allow = page.getByRole('button', { name: /Allow microphone/ });
  if (await allow.isVisible().catch(() => false)) await allow.click();
  await page.waitForFunction(() => [...document.querySelectorAll('#nd-mic-device option')].some((o) => /Fake Audio Input 2/.test(o.textContent)));
  const labels = await page.$$eval('#nd-mic-device option', (os) => os.map((o) => o.textContent));
  assert.ok(labels.some((l) => /Fake Audio Input 1/.test(l)), JSON.stringify(labels));
  assert.ok(labels.some((l) => /Fake Audio Input 2/.test(l)), JSON.stringify(labels));
  await page.selectOption('#nd-mic-device', { label: labels.find((l) => /Fake Audio Input 2/.test(l)) });
  await page.reload();
  await page.waitForSelector('#nd-mic-device');
  await page.waitForFunction(() => /Fake Audio Input 2/.test((document.querySelector('#nd-mic-device').selectedOptions[0] || {}).textContent || ''));
  const prefs = await page.evaluate(() => JSON.parse(localStorage.getItem('ndMic:v1')));
  assert.match(prefs.label, /Fake Audio Input 2/);
  assert.equal(prefs.preset, 'laptop');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('the live recorder opens the chosen device and shows its label', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base, { init: () => { try { localStorage.setItem('liveSaveAudio', '0'); } catch (e) { /* ok */ } } });
  // remember Fake Audio Input 2 the way the panel does
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#nd-mic-device');
  const allow = page.getByRole('button', { name: /Allow microphone/ });
  if (await allow.isVisible().catch(() => false)) await allow.click();
  await page.waitForFunction(() => [...document.querySelectorAll('#nd-mic-device option')].some((o) => /Fake Audio Input 2/.test(o.textContent)));
  const label2 = await page.$$eval('#nd-mic-device option', (os) => os.map((o) => o.textContent).find((l) => /Fake Audio Input 2/.test(l)));
  await page.selectOption('#nd-mic-device', { label: label2 });
  await page.goto('/sessions/701');
  await page.click('#live-record-btn');
  await page.waitForFunction(() => /Fake Audio Input 2/.test(document.getElementById('live-mic-label').textContent), null, { timeout: 15000 });
  const text = await page.textContent('#live-mic-label');
  assert.match(text, /Laptop or phone mic/);
  // asking for mono and a low bitrate: the stream is one channel
  const info = await page.evaluate(() => { const t = window.__ndTracks[window.__ndTracks.length - 1]; return t.getSettings(); });
  assert.equal(info.channelCount, 1);
  assert.equal(await page.isVisible('#live-alert'), false, 'no warning: it IS the chosen device');
  await page.click('#live-record-btn');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
