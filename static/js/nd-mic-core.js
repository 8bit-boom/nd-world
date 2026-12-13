// Microphone logic - pure functions, no DOM, so every decision is tested under Node (rust/nd-gateway/tests/mic_core.js).
//
// What lives here, for every recorder on the site (the live session recording, the AI Chat mic, the Speech tab, the mic test):
//   PRESETS / resolvePreset / buildConstraints - which browser processing and bitrate to ask for, mono, with the chosen device
//   normLabel / matchDevice / isWrongDevice    - find "the same microphone" again by id, then label (device ids change; labels do not)
//   rmsOf / peakOf / dbfs / clippedRatio       - level math on a buffer of samples
//   createLevelTracker                         - dB, noise floor, clipping, "too quiet", exact digital silence
//   createBandwidthEstimator / describeQuality - phone-call (narrow-band) vs wide-band vs full quality, MEASURED from the spectrum
//   micErrorAdvice                             - what to do about a getUserMedia error, per platform
//   pickMime / filenameFor                     - the container the recorder uses and the matching file name
//   readPrefs / writePrefs                     - the per-browser choice in localStorage (never throws)
//
// The thresholds are heuristics. They are all in DEFAULTS so a test of the real hardware can tune them.
(function (root) {
  'use strict';
  var PREFS_KEY = 'ndMic:v1';
  var DEFAULTS = {
    digitalSilenceSec: 8,     // every sample exactly 0 for this long = muted on the device / wrong input
    noiseWindowSec: 30,       // the noise floor is the 20th percentile of the last this many seconds
    clipRatio: 0.001,         // more than this share of samples at full scale over clipWindowSec = clipping
    clipWindowSec: 2,
    tooQuietPeakDb: -35,      // voice-active frames whose peak stays below this = too quiet
    activeAboveFloorDb: 6,    // a frame is "voice-active" when it is this far above the noise floor
    activeMinDb: -60,         //   ... and above this absolute level
    tooQuietMinActive: 20,    //   ... and at least this many such frames
    tooQuietMinSpanSec: 10,   //   ... seen over at least this long
    voicedBandMeanDb: -70,    // bandwidth: a frame counts when the 300-3000 Hz mean is above this
    minVoicedFrames: 20,
    bandMarginDb: 45,         // the cut-off is the highest bin within this many dB of the 300-3000 Hz mean
    narrowMaxHz: 4500, wideMaxHz: 8500, superMaxHz: 12500,
  };
  var BITRATES = [16000, 24000, 32000, 48000, 64000];

  var PRESETS = {
    laptop: { id: 'laptop', label: 'Laptop or phone mic', ec: true, ns: true, agc: true, bitrate: 32000 },
    speakerphone: { id: 'speakerphone', label: 'Conference speakerphone / Bluetooth headset', ec: true, ns: false, agc: false, bitrate: 32000 },
    studio: { id: 'studio', label: 'Studio / USB mic', ec: false, ns: false, agc: false, bitrate: 48000 },
  };
  var DEFAULT_PRESET = 'laptop';

  function num(v) { v = Number(v); return isFinite(v) ? v : 0; }
  function clone(o) { var r = {}; for (var k in o) r[k] = o[k]; return r; }

  // An unknown id gives "laptop". 'custom' starts from laptop and takes the overrides. Overrides may set only ec, ns, agc (booleans) and a known bitrate.
  function resolvePreset(id, overrides) {
    var base = PRESETS[id] || PRESETS[DEFAULT_PRESET];
    var out = clone(base);
    if (id === 'custom') { out.id = 'custom'; out.label = 'Custom'; }
    var ov = overrides && typeof overrides === 'object' ? overrides : {};
    ['ec', 'ns', 'agc'].forEach(function (k) { if (typeof ov[k] === 'boolean') out[k] = ov[k]; });
    if (BITRATES.indexOf(ov.bitrate) >= 0) out.bitrate = ov.bitrate;
    out.channelCount = 1;
    out.sampleRate = { ideal: 48000 }; // never force 16000: browsers may refuse
    out.voiceIsolation = false;
    return out;
  }

  // The object for navigator.mediaDevices.getUserMedia. `prefs` is the stored choice ({preset, overrides}) or an already resolved preset.
  function buildConstraints(prefs, deviceId) {
    var p = prefs && typeof prefs.ec === 'boolean' ? prefs : resolvePreset(prefs && prefs.preset, prefs && prefs.overrides);
    var audio = {
      echoCancellation: p.ec, noiseSuppression: p.ns, autoGainControl: p.agc,
      channelCount: { ideal: 1 }, sampleRate: { ideal: 48000 }, voiceIsolation: false,
    };
    if (deviceId) audio.deviceId = { exact: deviceId };
    return { audio: audio };
  }

  // "Default - Headset (EMEET M0 Plus) (1234:abcd)" -> "headset (emeet m0 plus)"
  function normLabel(label) {
    var s = String(label == null ? '' : label).toLowerCase();
    s = s.replace(/^\s*(default|communications)\s*-\s*/, '');
    s = s.replace(/\s*\([0-9a-f]{4}:[0-9a-f]{4}\)\s*$/, '');
    return s.replace(/\s+/g, ' ').trim();
  }

  // devices: enumerateDevices() entries; saved: {deviceId, label}. -> {device, how} with how 'id' | 'label' | 'fuzzy', or {device: null, how: null}
  function matchDevice(devices, saved) {
    var list = (devices || []).filter(function (d) { return d && (!d.kind || d.kind === 'audioinput'); });
    saved = saved || {};
    var i;
    if (saved.deviceId) {
      for (i = 0; i < list.length; i++) if (list[i].deviceId === saved.deviceId) return { device: list[i], how: 'id' };
    }
    if (saved.label) {
      for (i = 0; i < list.length; i++) if (list[i].label && list[i].label === saved.label) return { device: list[i], how: 'label' };
      var want = normLabel(saved.label);
      if (want) for (i = 0; i < list.length; i++) if (list[i].label && normLabel(list[i].label) === want) return { device: list[i], how: 'fuzzy' };
    }
    return { device: null, how: null };
  }

  function isWrongDevice(trackLabel, savedLabel) {
    if (!trackLabel || !savedLabel) return false;
    return normLabel(trackLabel) !== normLabel(savedLabel);
  }

  // ── level math ──
  function rmsOf(buf) {
    var n = buf ? buf.length : 0; if (!n) return 0;
    var s = 0; for (var i = 0; i < n; i++) s += buf[i] * buf[i];
    return Math.sqrt(s / n);
  }
  function peakOf(buf) {
    var p = 0; for (var i = 0, n = buf ? buf.length : 0; i < n; i++) { var a = Math.abs(buf[i]); if (a > p) p = a; }
    return p;
  }
  function dbfs(x) { return 20 * Math.log10(Math.max(num(x), 1e-9)); }
  function clippedRatio(buf) {
    var n = buf ? buf.length : 0; if (!n) return 0;
    var c = 0; for (var i = 0; i < n; i++) if (Math.abs(buf[i]) >= 0.99) c++;
    return c / n;
  }
  function allZero(buf) { for (var i = 0, n = buf ? buf.length : 0; i < n; i++) if (buf[i] !== 0) return false; return n > 0; }

  // push({rms, peak, clipped (ratio 0..1), zeros (every sample exactly 0), now (ms)}) -> the current reading
  function createLevelTracker(opts) {
    var o = Object.assign({}, DEFAULTS, opts || {});
    var frames = [], zerosSince = null;
    function percentile(vals, q) {
      if (!vals.length) return -120;
      var s = vals.slice().sort(function (a, b) { return a - b; });
      return s[Math.min(s.length - 1, Math.floor(q * s.length))];
    }
    return {
      push: function (f) {
        var now = num(f.now), rms = num(f.rms), peak = num(f.peak);
        var fr = { t: now, db: dbfs(rms), peakDb: dbfs(peak), clipped: num(f.clipped) };
        frames.push(fr);
        var cutoff = now - o.noiseWindowSec * 1000;
        while (frames.length && frames[0].t < cutoff) frames.shift();
        if (f.zeros) { if (zerosSince == null) zerosSince = now; } else zerosSince = null;
        var floor = percentile(frames.map(function (x) { return x.db; }), 0.2);
        // clipping: the share of clipped samples over the last clipWindowSec
        var recent = frames.filter(function (x) { return x.t >= now - o.clipWindowSec * 1000; });
        var clipAvg = recent.length ? recent.reduce(function (a, x) { return a + x.clipped; }, 0) / recent.length : 0;
        var clipping = recent.length >= 3 && clipAvg > o.clipRatio;
        // too quiet: people are talking (frames well above the floor) but never get loud
        var active = frames.filter(function (x) { return x.db > o.activeMinDb && x.db > floor + o.activeAboveFloorDb; });
        var span = frames.length ? (frames[frames.length - 1].t - frames[0].t) / 1000 : 0;
        var tooQuiet = active.length >= o.tooQuietMinActive && span >= o.tooQuietMinSpanSec &&
          Math.max.apply(null, active.map(function (x) { return x.peakDb; })) < o.tooQuietPeakDb;
        var zerosForSec = zerosSince == null ? 0 : (now - zerosSince) / 1000;
        return {
          db: fr.db, peakDb: fr.peakDb, noiseFloorDb: floor, clipping: clipping, tooQuiet: tooQuiet,
          digitalSilence: zerosForSec >= o.digitalSilenceSec, digitalSilenceSec: zerosForSec,
        };
      },
    };
  }

  // ── bandwidth ──
  // freqDb: AnalyserNode.getFloatFrequencyData (fftSize/2 bins, dB). Only voiced frames count; result() is null until minVoicedFrames of them.
  function createBandwidthEstimator(opts) {
    opts = opts || {};
    var o = Object.assign({}, DEFAULTS, opts);
    var sr = opts.sampleRate || 48000, fft = opts.fftSize || 2048;
    var binHz = sr / fft, bins = fft / 2, sums = null, voiced = 0;
    var lo = Math.max(1, Math.round(300 / binHz)), hi = Math.min(bins - 1, Math.round(3000 / binHz));
    return {
      push: function (freqDb) {
        if (!freqDb || freqDb.length < hi + 1) return;
        var m = 0, k;
        for (k = lo; k <= hi; k++) m += freqDb[k];
        m /= (hi - lo + 1);
        if (!(m > o.voicedBandMeanDb)) return;
        if (!sums) { sums = new Float64Array(freqDb.length); }
        for (k = 0; k < freqDb.length; k++) sums[k] += Math.max(freqDb[k], -200);
        voiced++;
      },
      result: function () {
        if (!sums || voiced < o.minVoicedFrames) return null;
        var mean = function (k) { return sums[k] / voiced; };
        var ref = 0, k;
        for (k = lo; k <= hi; k++) ref += mean(k);
        ref /= (hi - lo + 1);
        var thr = ref - o.bandMarginDb, n = sums.length;
        var above = function (i) { return i >= 0 && i < n && mean(i) >= thr; };
        var top = hi;
        for (k = n - 1; k > hi; k--) { if (above(k) && (above(k - 1) || above(k + 1))) { top = k; break; } }
        var cutoffHz = Math.round(top * binHz);
        var cls = cutoffHz < o.narrowMaxHz ? 'narrowband' : cutoffHz < o.wideMaxHz ? 'wideband' : cutoffHz < o.superMaxHz ? 'superwide' : 'fullband';
        return { cutoffHz: cutoffHz, cls: cls, voicedFrames: voiced };
      },
    };
  }

  function describeQuality(cls) {
    if (cls === 'narrowband') return { short: 'Phone-call quality (about 8 kHz)', level: 'warn', text: 'Bluetooth hands-free mode. Speech-to-text will miss more words; use USB if you can.' };
    if (cls === 'wideband') return { short: 'Wide-band call quality (about 16 kHz)', level: 'ok', text: 'Fine for speech-to-text.' };
    if (cls === 'superwide' || cls === 'fullband') return { short: 'Full quality', level: 'ok', text: 'Full quality.' };
    return { short: '', level: 'ok', text: '' };
  }

  // ── errors ──
  function platformOf(ua) {
    ua = String(ua || '');
    if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && /Mobile|Touch/.test(ua))) return 'ios';
    if (/Android/.test(ua)) return 'android';
    if (/Windows/.test(ua)) return 'windows';
    if (/Macintosh|Mac OS X/.test(ua)) return 'macos';
    return 'other';
  }
  function isLocalHost(h) { return /^(localhost|127\.0\.0\.1|\[::1\]|::1)$/.test(String(h || '')); }

  // env: {secure, hasMediaDevices, hasMediaRecorder, ua, host} -> {title, steps[]}
  function micErrorAdvice(err, env) {
    env = env || {};
    var name = err && err.name ? String(err.name) : '';
    var plat = platformOf(env.ua);
    var insecure = env.secure === false || (env.hasMediaDevices === false && !isLocalHost(env.host) && env.secure !== true);
    if (insecure) {
      return { title: 'This page is not secure (http), so the browser blocks the microphone.',
        steps: ['Open nd-world through its https address (your tunnel) or http://localhost on this computer.'] };
    }
    if (env.hasMediaDevices === false) {
      return { title: 'This browser has no microphone access.', steps: ['Try a current Chrome, Edge, Firefox or Safari.'] };
    }
    if (env.hasMediaRecorder === false) {
      return { title: 'This browser cannot record audio (iOS needs 14.3 or newer).', steps: ['Update the browser or the system, or use another browser.'] };
    }
    if (name === 'NotAllowedError' || name === 'PermissionDeniedError' || name === 'SecurityError') {
      var steps;
      if (plat === 'ios') steps = ['Settings → Safari (or the browser you use) → Microphone: allow it, or tap "aA" in the address bar → Website Settings → Microphone → Allow.'];
      else if (plat === 'android') steps = ['Tap the lock icon in the address bar → Permissions → Microphone → Allow.', 'Also check Android Settings → Apps → your browser → Permissions → Microphone.'];
      else if (plat === 'windows') steps = ['Click the lock icon in the address bar → Site settings → Microphone → Allow.', 'Also check Settings → Privacy & security → Microphone → "Let desktop apps access your microphone".'];
      else if (plat === 'macos') steps = ['Click the lock icon in the address bar → Site settings → Microphone → Allow.', 'Also check System Settings → Privacy & Security → Microphone → switch your browser on.'];
      else steps = ['Click the lock icon in the address bar → Site settings → Microphone → Allow.'];
      return { title: 'The microphone is blocked for this site.', steps: steps };
    }
    if (name === 'NotFoundError' || name === 'DevicesNotFoundError') {
      var nf = ['Is the Bluetooth device connected (and paired as a headset)?'];
      if (plat === 'windows') nf.push('On Windows, the device must show under Settings → System → Sound → Input.');
      return { title: 'No microphone found.', steps: nf };
    }
    if (name === 'NotReadableError' || name === 'TrackStartError') {
      return { title: 'The microphone is busy or switching.', steps: ['Close Teams/Zoom/Discord or other apps using it, or reconnect the Bluetooth device.'] };
    }
    if (name === 'OverconstrainedError') {
      return { title: 'The chosen microphone is not available.', steps: ['Pick one again in Microphone settings.'] };
    }
    var msg = (name || 'Error') + (err && err.message ? ': ' + err.message : '');
    return { title: msg, steps: [] };
  }

  // ── container ──
  function pickMime(isTypeSupported) {
    var list = ['audio/webm;codecs=opus', 'audio/ogg;codecs=opus', 'audio/mp4;codecs=mp4a.40.2', 'audio/mp4'];
    for (var i = 0; i < list.length; i++) { try { if (isTypeSupported && isTypeSupported(list[i])) return list[i]; } catch (e) { /* next */ } }
    return '';
  }
  function filenameFor(mime) {
    var m = String(mime || '').toLowerCase();
    if (m.indexOf('mp4') >= 0 || m.indexOf('m4a') >= 0 || m.indexOf('aac') >= 0) return 'recording.m4a';
    if (m.indexOf('ogg') >= 0) return 'recording.ogg';
    if (m.indexOf('wav') >= 0) return 'recording.wav';
    return 'recording.webm';
  }

  // ── per-browser prefs ──
  function defaultPrefs() { return { deviceId: '', label: '', groupId: '', preset: DEFAULT_PRESET, overrides: {}, updatedAt: 0 }; }
  function readPrefs(storage) {
    var out = defaultPrefs();
    try {
      var raw = storage && storage.getItem(PREFS_KEY);
      var o = raw ? JSON.parse(raw) : null;
      if (o && typeof o === 'object') {
        ['deviceId', 'label', 'groupId'].forEach(function (k) { if (typeof o[k] === 'string') out[k] = o[k]; });
        if (typeof o.preset === 'string' && (PRESETS[o.preset] || o.preset === 'custom')) out.preset = o.preset;
        if (o.overrides && typeof o.overrides === 'object') {
          var ov = {};
          ['ec', 'ns', 'agc'].forEach(function (k) { if (typeof o.overrides[k] === 'boolean') ov[k] = o.overrides[k]; });
          if (BITRATES.indexOf(o.overrides.bitrate) >= 0) ov.bitrate = o.overrides.bitrate;
          out.overrides = ov;
        }
        if (typeof o.updatedAt === 'number') out.updatedAt = o.updatedAt;
        if (o.presetChosenHere === true) out.presetChosenHere = true;
        if (o.dictation && typeof o.dictation === 'object') {
          var d = {};
          if (isFinite(o.dictation.holdMs)) d.holdMs = Math.max(150, Math.min(1500, Math.round(o.dictation.holdMs)));
          if (isFinite(o.dictation.silenceStopSec)) d.silenceStopSec = Math.max(5, Math.min(120, Math.round(o.dictation.silenceStopSec)));
          out.dictation = d;
        }
      }
    } catch (e) { /* defaults */ }
    return out;
  }
  function writePrefs(storage, prefs) {
    try {
      var p = Object.assign(defaultPrefs(), prefs || {});
      var clean = { deviceId: String(p.deviceId || ''), label: String(p.label || ''), groupId: String(p.groupId || ''),
        preset: p.preset, overrides: p.overrides || {}, updatedAt: Date.now() };
      if (p.presetChosenHere === true) clean.presetChosenHere = true;
      if (p.dictation && typeof p.dictation === 'object') clean.dictation = p.dictation;
      storage.setItem(PREFS_KEY, JSON.stringify(clean));
      return true;
    } catch (e) { return false; }
  }

  // ── the pre-session mic test ──
  // readings: {label, savedLabel, wrongDevice, noiseFloorDb, peakDb, clipping, tooQuiet, digitalSilence, cls, settings:{echoCancellation,noiseSuppression,autoGainControl,sampleRate,channelCount}}
  // -> {items: [{ok, text}]}: a short checklist (ok true = a tick, false = a warning). The thresholds are heuristics (see DEFAULTS).
  function summarizeMicTest(r) {
    r = r || {};
    var items = [], s = r.settings || {};
    function add(ok, text) { items.push({ ok: !!ok, text: text }); }
    var label = r.label || 'an unnamed input';
    if (r.wrongDevice) add(false, 'Opened ' + label + ', which is not your chosen microphone' + (r.savedLabel ? ' (' + r.savedLabel + ')' : '') + '.');
    else add(true, 'Opened ' + label + '.');
    if (r.digitalSilence || (r.peakDb != null && r.peakDb <= -80)) {
      add(false, 'No sound at all: the microphone is muted on the device or this is the wrong input.');
    } else {
      var floor = num(r.noiseFloorDb);
      if (r.noiseFloorDb == null) { /* not measured */ }
      else if (floor > -45) add(false, 'The room is noisy: noise floor ' + Math.round(floor) + ' dBFS (aim for -50 or lower). Move the mic closer to the speakers or away from fans.');
      else add(true, 'Noise floor ' + Math.round(floor) + ' dBFS.');
      if (r.clipping) add(false, 'Clipping: move the mic away or turn its gain down.');
      else if (r.tooQuiet || (r.peakDb != null && r.peakDb < -35)) add(false, 'Too quiet (peak ' + Math.round(num(r.peakDb)) + ' dBFS): speakers far from the mic? Raise the input volume.');
      else if (r.peakDb != null) add(true, 'Level fine (peak ' + Math.round(num(r.peakDb)) + ' dBFS).');
    }
    if (r.cls) {
      var q = describeQuality(r.cls);
      add(q.level !== 'warn', q.short + (q.text ? '. ' + q.text : ''));
    } else add(true, 'Quality not measured yet (speak for a few seconds).');
    var procs = [];
    if (s.noiseSuppression === false && s.autoGainControl === false) procs.push('noise suppression and auto gain are off');
    if (s.sampleRate) procs.push(s.sampleRate + ' Hz, ' + (s.channelCount || '?') + ' channel(s)');
    if (procs.length) add(true, procs.join('; ') + '.');
    return { items: items };
  }

  // The sentence to read in the A/B test: it holds campaign names when there are any (so the transcript shows which preset gets names right).
  function testSentence(names) {
    var n = (names || []).filter(function (x) { return x && String(x).trim(); }).map(function (x) { return String(x).trim(); }).slice(0, 4);
    if (n.length < 2) return 'Captain Varga Orlov met the Silver Wardens at Kessa Morn’s tavern. Roll initiative: fourteen plus three, the goblin shaman casts Frostbite.';
    var s = n[0] + ' met ' + n[1] + (n[2] ? ' at ' + n[2] : '') + '. Roll initiative: fourteen plus three' + (n[3] ? ', then ' + n[3] + ' answers' : '') + '.';
    return s;
  }

  // ── pause-aware cutting (a cheap energy VAD) ──
  // createVad({noiseFloorDb, hangoverMs}) -> {push({rmsDb, now}) -> {speaking, silentForMs, voicedRatio}, setNoiseFloor(db), threshold(), reset()}
  // A frame is voiced when its RMS is above max(noiseFloor + 8 dB, -50 dBFS); "speaking" lasts hangoverMs (300) past the last voiced frame, so a breath
  // between two words is not a pause. silentForMs counts from the last voiced frame (from the first frame when none was voiced yet).
  function createVad(opts) {
    opts = opts || {};
    var floor = opts.noiseFloorDb == null ? -70 : num(opts.noiseFloorDb), hang = opts.hangoverMs >= 0 ? opts.hangoverMs : 300;
    var lastVoiced = null, first = null, voiced = 0, total = 0;
    function threshold() { return Math.max(floor + 8, -50); }
    return {
      push: function (f) {
        var now = num(f.now), db = num(f.rmsDb);
        if (first == null) first = now;
        total++;
        if (db > threshold()) { lastVoiced = now; voiced++; }
        var since = now - (lastVoiced == null ? first : lastVoiced);
        return { speaking: lastVoiced != null && since <= hang, silentForMs: lastVoiced == null || since > hang ? since : 0, voicedRatio: total ? voiced / total : 0 };
      },
      setNoiseFloor: function (db) { if (isFinite(db)) floor = db; },
      threshold: threshold,
      reset: function () { lastVoiced = null; first = null; voiced = 0; total = 0; },
    };
  }

  // 'cut' once the target length is reached AND the speaker has paused for minPauseMs, or at target + maxOverrunMs whatever happens.
  function planCut(o) {
    o = o || {};
    var elapsed = num(o.elapsedMs), target = num(o.targetMs), silent = num(o.silentForMs);
    var minPause = o.minPauseMs >= 0 ? o.minPauseMs : 500, over = o.maxOverrunMs >= 0 ? o.maxOverrunMs : 20000;
    if (elapsed >= target + over) return 'cut';
    return elapsed >= target && silent >= minPause ? 'cut' : 'continue';
  }

  // The per-segment measurements the server stores (MIC-15 skips a segment flagged silent, MIC-18 shows the flags).
  // acc: {speechRatio, peakDb, noiseFloorDb, clippedRatio, quality, label, preset}; unknown values are left out.
  function segmentStats(acc) {
    acc = acc || {};
    var out = {};
    function r(v, d) { var m = Math.pow(10, d); return Math.round(v * m) / m; }
    if (acc.speechRatio != null && isFinite(acc.speechRatio)) out.speech_ratio = r(acc.speechRatio, 3);
    if (acc.peakDb != null && isFinite(acc.peakDb)) out.peak_db = r(acc.peakDb, 1);
    if (acc.noiseFloorDb != null && isFinite(acc.noiseFloorDb)) out.noise_db = r(acc.noiseFloorDb, 1);
    if (acc.clippedRatio != null && isFinite(acc.clippedRatio)) out.clipped_ratio = r(acc.clippedRatio, 4);
    if (acc.quality) out.quality = String(acc.quality);
    if (acc.label) out.label = String(acc.label).slice(0, 120);
    if (acc.preset) out.preset = String(acc.preset);
    // silent: almost no voiced frames AND never loud. A quiet speaker still has voiced frames, so is not flagged.
    out.silent = out.speech_ratio != null && out.peak_db != null && out.speech_ratio < 0.02 && out.peak_db < -45;
    return out;
  }

  // Keyboard shortcuts while recording (MIC-20): 'mark' = M or Alt+M, 'note' = N. Plain letters are ignored while typing (activeTag is the focused
  // element's tag name, or 'EDITABLE' for a contenteditable); Alt+M works anywhere. Ctrl/Meta combinations are never ours.
  function isMarkKey(ev, activeTag) {
    if (!ev || ev.ctrlKey || ev.metaKey) return null;
    var k = String(ev.key || '').toLowerCase();
    var typing = /^(input|textarea|select|editable)$/i.test(String(activeTag || ''));
    if (ev.altKey) return k === 'm' && !ev.shiftKey ? 'mark' : null;
    if (typing || ev.shiftKey) return null;
    return k === 'm' ? 'mark' : k === 'n' ? 'note' : null;
  }

  // Dictation (MIC-21): saying one of these alone (case and punctuation ignored) drops the clip instead of typing it.
  var CANCEL_WORDS = ['cancel', 'отмена', 'abbrechen', 'annuler', 'cancelar', 'キャンセル', '取消'];
  function isCancelWord(text) {
    var t = String(text || '').toLowerCase().replace(/[\s.,!?;:"'`´“”‘’«»()\[\]{}\-–—…。、！？，]+/g, ' ').trim();
    return CANCEL_WORDS.indexOf(t) !== -1;
  }

  // The prefs a recorder uses: the DEVICE always comes from this browser (ids and labels are per machine); the preset and its overrides come from this browser
  // when the person chose them here (`local.presetChosenHere`), else from the account (`GET /api/mic/prefs`), else what the browser has.
  function effectivePrefs(local, account) {
    local = local || {};
    var out = {}, k;
    for (k in local) out[k] = local[k];
    var acc = account && typeof account === 'object' ? account : {};
    if (!local.presetChosenHere && acc.preset) {
      out.preset = acc.preset;
      out.overrides = acc.overrides && typeof acc.overrides === 'object' ? acc.overrides : {};
    }
    out.dictation = acc.dictation && typeof acc.dictation === 'object' ? acc.dictation : {};
    return out;
  }

  var api = {
    effectivePrefs: effectivePrefs, isMarkKey: isMarkKey, CANCEL_WORDS: CANCEL_WORDS, isCancelWord: isCancelWord,
    PREFS_KEY: PREFS_KEY, DEFAULTS: DEFAULTS, PRESETS: PRESETS, BITRATES: BITRATES,
    resolvePreset: resolvePreset, buildConstraints: buildConstraints,
    normLabel: normLabel, matchDevice: matchDevice, isWrongDevice: isWrongDevice,
    rmsOf: rmsOf, peakOf: peakOf, dbfs: dbfs, clippedRatio: clippedRatio, allZero: allZero,
    createLevelTracker: createLevelTracker, createBandwidthEstimator: createBandwidthEstimator, describeQuality: describeQuality,
    platformOf: platformOf, micErrorAdvice: micErrorAdvice, pickMime: pickMime, filenameFor: filenameFor,
    readPrefs: readPrefs, writePrefs: writePrefs,
    summarizeMicTest: summarizeMicTest, testSentence: testSentence,
    createVad: createVad, planCut: planCut, segmentStats: segmentStats,
  };
  root.ndMicCore = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})(typeof window !== 'undefined' ? window : globalThis);
