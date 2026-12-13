// The Microphone panel: which input to use, which processing preset, and what the browser actually opened.
//
//   ndMicPanel.mount(containerEl)  - the panel inline (Settings > Microphone)
//   ndMicPanel.open(anchorEl)      - the same panel in a small popover under a mic button (the ⚙ next to every mic)
//
// The choice is per browser (localStorage 'ndMic:v1', see nd-mic-core.js): device ids change between visits, so the device is remembered by
// its label and found again by id, then label, then a normalised label. Everything that records (ndMicOpen in nd-base-fetch-guard.js)
// reads the same choice. The pure logic is tested under Node (rust/nd-gateway/tests/mic_core.js); this file is the DOM around it.
(function (root) {
  'use strict';
  var core = root.ndMicCore;
  if (!core) return;

  function store() { try { return root.localStorage; } catch (e) { return null; } }
  function el(tag, props, text) {
    var e = document.createElement(tag);
    if (props) for (var k in props) { if (k === 'style') e.style.cssText = props[k]; else e[k] = props[k]; }
    if (text != null) e.textContent = text;
    return e;
  }
  var FIELD = 'width:100%;max-width:26rem;padding:.35rem .5rem;background:var(--bg3);color:var(--text);border:1px solid var(--border);border-radius:4px;font-size:.85rem';
  var SMALL = 'font-size:.78rem;color:var(--text-dim);line-height:1.45';

  // The account's defaults (GET/POST /api/mic/prefs): fetched once per page, applied to this browser unless the preset was chosen here; failures are ignored
  // (signed out, offline, an old server): the browser's own choice always works.
  function pushAccount(prefs) {
    try {
      fetch('/api/mic/prefs', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ preset: prefs.preset, overrides: prefs.overrides || {}, dictation: prefs.dictation || {} }) }).catch(function () { /* optional */ });
    } catch (e) { /* optional */ }
  }
  var accountSynced = null;
  function syncFromAccount() {
    if (accountSynced) return accountSynced;
    accountSynced = (typeof fetch !== 'function' ? Promise.resolve(null) : fetch('/api/mic/prefs', { credentials: 'same-origin' })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (d) {
        if (!d || !d.prefs || !core.effectivePrefs) return null;
        var local = core.readPrefs(store());
        var eff = core.effectivePrefs(local, d.prefs);
        if (eff.preset !== local.preset || JSON.stringify(eff.overrides || {}) !== JSON.stringify(local.overrides || {}) || JSON.stringify(eff.dictation || {}) !== JSON.stringify(local.dictation || {})) {
          core.writePrefs(store(), Object.assign({}, local, { preset: eff.preset, overrides: eff.overrides || {}, dictation: eff.dictation || {} }));
        }
        return eff;
      })
      .catch(function () { return null; }));
    return accountSynced;
  }

  function render(container) {
    var prefs = core.readPrefs(store());
    syncFromAccount().then(function (eff) { if (eff && !destroyed) { var cur = core.readPrefs(store()); prefs.preset = cur.preset; prefs.overrides = cur.overrides; prefs.dictation = cur.dictation; syncPreset(); } });
    var stream = null, meter = null, destroyed = false;
    var devices = [], summaryTimer = null, lastOpened = null, busyAB = false;

    var wrap = el('div', { className: 'nd-mic-panel', style: 'display:flex;flex-direction:column;gap:.7rem' });

    // — device —
    var devRow = el('div', { style: 'display:flex;flex-direction:column;gap:.3rem' });
    devRow.appendChild(el('label', { style: 'font-size:.85rem;font-weight:bold' }, 'Microphone'));
    var devSel = el('select', { id: 'nd-mic-device', style: FIELD });
    devSel.setAttribute('aria-label', 'Microphone');
    var allowBtn = el('button', { type: 'button', className: 'ai-recap-btn', style: 'display:none;align-self:flex-start' }, 'Allow microphone to list devices');
    var devNote = el('div', { style: SMALL });
    devRow.appendChild(devSel); devRow.appendChild(allowBtn); devRow.appendChild(devNote);

    // — preset —
    var preRow = el('div', { style: 'display:flex;flex-direction:column;gap:.3rem' });
    preRow.appendChild(el('label', { style: 'font-size:.85rem;font-weight:bold' }, 'Preset'));
    var preSel = el('select', { id: 'nd-mic-preset', style: FIELD });
    preSel.setAttribute('aria-label', 'Microphone preset');
    ['laptop', 'speakerphone', 'studio'].forEach(function (id) { preSel.appendChild(el('option', { value: id }, core.PRESETS[id].label)); });
    preSel.appendChild(el('option', { value: 'custom' }, 'Custom'));
    var preNote = el('div', { style: SMALL });
    var custom = el('div', { style: 'display:none;gap:.8rem;flex-wrap:wrap;align-items:center;font-size:.82rem' });
    var boxes = {};
    [['ec', 'Echo cancellation'], ['ns', 'Noise suppression'], ['agc', 'Auto gain']].forEach(function (p) {
      var lab = el('label', { style: 'display:flex;gap:.3rem;align-items:center' });
      var cb = el('input', { type: 'checkbox', style: 'width:auto' });
      boxes[p[0]] = cb; lab.appendChild(cb); lab.appendChild(document.createTextNode(p[1])); custom.appendChild(lab);
    });
    var brSel = el('select', { style: 'padding:.25rem .4rem;background:var(--bg3);color:var(--text);border:1px solid var(--border);border-radius:4px' });
    brSel.setAttribute('aria-label', 'Bitrate');
    core.BITRATES.forEach(function (b) { brSel.appendChild(el('option', { value: String(b) }, (b / 1000) + ' kbps')); });
    custom.appendChild(brSel);
    preRow.appendChild(preSel); preRow.appendChild(preNote); preRow.appendChild(custom);

    // — test —
    var testRow = el('div', { style: 'display:flex;flex-direction:column;gap:.4rem' });
    var testBtn = el('button', { type: 'button', className: 'ai-recap-btn', style: 'align-self:flex-start' }, '🎙 Test microphone');
    var openedBox = el('div', { style: SMALL + ';display:none;border:1px solid var(--border);border-radius:4px;padding:.45rem .6rem;background:var(--bg3)' });
    var meterBox = el('div', { style: 'display:none' });
    var summaryBox = el('ul', { id: 'nd-mic-summary', style: SMALL + ';display:none;margin:0;padding-left:1.1rem;list-style:none' });
    var abBtn = el('button', { type: 'button', id: 'nd-mic-ab-btn', className: 'ai-recap-btn', style: 'align-self:flex-start' }, '🧪 A/B presets (3 × 5 s)');
    var abNote = el('div', { id: 'nd-mic-ab-note', style: SMALL + ';display:none' });
    var abTable = el('table', { id: 'nd-mic-ab-table', style: SMALL + ';display:none;border-collapse:collapse;width:100%' });
    testRow.appendChild(testBtn); testRow.appendChild(meterBox); testRow.appendChild(openedBox); testRow.appendChild(summaryBox);
    testRow.appendChild(abBtn); testRow.appendChild(abNote); testRow.appendChild(abTable);

    // BLUETOOTH NOTE. "A Bluetooth speakerphone drops to call quality while its microphone is on, music through it too" is general Bluetooth
    // (HFP/HSP) behaviour assumed for the EMEET M0 Plus, and the iOS sentence is WebKit behaviour as commonly reported: both UNVERIFIED here.
    var help = el('div', { style: SMALL + ';border-top:1px solid var(--border);padding-top:.5rem' },
      'A Bluetooth speakerphone switches to call quality while its microphone is on, and so does music played through it. ' +
      'On iPhone and iPad the browser always uses the system microphone (choose it in Control Centre). ' +
      'This choice is kept in this browser only.');

    [devRow, preRow, testRow, help].forEach(function (n) { wrap.appendChild(n); });
    container.appendChild(wrap);

    function save() { core.writePrefs(store(), prefs); }
    // a preset chosen here is this browser's choice and also the account's default (the device never leaves the browser)
    function saveChosen() { prefs.presetChosenHere = true; save(); pushAccount(prefs); }

    function syncPreset() {
      preSel.value = prefs.preset;
      var p = core.resolvePreset(prefs.preset, prefs.overrides);
      custom.style.display = prefs.preset === 'custom' ? 'flex' : 'none';
      boxes.ec.checked = p.ec; boxes.ns.checked = p.ns; boxes.agc.checked = p.agc; brSel.value = String(p.bitrate);
      preNote.textContent = prefs.preset === 'speakerphone'
        ? 'The device cleans the sound itself, so the browser’s noise suppression and auto gain are off (echo cancellation stays on).'
        : prefs.preset === 'studio' ? 'No browser processing at all, 48 kbps.'
        : prefs.preset === 'custom' ? '' : 'Echo cancellation, noise suppression and auto gain on (the browser default).';
    }

    function fillDevices() {
      var labelled = devices.some(function (d) { return d.label; });
      devSel.innerHTML = '';
      devSel.appendChild(el('option', { value: '' }, 'Browser default'));
      devices.forEach(function (d, i) { devSel.appendChild(el('option', { value: d.deviceId }, d.label || ('Microphone ' + (i + 1)))); });
      var m = core.matchDevice(devices, prefs);
      devSel.value = m.device ? m.device.deviceId : '';
      allowBtn.style.display = labelled || !devices.length ? 'none' : '';
      if (prefs.label && !m.device && labelled) devNote.textContent = '“' + prefs.label + '” is not connected right now; the browser default is used until it is.';
      else if (!devices.length) devNote.textContent = 'No microphone found. Is the Bluetooth device connected (and paired as a headset)?';
      else devNote.textContent = '';
    }

    function listDevices() {
      if (!navigator.mediaDevices || !navigator.mediaDevices.enumerateDevices) {
        devNote.textContent = (root.ndMicErrorText ? root.ndMicErrorText(new Error('no devices'), ' ') : 'This page cannot reach the microphone.');
        return Promise.resolve();
      }
      return navigator.mediaDevices.enumerateDevices().then(function (all) {
        if (destroyed) return;
        devices = all.filter(function (d) { return d.kind === 'audioinput'; });
        fillDevices();
      }).catch(function () { /* the list stays as it was */ });
    }

    allowBtn.onclick = function () {
      navigator.mediaDevices.getUserMedia({ audio: true }).then(function (s) {
        s.getTracks().forEach(function (t) { t.stop(); });
        return listDevices();
      }).catch(function (e) { devNote.textContent = root.ndMicErrorText ? root.ndMicErrorText(e, ' ') : String(e && e.message || e); });
    };

    devSel.onchange = function () {
      var d = devices.filter(function (x) { return x.deviceId === devSel.value; })[0];
      prefs.deviceId = d ? d.deviceId : ''; prefs.label = d ? d.label : ''; prefs.groupId = d ? d.groupId || '' : '';
      save();
      if (stream) startTest();
    };
    preSel.onchange = function () {
      var prev = prefs.preset;
      prefs.preset = preSel.value;
      if (prefs.preset !== 'custom') prefs.overrides = {};
      else if (!Object.keys(prefs.overrides).length) { var b = core.resolvePreset(prev); prefs.overrides = { ec: b.ec, ns: b.ns, agc: b.agc, bitrate: b.bitrate }; }
      saveChosen(); syncPreset();
      if (stream) startTest();
    };
    function customChanged() {
      prefs.overrides = { ec: boxes.ec.checked, ns: boxes.ns.checked, agc: boxes.agc.checked, bitrate: parseInt(brSel.value, 10) };
      saveChosen();
      if (stream) startTest();
    }
    ['ec', 'ns', 'agc'].forEach(function (k) { boxes[k].onchange = customChanged; });
    brSel.onchange = customChanged;
    if (navigator.mediaDevices && navigator.mediaDevices.addEventListener) {
      navigator.mediaDevices.addEventListener('devicechange', listDevices);
    }

    function stopTest() {
      if (summaryTimer) { clearTimeout(summaryTimer); summaryTimer = null; }
      if (meter) { try { meter.stop(); } catch (e) { /* gone */ } meter = null; }
      if (stream) { stream.getTracks().forEach(function (t) { t.stop(); }); stream = null; }
      meterBox.style.display = 'none'; meterBox.textContent = '';
      testBtn.textContent = '🎙 Test microphone';
    }

    function showOpened(info) {
      lastOpened = info;
      openedBox.style.display = '';
      openedBox.textContent = '';
      var s = info.settings || {};
      var line = el('div', null, 'Opened: ' + (info.label || 'unnamed input'));
      line.style.color = 'var(--text)';
      openedBox.appendChild(line);
      openedBox.appendChild(el('div', null, (s.sampleRate ? s.sampleRate + ' Hz' : 'sample rate unknown') + ' · ' + (s.channelCount || '?') + ' channel(s) · echo cancel ' +
        (s.echoCancellation ? 'on' : 'off') + ' · noise suppression ' + (s.noiseSuppression ? 'on' : 'off') + ' · auto gain ' + (s.autoGainControl ? 'on' : 'off')));
      var q = el('div', { id: 'nd-mic-quality' }); openedBox.appendChild(q);
      if (info.wrongDevice || info.fallback) {
        var warn = el('div', { style: 'color:#ff6b6b;font-weight:bold' }, '⚠ This is not your chosen microphone “' + info.savedLabel + '”. The browser opened another input.');
        openedBox.appendChild(warn);
      }
    }

    function tuning() { return Object.assign({ testSeconds: 10, abSeconds: 5, abLeadSeconds: 3 }, root.__ndMicTuning || {}); }
    function testSeconds() { return tuning().testSeconds; }

    // After the test seconds: the checklist (pure summarizeMicTest). Nothing is uploaded.
    function showSummary() {
      summaryTimer = null;
      if (!meter || destroyed) return;
      var st = meter.stats() || {}, info = lastOpened || {}, s = info.settings || {};
      var res = core.summarizeMicTest({
        label: info.label, savedLabel: info.savedLabel, wrongDevice: info.wrongDevice || info.fallback,
        noiseFloorDb: st.noiseFloorDb, peakDb: st.peakDb, clipping: st.state && st.state.clipping, tooQuiet: st.state && st.state.tooQuiet,
        digitalSilence: st.state && st.state.digitalSilence, cls: st.cls, settings: s,
      });
      summaryBox.textContent = '';
      res.items.forEach(function (it) {
        var li = el('li', { style: 'color:' + (it.ok ? 'var(--text)' : '#e0b050') }, (it.ok ? '✔ ' : '⚠ ') + it.text);
        summaryBox.appendChild(li);
      });
      summaryBox.style.display = '';
    }

    // The A/B: for each preset reopen the stream with it, record abSeconds, send the clip to /api/stt/transcribe (stores nothing), show a row.
    function recordClip(info, presetId, seconds) {
      return new Promise(function (resolve) {
        var done = false;
        var rec = root.ndMicRecorder(function (blob, mime) { if (!done) { done = true; resolve({ blob: blob, mime: mime }); } },
          function (e) { if (!done) { done = true; resolve({ error: e }); } }, info.stream, { presetId: presetId });
        rec.start().then(function (ok) {
          if (!ok) return;
          setTimeout(function () { rec.stop(); }, seconds * 1000);
        });
      });
    }
    function abRow(cells) {
      var tr = el('tr');
      cells.forEach(function (c, i) {
        var td = el('td', { style: 'border-top:1px solid var(--border);padding:.25rem .4rem;vertical-align:top' + (i === 1 ? ';color:var(--text)' : '') });
        if (c && c.node) td.appendChild(c.node); else td.textContent = c == null ? '' : String(c);
        tr.appendChild(td);
      });
      return tr;
    }
    function runAB() {
      if (busyAB) return;
      busyAB = true; abBtn.disabled = true;
      stopTest();
      var seconds = tuning().abSeconds;
      abTable.style.display = ''; abTable.textContent = '';
      var head = el('tr'); ['Preset', 'What Studio heard', 'Seconds', 'Levels', ''].forEach(function (h) { head.appendChild(el('th', { style: 'text-align:left;padding:.25rem .4rem' }, h)); });
      abTable.appendChild(head);
      var slow = null;
      var order = ['laptop', 'speakerphone', 'studio'];
      var chain = loadNames().then(function () { abNote.style.display = ''; abNote.textContent = 'Read the same sentence each time: ' + core.testSentence(abNames) + ' (starting in ' + tuning().abLeadSeconds + ' s)'; })
        .then(function () { return new Promise(function (r) { setTimeout(r, tuning().abLeadSeconds * 1000); }); });
      order.forEach(function (id) {
        chain = chain.then(function () {
          if (destroyed) return;
          var row = abRow([core.PRESETS[id].label, 'recording ' + seconds + ' s…', '', '', '']);
          abTable.appendChild(row);
          var local = null, m = null;
          return root.ndMicOpen({ presetId: id }).then(function (info) {
            local = info;
            m = root.ndMicPanel.meter(info.stream, null, null);
            return recordClip(info, id, seconds);
          }).then(function (clip) {
            var st = m && m.stats(); if (m) m.stop();
            if (local) local.stream.getTracks().forEach(function (t) { t.stop(); });
            var levels = st ? Math.round(st.peakDb) + ' dB peak, floor ' + Math.round(st.noiseFloorDb) + ' dB' : '';
            if (clip.error) { row.replaceWith(abRow([core.PRESETS[id].label, '⚠ ' + (clip.error.message || clip.error), '', levels, ''])); return; }
            var t0 = Date.now();
            row.cells[1].textContent = 'transcribing…';
            slow = setTimeout(function () { abNote.textContent = 'Studio may need a minute to load the speech model.'; }, 10000);
            var fd = new FormData();
            fd.append('file', clip.blob, root.ndMicFilename ? root.ndMicFilename(clip.mime) : 'recording.webm');
            return fetch('/api/stt/transcribe', { method: 'POST', body: fd, credentials: 'same-origin' }).then(function (r) {
              return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, j: j }; });
            }).then(function (res) {
              clearTimeout(slow);
              var secs = ((Date.now() - t0) / 1000).toFixed(1);
              var text = res.ok ? (res.j.text || '(nothing heard)') : '⚠ ' + (res.j.detail || res.j.message || 'Studio did not answer');
              var pick = el('button', { type: 'button', className: 'ai-recap-btn', style: 'padding:.15rem .5rem' }, 'Use this');
              pick.setAttribute('data-preset', id);
              pick.onclick = function () {
                prefs.preset = id; prefs.overrides = {}; saveChosen(); syncPreset();
                abNote.textContent = 'Preset set to “' + core.PRESETS[id].label + '”.';
              };
              row.replaceWith(abRow([core.PRESETS[id].label, text, secs, levels, { node: pick }]));
            });
          }).catch(function (e) {
            if (m) m.stop();
            if (local) local.stream.getTracks().forEach(function (t) { t.stop(); });
            row.replaceWith(abRow([core.PRESETS[id].label, '⚠ ' + (root.ndMicErrorText ? root.ndMicErrorText(e, ' ') : (e && e.message)), '', '', '']));
          });
        });
      });
      chain.then(function () { busyAB = false; abBtn.disabled = false; if (!/Preset set/.test(abNote.textContent)) abNote.textContent += ' — pick the winner with “Use this”.'; });
    }
    abBtn.onclick = runAB;
    var abNames = [];
    // names from the campaign (MIC-17's /api/stt/vocabulary); an older server or a 4xx leaves the fixed sentence
    function loadNames() {
      var sidm = /\/sessions\/(\d+)/.exec(location.pathname);
      return fetch('/api/stt/vocabulary' + (sidm ? '?session_id=' + sidm[1] : ''), { credentials: 'same-origin' }).then(function (r) { return r.ok ? r.json() : null; })
        .then(function (j) { if (j && j.names) abNames = j.names; }).catch(function () { /* the fixed sentence stays */ });
    }

    function startTest() {
      stopTest();
      testBtn.disabled = true;
      var open = root.ndMicOpen ? root.ndMicOpen() : navigator.mediaDevices.getUserMedia({ audio: true }).then(function (s) { return { stream: s, label: '', settings: {}, preset: {} }; });
      Promise.resolve(open).then(function (info) {
        testBtn.disabled = false;
        if (destroyed) { info.stream.getTracks().forEach(function (t) { t.stop(); }); return; }
        stream = info.stream;
        testBtn.textContent = '⏹ Stop test';
        showOpened(info);
        listDevices();   // labels are known now
        if (root.ndMicPanel && root.ndMicPanel.meter) {
          meterBox.style.display = '';
          summaryBox.style.display = 'none'; summaryBox.textContent = '';
          summaryTimer = setTimeout(showSummary, testSeconds() * 1000);
          meter = root.ndMicPanel.meter(stream, meterBox, function (ev) {
            if (ev.type === 'quality' || ev.type === 'qualityDrop') {
              var q = document.getElementById('nd-mic-quality');
              if (q && ev.quality) { q.textContent = ev.quality.short + (ev.quality.text ? ' — ' + ev.quality.text : ''); q.style.color = ev.quality.level === 'warn' ? '#e0b050' : 'var(--text)'; }
            }
          });
        }
      }).catch(function (e) {
        testBtn.disabled = false;
        openedBox.style.display = '';
        openedBox.textContent = '⚠ ' + (root.ndMicErrorText ? root.ndMicErrorText(e, ' ') : (e && e.message));
        openedBox.style.color = '#ff6b6b';
      });
    }
    testBtn.onclick = function () {
      openedBox.style.color = '';
      if (stream) { stopTest(); } else startTest();
    };

    syncPreset();
    listDevices();
    return { startTest: function () { if (!stream) startTest(); }, destroy: function () { destroyed = true; stopTest(); if (navigator.mediaDevices && navigator.mediaDevices.removeEventListener) navigator.mediaDevices.removeEventListener('devicechange', listDevices); } };
  }

  var popover = null;
  function closePopover() {
    if (!popover) return;
    popover.inst.destroy();
    if (popover.node.parentNode) popover.node.parentNode.removeChild(popover.node);
    document.removeEventListener('keydown', popover.onKey, true);
    document.removeEventListener('mousedown', popover.onDown, true);
    if (popover.anchor && popover.anchor.focus) { try { popover.anchor.focus(); } catch (e) { /* gone */ } }
    popover = null;
  }

  function open(anchor, opts) {
    var wasOpen = popover && popover.anchor === anchor;
    closePopover();
    if (wasOpen) return;
    var node = el('div', { role: 'dialog', style: 'position:fixed;z-index:10000;background:var(--bg2,var(--bg3));color:var(--text);border:1px solid var(--border);border-radius:6px;padding:.8rem .9rem;box-shadow:0 8px 28px rgba(0,0,0,.5);width:min(30rem,calc(100vw - 32px));max-height:80vh;overflow:auto' });
    node.setAttribute('aria-label', 'Microphone settings');
    var head = el('div', { style: 'display:flex;justify-content:space-between;align-items:center;margin-bottom:.5rem' });
    head.appendChild(el('strong', null, '🎙 Microphone'));
    var x = el('button', { type: 'button', title: 'Close', style: 'background:none;border:none;color:var(--text-dim);font-size:1.1rem;cursor:pointer' }, '✕');
    x.setAttribute('aria-label', 'Close'); x.onclick = closePopover;
    head.appendChild(x);
    node.appendChild(head);
    var body = el('div');
    node.appendChild(body);
    document.body.appendChild(node);
    var inst = render(body);
    if (opts && opts.memo) {
      // dictation owns the main mic button of the AI composers; recording a clip that is attached as a file lives here
      var memo = el('button', { type: 'button', style: 'margin-top:.7rem;padding:.35rem .6rem;cursor:pointer;background:var(--bg3);color:var(--text);border:1px solid var(--border);border-radius:4px' }, '🎤 Record a voice memo as an attachment');
      memo.title = 'Records one clip and attaches it to the message as audio (transcribed on the server); the main 🎤 button types what you say into the box instead';
      memo.onclick = function () { closePopover(); try { opts.memo(); } catch (e) { /* the page has no attachments */ } };
      node.appendChild(memo);
    }
    if (opts && opts.test) inst.startTest();
    var r = anchor && anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : { left: 16, bottom: 16, top: 16 };
    var left = Math.max(16, Math.min(r.left, (window.innerWidth || 800) - node.offsetWidth - 16));
    var top = r.bottom + 6;
    if (top + 200 > (window.innerHeight || 600)) top = Math.max(8, r.top - node.offsetHeight - 6);
    node.style.left = left + 'px'; node.style.top = top + 'px';
    var onKey = function (e) { if (e.key === 'Escape') { e.stopPropagation(); closePopover(); } };
    var onDown = function (e) { if (!node.contains(e.target) && e.target !== anchor && !(anchor && anchor.contains && anchor.contains(e.target))) closePopover(); };
    document.addEventListener('keydown', onKey, true);
    document.addEventListener('mousedown', onDown, true);
    popover = { node: node, inst: inst, anchor: anchor, onKey: onKey, onDown: onDown };
    var first = node.querySelector('select, button');
    if (first && first.focus) first.focus();
  }

  function mount(container) { if (container && !container.__ndMicMounted) { container.__ndMicMounted = true; return render(container); } return null; }

  // Adds a small ⚙ after every mic button (the buttons are in templates of their own; this keeps them as they are).
  function decorate() {
    if (document.getElementById('ai-mic-btn') || document.getElementById('ep-mic-btn') || document.getElementById('mic-record-btn') || document.getElementById('sp-mic-btn') || document.getElementById('live-record-btn') || document.getElementById('wb-chat-mic')) syncFromAccount();
    ['ai-mic-btn', 'ep-mic-btn', 'mic-record-btn', 'sp-mic-btn', 'live-record-btn'].forEach(function (id) {
      var b = document.getElementById(id);
      if (!b || b.__ndMicGear) return;
      b.__ndMicGear = true;
      // a record button is a toggle: its pressed state follows its label (⏹ / ⏺ while recording), whichever script changes the label
      if (id !== 'ai-mic-btn' && id !== 'ep-mic-btn' && typeof MutationObserver === 'function') {
        var sync = function () { b.setAttribute('aria-pressed', /[\u23F9\u23FA]/.test(b.textContent) ? 'true' : 'false'); };
        sync();
        new MutationObserver(sync).observe(b, { childList: true, characterData: true, subtree: true });
      }
      var g = el('button', { type: 'button', id: id + '-gear', title: 'Microphone settings: choose the input and the processing preset', className: b.className, style: 'padding:.4rem .5rem' }, '⚙');
      g.setAttribute('aria-label', 'Microphone settings');
      var memoFor = { 'ai-mic-btn': function () { return typeof chatAttachments !== 'undefined' ? chatAttachments : null; }, 'ep-mic-btn': function () { return typeof epAttachments !== 'undefined' ? epAttachments : null; } }[id];
      g.onclick = function (ev) {
        ev.preventDefault();
        var att = memoFor && memoFor();
        open(g, att && typeof ndToggleAttachMic === 'function' ? { memo: function () { ndToggleAttachMic(id, att); } } : undefined);
      };
      if (b.parentNode) b.parentNode.insertBefore(g, b.nextSibling);
    });
  }


  // ── the meter ──
  // ndMicPanel.meter(stream, el, onEvent, opts) -> {stop(), stats(), ctx}
  // Draws a bar (-60..0 dBFS) with a peak-hold tick and "-NN dB" into `el`, 10 times a second, from one AnalyserNode (fftSize 2048) and
  // the nd-mic-core trackers. opts.ctx: an AudioContext to reuse (else one shared here); opts.badges === false: draw no badges (the caller
  // shows them its own way). onEvent fires on CHANGES only:
  //   {type:'clipping'|'tooQuiet'|'digitalSilence', on:boolean}
  //   {type:'quality', cls, cutoffHz, quality:{short,text,level}}    when the measured class changes
  //   {type:'qualityDrop', cls, quality}   narrow-band right after a wide or full reading: probably a Bluetooth profile switch
  var _sharedCtx = null;
  function audioContext() {
    var AC = root.AudioContext || root.webkitAudioContext;
    if (!AC) return null;
    if (!_sharedCtx || _sharedCtx.state === 'closed') _sharedCtx = new AC();
    return _sharedCtx;
  }
  var BAND_RESET_MS = 60000;
  function meter(stream, el, onEvent, opts) {
    opts = opts || {};
    var ctx = opts.ctx || audioContext();
    if (!ctx || !stream) return { stop: function () {}, stats: function () { return null; }, ctx: ctx };
    if (ctx.state === 'suspended') ctx.resume().catch(function () {});
    var source = ctx.createMediaStreamSource(stream);
    var analyser = ctx.createAnalyser();
    analyser.fftSize = 2048; analyser.smoothingTimeConstant = 0.5;
    source.connect(analyser);
    var time = new Float32Array(analyser.fftSize), freq = new Float32Array(analyser.frequencyBinCount);
    var tracker = core.createLevelTracker(opts.tracker);
    var newBand = function () { return core.createBandwidthEstimator({ sampleRate: ctx.sampleRate || 48000, fftSize: analyser.fftSize }); };
    var band = newBand(), bandSince = Date.now(), lastCls = null, lastQuality = null;
    var showBadges = opts.badges !== false;

    var bar = null, tick = null, dbText = null, badges = null;
    if (el) {
      el.textContent = '';
      el.style.display = el.style.display === 'none' ? '' : el.style.display;
      var row = document.createElement('div');
      row.style.cssText = 'display:flex;align-items:center;gap:.5rem;width:100%';
      var track = document.createElement('div');
      track.setAttribute('role', 'meter'); track.setAttribute('aria-label', 'Microphone level in dBFS');
      track.setAttribute('aria-valuemin', '-60'); track.setAttribute('aria-valuemax', '0'); track.setAttribute('aria-valuenow', '-60');
      track.style.cssText = 'position:relative;flex:1 1 auto;min-width:80px;height:8px;background:var(--bg3);border:1px solid var(--border);border-radius:4px;overflow:hidden';
      bar = document.createElement('span'); bar.style.cssText = 'display:block;height:100%;width:0;background:var(--neon);transition:width .08s';
      tick = document.createElement('span'); tick.style.cssText = 'position:absolute;top:0;bottom:0;width:2px;left:0;background:#fff;opacity:.85';
      track.appendChild(bar); track.appendChild(tick);
      dbText = document.createElement('span'); dbText.style.cssText = 'font-size:.72rem;color:var(--text-dim);min-width:3.6rem;text-align:right;font-variant-numeric:tabular-nums';
      row.appendChild(track); row.appendChild(dbText);
      el.appendChild(row);
      if (showBadges) { badges = document.createElement('div'); badges.style.cssText = 'font-size:.74rem;display:flex;gap:.6rem;flex-wrap:wrap;margin-top:.2rem'; el.appendChild(badges); }
    }
    var state = { clipping: false, tooQuiet: false, digitalSilence: false };
    var badgeEls = {};
    function badge(key, text, color) {
      if (!badges) return;
      var b = badgeEls[key];
      if (!text) { if (b) { b.remove(); delete badgeEls[key]; } return; }
      if (!b) { b = document.createElement('span'); b.setAttribute('data-badge', key); badges.appendChild(b); badgeEls[key] = b; }
      b.textContent = text; b.style.color = color;
    }
    var hold = -90, holdAt = 0, last = null;
    function emitFrame(rms, peak, now, r) { try { opts.onFrame({ rms: rms, peak: peak, now: now, reading: r }); } catch (e) { /* the meter carries on */ } }
    function emit(ev) { if (onEvent) { try { onEvent(ev); } catch (e) { /* a handler must not stop the meter */ } } }
    var timer = setInterval(function () {
      analyser.getFloatTimeDomainData(time);
      var now = Date.now();
      var rms = core.rmsOf(time), peak = core.peakOf(time);
      var r = tracker.push({ rms: rms, peak: peak, clipped: core.clippedRatio(time), zeros: core.allZero(time), now: now });
      last = r;
      if (opts.onFrame) emitFrame(rms, peak, now, r);
      var pk = core.dbfs(peak);
      if (pk >= hold || now - holdAt > 1500) { hold = pk; holdAt = now; }
      if (bar) {
        var pct = Math.max(0, Math.min(100, (r.db + 60) / 60 * 100));
        bar.style.width = Math.round(pct) + '%';
        bar.style.background = r.clipping ? '#e04b5a' : 'var(--neon)';
        tick.style.left = Math.max(0, Math.min(99, (hold + 60) / 60 * 100)) + '%';
        dbText.textContent = (r.db <= -90 ? '-∞' : Math.round(r.db)) + ' dB';
        track.setAttribute('aria-valuenow', String(Math.max(-60, Math.min(0, Math.round(r.db)))));
        track.setAttribute('aria-valuetext', dbText.textContent);
      }
      ['clipping', 'tooQuiet', 'digitalSilence'].forEach(function (k) {
        if (r[k] !== state[k]) { state[k] = r[k]; emit({ type: k, on: r[k] }); }
      });
      badge('clipping', state.clipping ? 'CLIPPING: move the mic away or turn its gain down' : '', '#e04b5a');
      badge('tooQuiet', state.tooQuiet ? 'Too quiet: speakers far from the mic?' : '', '#e0b050');
      // the spectrum (voiced frames only count inside the estimator)
      analyser.getFloatFrequencyData(freq);
      band.push(freq);
      if (now - bandSince > BAND_RESET_MS) { band = newBand(); bandSince = now; }
      var res = band.result();
      if (res && res.cls !== lastCls) {
        var q = core.describeQuality(res.cls);
        var drop = res.cls === 'narrowband' && lastCls && lastCls !== 'narrowband';
        lastCls = res.cls; lastQuality = q;
        emit({ type: 'quality', cls: res.cls, cutoffHz: res.cutoffHz, quality: q });
        if (drop) emit({ type: 'qualityDrop', cls: res.cls, quality: q });
        badge('quality', q.short, q.level === 'warn' ? '#e0b050' : 'var(--text-dim)');
      }
    }, 100);
    return {
      ctx: ctx,
      stats: function () { return last ? { db: last.db, peakDb: last.peakDb, noiseFloorDb: last.noiseFloorDb, cls: lastCls, quality: lastQuality, state: Object.assign({}, state) } : null; },
      stop: function () {
        clearInterval(timer);
        try { source.disconnect(); } catch (e) { /* already gone */ }
        if (bar) { bar.style.width = '0'; }
      },
    };
  }

  // Keyboard focus is always visible on the microphone controls, and on a phone the settings popover is a bottom sheet with 40 px tap targets.
  (function addStyle() {
    if (document.getElementById('nd-mic-a11y-style')) return;
    var st = document.createElement('style');
    st.id = 'nd-mic-a11y-style';
    st.textContent =
      '.nd-mic-panel :focus-visible,#live-mark-row :focus-visible,#live-review :focus-visible,#live-pipeline :focus-visible,#live-record-btn:focus-visible,#ai-mic-btn:focus-visible,#ep-mic-btn:focus-visible,#wb-chat-mic:focus-visible,[role=dialog][aria-label="Microphone settings"] :focus-visible{outline:2px solid var(--neon,#0ff);outline-offset:2px}' +
      '@media (max-width:600px){' +
      '[role=dialog][aria-label="Microphone settings"]{left:0!important;right:0!important;top:auto!important;bottom:0!important;width:100%!important;max-width:none!important;max-height:85vh!important;border-radius:12px 12px 0 0!important;box-sizing:border-box}' +
      '[role=dialog][aria-label="Microphone settings"] button,[role=dialog][aria-label="Microphone settings"] select,[role=dialog][aria-label="Microphone settings"] input{min-height:40px}' +
      '#live-mark-row button,#live-mark-row input[type=text],#live-review button,#live-review select,#live-pipeline button,#live-record-btn,#live-test-mic-link{min-height:40px}' +
      '#live-mark-row,#live-pipeline,#live-review-list{max-width:100%}}';
    document.head.appendChild(st);
  })();

  var api = root.ndMicPanel || {};
  api.meter = meter; api.audioContext = audioContext;
  api.open = open; api.mount = mount; api.decorate = decorate; api.close = closePopover;
  root.ndMicPanel = api;
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', decorate); else decorate();
})(window);
