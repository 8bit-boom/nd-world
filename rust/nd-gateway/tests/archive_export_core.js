// The pure helpers of the Export card (static/js/archive-export-core.js). Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const core = require('../../../static/js/archive-export-core.js');

const INC = { pictures: true, notes: true, clips: false, summary: false, transcripts: false, theme: false };

test('selectionPayload maps the form', () => {
  assert.deepEqual(core.selectionPayload({ what: 'all', layout: 'vault', audience: 'gm', include: INC }),
    { audience: 'gm', layout: 'vault', selection: {}, include: INC });
  assert.deepEqual(core.selectionPayload({ what: 'kind', kind: 'npc', tag: 'ignored', layout: 'tables', audience: 'players', include: INC }).selection, { kind: 'npc' });
  assert.deepEqual(core.selectionPayload({ what: 'folder', folder: ' Harbor/Docks ', kind: 'location', include: INC }).selection, { folder: 'Harbor/Docks', kind: 'location' });
  assert.deepEqual(core.selectionPayload({ what: 'tag', tag: 'pirates', include: INC }).selection, { tag: 'pirates' });
  assert.deepEqual(core.selectionPayload({ what: 'campaign', campaign_id: '3', include: INC }).selection, { campaign_id: 3 });
  assert.deepEqual(core.selectionPayload({ what: 'ids', ids: '4, 5 x 6', include: INC }).selection, { ids: [4, 5, 6] });
  const p = core.selectionPayload({ what: 'all', layout: 'bundle', audience: 'players', include: { clips: true } });
  assert.equal(p.layout, 'bundle');
  assert.equal(p.audience, 'players');
  assert.deepEqual(p.include, { pictures: false, notes: false, clips: true, summary: false, transcripts: false, theme: false });
});

test('an unknown audience is a GM copy and still carries the warning', () => {
  assert.equal(core.selectionPayload({ audience: 'whatever', include: INC }).audience, 'gm');
});

test('GM copy always carries the warning', () => {
  assert.match(core.warningFor('gm'), /GM-only text and hidden entities/);
  assert.match(core.warningFor(''), /Do not share it with players/);
  assert.equal(core.warningFor('players'), '');
});

test('estimateText says counts and size', () => {
  assert.equal(core.estimateText({ counts: { entities: 1 }, estimate_bytes: 500 }), '1 entity, about 500 B');
  assert.equal(core.estimateText({ counts: { entities: 12, pictures: 3, left_out: 2 }, estimate_bytes: 1258291 }), '12 entities, 3 pictures, about 1.2 MB (2 left out of this copy)');
});

test('the background choice is sent only when it is on', () => {
  assert.equal(core.selectionPayload({ include: INC }).background, undefined);
  assert.equal(core.selectionPayload({ include: INC, background: true }).background, true);
});

test('a job row says its state in one line', () => {
  const base = { file_name: 'w-vault.zip', layout: 'vault', audience: 'gm' };
  assert.equal(core.percent({ done: 50, total: 200 }), 25);
  assert.equal(core.percent({ done: 500, total: 200 }), 99, 'never 100 until it is done');
  assert.equal(core.percent({}), 0);
  assert.match(core.jobText({ ...base, status: 'running', done: 1, total: 4 }), /being made, 25%/);
  assert.match(core.jobText({ ...base, status: 'done', size: 2097152 }), /ready \(2\.0 MB\), kept for 24 hours/);
  assert.match(core.jobText({ ...base, status: 'cancelled' }), /cancelled/);
  assert.match(core.jobText({ ...base, status: 'expired' }), /file was deleted/);
  assert.match(core.jobText({ ...base, status: 'error', error: 'interrupted by a restart' }), /failed: interrupted by a restart/);
  assert.match(core.jobText({ ...base, layout: 'book_pdf', audience: 'players', status: 'done', size: 1 }), /Book \(PDF\), Player copy/);
});
