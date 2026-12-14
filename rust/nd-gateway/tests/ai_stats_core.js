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

test('the bulk payload keeps its limits and only sends what was filled in', () => {
  const p = C.bulkPayload({ campaign_id: 12, limit: 900, tier: ' 3 ', instruction: 'x'.repeat(3000), party_size: 0 });
  assert.equal(p.campaign_id, 12);
  assert.equal(p.limit, 50, 'fifty entities is the most a bulk drafts');
  assert.equal(p.only_missing, true, 'the default skips entities that already have stats');
  assert.equal(p.tier, '3');
  assert.equal(p.instruction.length, 1500);
  assert.equal(p.party_size, undefined);
  const q = C.bulkPayload({ entity_ids: ['4', '5'], kinds: [], limit: 0, only_missing: false });
  assert.deepEqual(q.entity_ids, [4, 5]);
  assert.equal(q.kinds, undefined);
  assert.equal(q.limit, 25, 'a nonsense limit falls back to the default');
  assert.equal(q.only_missing, false);
  assert.match(q.client_key, /^b/);
});

test('the draft diff from the server reads as plain text with a changed-line count', () => {
  const d = { body: [{ t: 'eq', x: 'It waits.', a: 1, b: 1 }, { t: 'del', x: '* **Health**: 18', a: 2 }, { t: 'add', x: '* **Health**: 24', b: 2 }, { t: 'add', x: 'Holds the door.', b: 3 }, { t: 'gap', n: 1 }], added: 31, removed: 16, cut: false };
  const r = C.diffText(d);
  assert.equal(r.changed, 3);
  assert.equal(r.text, '  It waits.\n\u2212 * **Health**: 18\n+ * **Health**: 24\n+ Holds the door.\n\u2026 1 unchanged line \u2026');
  assert.deepEqual(C.diffText(undefined), { changed: 0, text: '' });
  assert.deepEqual(C.diffText({ body: [] }), { changed: 0, text: '' });
  assert.match(C.diffText({ body: [{ t: 'add', x: 'a' }], cut: true }).text, /the rest is cut/);
});

test('"What the model said" reads each try in plain words and copies as one text', () => {
  const tries = [
    { try: 1, mode: 'schema', outcome: 'ran_out', status: 200, finish: 'length', max_tokens: 5120, thinking: false, effort: 'minimal', reasoning_chars: 4300, content_chars: 0, reasoning_head: 'Let me think about the spider' },
    { try: 2, mode: 'plain', outcome: 'not_json', status: 200, finish: 'stop', max_tokens: 8120, thinking: false, reasoning_chars: 0, content_chars: 30, raw: 'Armor 2, healthy like a horse.' },
    { try: 3, mode: 'lines', outcome: 'server', status: 400, error: 'bad grammar', content_chars: 0, reasoning_chars: 0 },
  ];
  const l1 = C.attemptLine(tries[0]);
  assert.match(l1, /^Try 1 \(structured JSON\) ran out of room/);
  assert.match(l1, /finish: length/);
  assert.match(l1, /limit 5120 tokens/);
  assert.match(l1, /thinking off \(minimal\)/);
  assert.match(l1, /4300 characters of thinking, 0 of answer/);
  assert.match(C.attemptLine(tries[2]), /was refused by the server.*HTTP 400.*error: bad grammar/);
  const text = C.attemptsText(tries, { error: 'The model ran out of room', hint: 'Set Thinking to Off' });
  assert.match(text, /^Problem: The model ran out of room\nHint: Set Thinking to Off/);
  assert.match(text, /Nothing was written; its thinking began:\nLet me think about the spider/);
  assert.match(text, /What the model wrote:\nArmor 2, healthy like a horse\./);
  assert.match(text, /\(nothing came back\)/);
  assert.equal(C.attemptLine(null), '');
  assert.equal(C.attemptsText([], null), '');
});
