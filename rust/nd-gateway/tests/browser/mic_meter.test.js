// Meter v2 through the Settings panel's Test button: no recording, no upload. The studio preset keeps the browser's own processing off, so the
// spectrum the meter reads is the file's.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio();
  gw = await H.startGateway({ studioUrl: studio.url });
});
after(async () => {
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function withTone(spec, fn) {
  const browser = await H.launch(pre.pw, H.writeWav(makeWav(spec)));
  try {
    const page = await H.openPage(browser, gw.base, { init: () => { try { localStorage.setItem('ndMic:v1', JSON.stringify({ preset: 'studio', overrides: {} })); } catch (e) { /* ok */ } } });
    await page.goto('/settings#mic-settings');
    await page.waitForSelector('#nd-mic-device');
    await page.getByRole('button', { name: /Test microphone/ }).click();
    await fn(page);
    assert.deepEqual(page.__errors || [], []);
  } finally { await browser.close(); }
}

const readQuality = (page, re) => page.waitForFunction((src) => { const e = document.getElementById('nd-mic-quality'); return e && new RegExp(src).test(e.textContent); }, re.source, { timeout: 15000 });

test('narrow-band audio reads as phone-call quality', { skip: pre.skip }, async () => {
  await withTone([{ speech: 8, maxHz: 3400 }], async (page) => {
    await readQuality(page, /Phone-call/);
    const opened = await page.textContent('#nd-mic-quality');
    assert.match(opened, /Bluetooth hands-free/);
  });
});

test('full-band audio reads as full quality', { skip: pre.skip }, async () => {
  await withTone([{ speech: 8, maxHz: 15000 }], async (page) => {
    await readQuality(page, /Full quality/);
  });
});

test('7 kHz audio reads as wide-band', { skip: pre.skip }, async () => {
  await withTone([{ speech: 8, maxHz: 7000 }], async (page) => {
    await readQuality(page, /Wide-band/);
    assert.equal(await page.$('[data-badge="clipping"]'), null, 'normal speech is not clipping');
  });
});

test('clipped bursts show the clipping badge', { skip: pre.skip }, async () => {
  await withTone([{ clip: 6 }], async (page) => {
    await page.waitForSelector('[data-badge="clipping"]', { timeout: 15000 });
    assert.match(await page.textContent('[data-badge="clipping"]'), /CLIPPING/);
  });
});

test('the meter bar and the dB readout move with the sound', { skip: pre.skip }, async () => {
  await withTone([{ speech: 8, maxHz: 7000 }], async (page) => {
    await page.waitForFunction(() => { const m = document.querySelector('.nd-mic-panel'); return m && /-?\d+ dB|-∞ dB/.test(m.textContent) && !/-∞ dB/.test(m.textContent); }, null, { timeout: 15000 });
    const shown = await page.evaluate(() => document.querySelector('.nd-mic-panel').textContent.match(/(-?\d+) dB/)[1]);
    assert.ok(Number(shown) > -60 && Number(shown) < 0, 'dB readout ' + shown);
    // the opened device is shown, with the sample rate the browser reports
    assert.match(await page.textContent('.nd-mic-panel'), /Opened: .*Fake/);
  });
});
