// The microphone logic (static/js/nd-mic-core.js): presets, devices, levels, bandwidth, error advice, containers, prefs.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const M = require('../../../static/js/nd-mic-core.js');

test('presets resolve with overrides and unknown ids fall back to laptop', () => {
  assert.equal(M.resolvePreset('nope').id, 'laptop');
  assert.equal(M.resolvePreset('speakerphone').ns, false);
  assert.equal(M.resolvePreset('speakerphone').agc, false);
  const o = M.resolvePreset('speakerphone', { ns: true, bitrate: 999 });
  assert.equal(o.ns, true);
  assert.equal(o.bitrate, 32000, 'an unknown bitrate keeps the preset default');
  assert.equal(M.resolvePreset('laptop', { bitrate: 64000 }).bitrate, 64000);
  assert.equal(M.resolvePreset('studio').bitrate, 48000);
  assert.equal(M.resolvePreset('custom', { ec: false }).id, 'custom');
  for (const id of ['laptop', 'speakerphone', 'studio']) {
    const p = M.resolvePreset(id);
    assert.equal(p.channelCount, 1);
    assert.deepEqual(p.sampleRate, { ideal: 48000 });
    assert.equal(p.voiceIsolation, false);
  }
});

test('constraints carry an exact device only when given and always ask for mono', () => {
  const none = M.buildConstraints({ preset: 'speakerphone' });
  assert.equal(none.audio.deviceId, undefined);
  assert.equal(none.audio.noiseSuppression, false);
  assert.equal(none.audio.echoCancellation, true);
  assert.deepEqual(none.audio.channelCount, { ideal: 1 });
  assert.deepEqual(none.audio.sampleRate, { ideal: 48000 });
  const withId = M.buildConstraints(M.resolvePreset('laptop'), 'abc');
  assert.deepEqual(withId.audio.deviceId, { exact: 'abc' });
  assert.equal(withId.audio.autoGainControl, true);
});

test('devices match by id, then label, then normalised label', () => {
  const devices = [
    { kind: 'audioinput', deviceId: 'd1', label: 'Default - Headset (EMEET M0 Plus)' },
    { kind: 'audioinput', deviceId: 'd2', label: 'MacBook Pro Microphone' },
    { kind: 'videoinput', deviceId: 'v1', label: 'Camera' },
  ];
  assert.equal(M.matchDevice(devices, { deviceId: 'd2', label: 'x' }).how, 'id');
  assert.equal(M.matchDevice(devices, { deviceId: 'gone', label: 'MacBook Pro Microphone' }).how, 'label');
  const fuzzy = M.matchDevice(devices, { deviceId: 'gone', label: 'Headset (EMEET M0 Plus)' });
  assert.equal(fuzzy.how, 'fuzzy');
  assert.equal(fuzzy.device.deviceId, 'd1');
  assert.deepEqual(M.matchDevice(devices, { deviceId: 'gone', label: 'Other mic' }), { device: null, how: null });
  assert.deepEqual(M.matchDevice(devices, {}), { device: null, how: null });
  assert.equal(M.normLabel('Communications - USB Mic (046d:0825)  '), 'usb mic');
  assert.equal(M.isWrongDevice('MacBook Pro Microphone', 'Headset (EMEET M0 Plus)'), true);
  assert.equal(M.isWrongDevice('Default - Headset (EMEET M0 Plus)', 'Headset (EMEET M0 Plus)'), false);
  assert.equal(M.isWrongDevice('', 'Headset'), false);
});

test('level math on buffers', () => {
  const buf = Float32Array.from([0.5, -0.5, 0.5, -0.5]);
  assert.equal(M.rmsOf(buf), 0.5);
  assert.equal(M.peakOf(buf), 0.5);
  assert.ok(Math.abs(M.dbfs(0.5) + 6.02) < 0.01);
  assert.equal(M.dbfs(0), -180);
  assert.equal(M.clippedRatio(Float32Array.from([1, 0, -1, 0.2])), 0.5);
  assert.equal(M.allZero(new Float32Array(8)), true);
  assert.equal(M.allZero(Float32Array.from([0, 0.0001])), false);
});

test('level tracker flags clipping, too quiet and digital silence', () => {
  // clipping: 0.5 % of the samples at full scale for 2 s
  let t = M.createLevelTracker();
  let r;
  for (let i = 0; i < 25; i++) r = t.push({ rms: 0.3, peak: 1, clipped: 0.005, zeros: false, now: i * 100 });
  assert.equal(r.clipping, true);
  t = M.createLevelTracker();
  for (let i = 0; i < 25; i++) r = t.push({ rms: 0.3, peak: 0.6, clipped: 0, zeros: false, now: i * 100 });
  assert.equal(r.clipping, false);
  // too quiet: speech whose peaks stay at -40 dBFS, over a -70 dB room
  t = M.createLevelTracker();
  for (let i = 0; i < 300; i++) {
    const talking = i % 3 !== 0;
    r = t.push({ rms: talking ? 0.006 : 0.0003, peak: talking ? 0.01 : 0.0006, clipped: 0, zeros: false, now: i * 100 });
  }
  assert.equal(r.tooQuiet, true);
  assert.ok(r.noiseFloorDb < -60);
  // normal speech is not "too quiet"
  t = M.createLevelTracker();
  for (let i = 0; i < 300; i++) {
    const talking = i % 3 !== 0;
    r = t.push({ rms: talking ? 0.08 : 0.0003, peak: talking ? 0.3 : 0.0006, clipped: 0, zeros: false, now: i * 100 });
  }
  assert.equal(r.tooQuiet, false);
  // digital silence: every sample exactly 0 for 9 s
  t = M.createLevelTracker();
  for (let i = 0; i <= 90; i++) r = t.push({ rms: 0, peak: 0, clipped: 0, zeros: true, now: i * 100 });
  assert.equal(r.digitalSilence, true);
});

function spectrum(cutoffHz, sampleRate = 48000, fftSize = 2048) {
  const bins = fftSize / 2, a = new Float32Array(bins);
  for (let i = 0; i < bins; i++) a[i] = (i * sampleRate / fftSize) <= cutoffHz ? -40 : -120;
  return a;
}

test('bandwidth estimator classifies synthetic spectra', () => {
  const run = (hz, frames = 30) => {
    const e = M.createBandwidthEstimator({ sampleRate: 48000, fftSize: 2048 });
    for (let i = 0; i < frames; i++) e.push(spectrum(hz));
    return e.result();
  };
  assert.equal(run(3400).cls, 'narrowband');
  assert.equal(run(7500).cls, 'wideband');
  assert.equal(run(10000).cls, 'superwide');
  assert.equal(run(16000).cls, 'fullband');
  assert.ok(Math.abs(run(3400).cutoffHz - 3400) < 50);
  assert.equal(run(16000, 19), null, 'fewer than 20 voiced frames');
  // silent frames are not counted
  const e = M.createBandwidthEstimator({ sampleRate: 48000, fftSize: 2048 });
  for (let i = 0; i < 50; i++) e.push(new Float32Array(1024).fill(-100));
  assert.equal(e.result(), null);
  // one isolated bin high up is ignored
  const e2 = M.createBandwidthEstimator({ sampleRate: 48000, fftSize: 2048 });
  for (let i = 0; i < 30; i++) { const s = spectrum(3400); s[600] = -40; e2.push(s); }
  assert.equal(e2.result().cls, 'narrowband');
  assert.equal(M.describeQuality('narrowband').level, 'warn');
  assert.match(M.describeQuality('narrowband').short, /Phone-call/);
  assert.equal(M.describeQuality('wideband').level, 'ok');
  assert.equal(M.describeQuality('fullband').short, 'Full quality');
});

test('error advice names the fix per platform', () => {
  const win = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/130';
  const iphone = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) Safari/605';
  const mac = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Safari/605';
  const android = 'Mozilla/5.0 (Linux; Android 14) Chrome/130 Mobile';
  const insecure = M.micErrorAdvice({ name: 'TypeError' }, { secure: false, hasMediaDevices: false, host: '192.168.1.5', ua: win });
  assert.match(insecure.title, /not secure/);
  assert.match(insecure.steps.join(' '), /https/);
  const denied = (ua) => M.micErrorAdvice({ name: 'NotAllowedError' }, { secure: true, hasMediaDevices: true, hasMediaRecorder: true, ua, host: 'x.test' });
  assert.match(denied(win).steps.join('\n'), /Privacy & security/);
  assert.match(denied(iphone).steps.join('\n'), /Settings → Safari/);
  assert.match(denied(mac).steps.join('\n'), /System Settings/);
  assert.match(denied(android).steps.join('\n'), /Apps/);
  const env = { secure: true, hasMediaDevices: true, hasMediaRecorder: true, ua: win };
  assert.match(M.micErrorAdvice({ name: 'NotReadableError' }, env).title, /busy/);
  assert.match(M.micErrorAdvice({ name: 'NotFoundError' }, env).steps.join(' '), /Bluetooth/);
  assert.match(M.micErrorAdvice({ name: 'OverconstrainedError' }, env).title, /not available/);
  assert.match(M.micErrorAdvice({ name: 'NotAllowedError' }, { ...env, hasMediaRecorder: false }).title, /cannot record audio/);
  assert.equal(M.micErrorAdvice({ name: 'Weird', message: 'boom' }, env).title, 'Weird: boom');
  assert.equal(M.platformOf('Mozilla/5.0 (Macintosh) Mobile'), 'ios', 'iPadOS pretends to be a Mac');
});

test('mime and filename: mp4 is m4a', () => {
  assert.equal(M.filenameFor('audio/mp4'), 'recording.m4a');
  assert.equal(M.filenameFor('audio/mp4;codecs=mp4a.40.2'), 'recording.m4a');
  assert.equal(M.filenameFor('audio/webm;codecs=opus'), 'recording.webm');
  assert.equal(M.filenameFor('audio/ogg;codecs=opus'), 'recording.ogg');
  assert.equal(M.filenameFor(''), 'recording.webm');
  assert.equal(M.pickMime((t) => t === 'audio/mp4'), 'audio/mp4');
  assert.equal(M.pickMime(() => false), '');
  assert.equal(M.pickMime((t) => true), 'audio/webm;codecs=opus');
});

test('preset bitrate and mime are what the recorder will ask for', () => {
  assert.equal(M.pickMime((t) => t === 'audio/mp4'), 'audio/mp4');
  assert.equal(M.resolvePreset('laptop').bitrate, 32000);
});

test('prefs survive a throwing storage', () => {
  const boom = { getItem() { throw new Error('blocked'); }, setItem() { throw new Error('full'); } };
  const p = M.readPrefs(boom);
  assert.equal(p.preset, 'laptop');
  assert.equal(p.deviceId, '');
  assert.equal(M.writePrefs(boom, p), false);
  const mem = {}; const st = { getItem: (k) => (k in mem ? mem[k] : null), setItem: (k, v) => { mem[k] = v; } };
  assert.equal(M.writePrefs(st, { deviceId: 'a', label: 'L', preset: 'studio', overrides: { ns: true, evil: 1 }, extra: 'x' }), true);
  const back = M.readPrefs(st);
  assert.equal(back.deviceId, 'a');
  assert.equal(back.preset, 'studio');
  assert.deepEqual(back.overrides, { ns: true });
  assert.equal(back.extra, undefined);
  mem[M.PREFS_KEY] = '{not json';
  assert.equal(M.readPrefs(st).preset, 'laptop');
});

test('digital silence triggers after the configured seconds, a quiet room does not', () => {
  let t = M.createLevelTracker();
  let r;
  for (let i = 0; i < 600; i++) r = t.push({ rms: 0.0005, peak: 0.001, clipped: 0, zeros: false, now: i * 100 });
  assert.equal(r.digitalSilence, false);
  t = M.createLevelTracker();
  for (let i = 0; i < 90; i++) r = t.push({ rms: 0, peak: 0, clipped: 0, zeros: true, now: i * 100 });
  assert.equal(r.digitalSilence, true);
  t = M.createLevelTracker({ digitalSilenceSec: 2 });
  for (let i = 0; i < 25; i++) r = t.push({ rms: 0, peak: 0, clipped: 0, zeros: true, now: i * 100 });
  assert.equal(r.digitalSilence, true);
  r = t.push({ rms: 0.1, peak: 0.2, clipped: 0, zeros: false, now: 3000 });
  assert.equal(r.digitalSilence, false, 'real samples clear it');
});

test('the mic test summary flags a high noise floor, clipping and phone-call quality', () => {
  const good = M.summarizeMicTest({ label: 'Headset', noiseFloorDb: -62, peakDb: -12, cls: 'wideband', settings: { sampleRate: 48000, channelCount: 1 } });
  assert.ok(good.items.every((i) => i.ok), JSON.stringify(good));
  const bad = M.summarizeMicTest({ label: 'Headset', noiseFloorDb: -38, peakDb: -1, clipping: true, cls: 'narrowband' });
  const warn = bad.items.filter((i) => !i.ok).map((i) => i.text).join('|');
  assert.match(warn, /noisy/);
  assert.match(warn, /Clipping/);
  assert.match(warn, /Phone-call quality/);
  const wrong = M.summarizeMicTest({ label: 'Laptop mic', savedLabel: 'M0 Plus', wrongDevice: true, noiseFloorDb: -60, peakDb: -10 });
  assert.equal(wrong.items[0].ok, false);
  const mute = M.summarizeMicTest({ label: 'x', digitalSilence: true, peakDb: -120, noiseFloorDb: -120 });
  assert.ok(mute.items.some((i) => !i.ok && /No sound at all/.test(i.text)));
  const quiet = M.summarizeMicTest({ label: 'x', noiseFloorDb: -70, peakDb: -45 });
  assert.ok(quiet.items.some((i) => !i.ok && /Too quiet/.test(i.text)));
});

test('the test sentence uses campaign names when there are at least two', () => {
  assert.match(M.testSentence([]), /Varga Orlov/);
  const s = M.testSentence(['Mira', 'Thorn Vale', 'The Rusty Cup', 'Gob']);
  assert.match(s, /^Mira met Thorn Vale at The Rusty Cup/);
  assert.match(s, /Gob/);
});

test('the cut waits for a pause after the target', () => {
  assert.equal(M.planCut({ elapsedMs: 59000, targetMs: 60000, silentForMs: 5000 }), 'continue', 'before the target nothing is cut');
  assert.equal(M.planCut({ elapsedMs: 61000, targetMs: 60000, silentForMs: 100 }), 'continue', 'mid-sentence: wait');
  assert.equal(M.planCut({ elapsedMs: 61000, targetMs: 60000, silentForMs: 500 }), 'cut');
  assert.equal(M.planCut({ elapsedMs: 75000, targetMs: 60000, silentForMs: 700, minPauseMs: 1000 }), 'continue');
});

test('the cut is forced after the overrun', () => {
  assert.equal(M.planCut({ elapsedMs: 79999, targetMs: 60000, silentForMs: 0 }), 'continue');
  assert.equal(M.planCut({ elapsedMs: 80000, targetMs: 60000, silentForMs: 0 }), 'cut');
  assert.equal(M.planCut({ elapsedMs: 70000, targetMs: 60000, silentForMs: 0, maxOverrunMs: 5000 }), 'cut');
});

test('vad threshold follows the noise floor', () => {
  const quiet = M.createVad({ noiseFloorDb: -70 });
  assert.equal(quiet.threshold(), -50, 'a very quiet room: the absolute floor of -50');
  const noisy = M.createVad({ noiseFloorDb: -30 });
  assert.equal(noisy.threshold(), -22);
  // a -35 dB sound is speech in the quiet room and noise in the noisy one
  assert.equal(quiet.push({ rmsDb: -35, now: 0 }).speaking, true);
  assert.equal(noisy.push({ rmsDb: -35, now: 0 }).speaking, false);
  noisy.setNoiseFloor(-60);
  assert.equal(noisy.threshold(), -50);
  // the hangover: 300 ms after the last voiced frame still counts as speaking, then silence is counted
  const v = M.createVad({ noiseFloorDb: -70 });
  v.push({ rmsDb: -20, now: 1000 });
  assert.equal(v.push({ rmsDb: -80, now: 1200 }).speaking, true);
  const gone = v.push({ rmsDb: -80, now: 1900 });
  assert.equal(gone.speaking, false);
  assert.equal(gone.silentForMs, 900);
  assert.ok(gone.voicedRatio > 0 && gone.voicedRatio < 1);
  v.reset();
  assert.equal(v.push({ rmsDb: -80, now: 5000 }).voicedRatio, 0);
});

test('a silent segment is flagged, a quiet speaker is not', () => {
  assert.equal(M.segmentStats({ speechRatio: 0, peakDb: -60, noiseFloorDb: -70 }).silent, true);
  const quiet = M.segmentStats({ speechRatio: 0.3, peakDb: -40, noiseFloorDb: -65, quality: 'wideband', label: 'Headset', preset: 'speakerphone', clippedRatio: 0 });
  assert.equal(quiet.silent, false);
  assert.equal(quiet.speech_ratio, 0.3);
  assert.equal(quiet.quality, 'wideband');
  assert.equal(M.segmentStats({ speechRatio: 0.01, peakDb: -20 }).silent, false, 'a loud sound that is not speech is not "silent"');
  assert.equal(M.segmentStats({}).silent, false, 'nothing measured: never flagged');
  assert.deepEqual(Object.keys(M.segmentStats({})), ['silent']);
});

test('mark keys are ignored while typing', () => {
  const k = (key, extra) => Object.assign({ key }, extra || {});
  assert.equal(M.isMarkKey(k('m'), 'BODY'), 'mark');
  assert.equal(M.isMarkKey(k('M'), 'DIV'), 'mark');
  assert.equal(M.isMarkKey(k('n'), 'BODY'), 'note');
  assert.equal(M.isMarkKey(k('m'), 'INPUT'), null);
  assert.equal(M.isMarkKey(k('n'), 'TEXTAREA'), null);
  assert.equal(M.isMarkKey(k('m'), 'EDITABLE'), null);
  assert.equal(M.isMarkKey(k('m', { altKey: true }), 'INPUT'), 'mark');
  assert.equal(M.isMarkKey(k('n', { altKey: true }), 'BODY'), null);
  assert.equal(M.isMarkKey(k('m', { ctrlKey: true }), 'BODY'), null);
  assert.equal(M.isMarkKey(k('m', { metaKey: true }), 'BODY'), null);
  assert.equal(M.isMarkKey(k('x'), 'BODY'), null);
});

test('cancel words are recognised in several languages and ordinary text is not', () => {
  assert.equal(M.isCancelWord('Cancel.'), true);
  assert.equal(M.isCancelWord('  отмена! '), true);
  assert.equal(M.isCancelWord('Abbrechen'), true);
  assert.equal(M.isCancelWord('キャンセル。'), true);
  assert.equal(M.isCancelWord('cancel the order'), false);
  assert.equal(M.isCancelWord(''), false);
  assert.equal(M.isCancelWord('roll for initiative'), false);
  assert.ok(M.CANCEL_WORDS.includes('annuler') && M.CANCEL_WORDS.includes('取消') && M.CANCEL_WORDS.includes('cancelar'));
});

test('the device is local and the preset falls back to the account', () => {
  const local = { deviceId: 'dev1', label: 'Headset', preset: 'laptop', overrides: {} };
  const account = { preset: 'speakerphone', overrides: { ns: true }, dictation: { holdMs: 400 } };
  const e = M.effectivePrefs(local, account);
  assert.equal(e.deviceId, 'dev1');
  assert.equal(e.label, 'Headset');
  assert.equal(e.preset, 'speakerphone', 'not chosen in this browser: the account decides');
  assert.deepEqual(e.overrides, { ns: true });
  assert.deepEqual(e.dictation, { holdMs: 400 });
  const here = M.effectivePrefs(Object.assign({ presetChosenHere: true }, local, { preset: 'studio' }), account);
  assert.equal(here.preset, 'studio', 'chosen here wins');
  assert.equal(here.deviceId, 'dev1');
  assert.equal(M.effectivePrefs(local, null).preset, 'laptop');
  assert.equal(M.effectivePrefs(null, { preset: 'studio' }).preset, 'studio');
});
