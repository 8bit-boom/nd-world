// The live recorder against the real gateway: segments are stored on the server first and transcribed later, so the page can be closed.
// Thresholds are shortened through window.__ndMicTuning.chunkSeconds.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;
let delayMs = 0;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio((call, calls) => ({ text: 'segment ' + calls.filter((c) => c.filename !== 'nd-health-check.wav').length, delayMs }));   // the pre-flight check is not a segment
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 3 }, { silence: 1 }])));
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

// the gateway writes to the same file: a locked database is read again a moment later
const dbRows = () => {
  const { DatabaseSync } = require('node:sqlite');
  for (let i = 0; i < 40; i++) {
    let db;
    try {
      db = new DatabaseSync(path.join(gw.dir, 'world.db'));
      return db.prepare('SELECT seg_index, status, attempts, duration_ms FROM live_segments ORDER BY id').all();
    } catch (e) {
      if (!/locked|busy/i.test(String(e.message))) throw e;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
    } finally { if (db) try { db.close(); } catch (e) { /* closed */ } }
  }
  throw new Error('the database stayed locked');
};

async function record(page, seconds) {
  await page.goto('/sessions/701');
  await page.click('#live-record-btn');
  await page.waitForFunction(() => document.getElementById('live-mic-label') && document.getElementById('live-mic-label').textContent.length > 0, null, { timeout: 15000 });
  await new Promise((r) => setTimeout(r, seconds * 1000));
  await page.click('#live-record-btn');
}

test('a live recording stores segments and the transcript fills from the server', { skip: pre.skip }, async () => {
  delayMs = 0;
  const page = await H.openPage(browser, gw.base, { tuning: { chunkSeconds: 4 } });
  await record(page, 10);
  await page.waitForFunction(() => /segment 1/.test(document.getElementById('live-transcript-text').textContent), null, { timeout: 25000 });
  await page.waitForFunction(() => /safe on the server|saved/.test(document.getElementById('live-record-status').textContent), null, { timeout: 25000 });
  // "safe on the server" comes first; the last segment finishes a moment later
  let rows = [];
  for (let i = 0; i < 60; i++) { rows = dbRows(); if (rows.length >= 2 && rows.every((r) => r.status === 'done')) break; await new Promise((r) => setTimeout(r, 500)); }
  assert.ok(rows.length >= 2 && rows.every((r) => r.status === 'done'), JSON.stringify(rows));
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('closing the tab after stop loses nothing', { skip: pre.skip }, async () => {
  delayMs = 3000;
  const before = dbRows().length;
  const page = await H.openPage(browser, gw.base, { tuning: { chunkSeconds: 4 } });
  await record(page, 9);
  await page.waitForFunction(() => /safe on the server/.test(document.getElementById('live-record-status').textContent), null, { timeout: 25000 });
  await page.context().close();   // the page is gone while Studio is still working
  const deadline = Date.now() + 30000;
  let rows = [];
  while (Date.now() < deadline) {
    rows = dbRows().slice(before);
    if (rows.length >= 2 && rows.every((r) => r.status === 'done')) break;
    await new Promise((r) => setTimeout(r, 500));
  }
  assert.ok(rows.length >= 2 && rows.every((r) => r.status === 'done'), JSON.stringify(rows));
  delayMs = 0;
});
