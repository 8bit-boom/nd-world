// The test-audio generator used by the browser tests (tests/browser/wav.js).
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { makeWav, makeSamples } = require('./browser/wav.js');

test('makeWav writes a valid header and the right length', () => {
  const buf = makeWav([{ silence: 1 }, { speech: 2 }, { noise: 0.5, db: -60 }], { sampleRate: 48000 });
  assert.equal(buf.toString('ascii', 0, 4), 'RIFF');
  assert.equal(buf.toString('ascii', 8, 12), 'WAVE');
  assert.equal(buf.readUInt16LE(20), 1, 'PCM');
  assert.equal(buf.readUInt16LE(22), 1, 'mono');
  assert.equal(buf.readUInt32LE(24), 48000);
  assert.equal(buf.readUInt16LE(34), 16);
  const samples = 3.5 * 48000;
  assert.equal(buf.readUInt32LE(40), samples * 2);
  assert.equal(buf.length, 44 + samples * 2);
  assert.equal(buf.readUInt32LE(4), buf.length - 8);
});

test('silence parts are exact zeros', () => {
  const buf = makeWav([{ silence: 0.5 }], { sampleRate: 16000 });
  for (let i = 44; i < buf.length; i++) assert.equal(buf[i], 0);
  const { samples } = makeSamples([{ silence: 0.25 }, { speech: 0.25 }]);
  assert.ok(samples.slice(0, 12000).every((v) => v === 0));
  assert.ok(samples.slice(12000).some((v) => v !== 0));
});

test('the generator is deterministic and the clip part reaches full scale', () => {
  const a = makeWav([{ noise: 0.2, db: -50 }, { speech: 0.5 }]);
  const b = makeWav([{ noise: 0.2, db: -50 }, { speech: 0.5 }]);
  assert.ok(a.equals(b));
  const { samples } = makeSamples([{ clip: 1 }]);
  const clipped = samples.filter((v) => Math.abs(v) >= 0.99).length / samples.length;
  assert.ok(clipped > 0.01, 'share of clipped samples ' + clipped);
});
