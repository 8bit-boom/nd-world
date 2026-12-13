// The live recording's pure decisions (static/js/live-health.js).
const { test } = require('node:test');
const assert = require('node:assert/strict');
require('../../../static/js/live-health.js');
const H = globalThis.ndLiveHealth;

test('summarize says saved only when nothing is waiting', () => {
  const idle = H.summarize({ recording: false, recordedSec: 125, chunksWaiting: 0, queuedSec: 0 });
  assert.equal(idle.level, 'ok');
  assert.match(idle.text, /transcribed and saved/);
  const waiting = H.summarize({ recording: false, recordedSec: 125, chunksWaiting: 2, queuedSec: 120, speed: 2 });
  assert.equal(waiting.level, 'warn');
  assert.doesNotMatch(waiting.text, /transcribed and saved/);
  const uploading = H.summarize({ recording: false, recordedSec: 125, uploading: true });
  assert.doesNotMatch(uploading.text, /transcribed and saved/);
  const failed = H.summarize({ recording: false, recordedSec: 125, failedChunks: 1, failedSec: 60 });
  assert.equal(failed.level, 'bad');
  assert.match(failed.text, /NOT saved/);
  const finalizing = H.summarize({ finalizing: true, recordedSec: 10 });
  assert.match(finalizing.text, /finishing the last chunk/);
});

test('silence monitor fires once after the threshold and recovers', () => {
  const m = H.createSilenceMonitor({ thresholdRms: 0.004, silentAfterSec: 150 });
  assert.equal(m.push(0.0001, 0).silent, false);
  assert.equal(m.push(0.0001, 100000).silent, false);
  const hit = m.push(0.0001, 150000);
  assert.equal(hit.silent, true);
  assert.equal(hit.justBecameSilent, true);
  assert.equal(m.push(0.0001, 160000).justBecameSilent, false);
  const back = m.push(0.2, 170000);
  assert.equal(back.silent, false);
  assert.equal(back.justRecovered, true);
});

test('reconnect delays are 1,2,3 s then 15 s', () => {
  assert.deepEqual([1, 2, 3, 4, 50].map(H.reconnectDelayMs), [1000, 2000, 3000, 15000, 15000]);
  assert.equal(H.RECONNECT_ATTEMPTS, 123);
});

test('detectPause needs more than the grace', () => {
  assert.equal(H.detectPause(0, 15000).paused, false);
  assert.deepEqual(H.detectPause(0, 60000), { paused: true, seconds: 60 });
  assert.equal(H.detectPause(0, 20000, 30000).paused, false);
});

test('storeKey round-trips through parseStoreKey', () => {
  const key = H.storeKey(701, 'abc123', 7);
  assert.equal(key, '701:abc123:000007');
  assert.deepEqual(H.parseStoreKey(key), { sessionId: 701, recordingId: 'abc123', index: 7 });
  assert.equal(H.parseStoreKey('nonsense'), null);
});

test('a throttled tab whose audio clock kept running is not a pause', () => {
  // wall gap 60 s, the audio clock advanced 59 s: the page was throttled, not suspended
  assert.deepEqual(H.detectPauseByAudio(0, 60000, 100, 159), { paused: false, seconds: 0 });
});

test('a suspended computer is a pause', () => {
  assert.deepEqual(H.detectPauseByAudio(0, 60000, 100, 100.5), { paused: true, seconds: 60 });
});

test('no audio clock falls back to the wall clock', () => {
  assert.deepEqual(H.detectPauseByAudio(0, 60000, null, null), { paused: true, seconds: 60 });
  assert.deepEqual(H.detectPauseByAudio(0, 5000, null, null), { paused: false, seconds: 0 });
  assert.equal(H.detectPauseByAudio(0, 5000, 1, 1).paused, false, 'a short gap is never a pause');
});

test('after stop, server-side work alone says safe and closable', () => {
  const s = H.summarize({ recording: false, recordedSec: 300, chunksWaiting: 0, queuedSec: 0, uploading: false, serverWaitingSec: 120, serverWaitingChunks: 2, speed: 2 });
  assert.equal(s.level, 'busy');
  assert.match(s.text, /safe on the server/);
  assert.match(s.text, /2:00 still to transcribe/);
  assert.match(s.text, /about 1 min/);
  assert.match(s.text, /close this tab/);
  assert.doesNotMatch(s.text, /keep this page open/i);
  const done = H.summarize({ recording: false, recordedSec: 300, serverWaitingSec: 0, serverWaitingChunks: 0 });
  assert.match(done.text, /transcribed and saved/);
  const rec = H.summarize({ recording: true, recordedSec: 90, serverWaitingSec: 60, serverWaitingChunks: 1 });
  assert.match(rec.text, /1:00 safe on the server/);
});

test('browser-held chunks still say keep the page open', () => {
  const s = H.summarize({ recording: false, recordedSec: 300, chunksWaiting: 2, queuedSec: 120, speed: 2, serverWaitingSec: 60, serverWaitingChunks: 1 });
  assert.equal(s.level, 'warn');
  assert.match(s.text, /Keep this page open/);
  assert.doesNotMatch(s.text, /close this tab/);
  const up = H.summarize({ recording: false, recordedSec: 300, uploading: true, serverWaitingSec: 60, serverWaitingChunks: 1 });
  assert.match(up.text, /Keep this page open/);
  const off = H.summarize({ recording: false, recordedSec: 300, offline: true, chunksWaiting: 1, queuedSec: 60 });
  assert.match(off.text, /NOT on the server yet/);
});
