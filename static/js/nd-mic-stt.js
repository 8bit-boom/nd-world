// Settings > Microphone > "Speech-to-text for this world" (GM only): the language Studio is told, the Studio probe, the vocabulary switch and extra terms.
// The server (mic.rs) keeps the choice per world: /api/stt/settings, /api/stt/capabilities, /api/stt/capabilities/probe, /api/stt/vocabulary.
// WHAT IS NOT VERIFIED: the probe only learns which extra form fields Studio ACCEPTS (answers 2xx); an OpenAI-style server may take a field and silently ignore it.
(function (root) {
  'use strict';
  var LANGS = [['', 'Auto-detect'], ['en', 'English'], ['ru', 'Russian'], ['zh', 'Simplified Chinese'], ['zh-TW', 'Traditional Chinese'], ['ja', 'Japanese'], ['ko', 'Korean'],
    ['es', 'Spanish'], ['de', 'German'], ['fr', 'French'], ['it', 'Italian'], ['pt', 'Portuguese'], ['uk', 'Ukrainian'], ['pl', 'Polish'], ['tr', 'Turkish'], ['nl', 'Dutch'],
    ['sv', 'Swedish'], ['cs', 'Czech'], ['ar', 'Arabic'], ['he', 'Hebrew'], ['hi', 'Hindi'], ['vi', 'Vietnamese'], ['th', 'Thai'], ['id', 'Indonesian']];

  function el(tag, props, text) {
    var e = document.createElement(tag);
    if (props) for (var k in props) { if (k === 'style') e.style.cssText = props[k]; else e[k] = props[k]; }
    if (text != null) e.textContent = text;
    return e;
  }
  var SMALL = 'font-size:.78rem;color:var(--text-dim);line-height:1.45';
  var FIELD = 'padding:.3rem .5rem;background:var(--bg3);color:var(--text);border:1px solid var(--border);border-radius:4px;font-size:.85rem';

  function json(method, url, body) {
    return fetch(url, { method: method, credentials: 'same-origin', headers: body ? { 'Content-Type': 'application/json' } : undefined, body: body ? JSON.stringify(body) : undefined })
      .then(function (r) { return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, status: r.status, j: j }; }); });
  }

  function mount(box) {
    if (!box || box.__ndSttMounted) return;
    box.__ndSttMounted = true;
    var wrap = el('div', { style: 'display:flex;flex-direction:column;gap:.6rem' });
    var langRow = el('div', { style: 'display:flex;gap:.6rem;align-items:center;flex-wrap:wrap' });
    langRow.appendChild(el('label', { style: 'font-size:.85rem;font-weight:bold' }, 'Table language'));
    var lang = el('select', { id: 'stt-language', style: FIELD });
    lang.setAttribute('aria-label', 'Speech-to-text language');
    LANGS.forEach(function (l) { lang.appendChild(el('option', { value: l[0] }, l[1])); });
    langRow.appendChild(lang);
    var langNote = el('div', { style: SMALL }, 'Tells Studio which language is spoken so short, noisy chunks are not guessed wrong. It is only sent after the probe below shows Studio accepts it.');

    var probeRow = el('div', { style: 'display:flex;gap:.6rem;align-items:center;flex-wrap:wrap' });
    var probeBtn = el('button', { type: 'button', id: 'stt-probe-btn', className: 'ai-recap-btn' }, '🔬 Probe Studio');
    var probeOut = el('div', { id: 'stt-probe-out', style: SMALL });
    probeRow.appendChild(probeBtn); probeRow.appendChild(probeOut);

    var vocabRow = el('label', { style: 'display:flex;gap:.4rem;align-items:center;font-size:.85rem' });
    var vocab = el('input', { type: 'checkbox', id: 'stt-vocabulary', style: 'width:auto' });
    vocabRow.appendChild(vocab); vocabRow.appendChild(document.createTextNode('Send campaign names as a hint (pinned NPCs, party members, extra terms)'));
    var terms = el('textarea', { id: 'stt-extra-terms', rows: 2, maxLength: 2000, placeholder: 'Extra names and terms, separated by commas or new lines', style: FIELD + ';width:100%;max-width:34rem' });
    terms.setAttribute('aria-label', 'Extra terms');
    var vocabOut = el('div', { id: 'stt-vocab-out', style: SMALL });
    var saveRow = el('div', { style: 'display:flex;gap:.6rem;align-items:center' });
    var save = el('button', { type: 'button', id: 'stt-save-btn', className: 'ai-recap-btn' }, 'Save');
    var saved = el('span', { id: 'stt-saved', style: SMALL });
    saveRow.appendChild(save); saveRow.appendChild(saved);
    // — recordings on the server (storage) —
    var storeHead = el('div', { style: 'font-weight:bold;font-size:.85rem;margin-top:.4rem' }, 'Recordings on the server');
    var storeOut = el('div', { id: 'stt-storage', style: SMALL });
    var storeTable = el('table', { id: 'stt-storage-table', style: SMALL + ';border-collapse:collapse;width:100%;max-width:40rem;display:none' });
    function fmtBytes(n) { n = Number(n) || 0; return n < 1048576 ? Math.round(n / 1024) + ' KB' : n < 1073741824 ? (n / 1048576).toFixed(1) + ' MB' : (n / 1073741824).toFixed(2) + ' GB'; }
    function refreshStorage() {
      json('GET', '/api/stt/storage').then(function (r) {
        if (!r.ok) { storeOut.textContent = ''; return; }
        var j = r.j;
        storeOut.textContent = fmtBytes(j.total_bytes) + ' of raw audio in this world · ' + (j.free_bytes == null ? 'free space unknown' : fmtBytes(j.free_bytes) + ' free on the disk (new audio is refused below ' + fmtBytes(j.reserve_bytes) + ')') +
          '. Backups include these recordings.';
        storeTable.textContent = '';
        storeTable.style.display = (j.sessions || []).length ? '' : 'none';
        (j.sessions || []).forEach(function (s) {
          var tr = el('tr');
          [('#' + (s.session_num || s.id) + ' ' + (s.title || '')), fmtBytes(s.bytes), s.segments + ' file(s)'].forEach(function (c) { tr.appendChild(el('td', { style: 'padding:.2rem .4rem;border-top:1px solid var(--border)' }, c)); });
          var td = el('td', { style: 'padding:.2rem .4rem;border-top:1px solid var(--border)' });
          var b = el('button', { type: 'button', className: 'ai-recap-btn', style: 'padding:.15rem .5rem' }, '🗑 Delete audio');
          b.setAttribute('data-session', s.id);
          b.onclick = function () {
            if (!confirm('Delete the raw audio of this session? This cannot be undone. The transcript stays.')) return;
            json('POST', '/api/sessions/' + s.id + '/live-audio/delete', {}).then(function (r2) { if (!r2.ok) alert(r2.j.detail || 'Could not delete'); refreshStorage(); });
          };
          td.appendChild(b); tr.appendChild(td); storeTable.appendChild(tr);
        });
      });
    }
    [langRow, langNote, probeRow, vocabRow, terms, vocabOut, saveRow, storeHead, storeOut, storeTable].forEach(function (n) { wrap.appendChild(n); });
    box.appendChild(wrap);

    function showCaps(c) {
      if (!c || c.probed === false) { probeOut.textContent = 'Not probed yet.'; return; }
      var a = c.accepted || {};
      var yn = function (b) { return b ? 'accepted' : 'not accepted'; };
      probeOut.textContent = 'Model ' + c.model + ': language ' + yn(a.language) + ', prompt ' + yn(a.prompt) + ', temperature ' + yn(a.temperature) + ', timed segments ' + (c.verbose ? 'supported' : 'not supported') +
        '. “Accepted” means Studio did not refuse the field; whether it USES it is not verified.';
    }
    function refreshVocab() {
      json('GET', '/api/stt/vocabulary').then(function (r) {
        if (!r.ok) { vocabOut.textContent = ''; return; }
        var n = r.j.names || [];
        vocabOut.textContent = (n.length ? n.length + ' name(s): ' + n.slice(0, 12).join(', ') + (n.length > 12 ? ', …' : '') : 'No names found yet (pin NPCs in the Campaign Room, add party members, or type extra terms).') +
          (r.j.will_send_prompt ? ' The hint is sent with each recording.' : ' The hint is not sent (switch it on, and probe Studio: it must accept prompts).');
      }).catch(function () { /* older server */ });
    }
    json('GET', '/api/stt/settings').then(function (r) {
      if (!r.ok) { box.textContent = ''; return; }   // not the GM: the block stays hidden
      if (box.parentNode) box.parentNode.style.display = '';
      lang.value = r.j.language || ''; vocab.checked = !!r.j.vocabulary; terms.value = r.j.extra_terms || '';
    });
    json('GET', '/api/stt/capabilities').then(function (r) { if (r.ok) showCaps(r.j); });
    refreshVocab();
    refreshStorage();
    probeBtn.onclick = function () {
      probeBtn.disabled = true; probeOut.textContent = 'Asking Studio (five short test calls; the first may take a minute while it loads the speech model)…';
      json('POST', '/api/stt/capabilities/probe', {}).then(function (r) {
        probeBtn.disabled = false;
        if (r.ok && r.j.ok) { showCaps(r.j.caps); refreshVocab(); } else probeOut.textContent = '⚠ ' + (r.j.message || r.j.detail || 'Studio did not answer');
      }).catch(function (e) { probeBtn.disabled = false; probeOut.textContent = '⚠ ' + e; });
    };
    save.onclick = function () {
      json('POST', '/api/stt/settings', { language: lang.value, vocabulary: vocab.checked, extra_terms: terms.value }).then(function (r) {
        saved.textContent = r.ok ? 'Saved.' : '⚠ ' + (r.j.detail || 'Could not save');
        if (r.ok) refreshVocab();
        setTimeout(function () { saved.textContent = ''; }, 3000);
      });
    };
  }
  root.ndMicStt = { mount: mount };
})(window);
