// The pure helpers of the Automatic backups page (static/js/auto-backup.js). Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const core = require('../../../static/js/auto-backup.js');

test('sizes are readable', () => {
  assert.equal(core.sizeText(0), '0 B');
  assert.equal(core.sizeText(2048), '2 KB');
  assert.equal(core.sizeText(5 * 1048576), '5.0 MB');
  assert.equal(core.sizeText(3 * 1073741824), '3.0 GB');
});

test('the latest run of a destination is told as success, failure or not yet', () => {
  assert.deepEqual(core.lastRun(null), [['Not backed up yet.', '', false]]);
  const good = core.lastRun({ at: 1000, ok: true, added_bytes: 2048, processed_bytes: 1048576 });
  assert.equal(good[0][0], 'Last backup succeeded:');
  assert.deepEqual(good.slice(1).map((r) => [r[0], r[1]]), [['Everything is backed up.', ''], ['New data stored:', '2 KB']]);
  const ru = JSON.parse(fs.readFileSync(path.join(__dirname, '../../../static/i18n/ru.json'), 'utf8'));
  for (const r of good.slice(1)) assert.ok(ru[r[0]], r[0]);
  const bad = core.lastRun({ at: 1000, ok: false, error: 'the share is gone', last_success: 10, check_error: 'pack damaged' });
  assert.deepEqual(bad.filter((r) => r[2]).map((r) => r[0]), ['Last backup failed:', '', 'The integrity check failed:']);
});

test('a partial backup is never told as "everything"', () => {
  const ru = JSON.parse(fs.readFileSync(path.join(__dirname, '../../../static/i18n/ru.json'), 'utf8'));
  for (const content of ['no_av', 'data']) {
    const rows = core.lastRun({ at: 1000, ok: true, added_bytes: 1, content, omitted_files: 3, omitted_bytes: 2048 });
    const labels = rows.map((r) => r[0]);
    assert.ok(!labels.includes('Everything is backed up.'), content);
    assert.ok(labels.includes('Partial backup:') && labels.includes(core.partial(content)));
    assert.deepEqual(rows.find((r) => r[0] === 'Files left out:'), ['Files left out:', '3 (2 KB)', true]);
    for (const l of labels) assert.ok(ru[l], l);
  }
});

test('every label of the page has a Russian text', () => {
  const ru = JSON.parse(fs.readFileSync(path.join(__dirname, '../../../static/i18n/ru.json'), 'utf8'));
  const js = fs.readFileSync(path.join(__dirname, '../../../static/js/auto-backup.js'), 'utf8');
  const labels = [...js.matchAll(/(?:line|say\("[\w-]+",|button|el\("\w+",|textContent =)\s*\(?\s*"([A-Z][^"]{2,})"/g)].map((m) => m[1]);
  assert.ok(labels.length > 15);
  assert.deepEqual(labels.filter((l) => !ru[l]), []);
});

test('the two halves together cover every file', () => {
  assert.deepEqual(core.covered(['all']), { complete: true, picturesMissing: false });
  assert.deepEqual(core.covered(['no_av', 'av']), { complete: true, picturesMissing: false });
  assert.deepEqual(core.covered(['no_av']), { complete: false, picturesMissing: false });
  assert.deepEqual(core.covered(['av', 'data']), { complete: false, picturesMissing: true });
  assert.equal(core.partial('av'), 'Only video, audio and recordings, with the database.');
});

test('a destination says what it does differently from the shared settings', () => {
  assert.deepEqual(core.ownRules({ schedule: null, keep: null }), []);
  assert.deepEqual(core.ownRules({ schedule: { mode: 'weekly', hour: 4, weekday: 6 }, keep: { daily: 1, weekly: 2, monthly: 0 } }),
    [['Own schedule: every week', '04:00'], ['Sunday', ''], ['Own retention (daily / weekly / monthly):', '1 / 2 / 0']]);
  assert.deepEqual(core.ownRules({ schedule: { mode: 'off', hour: 3, weekday: 0 } }), [['Own schedule: off', '']]);
});
