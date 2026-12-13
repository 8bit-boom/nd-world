// Settings > Microphone > "Speech-to-text for this world": language, the Studio probe, the vocabulary switch.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  // this mock takes everything except a prompt
  studio = await H.startMockStudio((call) => (call.fields.prompt != null ? { status: 400, body: { error: { message: 'no prompt' } } } : { text: 'ok' }));
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 5 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('the GM sets the language, probes Studio and sees what it accepts', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base);
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#stt-language', { state: 'visible' });
  await page.selectOption('#stt-language', 'ru');
  await page.fill('#stt-extra-terms', 'Silver Wardens, Kessa Morn');
  await page.click('#stt-save-btn');
  await page.waitForFunction(() => /Saved/.test(document.getElementById('stt-saved').textContent));
  await page.click('#stt-probe-btn');
  await page.waitForFunction(() => /language accepted/.test(document.getElementById('stt-probe-out').textContent), null, { timeout: 30000 });
  const out = await page.textContent('#stt-probe-out');
  assert.match(out, /prompt not accepted/);
  assert.match(out, /not verified/, 'the page says it cannot tell whether Studio uses the field');
  // it is remembered on the server
  await page.reload();
  await page.waitForSelector('#stt-language', { state: 'visible' });
  await page.waitForFunction(() => document.getElementById('stt-language').value === 'ru');
  assert.equal(await page.inputValue('#stt-extra-terms'), 'Silver Wardens, Kessa Morn');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
