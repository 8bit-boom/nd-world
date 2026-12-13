// The pure part of the "After the session" box (static/js/live-pipeline.js).
const { test } = require('node:test');
const assert = require('node:assert/strict');
const P = require('../../../static/js/live-pipeline.js');

test('describe shows phase, progress and the names to check', () => {
  const idle = P.describe(null);
  assert.equal(idle.state, 'idle');
  assert.equal(idle.canContinue, false);
  const running = P.describe({ status: 'running', phase: 'classify', total: 12, done: 5, note: '', names_to_check: [['warga orlof', 'Varga Orlov']], cleaned_chars: 900 });
  assert.equal(running.running, true);
  assert.match(running.line, /Labelling the segments · 5 of 12/);
  assert.deepEqual(running.progress, { done: 5, total: 12 });
  assert.equal(running.canCancel, true);
  assert.equal(running.canContinue, false);
  assert.deepEqual(running.names, [{ heard: 'warga orlof', name: 'Varga Orlov' }]);
  assert.equal(running.hasCleaned, true);
  const waiting = P.describe({ status: 'running', phase: 'wait', note: '3 segments are still being transcribed' });
  assert.match(waiting.line, /Waiting for the transcription · 3 segments are still being transcribed/);
  assert.equal(waiting.progress, null);
});

test('a finished, stopped or failed run says so and offers Continue when it can', () => {
  const done = P.describe({ status: 'done', phase: 'done', cleaned_chars: 10, duplicates_dropped: 2, job_id: 7, room_note: { pin_id: 1 } });
  assert.match(done.line, /^Done/);
  assert.match(done.line, /2 repeated passages left out/);
  assert.match(done.line, /recap job #7 finished/);
  assert.match(done.line, /Campaign Room/);
  assert.equal(done.canContinue, false);
  const err = P.describe({ status: 'error', error: 'The recap job #7 failed: no model', job_id: 7 });
  assert.match(err.line, /^Stopped: The recap job #7 failed/);
  assert.equal(err.canContinue, true);
  assert.equal(err.error, 'The recap job #7 failed: no model');
  assert.equal(P.describe({ status: 'interrupted' }).canContinue, true);
  assert.match(P.describe({ status: 'cancelled', phase: 'recap' }).line, /Cancelled/);
});

test('polling is quick in front, slow hidden, and stops when the run is over', () => {
  assert.equal(P.pollDelay({ status: 'running' }, false), 3000);
  assert.equal(P.pollDelay({ status: 'running' }, true), 10000);
  assert.equal(P.pollDelay({ status: 'done' }, false), 0);
  assert.equal(P.pollDelay(null, false), 0);
});

test('the request carries the box choices, defaults clean and recap on', () => {
  assert.deepEqual(P.requestBody({}), { clean: true, classify: false, recap: true, room_note: false, recap_skip_table_talk: false, model: '' });
  assert.deepEqual(P.requestBody({ classify: true, skipTable: true, recap: false, model: 'm' }), { clean: true, classify: true, recap: false, room_note: false, recap_skip_table_talk: true, model: 'm' });
});
