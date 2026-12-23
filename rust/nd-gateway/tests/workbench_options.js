// The composer's options (static/js/workbench-options.js): defaults, checks, what a send carries, the estimate line, truncation and length checks.
const test = require('node:test');
const assert = require('node:assert');
const O = require('../../../static/js/workbench-options.js');

test('anything saved becomes a complete valid state; junk falls back to defaults', () => {
  assert.deepEqual(O.normalize(null), O.DEFAULTS);
  const s = O.normalize({ paste: true, format: 'plain', creativity: 'wild', length_words: 99999, variants: 9, takes: 2, hints: 'sbs', kind: 'location', bogus: 1 });
  assert.deepEqual([s.paste, s.format, s.creativity, s.length_words, s.variants, s.takes, s.hints, s.kind], [true, 'plain', 'wild', 10000, 1, 2, 'sbs', 'location']);
  assert.equal(s.bogus, undefined);
  const bad = O.normalize({ paste: 'yes', format: 'x', creativity: 7, length_words: -4, length_mode: 'both', kind: '<b>', hints: '<script>' });
  assert.deepEqual(bad, O.DEFAULTS);
  assert.equal(O.normalize({ length_words: 3 }).length_words, 10, 'a target under 10 words is raised to 10');
});

test('defaults, what differs from them, and which copy wins', () => {
  assert.equal(O.isDefault({}), true);
  assert.deepEqual(O.changed({ paste: true, creativity: 'lore' }), ['paste', 'creativity']);
  assert.equal(O.choose({ paste: true }, { create: true }).paste, true, 'the server copy wins when it has anything');
  assert.equal(O.choose({}, { create: true }).create, true, 'else this browser copy');
  assert.equal(O.choose(null, null).paste, false);
  assert.equal(O.storageKey(3, 11), 'wb-options:3:11');
  assert.notEqual(O.storageKey(3, 11), O.storageKey(3, 12));
});

test('a send carries only what means something, and a toggle that is on stays on in every state', () => {
  assert.deepEqual(O.forSend({}), {});
  assert.deepEqual(O.forSend({ paste: true, format: 'short', creativity: 'lore', length_words: 250, kind: 'faction' }), { paste_ready: true, paste_format: 'short', creativity: 'lore', length_words: 250, paste_kind: 'faction' });
  assert.deepEqual(O.forSend({ create: true, kind: 'item' }), { create: true, create_kind: 'item', paste_format: 'structured', creativity: 'gaps', paste_kind: 'item' });
  assert.deepEqual(O.forSend({ ask_first: true }), { ask_first: true });
  // length and creativity mean nothing for a plain question
  assert.equal(O.forSend({ length_words: 600, creativity: 'wild' }).length_words, undefined);
});

test('presets and the estimate line say words, tokens, the share, the mode and the time', () => {
  assert.equal(O.presetOf(250), '250');
  assert.equal(O.presetOf(0), '0');
  assert.equal(O.presetOf(777), 'custom');
  const est = { words: 10000, tokens: 13300, window_share: 0.203, one_go_fits: true, recommended: 'sections', sections: 17, one_go_minutes: 9.4, sections_minutes: 14.2 };
  const rec = O.estimateText(est, false, 'auto');
  assert.match(rec, /About 10,000 words ≈ 13,300 tokens, 20% of the model's window\./);
  assert.match(rec, /Section by section: about 17 sections, about 14 min/);
  const one = O.estimateText(est, false, 'one');
  assert.match(one, /In one go: about 9.5 min\./);
  assert.match(one, /slow, can be cut off.*drift or repeat/);
  assert.match(one, /Recommended for this size: section by section/);
  const tight = O.estimateText(Object.assign({}, est, { one_go_fits: false }), true, 'one');
  assert.match(tight, /Russian costs more per word/);
  assert.match(tight, /does NOT fit the window/);
  assert.equal(O.estimateText(null, false, 'auto'), '');
});

test('a cut-off answer and a text far from its target are detected', () => {
  assert.equal(O.truncated('```nd-text field: description\n# A\nSome text'), true);
  assert.equal(O.truncated('```nd-text field: description\nDone.\n```'), false);
  assert.equal(O.truncated('plain answer'), false);
  assert.equal(O.truncated('```js\ncode\n'), false, 'only nd-text blocks count');
  const t = 'слово '.repeat(100);
  assert.equal(O.wordCount(t + '\n---\n# '), 100);
  assert.deepEqual([O.lengthCheck(100, t), O.lengthCheck(250, t), O.lengthCheck(40, t), O.lengthCheck(0, t)], ['ok', 'short', 'long', '']);
});

test('small-model mode is remembered and sent only when it is not automatic', () => {
  assert.equal(O.forSend(O.normalize({})).light, undefined);
  assert.equal(O.forSend(O.normalize({ light: 'on' })).light, 'on');
  assert.equal(O.normalize({ light: 'sideways' }).light, 'auto');
});
