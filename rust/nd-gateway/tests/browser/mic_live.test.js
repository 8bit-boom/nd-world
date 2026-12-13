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
  await page.waitForFunction(() => /segment 2/.test(document.getElementById('live-transcript-text').textContent), null, { timeout: 25000 });
  // the list: a timestamp in front of each paragraph, built from the segments the server reported
  const shown = await page.textContent('#live-transcript-text');
  assert.match(shown, /\[0:00:0\d\] segment 1/);
  const paras = await page.$$eval('#live-transcript-text > div', (ds) => ds.map((d) => d.textContent));
  assert.ok(paras.length >= 2, 'one paragraph per segment: ' + JSON.stringify(paras));
  await page.waitForFunction(() => /safe on the server|saved/.test(document.getElementById('live-record-status').textContent), null, { timeout: 25000 });
  // "safe on the server" comes first; the last segment finishes a moment later
  let rows = [];
  for (let i = 0; i < 60; i++) { rows = dbRows(); if (rows.length >= 2 && rows.every((r) => r.status === 'done')) break; await new Promise((r) => setTimeout(r, 500)); }
  assert.ok(rows.length >= 2 && rows.every((r) => r.status === 'done'), JSON.stringify(rows));
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('segments end in pauses', { skip: pre.skip }, async () => {
  delayMs = 0;
  const before = dbRows().length;
  // speech bursts of 5.5 s with 0.8 s pauses and a target of 4 s: a timer cut would land at 4 s in the middle of a burst;
  // waiting for the pause puts every cut after the burst ends (5.5 s + the 0.5 s pause)
  const spec = [];
  for (let i = 0; i < 30; i++) spec.push({ speech: 5.5 }, { silence: 0.8 });
  const b2 = await H.launch(pre.pw, H.writeWav(makeWav(spec)));
  try {
    const page = await H.openPage(b2, gw.base, { tuning: { chunkSeconds: 4 } });
    const calls0 = studio.calls.length;
    await record(page, 28);
    let rows = [];
    for (let i = 0; i < 60; i++) { rows = dbRows().slice(before); if (rows.length >= 3 && rows.every((r) => r.status === 'done')) break; await new Promise((r) => setTimeout(r, 500)); }
    assert.ok(rows.length >= 3, JSON.stringify(rows));
    // the last segment is whatever was left when Stop was pressed
    for (const r of rows.slice(0, -1)) assert.ok(r.duration_ms >= 5500 && r.duration_ms < 24000, 'cut in a pause, not at the 4 s timer: ' + JSON.stringify(rows));
    assert.ok(studio.calls.length - calls0 >= 3);
    assert.deepEqual(page.__errors || [], []);
    await page.context().close();
  } finally { await b2.close(); }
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

test('re-transcribing with another model and deleting the audio from the session page', { skip: pre.skip }, async () => {
  delayMs = 0;
  const before = dbRows().length;
  const page = await H.openPage(browser, gw.base, { tuning: { chunkSeconds: 4 } });
  await record(page, 6);
  let rows = [];
  for (let i = 0; i < 60; i++) { rows = dbRows().slice(before); if (rows.length >= 2 && rows.every((r) => r.status === 'done')) break; await new Promise((r) => setTimeout(r, 500)); }
  assert.ok(rows.length >= 2 && rows.every((r) => r.status === 'done'), JSON.stringify(rows));
  await page.waitForSelector('#live-retranscribe-btn', { timeout: 20000 });
  const calls0 = studio.calls.length;
  page.once('dialog', (d) => d.accept('large-v3'));
  await page.click('#live-retranscribe-btn');
  for (let i = 0; i < 60 && studio.calls.length < calls0 + rows.length; i++) await new Promise((r) => setTimeout(r, 250));
  assert.ok(studio.calls.slice(calls0).every((c) => c.model === 'large-v3'), JSON.stringify(studio.calls.slice(calls0).map((c) => c.model)));
  for (let i = 0; i < 60; i++) { rows = dbRows().slice(before); if (rows.every((r) => r.status === 'done')) break; await new Promise((r) => setTimeout(r, 500)); }
  await page.waitForFunction(() => /segment/.test(document.getElementById('live-transcript-text').textContent) && !/waiting for the transcription/.test(document.getElementById('live-transcript-text').textContent), null, { timeout: 20000 });
  // delete the audio, keep the transcript
  page.once('dialog', (d) => d.accept());
  await page.click('#live-audio-delete-btn');
  await page.waitForFunction(() => getComputedStyle(document.getElementById('live-audio-status')).display === 'none', null, { timeout: 15000 });
  const kept = await page.textContent('#live-transcript-text');
  assert.match(kept, /segment/, 'the transcript stays: ' + JSON.stringify(kept));
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

// MIC-20: bookmarks and quick notes while recording
test('pressing M while recording adds a bookmark', { skip: pre.skip }, async () => {
  delayMs = 0;
  const { DatabaseSync } = require('node:sqlite');
  const marks = () => {
    for (let i = 0; i < 40; i++) {
      let db;
      try { db = new DatabaseSync(path.join(gw.dir, 'world.db')); return db.prepare('SELECT kind, text, recording_id FROM live_marks WHERE game_session_id = 701 ORDER BY id').all(); }
      catch (e) { if (!/locked|busy|no such table/i.test(String(e.message))) throw e; Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100); }
      finally { if (db) try { db.close(); } catch (e) { /* closed */ } }
    }
    return [];
  };
  const before = marks().length;
  const page = await H.openPage(browser, gw.base, { tuning: { chunkSeconds: 30 } });
  await page.goto('/sessions/701');
  await page.click('#live-record-btn');
  await page.waitForFunction(() => document.getElementById('live-mic-label') && document.getElementById('live-mic-label').textContent.length > 0, null, { timeout: 15000 });
  assert.equal(await page.isVisible('#live-mark-row'), true);
  await page.locator('body').click({ position: { x: 2, y: 2 } });
  await page.keyboard.press('m');
  await page.waitForFunction(() => /marked/.test(document.getElementById('live-mark-status').textContent), null, { timeout: 5000 });
  // typing an "m" in the note box is not a mark; N focuses the box, Enter saves a note
  await page.keyboard.press('n');
  assert.equal(await page.evaluate(() => document.activeElement && document.activeElement.id), 'live-note-input');
  await page.keyboard.type('ambush at the bridge');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => /note added/.test(document.getElementById('live-mark-status').textContent), null, { timeout: 5000 });
  await page.click('#live-record-btn');
  let rows = [];
  for (let i = 0; i < 40 && rows.length < before + 2; i++) { rows = marks(); await new Promise((r) => setTimeout(r, 250)); }
  const mine = rows.slice(before);
  assert.equal(mine.length, 2, JSON.stringify(rows));
  assert.deepEqual(mine.map((r) => r.kind), ['bookmark', 'note']);
  assert.equal(mine[1].text, 'ambush at the bridge');
  assert.match(mine[0].recording_id, /^[0-9a-f]{32}$/);
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
