'use strict';
// static/js/nd-text.js reads text the way rust/nd-render/src/plain.rs does.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const T = require('../../../static/js/nd-text.js');

const zalgo = (s, n) => Array.from(s, (c, i) => (c === ' ' ? c : c + Array.from({ length: n }, (_, k) => ['\u0301', '\u0316', '\u0489', '\u030d', '\u0353', '\u20dd'][(i + k) % 6]).join(''))).join('');

test('a flood reads plainly, ordinary writing is left alone', () => {
  const z = zalgo('Moerte', 9);
  assert.equal(T.isFlood(z), true);
  assert.equal(T.plain(z), 'Moerte');
  assert.equal(T.skeleton(z), 'moerte');
  for (const s of ['Crème brûlée', 'Việt Nam', 'Ёж и йод', 'हिन्दी क्षत्रिय', 'مَرْحَبًا', '港口', 'x² ½']) {
    assert.equal(T.plain(s), s, s);
    assert.equal(T.isFlood(s), false, s);
  }
  assert.equal(T.skeleton('Crème Brûlée'), 'creme brulee');
  assert.equal(T.skeleton('Йод'), 'йод');
});

test('styled letters, runes and tags fold to the same key', () => {
  for (const s of ['𝔐𝔬𝔢𝔯𝔱𝔢', '𝓜𝓸𝓮𝓻𝓽𝓮', 'Ｍｏｅｒｔｅ', 'ᴍᴏᴇʀᴛᴇ', 'Ⓜⓞⓔⓡⓣⓔ', '🅼🅾🅴🆁🆃🅴', '𝕄𝕠𝕖𝕣𝕥𝕖', 'ᛗᛟᛖᚱᛏᛖ', '[glitch]Mo[/glitch]erte', 'Mo\u200berte']) assert.equal(T.skeleton(s), 'moerte', s);
});

test('cutting keeps letters whole, and pieces mark what needs help to be shown', () => {
  assert.equal(T.plain(T.clip(zalgo('abcdef', 5), 3)), 'abc');
  const parts = T.pieces(`The ${zalgo('Old', 5)} one ᚱᚢᚾᛖ ☠`);
  assert.deepEqual(parts.map((p) => p[1]).filter(Boolean), ['zalgo', 'glyph']);
  assert.equal(parts.map((p) => p[0]).join(''), `The ${zalgo('Old', 5)} one ᚱᚢᚾᛖ ☠`, 'nothing is lost');
});
