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
    triggerEl.value = has && triggers[current] ? triggers[current] : 'action';
  }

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
      if (res.ok) { saved[current] = area.value; triggers[current] = triggerEl.value; say('Saved (' + (res.data.pages || 1) + ' page' + (res.data.pages === 1 ? '' : 's') + ').'); fill(); }
      else if (res.status === 404 && /not on this map/.test(res.data.detail || '')) say('Save the map first, then add the event.', true);
      else say(res.data.detail || 'Could not save', true);
    }).catch(function () { saveBtn.disabled = false; say('Could not save', true); });
  });

  delBtn.addEventListener('click', function () {
    if (current == null || saved[current] === undefined) return;
    api('POST', '/events/' + encodeURIComponent(current) + '/delete', {}).then(function (res) {
      if (res.ok) { delete saved[current]; say('Event removed.'); fill(); } else say(res.data.detail || 'Could not remove', true);
    });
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
