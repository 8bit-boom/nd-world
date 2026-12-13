// Device loss: reconnect to the SAME device, a loud fallback when it does not come back (and a way back), and pure digital silence.
// Thresholds are shortened through window.__ndMicTuning: the app code reads digitalSilenceSec, chunkSeconds, fallbackAfterSec, fallbackCheckSec.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw;
const TUNING = { digitalSilenceSec: 2, chunkSeconds: 5, fallbackAfterSec: 4, fallbackCheckSec: 2 };

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio();
  gw = await H.startGateway({ studioUrl: studio.url });
});
after(async () => {
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function withRecorder(wavSpec, opts, fn) {
  const browser = await H.launch(pre.pw, H.writeWav(makeWav(wavSpec)), { noloop: opts.noloop });
  try {
    const page = await H.openPage(browser, gw.base, { tuning: TUNING, init: H.HIDE_DEVICES_INIT });
    await H.chooseMic(page, 'Fake Audio Input 2');
    await page.goto('/sessions/701');
    await page.click('#live-record-btn');
    await page.waitForFunction(() => /Fake Audio Input 2/.test(document.getElementById('live-mic-label').textContent), null, { timeout: 15000 });
    await fn(page);
    await page.click('#live-record-btn').catch(() => {});
    assert.deepEqual(page.__errors || [], []);
  } finally { await browser.close(); }
}

const alertText = (page) => page.textContent('#live-alert');
const waitAlert = (page, re, timeout) => page.waitForFunction((src) => { const e = document.getElementById('live-alert'); return e && e.style.display !== 'none' && new RegExp(src, 'i').test(e.textContent); }, re.source, { timeout: timeout || 12000 });

test('an ended track reconnects to the same device and logs a gap', { skip: pre.skip }, async () => {
  await withRecorder([{ speech: 60 }], {}, async (page) => {
    await H.simulateUnplug(page);
    await waitAlert(page, /microphone is back/, 12000);
    assert.match(await page.textContent('#live-mic-label'), /Fake Audio Input 2/);
    // the gap is counted: a 'mic-lost' kind
    const gaps = await page.evaluate(() => _liveGaps.map((g) => g.kind));
    assert.deepEqual(gaps, ['mic-lost']);
  });
});

test('a device that does not come back falls back with a loud warning, and offers the way back', { skip: pre.skip }, async () => {
  await withRecorder([{ speech: 60 }], {}, async (page) => {
    await page.evaluate(() => { window.__ndHide = /Fake Audio Input 2/; });
    await H.simulateUnplug(page);
    await waitAlert(page, /did not come back/, 30000);
    assert.doesNotMatch(await page.textContent('#live-mic-label'), /Fake Audio Input 2/);
    assert.match(await alertText(page), /Fake Audio Input 2/);
    // the chosen device returns: the page offers to switch back, and does it on request
    await page.evaluate(() => { window.__ndHide = null; });
    await page.waitForSelector('#live-switch-back', { timeout: 12000 });
    await page.click('#live-switch-back');
    await page.waitForFunction(() => /Fake Audio Input 2/.test(document.getElementById('live-mic-label').textContent), null, { timeout: 10000 });
    await waitAlert(page, /Switched back/, 5000);
  });
});

test('digital silence raises the alert', { skip: pre.skip }, async () => {
  await withRecorder([{ speech: 2 }, { silence: 30 }], { noloop: true }, async (page) => {
    await waitAlert(page, /digital silence/, 15000);
    assert.match(await alertText(page), /muted on the device/);
  });
});

test('loud speech does not trigger the digital silence alert', { skip: pre.skip }, async () => {
  await withRecorder([{ speech: 30 }], {}, async (page) => {
    await new Promise((r) => setTimeout(r, 5000));
    const shown = await page.evaluate(() => { const e = document.getElementById('live-alert'); return e.style.display !== 'none' ? e.textContent : ''; });
    assert.doesNotMatch(shown, /digital silence/);
  });
});
