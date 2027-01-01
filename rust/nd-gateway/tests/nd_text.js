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

const S = require("../../../static/js/nd-text-styles.js");

test("zalgo: a strength of 0 to 50, marks above, through and below, re-rolled by seed, read back exactly", () => {
  const text = "Moerte, the end. Ünï.";
  assert.equal(S.zalgo(text, { level: 0, seed: 1 }), text);
  const a = S.zalgo("Moerte", { level: 15, seed: 1 });
  assert.notEqual(a, S.zalgo("Moerte", { level: 15, seed: 2 }));
  assert.equal(a, S.zalgo("Moerte", { level: 15, seed: 1 }));
  assert.ok(Array.from(S.zalgo("a", { level: 50, seed: 3 })).length <= 102);
  const only = (opt, list) => Array.from(S.zalgo("abcdefgh", Object.assign({ above: false, middle: false, below: false, seed: 4 }, opt))).filter((c) => !/[a-h]/.test(c)).every((c) => list.includes(c));
  assert.ok(only({ above: true }, S.ABOVE) && only({ below: true }, S.BELOW) && only({ middle: true }, S.MIDDLE));
  assert.equal(S.cleanUp(S.zalgo("Moerte, the end.", { level: 30, seed: 5 })), "Moerte, the end.");
  assert.equal(S.cleanUp("café naïve Łódź"), "café naïve Łódź");
});

test("letter styles are read back by clean up", () => {
  for (const name of ["Fraktur", "Bold fraktur", "Script", "Double-struck", "Monospace", "Fullwidth", "Circled", "Sans"]) {
    const made = S.STYLES[name]("Hello World");
    assert.notEqual(made, "Hello World", name);
    assert.equal(S.cleanUp(made), "Hello World", name);
  }
  assert.equal(S.STYLES["Upside down"]("ab"), "qɐ");
  assert.ok(S.STYLES["Squared"]("ab").startsWith("🄰"));
});

test("every preset: repeatable, stronger with strength, and honest about what can be read back", () => {
  const text = "The signal from the old gate is lost forever tonight";
  assert.equal(S.PRESETS.length, 10);
  for (const p of S.PRESETS) {
    const out = S.preset(p.id, text, { strength: 60, seed: 9 });
    assert.equal(out, S.preset(p.id, text, { strength: 60, seed: 9 }), p.id);
    assert.notEqual(out, text, p.id);
    S.preset(p.id, text, { strength: 100, seed: 2 });
    if (!p.lossy) assert.ok(S.cleanUp(out).includes("signal"), p.id + ": " + S.cleanUp(out));
  }
  assert.equal(S.withFx("x", "glitch"), "[glitch]x[/glitch]");
  assert.equal(S.cleanUp("[glitch]the gate[/glitch]"), "the gate");
});

test("the original of what the tool wrote comes back exactly, whatever was done to it", () => {
  const store = {};
  global.localStorage = { getItem: (k) => store[k] || null, setItem: (k, v) => { store[k] = v; } };
  const original = "Seal the İron Gate — at 7:00!";
  const made = S.preset("glitch", original, { strength: 100, seed: 1 });
  S.remember(made, original);
  assert.equal(S.originalOf(made), original);
  assert.equal(S.originalOf("something else"), null);
  delete global.localStorage;
});

test("symbols are found by what they are called", () => {
  assert.ok(S.findSymbols("moon").some((s) => s.ch === "☽"));
  assert.ok(S.findSymbols("rune ice").some((s) => s.ch === "ᛁ"));
  assert.equal(S.findSymbols("zzz").length, 0);
});
