// The pure helpers of the "AI stats" dialog: what is sent, how a draft reads, and how a bulk list groups.
const test = require('node:test');
const assert = require('node:assert');
const C = require('../../../static/js/ai-stats-core.js');

test('the options payload sends only what the GM chose, with a retry key', () => {
  const p = C.optionsPayload({ tier: ' 2 ', role: '', instruction: 'x'.repeat(4000), party_size: 5, builds: 9, read_media: true, think: 'medium' });
  assert.equal(p.tier, '2');
  assert.equal(p.role, undefined);
  assert.equal(p.instruction.length, 1500);
  assert.equal(p.party_size, 5);
  assert.equal(p.variants, 3, 'three builds is the most the dialog offers');
  assert.equal(p.read_media, true);
  assert.equal(p.think, 'medium');
  assert.match(p.client_key, /^r/);
});

test('a party size outside the rules and a blank form send nothing odd', () => {
  const p = C.optionsPayload({ party_size: 99, builds: 0 });
  assert.equal(p.party_size, undefined);
  assert.equal(p.variants, 1);
  assert.deepEqual(Object.keys(C.optionsPayload({})).sort(), ['client_key', 'variants']);
});

test('a draft reads as rows, from the fields, the lines or the written section', () => {
  const fromLines = C.draftRows({ lines: [{ key: 'Health', value: '24', cite: 'R1' }, { key: '', value: 'x' }] }, null);
  assert.deepEqual(fromLines.map((r) => r.label), ['Health']);
  assert.equal(fromLines[0].cite, 'R1');
  const fromFields = C.draftRows({ built: { custom_fields: { health: '18' } } }, { mode: { fields_for: 3 } });
  assert.deepEqual(fromFields.map((r) => r.id), ['health']);
  const fromMd = C.draftRows({ built: { section_md: '* **Armor**: 3\n### Tactics\nHold.' } }, null);
  assert.deepEqual(fromMd.map((r) => r.label), ['Armor']);
  assert.equal(fromMd[0].value, '3');
});

test('a citation finds its passage and an unknown one says nothing', () => {
  const ev = [{ id: 'R1', title: 'Monsters', excerpt: 'Health = 5 per tier.' }];
  assert.equal(C.citeFor('R1', ev).title, 'Monsters');
  assert.equal(C.citeFor('R7', ev), null);
  assert.equal(C.citeFor('', ev), null);
});

test('a flag reads as a line, with its mark', () => {
  assert.equal(C.flagText({ level: 'warn', field: 'Armor', message: 'above the cap of 4' }), '⚠ Armor: above the cap of 4');
  assert.equal(C.flagText({ level: 'info', code: 'missing_cite', message: 'no passage' }), 'ℹ no passage');
  assert.equal(C.flagText(null), '');
});

test('the poll waits longer after refusals and never faster than a second', () => {
  assert.equal(C.pollDelay(0), 1000);
  assert.equal(C.pollDelay(1), 1500);
  assert.equal(C.pollDelay(99), 9000);
  assert.equal(C.pollDelay(undefined), 1000);
});

test('a bulk list groups by status and counts them', () => {
  const items = [{ status: 'staged' }, { status: 'staged' }, { status: 'needs_answer' }, {}];
  assert.deepEqual(C.counts(items), { staged: 2, needs_answer: 1, queued: 1, total: 4 });
  assert.equal(C.groupItems(items).staged.length, 2);
  assert.deepEqual(C.counts([]), { total: 0 });
});

test('the summary line says what needs looking at', () => {
  assert.equal(C.summaryText({ state: 'ready', label: 'Tank', flags: [{ level: 'warn' }, { level: 'info' }] }), 'Tank · 1 thing to look at');
  assert.equal(C.summaryText({ state: 'ready', label: 'Tank', flags: [], staged: true }), 'Tank · staged');
  assert.equal(C.summaryText({ state: 'error', error: 'The model did not answer' }), 'The model did not answer');
  assert.equal(C.summaryText(null), 'No draft.');
});
