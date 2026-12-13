// MIC-26: the session page and the microphone panel on a phone (390 px): no sideways scroll, the panel is a bottom sheet, tap targets are big enough.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio(() => ({ text: 'ok' }));
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 2 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function phone() {
  const context = await browser.newContext({ permissions: ['microphone'], baseURL: gw.base, viewport: { width: 390, height: 844 } });
  const page = await context.newPage();
  await H.login(page, gw.base);
  return page;
}

test('the session page has no horizontal overflow at 390 px', { skip: pre.skip }, async () => {
  const page = await phone();
  await page.goto('/sessions/701');
  await page.waitForSelector('#live-record-btn');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth) <= 391, 'no sideways scroll');
  // the record and test buttons are comfortable to tap
  for (const sel of ['#live-record-btn', '#live-test-mic-link']) {
    const box = await page.locator(sel).boundingBox();
    assert.ok(box.height >= 39, sel + ' is ' + box.height + ' px high');
  }
  // the review and pipeline boxes do not widen the page either
  await page.click('#live-review-toggle');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth) <= 391, 'still none with the review open');
  await page.context().close();
});

test('the microphone panel is a bottom sheet on a phone and the meter is announced', { skip: pre.skip }, async () => {
  const page = await phone();
  await page.goto('/sessions/701');
  await page.waitForSelector('#live-record-btn-gear');
  await page.click('#live-record-btn-gear');
  const dlg = page.locator('[role=dialog][aria-label="Microphone settings"]');
  await dlg.waitFor();
  const box = await dlg.boundingBox();
  assert.ok(box.x <= 1 && box.width >= 388, JSON.stringify(box));
  assert.ok(Math.abs(box.y + box.height - 844) <= 2, 'sits at the bottom: ' + JSON.stringify(box));
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth) <= 391);
  // the test meter says what it measures
  await page.getByRole('button', { name: /Test microphone/ }).first().click().catch(() => {});
  await page.waitForSelector('[role=meter][aria-valuemin="-60"]', { timeout: 15000 });
  const now = await page.getAttribute('[role=meter]', 'aria-valuenow');
  assert.ok(Number.isFinite(Number(now)));
  await page.context().close();
});
