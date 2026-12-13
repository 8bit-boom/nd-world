/* Segment review for a live recording (session page, editors only): hear a passage again, say who spoke and whether it was in character, fix the text,
 * and apply the campaign-name suggestions. Everything is per segment and goes to POST /api/sessions/<id>/live/segments/<rid>/<idx>/meta; the raw
 * transcript text is never changed (a fix is kept apart, and the GM's tags always win over an AI guess).
 *
 *   ndLiveReview.mount(rootEl, {sessionId})  - wires the toggle button / list / shared <audio> that the template provides
 *   pure helpers (tested in rust/nd-gateway/tests/live_review.js): applySuggestion, pieceAt, speakerChoices, kindInfo, offsetLabel, reviewRows
 */
(function (root) {
  'use strict';
  var PAGE = 50;
  var KINDS = [['', '—'], ['ic', 'In character'], ['table', 'Table talk'], ['rules', 'Rules']];
  var KIND_NAMES = { ic: 'in character', table: 'table talk', rules: 'rules' };

  function offsetLabel(startedMs, baseMs) {
    var s = Math.max(0, Math.floor(((startedMs || 0) - (baseMs || 0)) / 1000));
    var h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60), x = s % 60;
    return h + ':' + (m < 10 ? '0' : '') + m + ':' + (x < 10 ? '0' : '') + x;
  }

  // "warga orlof" -> "Varga Orlov" everywhere in `text` (case-insensitive, whole words); other text is untouched
  function applySuggestion(text, heard, name) {
    text = String(text || '');
    if (!heard) return text;
    var esc = String(heard).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return text.replace(new RegExp('(^|[^\\p{L}\\p{N}])' + esc + '(?![\\p{L}\\p{N}])', 'giu'), function (m, pre) { return pre + name; });
  }

  // the index of the timed piece being said at `t` seconds (pieces are [start, end, text]); the last one that started when none contains t; -1 before the first
  function pieceAt(words, t) {
    if (!words || !words.length) return -1;
    var hit = -1;
    for (var i = 0; i < words.length; i++) {
      if (t >= words[i][0]) hit = i; else break;
    }
    return hit;
  }

  function speakerChoices(names) {
    var out = ['GM', 'Table'];
    (names || []).forEach(function (n) { if (n && out.indexOf(n) === -1) out.push(n); });
    return out;
  }

  // how a segment's kind is shown: {value, label, guess}; an AI label is a guess until the GM confirms it (one click makes it theirs)
  function kindInfo(tags) {
    tags = tags || {};
    var k = tags.kind || '';
    if (!KIND_NAMES[k]) return { value: '', label: '', guess: false };
    var guess = tags.kind_source === 'ai';
    return { value: k, label: guess ? '🤖 ' + KIND_NAMES[k] + ' (guess)' : KIND_NAMES[k], guess: guess };
  }

  // the segments of a status answer in transcript order, each with its offset from its recording's first segment and the text that is shown
  function reviewRows(segments) {
    var base = {};
    (segments || []).forEach(function (s) { base[s.recording_id] = Math.min(base[s.recording_id] == null ? Infinity : base[s.recording_id], s.started_at_ms || 0); });
    var rows = (segments || []).slice().sort(function (a, b) {
      return (base[a.recording_id] - base[b.recording_id]) || (a.recording_id < b.recording_id ? -1 : a.recording_id > b.recording_id ? 1 : 0) || (a.index - b.index);
    });
    return rows.filter(function (s) { return s.status === 'done'; }).map(function (s) {
      var tags = s.tags || {};
      return { rid: s.recording_id, index: s.index, at: offsetLabel(s.started_at_ms, base[s.recording_id]), text: tags.text_edited || s.text || '', original: s.text || '',
        edited: !!tags.text_edited, audio: !!s.audio, tags: tags, words: Array.isArray(tags.words) ? tags.words : null, flags: s.flags || [] };
    });
  }

  var api = { offsetLabel: offsetLabel, applySuggestion: applySuggestion, pieceAt: pieceAt, speakerChoices: speakerChoices, kindInfo: kindInfo, reviewRows: reviewRows, KINDS: KINDS };
  root.ndLiveReview = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  if (typeof document === 'undefined') return;

  // ── the page part ──
  function el(tag, props, text) {
    var n = document.createElement(tag);
    if (props) Object.keys(props).forEach(function (k) { if (k === 'style') n.style.cssText = props[k]; else if (k === 'className') n.className = props[k]; else n.setAttribute(k, props[k]); });
    if (text != null) n.textContent = text;
    return n;
  }

  function mount(opts) {
    var sid = opts.sessionId;
    var toggle = document.getElementById('live-review-toggle'), box = document.getElementById('live-review'), list = document.getElementById('live-review-list'), audio = document.getElementById('live-review-audio');
    if (!toggle || !box || !list || !audio) return;
    var rows = [], shown = PAGE, names = [], loaded = false, playing = null;   // playing: {row, words: [spans]}

    function api2(path, body) {
      return fetch('/api/sessions/' + sid + path, body === undefined ? undefined : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
        .then(function (r) { return r.json().catch(function () { return {}; }).then(function (d) { if (!r.ok) throw new Error(d.detail || ('Error ' + r.status)); return d; }); });
    }
    function say(msg) { var s = document.getElementById('live-review-status'); if (s) s.textContent = msg || ''; }

    function load() {
      say('Loading…');
      return Promise.all([api2('/live/status?since=0&detail=1'), fetch('/api/stt/vocabulary?session_id=' + sid).then(function (r) { return r.ok ? r.json() : { names: [] }; }).catch(function () { return { names: [] }; })])
        .then(function (res) { rows = reviewRows(res[0].segments); names = (res[1] && res[1].names) || []; loaded = true; say(rows.length ? '' : 'No transcribed segments yet.'); render(); })
        .catch(function (e) { say('Could not load the segments: ' + e.message); });
    }

    function play(r, at) {
      var src = '/api/sessions/' + sid + '/live/segments/' + r.rid + '/' + r.index + '/audio';
      var same = audio.getAttribute('data-src') === src;
      if (!same) { audio.setAttribute('data-src', src); audio.src = src; }
      // preload is "none": play() starts the loading, and the seek happens as soon as the length is known
      var seek = function () { try { if (at != null) audio.currentTime = at; } catch (e) { /* not seekable */ } };
      if (at != null && audio.readyState >= 1) seek(); else if (at != null) audio.addEventListener('loadedmetadata', seek, { once: true });
      var p = audio.play();
      if (p && p.catch) p.catch(function () { say('The browser did not start the audio: press play on the player.'); });
      playing = r;
      render(true);
    }

    function save(r, body, done) {
      return api2('/live/segments/' + r.rid + '/' + r.index + '/meta', body).then(function (d) {
        var t = d.tags || {};
        r.tags = Object.assign({}, r.tags, { speaker: undefined, kind: undefined, kind_source: undefined, text_edited: undefined }, t);
        r.text = t.text_edited || r.original; r.edited = !!t.text_edited;
        if (done) done();
        render(true);
        var txt = document.getElementById('live-transcript-text');
        if (txt && typeof d.transcript === 'string' && typeof liveSetTranscriptDisplay === 'function') { try { liveSetTranscriptDisplay(d.transcript); } catch (e) { /* display only */ } }
      }).catch(function (e) { say('Not saved: ' + e.message); });
    }

    function textNode(r) {
      var wrap = el('div', { style: 'white-space:pre-wrap;line-height:1.5' });
      if (r.words && !r.edited) {
        r.words.forEach(function (w, i) {
          var sp = el('span', { 'data-piece': String(i), role: 'button', tabindex: '0', title: 'Play from here', style: 'cursor:pointer;border-radius:3px;padding:0 1px' }, (i ? ' ' : '') + String(w[2] || '').trim());
          var go = function () { if (r.audio) play(r, w[0]); };
          sp.addEventListener('click', go);
          sp.addEventListener('keydown', function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); go(); } });
          wrap.appendChild(sp);
        });
      } else wrap.textContent = r.text;
      return wrap;
    }

    function row(r) {
      var d = el('div', { className: 'live-review-row', 'data-rid': r.rid, 'data-index': String(r.index), style: 'border-bottom:1px solid var(--border);padding:.5rem 0;display:grid;grid-template-columns:auto 1fr;gap:.4rem .7rem;align-items:start' });
      var play1 = el('button', { type: 'button', className: 'ai-recap-btn live-review-play', title: r.audio ? 'Play this segment' : 'The audio of this segment was not kept', 'aria-label': 'Play the segment at ' + r.at, style: 'min-height:2.2rem;min-width:5rem;font-variant-numeric:tabular-nums' }, '▶ ' + r.at);
      if (!r.audio) play1.disabled = true;
      play1.addEventListener('click', function () { play(r, 0); });
      d.appendChild(play1);
      var main = el('div', { style: 'min-width:0' });
      main.appendChild(textNode(r));
      var tools = el('div', { style: 'display:flex;gap:.5rem;flex-wrap:wrap;align-items:center;margin-top:.35rem;font-size:.76rem;color:var(--text-dim)' });
      // speaker
      var spk = el('select', { 'aria-label': 'Who spoke', style: 'background:var(--bg3);border:1px solid var(--border);color:var(--text);padding:.2rem .3rem;border-radius:3px;min-height:2rem' });
      var cur = r.tags.speaker || '';
      var choices = speakerChoices(names);
      if (cur && choices.indexOf(cur) === -1) choices.push(cur);
      spk.appendChild(el('option', { value: '' }, 'Speaker…'));
      choices.forEach(function (n) { spk.appendChild(el('option', { value: n }, n)); });
      spk.appendChild(el('option', { value: '__other' }, 'Other…'));
      spk.value = cur;
      var other = el('input', { type: 'text', maxlength: '60', placeholder: 'Name, Enter', 'aria-label': 'Speaker name', style: 'display:none;background:var(--bg3);border:1px solid var(--border);color:var(--text);padding:.2rem .3rem;border-radius:3px;width:9rem;min-height:2rem' });
      spk.addEventListener('change', function () {
        if (spk.value === '__other') { other.style.display = ''; other.focus(); return; }
        save(r, { speaker: spk.value });
      });
      other.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); if (other.value.trim()) save(r, { speaker: other.value.trim() }); } else if (e.key === 'Escape') { other.style.display = 'none'; spk.value = cur; } });
      // kind
      var ki = kindInfo(r.tags);
      var kind = el('select', { 'aria-label': 'In character, table talk or rules', style: 'background:var(--bg3);border:1px solid var(--border);color:var(--text);padding:.2rem .3rem;border-radius:3px;min-height:2rem' });
      KINDS.forEach(function (k) { kind.appendChild(el('option', { value: k[0] }, k[1])); });
      kind.value = ki.value;
      kind.addEventListener('change', function () { save(r, { kind: kind.value }); });
      tools.appendChild(spk); tools.appendChild(other); tools.appendChild(kind);
      if (ki.guess) {
        var g = el('button', { type: 'button', className: 'live-review-confirm', title: 'The AI guessed this. Click to confirm it as yours (a kind you set always wins over a guess).', style: 'background:none;border:1px dashed var(--border);color:var(--text);border-radius:3px;padding:.2rem .4rem;cursor:pointer;min-height:2rem' }, ki.label + ' ✓');
        g.addEventListener('click', function () { save(r, { kind: ki.value }); });
        tools.appendChild(g);
      }
      // edit
      var edit = el('button', { type: 'button', className: 'live-review-edit', 'aria-label': 'Edit the text', title: 'Fix the text of this segment (the original is kept)', style: 'background:none;border:1px solid var(--border);color:var(--text);border-radius:3px;padding:.2rem .5rem;cursor:pointer;min-height:2rem' }, '✎ Edit');
      edit.addEventListener('click', function () {
        var ta = el('textarea', { rows: '4', 'aria-label': 'Segment text', style: 'width:100%;background:var(--bg3);border:1px solid var(--border);color:var(--text);padding:.4rem;border-radius:3px;font-family:inherit;font-size:.85rem' });
        ta.value = r.text;
        var bar = el('div', { style: 'display:flex;gap:.5rem;margin-top:.3rem' });
        var ok = el('button', { type: 'button', className: 'ai-recap-btn' }, 'Save');
        var no = el('button', { type: 'button', className: 'ai-recap-btn' }, 'Cancel');
        var again = el('button', { type: 'button', className: 'ai-recap-btn', title: 'Go back to what the speech model heard' }, 'Use the original');
        ok.addEventListener('click', function () { save(r, { text: ta.value }); });
        no.addEventListener('click', function () { render(true); });
        again.addEventListener('click', function () { save(r, { text: '' }); });
        bar.appendChild(ok); bar.appendChild(no); if (r.edited) bar.appendChild(again);
        main.replaceChild(el('div', null), main.firstChild);
        main.firstChild.appendChild(ta); main.firstChild.appendChild(bar);
        ta.focus();
      });
      tools.appendChild(edit);
      if (r.edited) tools.appendChild(el('span', { title: 'The text was fixed by hand; the original is kept' }, '✎ edited'));
      main.appendChild(tools);
      // name suggestions as chips
      var sugg = Array.isArray(r.tags.name_suggestions) ? r.tags.name_suggestions : [];
      if (sugg.length) {
        var chips = el('div', { style: 'display:flex;gap:.4rem;flex-wrap:wrap;margin-top:.35rem' });
        sugg.forEach(function (s) {
          var hasHeard = new RegExp('(^|[^\\p{L}\\p{N}])' + String(s[0]).replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '(?![\\p{L}\\p{N}])', 'iu').test(r.text);
          if (!hasHeard) return;
          var c = el('button', { type: 'button', className: 'live-review-chip', title: 'Replace in this segment only', style: 'background:var(--bg3);border:1px solid #e0b050;color:var(--text);border-radius:12px;padding:.15rem .6rem;cursor:pointer;font-size:.76rem;min-height:1.9rem' }, s[0] + ' → ' + s[1] + '?');
          c.addEventListener('click', function () { save(r, { text: applySuggestion(r.text, s[0], s[1]) }); });
          chips.appendChild(c);
        });
        if (chips.childNodes.length) main.appendChild(chips);
      }
      d.appendChild(main);
      return d;
    }

    function render(keepScroll) {
      var top = list.scrollTop;
      list.textContent = '';
      rows.slice(0, shown).forEach(function (r) { list.appendChild(row(r)); });
      if (rows.length > shown) {
        var more = el('button', { type: 'button', className: 'ai-recap-btn', style: 'margin:.6rem 0' }, 'Show ' + Math.min(PAGE, rows.length - shown) + ' more (' + (rows.length - shown) + ' left)');
        more.addEventListener('click', function () { shown += PAGE; render(true); });
        list.appendChild(more);
      }
      if (keepScroll) list.scrollTop = top;
    }

    // highlight the piece being said while the shared player runs
    audio.addEventListener('timeupdate', function () {
      if (!playing || !playing.words) return;
      var i = pieceAt(playing.words, audio.currentTime);
      var rowEl = list.querySelector('.live-review-row[data-rid="' + playing.rid + '"][data-index="' + playing.index + '"]');
      if (!rowEl) return;
      rowEl.querySelectorAll('[data-piece]').forEach(function (sp) { sp.style.background = sp.getAttribute('data-piece') === String(i) ? 'rgba(255,200,60,.35)' : ''; });
    });

    toggle.addEventListener('click', function () {
      var open = box.hidden;
      box.hidden = !open;
      toggle.setAttribute('aria-expanded', String(open));
      if (open) load(); else { try { audio.pause(); } catch (e) { /* none */ } }
    });
    var refresh = document.getElementById('live-review-refresh');
    if (refresh) refresh.addEventListener('click', function () { load(); });
  }
  root.ndLiveReview.mount = mount;
})(typeof window !== 'undefined' ? window : globalThis);
