// MIC-23: the "After the session" box on the session page drives the server-side pipeline (clean, no recap here: the mock Studio has no chat model).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio(() => ({ text: 'The gate opened.' }));
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 2 }])));
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(path.join(gw.dir, 'world.db'));
  for (let i = 0; i < 2; i++) {
    db.exec("INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, started_at_ms, duration_ms, status, text, created_at, updated_at) VALUES (1, 701, '0123456789abcdef0123456789abcdef', " + i + ", " + i * 60000 + ", 60000, 'done', 'The gate opened.', 1, 1)");
  }
  db.close();
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('the pipeline box cleans the transcript and offers the download', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base);
  await page.goto('/sessions/701');
  await page.waitForSelector('#live-pipeline-start');
  await page.uncheck('#live-pipeline label:has-text("Write the recap") input');
  await page.click('#live-pipeline-start');
  await page.waitForFunction(() => /^Done/.test(document.getElementById('live-pipeline-line').textContent), null, { timeout: 20000 });
  const line = await page.textContent('#live-pipeline-line');
  assert.match(line, /1 repeated passage left out/);
  assert.equal(await page.isVisible('#live-pipeline-download'), true);
  const res = await page.request.get(gw.base + '/api/sessions/701/live/pipeline/cleaned.md');
  assert.equal(res.status(), 200);
  assert.equal((await res.text()).match(/gate opened/g).length, 1);
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
