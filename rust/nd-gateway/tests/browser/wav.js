// Deterministic test audio: a 16-bit mono PCM WAV built from a list of parts. Pure, no dependencies.
//   {silence: s}                          digital zeros
//   {noise: s, db: -60}                   seeded white noise at that level (dBFS RMS-ish)
//   {speech: s, f0: 140, maxHz: 7000, db: -18}   speech-like bursts: harmonics of f0 up to maxHz, amplitude-modulated at 4 Hz with 150 ms gaps every 450 ms
//   {clip: s}                             the same bursts at 3 x full scale (a harmonic mix rarely peaks, so 1.4 x clipped almost nothing), hard-clipped to +-1
'use strict';

function lcg(seed) {
  let x = seed >>> 0;
  return () => { x = (Math.imul(x, 1664525) + 1013904223) >>> 0; return x / 4294967296; };
}

function speechSamples(n, rate, opts) {
  const f0 = opts.f0 || 140, maxHz = Math.min(opts.maxHz || 7000, rate / 2 - 200);
  // Voiced part: harmonics of f0. Plus a dense, fixed set of "breath" partials every ~28 Hz with seeded random frequencies and phases up to
  // maxHz, so the spectrum is filled like real speech (a bare harmonic comb has near-empty bins between the harmonics, which no real voice has).
  const partials = [];
  for (let k = 1; k * f0 <= maxHz; k++) partials.push({ f: k * f0, a: 1 / (1 + k * 0.05), p: 0 });
  const rnd = lcg(777);
  for (let f = 150; f <= maxHz; f += 28) partials.push({ f: f + rnd() * 20, a: 0.6 / (1 + f / 4000), p: rnd() * 2 * Math.PI });
  const amp = Math.pow(10, (opts.db == null ? -18 : opts.db) / 20);
  const out = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const t = i / rate;
    const burstPos = t % 0.45;
    const gate = burstPos < 0.30 ? 1 : 0;                       // 300 ms on, 150 ms gap
    const am = 0.55 + 0.45 * Math.sin(2 * Math.PI * 4 * t);     // 4 Hz amplitude modulation
    let v = 0;
    for (let h = 0; h < partials.length; h++) v += partials[h].a * Math.sin(2 * Math.PI * partials[h].f * t + partials[h].p);
    out[i] = gate * am * amp * v / Math.sqrt(partials.length) * 2.2;
  }
  return out;
}

function makeSamples(spec, opts) {
  const rate = (opts && opts.sampleRate) || 48000;
  const rnd = lcg((opts && opts.seed) || 12345);
  const parts = [];
  for (const p of spec) {
    if (p.silence != null) parts.push(new Float32Array(Math.round(p.silence * rate)));
    else if (p.noise != null) {
      const n = Math.round(p.noise * rate), a = Math.pow(10, (p.db == null ? -60 : p.db) / 20), o = new Float32Array(n);
      for (let i = 0; i < n; i++) o[i] = (rnd() * 2 - 1) * a * 1.7;
      parts.push(o);
    } else if (p.speech != null) {
      parts.push(speechSamples(Math.round(p.speech * rate), rate, p));
    } else if (p.clip != null) {
      const o = speechSamples(Math.round(p.clip * rate), rate, { f0: p.f0 || 140, maxHz: p.maxHz || 7000, db: 0 });
      let peak = 0; for (const v of o) peak = Math.max(peak, Math.abs(v));
      for (let i = 0; i < o.length; i++) o[i] = Math.max(-1, Math.min(1, (o[i] / (peak || 1)) * 3));
      parts.push(o);
    } else throw new Error('unknown part ' + JSON.stringify(p));
  }
  let total = 0; for (const p of parts) total += p.length;
  const all = new Float32Array(total); let at = 0;
  for (const p of parts) { all.set(p, at); at += p.length; }
  return { samples: all, rate };
}

function makeWav(spec, opts) {
  const { samples, rate } = makeSamples(spec, opts);
  const data = Buffer.alloc(samples.length * 2);
  for (let i = 0; i < samples.length; i++) {
    const v = Math.max(-1, Math.min(1, samples[i]));
    data.writeInt16LE(Math.round(v < 0 ? v * 32768 : v * 32767), i * 2);
  }
  const head = Buffer.alloc(44);
  head.write('RIFF', 0); head.writeUInt32LE(36 + data.length, 4); head.write('WAVE', 8);
  head.write('fmt ', 12); head.writeUInt32LE(16, 16); head.writeUInt16LE(1, 20); head.writeUInt16LE(1, 22);
  head.writeUInt32LE(rate, 24); head.writeUInt32LE(rate * 2, 28); head.writeUInt16LE(2, 32); head.writeUInt16LE(16, 34);
  head.write('data', 36); head.writeUInt32LE(data.length, 40);
  return Buffer.concat([head, data]);
}

module.exports = { makeWav, makeSamples };
