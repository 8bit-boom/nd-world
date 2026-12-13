// MIC-21: dictation into the AI Chat and Workbench composers. Talking fills the box; nothing is ever sent.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const H = require('./harness.js');
const { makeWav } = require('./wav.js');

const pre = H.prerequisites();
let studio, gw, browser;
const clips = () => studio.calls.filter((c) => c.filename !== 'nd-health-check.wav');

before(async () => {
  if (pre.skip) return;
  studio = await H.startMockStudio(() => ({ text: 'roll for initiative' }));
  gw = await H.startGateway({ studioUrl: studio.url });
  // two seconds of talking, then silence (the file does not loop)
  browser = await H.launch(pre.pw, H.writeWav(makeWav([{ speech: 2 }, { silence: 30 }])), { noloop: true });
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

// the page's own POSTs: dictation must make no request but the transcription
function watchPosts(page) {
  const posts = [];
  page.on('request', (r) => { if (r.method() === 'POST') posts.push(new URL(r.url()).pathname); });
  return posts;
}

test('hands-free dictation fills the AI chat box after a pause and sends nothing', { skip: pre.skip }, async () => {
  const before = clips().length;
  const page = await H.openPage(browser, gw.base);
  await page.goto('/ai');
  await page.waitForSelector('#ai-mic-btn');
  const posts = watchPosts(page);
  await page.click('#ai-mic-btn');
  assert.equal(await page.getAttribute('#ai-mic-btn', 'aria-pressed'), 'true');
  await page.waitForFunction(() => /roll for initiative/i.test(document.getElementById('ai-input').value), null, { timeout: 20000 });
  assert.equal(await page.inputValue('#ai-input'), 'Roll for initiative');
  assert.equal(clips().length - before >= 1, true);
  // nothing was sent: the only POST is the transcription
  assert.deepEqual([...new Set(posts)], ['/api/stt/transcribe']);
  // a second click stops listening
  await page.click('#ai-mic-btn');
  await page.waitForFunction(() => document.getElementById('ai-mic-btn').getAttribute('aria-pressed') === 'false');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});

test('Esc cancels without inserting', { skip: pre.skip }, async () => {
  const before = clips().length;
  const page = await H.openPage(browser, gw.base);
  await page.goto('/ai');
  await page.waitForSelector('#ai-mic-btn');
  await page.click('#ai-mic-btn');
  await page.waitForFunction(() => document.getElementById('ai-mic-btn').getAttribute('aria-pressed') === 'true');
  await new Promise((r) => setTimeout(r, 800));   // the speaker is mid-sentence
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.getElementById('ai-mic-btn').getAttribute('aria-pressed') === 'false');
  await new Promise((r) => setTimeout(r, 3000));
  assert.equal(await page.inputValue('#ai-input'), '');
  assert.equal(clips().length, before, 'the clip in progress was thrown away, not transcribed');
  await page.context().close();
});

test('the workbench composer has a working mic', { skip: pre.skip }, async () => {
  const { DatabaseSync } = require('node:sqlite');
  for (let i = 0; i < 40; i++) {
    let db;
    try {
      db = new DatabaseSync(path.join(gw.dir, 'world.db'));
      db.exec("INSERT OR IGNORE INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'Dictation project', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')");
      break;
    } catch (e) { if (!/locked|busy/i.test(String(e.message))) throw e; Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100); }
    finally { if (db) try { db.close(); } catch (e) { /* closed */ } }
  }
  const page = await H.openPage(browser, gw.base);
  await page.goto('/workbench');
  await page.waitForSelector('#wb-chat-mic');
  await page.waitForFunction(() => !document.getElementById('wb-chat-input').disabled);
  const posts = watchPosts(page);
  await page.click('#wb-chat-mic');
  await page.waitForFunction(() => /roll for initiative/i.test(document.getElementById('wb-chat-input').value), null, { timeout: 20000 });
  assert.equal(await page.inputValue('#wb-chat-input'), 'Roll for initiative');
  assert.equal(posts.some((p) => /chat|turn|send/.test(p) && p !== '/api/stt/transcribe'), false, JSON.stringify(posts));
  await page.click('#wb-chat-mic');
  assert.deepEqual(page.__errors || [], []);
  await page.context().close();
});
