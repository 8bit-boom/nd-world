'use strict';

// GM side of map events, in the map editor: pick an element, write what happens when a player
// interacts with it (see docs/MAP_EVENTS.md for the format), save. The server checks the script and names
// the line of any mistake.
(function () {
  var body = document.getElementById('events-body');
  // The editor lives at /maps/schematic/<slug>.
  var slug = (location.pathname.match(/^\/maps\/schematic\/([^/]+)/) || [])[1];
  if (!body || !slug) return;
  var header = document.getElementById('events-header');
  var toggle = document.getElementById('events-toggle');
  var area = document.getElementById('events-script');
  var who = document.getElementById('events-target');
  var msg = document.getElementById('events-msg');
  var saveBtn = document.getElementById('events-save');
  var delBtn = document.getElementById('events-delete');
  var flagsEl = document.getElementById('events-flags');
  var triggerEl = document.getElementById('events-trigger');
  var logEl = document.getElementById('events-log');
  var doorsEl = document.getElementById('events-doors');
  var listEl = document.getElementById('events-list');
  var badges = document.getElementById('events-badges');
  var checkEl = document.getElementById('events-check');
  var runEl = document.getElementById('events-run');
  var testBtn = document.getElementById('events-test');
  var hasEl = document.getElementById('events-t-has');
  var coinsEl = document.getElementById('events-t-coins');
  var answers = [];
  var seed = 1;
  var checkTimer = null;
  var triggers = {};    // element id -> 'action' | 'touch'
  var current = null;   // the selected element id
  var saved = {};       // element id -> saved script

  function api(method, path, data) {
    return fetch('/api/maps/schematic/' + encodeURIComponent(slug) + path, {
      method: method, headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: data === undefined ? undefined : JSON.stringify(data)
    }).then(function (r) { return r.json().catch(function () { return {}; }).then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); });
  }

  function say(text, bad) {
    msg.textContent = text || '';
    msg.style.color = bad ? '#ff7766' : '#7fd88a';
  }

  function load() {
    api('GET', '/events').then(function (res) {
      if (!res.ok) { say('Could not load events', true); return; }
      saved = {};
      triggers = {};
      (res.data.events || []).forEach(function (e) { saved[e.element_id] = e.script; triggers[e.element_id] = e.trigger; });
      showFlags(res.data.flags || {});
      showLog(res.data.log || []);
      showDoors(res.data.doors || []);
      showList();
      drawBadges();
      fill();
    }).catch(function () { say('Could not load events', true); });
  }

  function showFlags(flags) {
    flagsEl.textContent = '';
    var names = Object.keys(flags);
    if (!names.length) { flagsEl.textContent = 'No flags set on this map.'; return; }
    names.forEach(function (n) {
      var row = document.createElement('div');
      row.textContent = n + ' = ' + flags[n] + ' ';
      var b = document.createElement('button');
      b.type = 'button'; b.className = 'props-mini'; b.textContent = 'clear';
      b.addEventListener('click', function () {
        api('POST', '/events/flags/reset', { flag: n }).then(function (r) { if (r.ok) showFlags(r.data.flags || {}); });
      });
      row.appendChild(b);
      flagsEl.appendChild(row);
    });
  }

  function showDoors(doors) {
    doorsEl.textContent = '';
    if (!doors.length) { doorsEl.textContent = 'No doors or windows on this map.'; return; }
    doors.forEach(function (d) {
      var row = document.createElement('div');
      row.textContent = d.id + ' - ' + d.kind + ', ' + d.state + (d.locked ? ', locked' : '') + ' ';
      var b = document.createElement('button');
      b.type = 'button'; b.className = 'props-mini'; b.textContent = 'insert';
      b.title = 'Add a "door ... open" step to the script';
      b.addEventListener('click', function () {
        if (area.disabled) return;
        area.value += (area.value && !/\n$/.test(area.value) ? '\n' : '') + 'door ' + d.id + ' open\n';
        area.focus();
      });
      row.appendChild(b);
      doorsEl.appendChild(row);
    });
  }

  // The editor's own globals (elements, selIds, redraw, showProps) are in scope here: they are top-level
  // declarations of the page's main script, which has run by the time anything below is clicked.
  function elementById(id) {
    try { return elements.filter(function (e) { return e.id === id; })[0] || null; } catch (_) { return null; }
  }

  function describeEl(id) {
    var el = elementById(id);
    if (!el) return id + ' (not on the map any more)';
    return (el.label || el.text || el.name || el.type) + ' (' + el.type + ')';
  }

  function showList() {
    listEl.textContent = '';
    var ids = Object.keys(saved);
    if (!ids.length) { listEl.textContent = 'None yet.'; return; }
    ids.forEach(function (id) {
      var row = document.createElement('div');
      row.style.cssText = 'cursor:pointer;padding:.1rem 0;border-bottom:1px dotted rgba(255,255,255,.1)';
      row.textContent = (triggers[id] === 'touch' ? '▶ ' : '! ') + describeEl(id) + ' - ' + (saved[id].split('\n')[0] || '').slice(0, 40);
      row.addEventListener('click', function () {
        var el = elementById(id);
        if (!el) return;
        try { selIds = new Set([id]); redraw(); showProps(true, el); } catch (_) {}
      });
      listEl.appendChild(row);
    });
  }

  // A small mark over every element that has an event: gold ! to click, ▶ for a secret walk-up trigger.
  function anchorOf(el) {
    if (el.type === 'rect' && el.w != null) return { x: el.x + el.w / 2, y: el.y };
    if (el.type === 'circle' && el.cx != null) return { x: el.cx, y: el.cy - Math.max(el.rx || 0, el.ry || 0) };
    var pts = el.points || el.pts;
    if ((el.type === 'poly' || el.type === 'path') && pts && pts.length) {
      var xs = pts.map(function (p) { return p[0]; }), ys = pts.map(function (p) { return p[1]; });
      return { x: (Math.min.apply(null, xs) + Math.max.apply(null, xs)) / 2, y: Math.min.apply(null, ys) };
    }
    return { x: el.x, y: (el.y == null ? null : el.y - (el.r || 12)) };
  }

  function drawBadges() {
    if (!badges) return;
    while (badges.firstChild) badges.removeChild(badges.firstChild);
    Object.keys(saved).forEach(function (id) {
      var el = elementById(id);
      if (!el) return;
      var a = anchorOf(el);
      if (a.x == null || a.y == null) return;
      var touch = triggers[id] === 'touch';
      var g = document.createElementNS('http://www.w3.org/2000/svg', 'g');
      g.setAttribute('transform', 'translate(' + a.x + ',' + (a.y - 14) + ')');
      var c = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
      c.setAttribute('r', '9'); c.setAttribute('fill', touch ? '#1a1a2e' : '#ffc857');
      c.setAttribute('stroke', '#ffc857'); c.setAttribute('stroke-width', '2');
      var t = document.createElementNS('http://www.w3.org/2000/svg', 'text');
      t.setAttribute('text-anchor', 'middle'); t.setAttribute('dy', '0.36em'); t.setAttribute('font-size', '12'); t.setAttribute('font-weight', '700');
      t.setAttribute('fill', touch ? '#ffc857' : '#1a1a2e');
      t.textContent = touch ? '▶' : '!';
      g.appendChild(c); g.appendChild(t);
      badges.appendChild(g);
    });
  }

  function showLog(entries) {
    logEl.textContent = '';
    if (!entries.length) { logEl.textContent = 'Nothing logged yet.'; return; }
    entries.forEach(function (e) {
      var row = document.createElement('div');
      var when = new Date(e.at * 1000);
      row.textContent = when.toLocaleTimeString() + ' ' + (e.character || e.user || '?') + ': ' + e.text;
      logEl.appendChild(row);
    });
  }

  function fill() {
    var has = current != null;
    area.disabled = !has; saveBtn.disabled = !has; delBtn.disabled = !has || saved[current] === undefined;
    who.textContent = has ? 'Element id: ' + current + ' (use it in show / hide)' : 'Select one element on the map to give it an event.';
    area.value = has && saved[current] !== undefined ? saved[current] : '';
    triggerEl.disabled = !has;
    var modeForm = document.getElementById('events-mode-form');
    if (modeForm) modeForm.disabled = !has;
    area.dispatchEvent(new CustomEvent('events-filled'));
    testBtn.disabled = !has;
    resetRun();
    scheduleCheck();
    triggerEl.value = has && triggers[current] ? triggers[current] : 'action';
  }

  // ---- live check and test run (nothing here saves or touches a character) ----

  function resetRun() {
    answers = [];
    seed = 1 + Math.floor(Math.random() * 1000000);
    runEl.style.display = 'none';
    runEl.textContent = '';
  }

  function scheduleCheck() {
    clearTimeout(checkTimer);
    if (current == null || !area.value.trim()) { checkEl.textContent = ''; return; }
    checkTimer = setTimeout(function () {
      api('POST', '/events/preview', { script: area.value, answers: [], seed: 1, has: hasEl.value, coins: coinsEl.value }).then(function (res) {
        if (area.disabled) return;
        if (res.ok) {
          checkEl.style.color = '#7fd88a';
          checkEl.textContent = 'Script OK: ' + res.data.pages + ' page' + (res.data.pages === 1 ? '' : 's') + '.';
        } else {
          checkEl.style.color = '#ff7766';
          checkEl.textContent = res.data.detail || 'Script problem';
          var m = /^line (\d+):/.exec(res.data.detail || '');
          checkEl.dataset.line = m ? m[1] : '';
        }
      }).catch(function () {});
    }, 500);
  }

  // Clicking the message jumps to the line it names.
  checkEl.addEventListener('click', function () {
    var n = parseInt(checkEl.dataset.line || '', 10);
    if (!n) return;
    var lines = area.value.split('\n');
    var start = 0;
    for (var i = 0; i < n - 1 && i < lines.length; i++) start += lines[i].length + 1;
    area.focus();
    area.setSelectionRange(start, start + (lines[n - 1] || '').length);
  });

  area.addEventListener('input', scheduleCheck);

  Array.prototype.forEach.call(document.querySelectorAll('#events-snippets [data-snip]'), function (b) {
    b.addEventListener('click', function () {
      if (area.disabled) return;
      var text = b.getAttribute('data-snip');
      var before = area.value;
      area.value = before + (before && !/\n$/.test(before) ? '\n' : '') + text;
      area.focus();
      scheduleCheck();
    });
  });

  function line(text, css) {
    var d = document.createElement('div');
    d.textContent = text;
    if (css) d.style.cssText = css;
    return d;
  }

  function renderRun(data) {
    runEl.textContent = '';
    runEl.style.display = 'block';
    (data.transcript || []).forEach(function (t) {
      if (t.type === 'say') runEl.appendChild(line((t.who ? t.who + ': ' : '') + t.text));
      else if (t.type === 'note') runEl.appendChild(line(t.text, 'color:#9ad;font-style:italic'));
      else if (t.type === 'chose') runEl.appendChild(line('> ' + (t.label || '?'), 'color:#ffc857'));
    });
    if (data.waiting) {
      if (data.waiting.prompt) runEl.appendChild(line(data.waiting.prompt, 'margin-top:.2rem'));
      data.waiting.options.forEach(function (o) {
        var b = document.createElement('button');
        b.type = 'button'; b.className = 'props-mini'; b.style.display = 'block'; b.textContent = o.label;
        b.addEventListener('click', function () { answers.push(o.index); test(); });
        runEl.appendChild(b);
      });
    }
    if (data.ended) {
      runEl.appendChild(line('- end -', 'opacity:.6'));
      var again = document.createElement('button');
      again.type = 'button'; again.className = 'props-mini'; again.textContent = 'Run again';
      again.addEventListener('click', function () { resetRun(); test(); });
      runEl.appendChild(again);
    }
    if (data.effects && data.effects.length) {
      runEl.appendChild(line('Would also: ' + data.effects.join('; '), 'margin-top:.3rem;color:#ffb066'));
    }
  }

  function test() {
    api('POST', '/events/preview', { script: area.value, answers: answers, seed: seed, has: hasEl.value, coins: coinsEl.value }).then(function (res) {
      if (!res.ok) { runEl.style.display = 'block'; runEl.textContent = res.data.detail || 'Could not run'; return; }
      renderRun(res.data);
    }).catch(function () { runEl.style.display = 'block'; runEl.textContent = 'Could not run'; });
  }

  testBtn.addEventListener('click', function () { resetRun(); test(); });
  hasEl.addEventListener('input', scheduleCheck);
  coinsEl.addEventListener('input', scheduleCheck);

  header.addEventListener('click', function () {
    var open = !body.classList.contains('open');
    body.classList.toggle('open', open);
    toggle.textContent = open ? '▾' : '▸';
    if (open) load();
  });

  saveBtn.addEventListener('click', function () {
    if (current == null) return;
    saveBtn.disabled = true;
    api('POST', '/events/' + encodeURIComponent(current), { script: area.value, trigger: triggerEl.value }).then(function (res) {
      saveBtn.disabled = false;
      if (res.ok) { saved[current] = area.value; triggers[current] = triggerEl.value; showList(); drawBadges(); say('Saved (' + (res.data.pages || 1) + ' page' + (res.data.pages === 1 ? '' : 's') + ').'); fill(); }
      else if (res.status === 404 && /not on this map/.test(res.data.detail || '')) say('Save the map first, then add the event.', true);
      else say(res.data.detail || 'Could not save', true);
    }).catch(function () { saveBtn.disabled = false; say('Could not save', true); });
  });

  delBtn.addEventListener('click', function () {
    if (current == null || saved[current] === undefined) return;
    api('POST', '/events/' + encodeURIComponent(current) + '/delete', {}).then(function (res) {
      if (res.ok) { delete saved[current]; delete triggers[current]; showList(); drawBadges(); say('Event removed.'); fill(); } else say(res.data.detail || 'Could not remove', true);
    });
  });

  // Load once when the page is ready and keep the marks on the map through every redraw.
  window.addEventListener('load', function () {
    var original = window.redraw;
    if (typeof original === 'function') {
      window.redraw = function () { var r = original.apply(this, arguments); drawBadges(); return r; };
    }
    load();
  });

  window.ndMapEventsEditor = {
    // Called by the editor whenever the selection changes: `els` are the selected elements.
    select: function (els) {
      var one = els && els.length === 1 ? els[0] : null;
      var id = one && one.id ? one.id : null;
      if (id === current) return;
      current = id;
      say('');
      fill();
    }
  };
})();
