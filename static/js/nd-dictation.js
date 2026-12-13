/* Dictation for a composer (the AI Chat, an entity's Ask AI, the Workbench): talk, and the words are typed into the box where the cursor is.
 *
 *   ndDictation.attach(textarea, button, {onError}) -> {stop()}
 *
 *   - Click: hands-free. The microphone opens (the one chosen in Settings > Microphone), a pause of 1.2 s after speech cuts a clip, the clip is
 *     transcribed on the server (POST /api/stt/transcribe, Unsloth Studio) and its text is inserted at the cursor; listening goes on. It stops
 *     after 30 s without speech, on a second click, or on Esc.
 *   - Press and hold (300 ms or more): push-to-talk. Recording while held; the clip is transcribed on release.
 *   - Alt+M in the focused box toggles hands-free. Esc while listening throws away the clip in progress and stops (and is not also passed on, so it
 *     does not stop a running AI turn).
 *   - Saying "cancel" (or отмена, abbrechen, annuler, cancelar, キャンセル, 取消) alone drops that clip.
 *   - It NEVER sends anything: the text goes into the box and Enter sends as always.
 *   - The button shows the state: 🎤 idle, 🔴 listening, ⏳ transcribing. aria-pressed and a polite live status say the same.
 * Needs nd-mic-core.js and nd-base-fetch-guard.js (ndMicOpen / ndMicRecorder / ndMicFilename); nd-dictate.js is used for joining text when present.
 * The pure parts (cancel words, the VAD) are tested in rust/nd-gateway/tests/mic_core.js; the flow in tests/browser/mic_dictation.test.js.
 */
(function (root) {
  'use strict';
  var DEFAULTS = { pauseMs: 1200, idleStopMs: 30000, holdMs: 300, discardAfterMs: 10000, tickMs: 100 };
  // the account's choices (nd-mic-core readPrefs().dictation: holdMs, silenceStopSec), then the test overrides
  function tuning() {
    var acc = {};
    try {
      var d = root.ndMicCore && root.localStorage ? ndMicCore.readPrefs(root.localStorage).dictation : null;
      if (d && d.holdMs) acc.holdMs = d.holdMs;
      if (d && d.silenceStopSec) acc.idleStopMs = d.silenceStopSec * 1000;
    } catch (e) { /* defaults */ }
    return Object.assign({}, DEFAULTS, acc, root.__ndMicTuning || {});
  }

  function joinText(before, spoken) {
    if (root.ndDictate && root.ndDictate.join) return root.ndDictate.join(before, spoken);
    var said = String(spoken || '').replace(/\s+/g, ' ').trim();
    if (!said) return String(before || '');
    return before ? String(before).replace(/[ \t]+$/, '') + ' ' + said : said;
  }

  // Puts `spoken` at the cursor (or over the selection) of a textarea, with one space around it, and moves the cursor behind it.
  function insertAtCursor(area, spoken) {
    var v = area.value, a = area.selectionStart, b = area.selectionEnd;
    if (typeof a !== 'number') { a = b = v.length; }
    var before = v.slice(0, a), after = v.slice(b);
    var head = joinText(before, spoken);
    var gap = after && !/^\s/.test(after) ? ' ' : '';
    area.value = head + gap + after;
    try { area.setSelectionRange(head.length, head.length); } catch (e) { /* not selectable */ }
    area.dispatchEvent(new Event('input', { bubbles: true }));
  }

  function attach(area, btn, opts) {
    opts = opts || {};
    if (!area || !btn) return { stop: function () {} };
    var idleLabel = btn.textContent && btn.textContent.trim() ? btn.textContent : '🎤';
    var status = document.createElement('span');
    status.className = 'nd-dictation-status';
    status.setAttribute('aria-live', 'polite');
    status.style.cssText = 'position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0);white-space:nowrap';
    if (btn.parentNode) btn.parentNode.insertBefore(status, btn.nextSibling);
    btn.setAttribute('aria-pressed', 'false');
    btn.setAttribute('aria-keyshortcuts', 'Alt+M');

    var mode = 'idle';            // 'idle' | 'hands-free' | 'ptt'
    var pending = 0;              // clips being transcribed
    var session = null;           // the open microphone while listening
    var chain = Promise.resolve();   // transcriptions finish in the order they were spoken

    function render() {
      var listening = mode !== 'idle';
      btn.textContent = listening ? '🔴' : (pending ? '⏳' : idleLabel);
      btn.setAttribute('aria-pressed', String(listening));
      var say = listening ? (mode === 'ptt' ? 'Listening while you hold the button' : 'Listening. Press Escape to cancel') : (pending ? 'Transcribing' : '');
      if (status.textContent !== say) status.textContent = say;
      btn.title = listening ? 'Listening… click to stop, Esc to cancel (nothing is sent)' : (pending ? 'Transcribing…' : 'Dictate: click to talk hands-free, or hold to talk. Alt+M. Nothing is sent until you press Enter.');
    }
    function fail(msg) { if (opts.onError) opts.onError(msg); else { try { alert(msg); } catch (e) { /* no dialogs */ } } }

    function transcribe(blob, mime) {
      pending++; render();
      var fd = new FormData();
      fd.append('file', new File([blob], typeof ndMicFilename === 'function' ? ndMicFilename(mime) : 'recording.webm', { type: mime }));
      chain = chain.then(function () {
        return fetch('/api/stt/transcribe', { method: 'POST', body: fd }).then(function (res) {
          return res.json().catch(function () { return {}; }).then(function (d) {
            if (!res.ok) throw new Error(d.detail || d.error || ('Transcription failed (' + res.status + ')'));
            var text = String(d.text || '').trim();
            if (!text) return;
            if (root.ndMicCore && ndMicCore.isCancelWord && ndMicCore.isCancelWord(text)) return;   // said "cancel": drop it
            insertAtCursor(area, text);
          });
        }).catch(function (e) { fail('Dictation: ' + ((e && e.message) || 'the speech could not be transcribed')); })
          .then(function () { pending--; render(); });
      });
    }

    function closeSession() {
      var s = session;
      session = null;
      if (!s) return;
      clearInterval(s.timer);
      try { if (s.rec && s.rec.isRecording()) s.rec.stop(); } catch (e) { /* already stopped */ }
      try { s.ctx && s.ctx.close && s.ctx.close(); } catch (e) { /* closed */ }
      // the tracks are released after the last recorder stopped (its onstop runs asynchronously)
      setTimeout(function () { try { s.info.stream.getTracks().forEach(function (t) { t.stop(); }); } catch (e) { /* gone */ } }, 400);
      window.removeEventListener('keydown', onEsc, true);
    }

    function stopAll(discard) {
      var s = session;
      mode = 'idle';
      if (s && discard) s.discardNow = true;
      closeSession();
      render();
    }

    // one utterance recorder on the shared stream; its own `clip.keep` (set when the clip was cut on purpose) decides whether the audio is transcribed,
    // so a late `stop` event of an earlier clip can never be mixed up with the next one
    function startClip(s) {
      var clip = { keep: false };
      s.clip = clip; s.clipStart = Date.now(); s.heard = false;
      s.rec = ndMicRecorder(function (blob, mime) {
        if (clip.keep && !s.discardNow && blob && blob.size) transcribe(blob, mime);
      }, function (err) { fail(typeof ndMicErrorText === 'function' ? ndMicErrorText(err, ' ') : 'Recording error'); stopAll(true); }, s.info.stream, {});
      return s.rec.start();
    }

    function tick() {
      var s = session;
      if (!s || !s.analyser) return;
      var T = tuning(), now = Date.now();
      s.analyser.getFloatTimeDomainData(s.buf);
      var db = ndMicCore.dbfs(ndMicCore.rmsOf(s.buf));
      var v = s.vad.push({ rmsDb: db, now: now });
      if (v.speaking) { s.heard = true; s.lastSpeech = now; }
      if (mode !== 'hands-free') return;
      if (now - s.lastSpeech > T.idleStopMs) { stopAll(false); return; }   // nobody is talking: do not leave the microphone hot
      if (s.heard && v.silentForMs >= T.pauseMs && s.rec && s.rec.isRecording()) {
        // a pause after speech: this clip is complete; the next one starts right away
        s.clip.keep = true;
        s.rec.stop();
        setTimeout(function () { if (session === s && mode === 'hands-free') startClip(s); }, 30);
      } else if (!s.heard && s.rec && s.rec.isRecording() && now - s.clipStart > T.discardAfterMs) {
        // a long stretch of nothing: start the clip over, so a quiet room never becomes a huge upload
        s.rec.stop();
        setTimeout(function () { if (session === s && mode === 'hands-free') startClip(s); }, 30);
      }
    }

    function onEsc(e) {
      if (e.key !== 'Escape' || mode === 'idle') return;
      e.preventDefault(); e.stopPropagation(); e.stopImmediatePropagation();
      stopAll(true);
    }

    async function begin(newMode) {
      if (mode !== 'idle' || session) return false;
      if (!navigator.mediaDevices || !window.MediaRecorder || !root.ndMicOpen || !root.ndMicCore) { fail(typeof ndMicErrorText === 'function' ? ndMicErrorText(new Error('Microphone recording is not supported in this browser'), ' ') : 'Microphone recording is not supported in this browser'); return false; }
      mode = newMode; render();
      var info;
      try { info = await ndMicOpen({}); }
      catch (e) { mode = 'idle'; render(); fail(typeof ndMicErrorText === 'function' ? ndMicErrorText(e, ' ') : 'Microphone error'); return false; }
      if (mode === 'idle') { try { info.stream.getTracks().forEach(function (t) { t.stop(); }); } catch (e) { /* gone */ } return false; }   // stopped while opening
      var s = { info: info, vad: ndMicCore.createVad({ noiseFloorDb: -70 }), lastSpeech: Date.now(), heard: false, clip: null, discardNow: false, rec: null };
      try {
        var AC = root.AudioContext || root.webkitAudioContext;
        s.ctx = new AC();
        var src = s.ctx.createMediaStreamSource(info.stream);
        s.analyser = s.ctx.createAnalyser(); s.analyser.fftSize = 2048;
        s.buf = new Float32Array(s.analyser.fftSize);
        src.connect(s.analyser);
      } catch (e) { s.analyser = null; }
      session = s;
      window.addEventListener('keydown', onEsc, true);
      var started = await startClip(s);
      if (!started) { stopAll(true); return false; }
      if (newMode === 'hands-free') s.timer = setInterval(tick, tuning().tickMs);
      else s.timer = setInterval(function () { if (s.analyser) tick(); }, tuning().tickMs);
      return true;
    }

    // ends the listening; a clip in progress is kept (hands-free stop / push-to-talk release) unless `discard`
    function finish(discard) {
      var s = session;
      if (!s) { mode = 'idle'; render(); return; }
      if (!discard && s.clip && s.rec && s.rec.isRecording() && (mode === 'ptt' || s.heard)) s.clip.keep = true;
      stopAll(discard);
    }

    function toggleHandsFree() {
      if (mode === 'hands-free') { finish(false); return; }
      if (mode === 'idle') begin('hands-free');
    }

    // pointer: a short press toggles hands-free, a long one is push-to-talk
    var holdTimer = null, held = false, pointerDown = false;
    btn.addEventListener('pointerdown', function (e) {
      if (e.button != null && e.button !== 0) return;
      pointerDown = true; held = false;
      if (mode !== 'idle') return;   // a press that will stop the listening: decided on release
      clearTimeout(holdTimer);
      holdTimer = setTimeout(function () { held = true; begin('ptt'); }, tuning().holdMs);
    });
    function release() {
      if (!pointerDown) return;
      pointerDown = false;
      clearTimeout(holdTimer);
      if (held) { held = false; if (mode === 'ptt') finish(false); return; }
      toggleHandsFree();
    }
    btn.addEventListener('pointerup', release);
    btn.addEventListener('pointercancel', function () { if (held && mode === 'ptt') { held = false; pointerDown = false; finish(false); } else { pointerDown = false; clearTimeout(holdTimer); } });
    btn.addEventListener('contextmenu', function (e) { if (held || mode === 'ptt') e.preventDefault(); });
    // keyboard activation (Enter / Space on the focused button) has no pointer events
    btn.addEventListener('click', function (e) { e.preventDefault(); e.stopPropagation(); if (e.detail === 0) toggleHandsFree(); });
    area.addEventListener('keydown', function (e) {
      if (e.altKey && !e.ctrlKey && !e.metaKey && String(e.key).toLowerCase() === 'm') { e.preventDefault(); toggleHandsFree(); }
    });
    // leaving the page or the box does not leave a hot microphone behind
    window.addEventListener('pagehide', function () { stopAll(true); });
    render();
    return { stop: function () { stopAll(true); } };
  }

  // buttons that name their box (data-nd-dictate-for="<textarea id>") are wired once the page is read
  function wireAll() {
    var list = document.querySelectorAll('[data-nd-dictate-for]');
    for (var i = 0; i < list.length; i++) {
      var b = list[i];
      if (b.__ndDictation) continue;
      var area = document.getElementById(b.getAttribute('data-nd-dictate-for'));
      if (area) b.__ndDictation = attach(area, b, {});
    }
  }
  if (typeof document !== 'undefined') {
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', wireAll); else wireAll();
  }

  var api = { attach: attach, insertAtCursor: insertAtCursor, wireAll: wireAll };
  root.ndDictation = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})(typeof window !== 'undefined' ? window : globalThis);
