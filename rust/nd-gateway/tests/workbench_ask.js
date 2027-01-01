// The question card helpers of the Workbench chat: hiding the half-written block, the card, the answers, the summary and the keys.
const test = require('node:test');
const assert = require('node:assert');
const A = require('../../../static/js/workbench-ask.js');

const ASK = {
  id: 7, status: 'waiting', reason: 'The rules define tiers.',
  questions: [
    { id: 'tier', header: 'Tier', question: 'Which tier?', multi: false, options: [{ label: 'Tier 1', description: 'Street level' }, { label: 'Tier 2', description: 'Veterans' }] },
    { id: 'role', header: 'Role', question: 'What job?', multi: true, options: [{ label: 'Bruiser', description: '' }, { label: 'Sniper', description: 'Range' }] },
    { id: 'name', header: 'Name', question: 'What is it called?', multi: false, options: [] },
  ],
};

test('streamState hides the block while it is written and after it is finished', () => {
  assert.deepEqual(A.streamState('Just text.'), { before: 'Just text.', open: false, closed: false });
  const part = A.streamState('I need a choice.\n```nd-ask\n{"questions": [{"quest');
  assert.deepEqual(part, { before: 'I need a choice.', open: true, closed: false });
  const done = A.streamState('I need a choice.\n```nd-ask\n{"questions": []}\n```\nThanks.');
  assert.equal(done.open, false);
  assert.equal(done.closed, true);
  assert.equal(done.before, 'I need a choice.\n\nThanks.');
  // another kind of fence is not a question
  assert.deepEqual(A.streamState('```js\nlet a = 1;\n```'), { before: '```js\nlet a = 1;\n```', open: false, closed: false });
  // an nd-ask shown inside another fence is only an example
  const inner = A.streamState('```text\n```nd-ask\n{}\n```\n');
  assert.equal(inner.closed, false);
});

test('the card has one fieldset per question, radio or checkbox, and an Other box for each', () => {
  const h = A.cardHtml(ASK);
  assert.ok(h.startsWith('<form class="wb-ask" data-ask-id="7"'));
  assert.equal((h.match(/<fieldset/g) || []).length, 3);
  assert.equal((h.match(/type="radio" name="q-tier"/g) || []).length, 2, 'single choice: radio');
  assert.equal((h.match(/type="checkbox" name="q-role"/g) || []).length, 2, 'several allowed: checkbox');
  assert.equal((h.match(/name="o-/g) || []).length, 3, 'Other is always there');
  assert.ok(h.includes('<span class="wb-ask-desc">Street level</span>') && h.includes('The rules define tiers.'));
  assert.ok(h.includes('Send answers') && h.includes('Skip these, just continue'));
  assert.ok(h.includes('Your answer'), 'a question without options is answered in text');
  assert.equal(A.cardHtml({ questions: [] }), '');
});

test('everything shown is escaped', () => {
  const evil = { id: 1, questions: [{ id: 'q1', header: '<b>', question: '<script>alert(1)</script>', options: [{ label: '<img src=x onerror=1>', description: '"><svg>' }, { label: 'ok', description: '' }] }], reason: '<i>x</i>' };
  const h = A.cardHtml(evil);
  assert.ok(!h.includes('<script>') && !h.includes('<img') && !h.includes('<svg>') && !h.includes('<i>'), h);
  assert.ok(h.includes('&lt;script&gt;'));
});

test('a finished card is disabled, shows the answers and has no buttons', () => {
  const answers = { items: [{ id: 'tier', choices: ['Tier 2'], other: '' }, { id: 'role', choices: ['Sniper'], other: 'and it poisons' }, { id: 'name', choices: [], other: 'Grey' }] };
  const h = A.cardHtml(ASK, { disabled: true, answers, status: 'answered' });
  assert.ok(h.includes('<fieldset class="wb-ask-q" data-q="tier" disabled>'));
  assert.ok(h.includes('value="Tier 2" data-n="2" checked') && !h.includes('Send answers'));
  assert.ok(h.includes('Tier: Tier 2'));
  assert.ok(A.cardHtml(ASK, { disabled: true, status: 'superseded' }).includes('you wrote a new message'));
});

test('collect makes the request body and validate names what is missing', () => {
  const payload = A.collect([{ id: 'tier', choices: ['Tier 2'], other: ' ' }, { id: 'role', choices: [], other: ' and it poisons ' }], '  quick ');
  assert.deepEqual(payload, { answers: [{ id: 'tier', choices: ['Tier 2'], other: '' }, { id: 'role', choices: [], other: 'and it poisons' }], note: 'quick' });
  assert.equal(A.collect([], '').note, undefined);
  const v = A.validate(ASK, payload);
  assert.equal(v.ok, true, 'a question may stay open: the AI decides it');
  assert.deepEqual(v.missing, ['name']);
  assert.equal(A.validate(ASK, A.collect([])).ok, false, 'nothing at all is not an answer');
  assert.equal(A.validate(ASK, A.collect([], 'just do it')).ok, true, 'a note alone is');
  assert.match(A.NOTHING, /skip the questions or dismiss them/);
  assert.deepEqual(A.validate(ASK, A.collect([{ id: 'tier', choices: ['Tier 1'] }, { id: 'role', choices: ['Bruiser'] }, { id: 'name', other: 'x' }])), { ok: true, missing: [] });
});

test('the summary reads on one line', () => {
  const answers = { items: [{ id: 'tier', choices: ['Tier 2'], other: '' }, { id: 'role', choices: ['Sniper'], other: 'and it poisons' }, { id: 'name', choices: [], other: '' }] };
  assert.equal(A.summary(ASK, answers), 'Tier: Tier 2 · Role: Sniper, Other — “and it poisons” · Name: ');
  assert.equal(A.summary(ASK, { skipped: true }), 'Skipped — the AI decided.');
});

test('keys: digits pick an option, Ctrl or Cmd with Enter sends', () => {
  assert.deepEqual(A.keyAction('2', { options: 3 }), { type: 'select', n: 2 });
  assert.equal(A.keyAction('4', { options: 3 }), null, 'there is no fourth option');
  assert.equal(A.keyAction('7', { options: 4 }), null);
  assert.deepEqual(A.keyAction({ key: 'Enter', ctrlKey: true }, {}), { type: 'submit' });
  assert.deepEqual(A.keyAction({ key: 'Enter', metaKey: true }, {}), { type: 'submit' });
  assert.equal(A.keyAction({ key: 'Enter' }, {}), null, 'plain Enter is left to the field');
  assert.equal(A.keyAction('2', { focusInQuestion: false, options: 3 }), null);
});

test('fromProse finds questions written as plain text (en and ru) and leaves bullets alone', () => {
  const r = A.fromProse('The guild is old.\n\nQuestions:\n1. Who leads the guild?\n   a) A merchant\n   b) A priest\n2. How dark should it be?');
  assert.equal(r.rest, 'The guild is old.');
  assert.equal(r.ask.questions.length, 2);
  assert.deepEqual(r.ask.questions[0].options.map((o) => o.label), ['A merchant', 'A priest']);
  assert.equal(r.ask.questions[1].options.length, 0);
  const ru = A.fromProse('Описание.\n\nВопросы:\n1. Кто возглавляет гильдию?\n   а) Купец\n   б) Жрец');
  assert.equal(ru.rest, 'Описание.');
  assert.equal(ru.ask.questions[0].options.length, 2);
  assert.equal(A.fromProse('Things:\n- one\n- two'), null);
  assert.equal(A.fromProse('Just text.'), null);
  const keep = A.fromProse('Ideas:\n- one\n- two\n\nWhich one?');
  assert.equal(keep.rest, 'Ideas:\n- one\n- two');
});

test('proseAnswerText says where it continues from and what was answered', () => {
  const { ask } = A.fromProse('Which tone?\n- grim\n- light');
  const t = A.proseAnswerText(ask, { answers: [{ id: 'q1', choices: ['grim'], other: '' }], note: 'short' }, 'take B (“Harbor feud”)');
  assert.ok(t.startsWith('Continuing from take B (“Harbor feud”). My answers:'), t);
  assert.ok(t.includes('1. Which tone? → grim') && t.includes('Note: short'), t);
});

// ── WB-16: recommended option, "you decide", Accept recommended ──
const REC = {
  id: 9, status: 'waiting',
  questions: [
    { id: 'tone', header: 'Tone', question: 'How dark?', multi: false, options: [{ label: 'Grim', description: '', recommended: true }, { label: 'Light', description: '' }] },
    { id: 'name', header: 'Name', question: 'A name?', multi: false, options: [] },
  ],
};

test('a recommended option is preselected, marked, and the card offers Accept recommended and You decide', () => {
  const html = A.cardHtml(REC, {});
  assert.match(html, /<input type="radio" name="q-tone" value="Grim" data-n="1" checked>/);
  assert.ok(!/value="Light"[^>]*checked/.test(html));
  assert.match(html, /★ recommended/);
  assert.match(html, /class="wb-ask-accept"/);
  assert.match(html, /name="d-tone"/);
  assert.ok(!html.includes('name="d-name"'), 'a free-text question has no You decide');
  // no recommendation anywhere: no Accept button, nothing preselected
  const plain = A.cardHtml(ASK, {});
  assert.ok(!plain.includes('wb-ask-accept') && !/name="q-[^"]*"[^>]* checked>/.test(plain));
  // what the GM already answered wins over the recommendation; an untouched draft entry does not hide it
  assert.ok(/value="Light"[^>]*checked/.test(A.cardHtml(REC, { answers: { items: [{ id: 'tone', choices: ['Light'], other: '' }] } })));
  assert.ok(/value="Grim"[^>]*checked/.test(A.cardHtml(REC, { answers: { items: [{ id: 'tone', choices: [], other: '' }] } })));
  // a finished card shows no stars and no buttons
  const done = A.cardHtml(REC, { disabled: true, answers: { items: [{ id: 'tone', choices: ['Grim'] }] }, status: 'answered' });
  assert.ok(!done.includes('★') && !done.includes('wb-ask-accept') && !done.includes('d-tone'));
});

test('"you decide" is an answer: collected, valid on its own, and worded in the summary', () => {
  const p = A.collect([{ id: 'tone', choices: ['Grim'], other: '', decide: true }, { id: 'name', choices: [], other: '' }]);
  assert.deepEqual(p.answers[0], { id: 'tone', choices: [], other: '', decide: true });
  assert.ok(!('decide' in p.answers[1]), 'old shape is unchanged');
  assert.equal(A.validate(REC, A.collect([{ id: 'tone', choices: [], other: '', decide: true }])).ok, true);
  assert.equal(A.validate(REC, A.collect([{ id: 'tone', choices: [], other: '' }])).ok, false);
  assert.match(A.summary(REC, { items: [{ id: 'tone', choices: [], other: '', decide: true }] }), /Tone: you decide/);
  const constrained = A.collect([{ id: 'tone', choices: [], other: 'Keep it public-facing', decide: true }]);
  assert.equal(constrained.answers[0].decide, true);
  assert.match(A.summary(REC, { items: constrained.answers }), /the AI decides within that constraint/);
});

test("WB-18: every question but Take has a Remember tick", () => {
  const html = A.cardHtml({ id: 1, questions: [{ id: "tone", header: "Tone", question: "How dark?", options: [{ label: "Grim" }, { label: "Light" }] }, { id: "take", header: "Take", question: "Which?", options: [{ label: "A" }] }] }, {});
  assert.match(html, /name="r-tone"/);
  assert.doesNotMatch(html, /name="r-take"/);
});

test('WB-19: prose with a plain list and no question mark is not a card', () => {
  assert.equal(A.fromProse('Here are three names:\n- Mara\n- Brokk\n- Ilse'), null);
  assert.equal(A.fromProse('I think the thief is right. Done.'), null);
});

test('WB-22: an assumed card revises, has no Skip, and keeps the recommended options picked', () => {
  const ask = { id: 3, status: 'assumed', questions: [{ id: 'tone', header: 'Tone', question: 'How dark?', options: [{ label: 'Grim', recommended: true }, { label: 'Cosy' }] }] };
  const html = A.cardHtml(ask, { assumed: true });
  assert.match(html, /Revise the answer/);
  assert.doesNotMatch(html, /wb-ask-skip|wb-ask-accept|Leave a question empty/);
  assert.match(html, /value="Grim"[^>]* checked/);
});

test('WB-31: why is shown, minor questions are folded under Optional, and open when answered', () => {
  const ask = { id: 1, questions: [
    { id: 'a', header: 'Tone', question: 'Which tone?', why: 'It sets the voice.', options: [{ label: 'Grim' }, { label: 'Warm' }] },
    { id: 'b', header: 'Hobby', question: 'Any hobby?', optional: true, options: [{ label: 'Chess' }, { label: 'Fishing' }] },
  ] };
  const html = A.cardHtml(ask, {});
  assert.match(html, /<p class="wb-ask-why">It sets the voice\.<\/p>/);
  assert.match(html, /<details class="wb-ask-optgroup"><summary>Optional \(1\)<\/summary><fieldset[^>]*data-q="b"/);
  assert.ok(html.indexOf('data-q="a"') < html.indexOf('wb-ask-optgroup'), 'the main question comes first');
  assert.match(A.cardHtml(ask, { disabled: true, answers: [{ id: 'b', choices: ['Chess'] }] }), /wb-ask-optgroup" open/);
});

test('WB-30: what the world answered is listed in a folded line, never asked', () => {
  const ask = { id: 1, assumed_from_lore: [{ question: 'Who leads the Guild?', answer: 'Mara', source: 'Iron Guild' }], questions: [{ id: 'a', header: 'Tone', question: 'How dark?', options: [{ label: 'Grim' }, { label: 'Warm' }] }] };
  const html = A.cardHtml(ask, {});
  assert.match(html, /<details class="wb-ask-lore"><summary>Taken from your world \(1\)<\/summary>/);
  assert.match(html, /Who leads the Guild\? → <b>Mara<\/b>/);
  assert.doesNotMatch(A.cardHtml({ id: 2, questions: ask.questions }, {}), /wb-ask-lore/);
});

test('WB-32: an option that is an entity of the world shows its kind and a link', () => {
  const ask = { id: 1, questions: [{ id: 'f', header: 'Faction', question: 'Which faction?', options: [{ label: 'Iron Guild', entity_id: 901, kind: 'organization' }, { label: 'A new one' }] }] };
  const html = A.cardHtml(ask, {});
  assert.match(html, /<span class="wb-ask-kind"[^>]*>organization<\/span>/);
  assert.match(html, /<a class="wb-ask-open" href="\/entity\/901"/);
  assert.equal((html.match(/wb-ask-open/g) || []).length, 1);
  assert.match(A.cardHtml({ id: 2, questions: [{ id: 'f', header: 'F', question: 'Which?', options: [{ label: 'X', entity_id: '9"><script>' }, { label: 'Y' }] }] }, {}), /href="\/entity\/0"/, 'a non-numeric id cannot break out of the link');
});

test('WB-33: the card says which round it is, only when there can be more than one', () => {
  const qs = [{ id: 'a', header: 'Tone', question: 'How dark?', options: [{ label: 'Grim' }, { label: 'Warm' }] }];
  assert.match(A.cardHtml({ id: 1, round: 2, rounds: 2, questions: qs }, {}), /<p class="wb-ask-round">Round 2 of 2 — follow-ups, the last round<\/p>/);
  assert.match(A.cardHtml({ id: 1, round: 1, rounds: 2, questions: qs }, {}), /Round 1 of up to 2 — a short follow-up comes only if your answers open something new/, 'round 1 does not promise a second round');
  assert.doesNotMatch(A.cardHtml({ id: 1, round: 1, rounds: 1, questions: qs }, {}), /wb-ask-round/);
  assert.doesNotMatch(A.cardHtml({ id: 1, questions: qs }, {}), /wb-ask-round/);
});

test('WB-34: an edit card sends the changes and can be cancelled, with no Skip', () => {
  const ask = { id: 1, status: 'answered', questions: [{ id: 'a', header: 'Tone', question: 'How dark?', options: [{ label: 'Grim' }, { label: 'Warm' }] }] };
  const html = A.cardHtml(ask, { change: true, answers: { items: [{ id: 'a', choices: ['Warm'] }] } });
  assert.match(html, /Send the changes/);
  assert.match(html, /wb-ask-cancel-change/);
  assert.doesNotMatch(html, /wb-ask-skip|wb-ask-accept/);
  assert.match(html, /value="Warm"[^>]* checked/, 'the earlier answer is preselected');
});

test('WB-35: a confirm card has no decide or remember ticks and asks what should change', () => {
  const ask = { id: 1, kind: 'confirm', questions: [{ id: 'confirm', header: 'Check', question: 'Is this what you meant?', options: [{ label: 'Looks right', recommended: true }, { label: 'Change something' }] }] };
  const html = A.cardHtml(ask, {});
  assert.doesNotMatch(html, /wb-ask-decide|wb-ask-remember/);
  assert.match(html, /What should change\?/);
  assert.match(html, /Accept recommended/);
});

test('WB-38: the step model moves one question at a time and never leaves the card', () => {
  assert.deepEqual(A.stepModel(4, 0), { count: 4, at: 0, label: '1 of 4', hasBack: false, hasNext: true, last: false, back: 0, next: 1 });
  assert.deepEqual(A.stepModel(4, 3), { count: 4, at: 3, label: '4 of 4', hasBack: true, hasNext: false, last: true, back: 2, next: 3 });
  assert.equal(A.stepModel(4, 99).at, 3, 'past the end is the last step');
  assert.equal(A.stepModel(4, -5).at, 0);
  assert.deepEqual(A.stepModel(0, 0), { count: 0, at: 0, label: '', hasBack: false, hasNext: false, last: true, back: 0, next: 0 });
});

// ── QC-1: the golden text of the owner's screenshot (Great Laboratory of Lattis): plain numbered questions with "Options: A (why); B; C" ──
const fs = require('node:fs');
const path = require('node:path');
const GOLD = fs.readFileSync(path.join(__dirname, 'fixtures', 'wb_great_laboratory_prose.txt'), 'utf8');
const GOLD_RU = fs.readFileSync(path.join(__dirname, 'fixtures', 'wb_great_laboratory_prose_ru.txt'), 'utf8');

test('QC-1 golden: five plain questions with inline Options become one card, hints become descriptions', () => {
  const r = A.fromProse(GOLD);
  assert.ok(r, 'a card is found');
  assert.equal(r.strong, true);
  assert.equal(r.ask.questions.length, 5);
  assert.equal(r.ask.questions[4].optional, true, 'the fifth is optional (folded)');
  assert.match(r.ask.questions[0].question, /^What is the Great Laboratory .* Lattis\?$/);
  assert.deepEqual(r.ask.questions[0].options.map((o) => o.label), ['A spire above the upper tier', "A sealed district behind the Bringers' gates", 'A complex half-folded out of ordinary space']);
  assert.equal(r.ask.questions[0].options[1].description, 'secretive');
  assert.equal(r.ask.questions[3].options.length, 3);
  assert.doesNotMatch(r.rest, /I asked the GM/);
  assert.match(r.rest, /single placeholder line/);
  assert.doesNotMatch(r.rest, /Options:/);
  const html = A.cardHtml(Object.assign({ id: 1 }, r.ask), {});
  assert.match(html, /wb-ask-desc">secretive</);
});

test('QC-1 golden (ru): Варианты: with parenthetical hints', () => {
  const r = A.fromProse(GOLD_RU);
  assert.equal(r.ask.questions.length, 3);
  assert.deepEqual(r.ask.questions[1].options.map((o) => o.label), ['Они его изобрели', 'Они его украли', 'Они лишь регулируют его']);
  assert.equal(r.ask.questions[1].options[2].description, 'холодная бюрократия');
  assert.doesNotMatch(r.rest, /Я спросил/);
});

test('QC-1: Options on the next line, no question mark, glued header, and no false positives', () => {
  const next = A.fromProse('Intro.\n\n1. Which tone\nOptions: Grim; Warm\n2. Which size?\nOptions: Small (cozy); Big (epic)');
  assert.equal(next.ask.questions.length, 2);
  assert.equal(next.ask.questions[0].question, 'Which tone?');
  assert.equal(next.ask.questions[1].options[1].description, 'epic');
  assert.equal(A.fromProse('Plain answer.\n\nThe options: they are listed above.'), null);
  assert.equal(A.fromProse('A story.\n1. First he walked.\n2. Then he ran.'), null);
});

test('QC-1: stripMeta removes the "I asked the GM:" header and looksLikeQuestions finds what the loose button may read', () => {
  assert.deepEqual(A.stripMeta('Done.\nI asked the GM:\n1. A?'), { text: 'Done.\n1. A?', had: true });
  assert.equal(A.stripMeta('Nothing here.').had, false);
  assert.equal(A.looksLikeQuestions(GOLD), true);
  assert.equal(A.looksLikeQuestions('Just a story.'), false);
  const loose = A.fromProse('Questions in the middle?\n\n1. Which tone? Options: Grim; Warm\n\nAnd some closing words.', true);
  assert.equal(loose.ask.questions.length, 2);
  assert.match(loose.rest, /closing words/);
});

// ── WB-44: several answers on any question ──
test('WB-44: every question with options has an Allow several toggle and a count; multi questions start with it on', () => {
  const html = A.cardHtml({ id: 1, questions: [
    { id: 'a', header: 'Tone', question: 'Which tone?', options: [{ label: 'Grim' }, { label: 'Warm' }] },
    { id: 'b', header: 'Factions', question: 'Which factions?', multi: true, min: 1, max: 3, options: [{ label: 'Guild' }, { label: 'Church' }] },
    { id: 'c', header: 'Name', question: 'Name?', options: [] }] }, {});
  assert.equal((html.match(/class="wb-ask-several"/g) || []).length, 2, 'none for a question without options');
  assert.match(html, /name="m-a"><span>Allow several/);
  assert.match(html, /name="m-b" checked>/);
  assert.match(html, /data-min="1" data-max="3"/);
  assert.match(html, /<input type="radio" name="q-a"/);
  assert.match(html, /<input type="checkbox" name="q-b"/);
});

test('WB-44: the count text names the limits', () => {
  assert.equal(A.countText(2, 5, 0, 0), 'Selected 2 of 5');
  assert.equal(A.countText(1, 4, 1, 3), 'Selected 1 of 4 · pick 1–3');
  assert.equal(A.countText(0, 4, 0, 2), 'Selected 0 of 4 · at most 2');
  assert.equal(A.countText(0, 4, 2, 2), 'Selected 0 of 4 · pick 2');
  assert.equal(A.fromProse('1. Which factions (pick all that apply)? Options: Guild; Church; Crown').ask.questions[0].multi, true);
  assert.equal(A.fromProse('1. Кто участвует (можно несколько)? Варианты: Гильдия; Церковь').ask.questions[0].multi, true);
});
