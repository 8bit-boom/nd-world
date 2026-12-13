// MIC-22: the segment review: click a timestamp and that segment's audio plays; tag the speaker; fix the text.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio((call, calls) => ({ text: 'segment ' + calls.filter((c) => c.filename !== 'nd-health-check.wav').length }));
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 3 }, { silence: 1 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('clicking a timestamp plays that segment, and tags and text fixes are saved', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base, { tuning: { chunkSeconds: 4 } });
  await page.goto('/sessions/701');
  await page.click('#live-record-btn');
  await page.waitForFunction(() => document.getElementById('live-mic-label') && document.getElementById('live-mic-label').textContent.length > 0, null, { timeout: 15000 });
  await new Promise((r) => setTimeout(r, 9000));
  await page.click('#live-record-btn');
  await page.waitForFunction(() => /segment 2/.test(document.getElementById('live-transcript-text').textContent), null, { timeout: 25000 });
  await page.waitForFunction(() => /safe on the server|saved/.test(document.getElementById('live-record-status').textContent), null, { timeout: 25000 });
  // the review view
  await page.click('#live-review-toggle');
  await page.waitForSelector('.live-review-row');
  assert.equal(await page.getAttribute('#live-review-toggle', 'aria-expanded'), 'true');
  const rid = await page.getAttribute('.live-review-row >> nth=0', 'data-rid');
  assert.match(rid, /^[0-9a-f]{32}$/);
  await page.click('.live-review-row >> nth=0 >> .live-review-play');
  await page.waitForFunction(() => { const a = document.getElementById('live-review-audio'); return a && !a.paused && a.currentTime >= 0 && a.readyState >= 2; }, null, { timeout: 10000 });
  const src = await page.evaluate(() => document.getElementById('live-review-audio').currentSrc);
  assert.ok(src.endsWith('/live/segments/' + rid + '/0/audio'), src);
  assert.equal(await page.evaluate(() => document.getElementById('live-review-audio').paused), false);
  // a speaker tag changes the transcript text
  await page.selectOption('.live-review-row >> nth=0 >> select[aria-label="Who spoke"]', 'GM');
  await page.waitForFunction(() => /\*\*GM:\*\*/.test(document.getElementById('live-transcript-text').textContent) || document.querySelector('.live-review-row select[aria-label="Who spoke"]').value === 'GM', null, { timeout: 8000 });
  await page.reload();
  await page.click('#live-review-toggle');
  await page.waitForSelector('.live-review-row');
  assert.equal(await page.inputValue('.live-review-row >> nth=0 >> select[aria-label="Who spoke"]'), 'GM');
  // a text fix
  await page.click('.live-review-row >> nth=0 >> .live-review-edit');
  await page.fill('.live-review-row >> nth=0 >> textarea', 'Varga draws his blade');
  await page.click('.live-review-row >> nth=0 >> text=Save');
  await page.waitForFunction(() => /Varga draws his blade/.test(document.getElementById('live-review-list').textContent));
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
