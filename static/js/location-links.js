'use strict';

// Locations and maps, both ways. Two small widgets share this file:
//  * #entity-maps (a Location's page): its maps, with open links; the GM adds, removes and decides what players see.
//  * #map-location (a map's page): the Locations linked to this map; the GM links another or removes one.
// Everything is drawn with text nodes; the server decides what each person may see.
(function () {
  function api(method, path, body) {
    return fetch(path, {
      method: method, credentials: 'same-origin', headers: { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body)
    }).then(function (r) { return r.json().catch(function () { return {}; }).then(function (d) { return { ok: r.ok, status: r.status, data: d }; }); });
  }

  function el(tag, css, text) {
    var n = document.createElement(tag);
    if (css) n.style.cssText = css;
    if (text != null) n.textContent = text;
    return n;
  }

  function button(label, title, onclick) {
    var b = el('button', 'padding:.15rem .5rem;cursor:pointer;border-radius:4px;border:1px solid var(--border,#444);background:var(--bg3,#222);color:var(--text,#eee);font-family:inherit', label);
    b.type = 'button';
    if (title) b.title = title;
    b.addEventListener('click', onclick);
    return b;
  }

  function select(options, placeholder) {
    var s = el('select', 'max-width:15rem;background:var(--bg3,#222);color:var(--text,#eee);border:1px solid var(--border,#444);border-radius:4px;padding:.15rem');
    var first = el('option', '', placeholder);
    first.value = '';
    s.appendChild(first);
    options.forEach(function (o) { var op = el('option', '', o.name); op.value = o.value != null ? o.value : o.ref; s.appendChild(op); });
    return s;
  }

  var KIND_LABEL = { map: 'Map', schematic: 'Battle map', project: 'Map Maker' };
  var KIND_ICON = { map: '🗺', schematic: '⚔', project: '🧭' };

  // ---------------------------------------------------------------- a Location's page

  function entityWidget(root) {
    var id = root.getAttribute('data-entity-id');
    var gm = root.getAttribute('data-gm') === '1';
    var choices = null;
    var linksBox = el('div', 'display:flex;flex-direction:column;gap:.35rem;margin-bottom:.6rem');
    var addBox = el('div', 'display:flex;flex-wrap:wrap;gap:.4rem;align-items:center');
    root.appendChild(linksBox);
    if (gm) root.appendChild(addBox);

    function draw(links) {
      linksBox.textContent = '';
      var section = document.getElementById('entity-maps-section');
      if (section && !gm) section.style.display = links.length ? '' : 'none';
      if (!links.length) {
        linksBox.appendChild(el('div', 'opacity:.7', gm ? 'No maps linked yet.' : ''));
        return;
      }
      links.forEach(function (l) {
        var row = el('div', 'display:flex;flex-wrap:wrap;gap:.5rem;align-items:center');
        var a = el('a', '', (KIND_ICON[l.kind] || '🗺') + ' ' + l.title);
        a.href = l.url;
        row.appendChild(a);
        row.appendChild(el('span', 'opacity:.6;font-size:.8rem', KIND_LABEL[l.kind] || l.kind));
        if (gm) {
          if (l.kind !== 'project') {
            var label = el('label', 'font-size:.8rem;display:inline-flex;gap:.25rem;align-items:center');
            var cb = el('input');
            cb.type = 'checkbox';
            cb.checked = l.visible;
            cb.addEventListener('change', function () {
              api('POST', '/api/entities/' + id + '/maps', { kind: l.kind, ref: l.ref, floor: l.floor, label: l.label, visible: cb.checked }).then(function (r) { if (r.ok) draw(r.data.links); });
            });
            label.appendChild(cb);
            label.appendChild(document.createTextNode('players can see'));
            row.appendChild(label);
          } else {
            row.appendChild(el('span', 'opacity:.6;font-size:.8rem', 'GM only'));
          }
          row.appendChild(button('✕', 'Remove this link', function () {
            api('POST', '/api/entities/' + id + '/maps/delete', { kind: l.kind, ref: l.ref, floor: l.floor }).then(function (r) { if (r.ok) draw(r.data.links); });
          }));
        }
        linksBox.appendChild(row);
      });
    }

    function buildAdd() {
      var kind = select([{ name: 'Map', value: 'map' }, { name: 'Battle map', value: 'schematic' }, { name: 'Map Maker project', value: 'project' }], 'Link a…');
      var target = select([], 'choose');
      var floor = select([], 'whole project');
      floor.style.display = 'none';
      var vis = el('label', 'font-size:.8rem;display:inline-flex;gap:.25rem;align-items:center');
      var visBox = el('input');
      visBox.type = 'checkbox';
      vis.appendChild(visBox);
      vis.appendChild(document.createTextNode('players can see'));
      var msg = el('span', 'font-size:.8rem;color:#ff8a7a');
      function fill() {
        var list = kind.value === 'map' ? choices.maps : kind.value === 'schematic' ? choices.schematics : kind.value === 'project' ? choices.projects : [];
        target.textContent = '';
        var first = el('option', '', 'choose'); first.value = ''; target.appendChild(first);
        list.forEach(function (m) { var o = el('option', '', m.name); o.value = m.ref; target.appendChild(o); });
        floor.style.display = 'none';
        vis.style.display = kind.value === 'project' ? 'none' : '';
      }
      function fillFloors() {
        floor.textContent = '';
        var first = el('option', '', 'whole project'); first.value = ''; floor.appendChild(first);
        if (kind.value !== 'project') { floor.style.display = 'none'; return; }
        var p = choices.projects.filter(function (x) { return x.ref === target.value; })[0];
        (p ? p.floors : []).forEach(function (f) { var o = el('option', '', f.name); o.value = f.id; floor.appendChild(o); });
        floor.style.display = p && p.floors.length ? '' : 'none';
      }
      kind.addEventListener('change', fill);
      target.addEventListener('change', fillFloors);
      var add = button('Link', 'Link this Location to the chosen map', function () {
        msg.textContent = '';
        if (!kind.value || !target.value) { msg.textContent = 'Choose a map first.'; return; }
        api('POST', '/api/entities/' + id + '/maps', { kind: kind.value, ref: target.value, floor: kind.value === 'project' ? floor.value : '', visible: visBox.checked }).then(function (r) {
          if (r.ok) { draw(r.data.links); target.value = ''; } else msg.textContent = r.data.detail || 'Could not link';
        });
      });
      [kind, target, floor, vis, add, msg].forEach(function (n) { addBox.appendChild(n); });
    }

    api('GET', '/api/entities/' + id + '/maps').then(function (r) { draw(r.ok ? r.data.links : []); });
    if (gm) {
      api('GET', '/api/map-links/choices').then(function (r) { if (r.ok) { choices = r.data; buildAdd(); } });
    }
  }

  // ---------------------------------------------------------------- a map's page

  function mapWidget(root) {
    var kind = root.getAttribute('data-kind');
    var ref = root.getAttribute('data-ref');
    if (!ref && kind === 'project') {
      // The studio's page names its project in the address (?project=doc_...); without one there is nothing to show.
      ref = new URLSearchParams(window.location.search).get('project') || '';
      if (!ref) { var row = document.getElementById('carto-locations-row'); if (row) row.hidden = true; return; }
    }
    var floor = root.getAttribute('data-floor') || '';
    var gm = root.getAttribute('data-gm') === '1';
    var chips = el('span', 'display:inline-flex;flex-wrap:wrap;gap:.35rem;align-items:center');
    root.appendChild(chips);
    var editor = null;

    function query() {
      return '/api/map-links/for?kind=' + encodeURIComponent(kind) + '&ref=' + encodeURIComponent(ref) + (floor ? '&floor=' + encodeURIComponent(floor) : '');
    }

    function draw(list) {
      chips.textContent = '';
      list.forEach(function (loc) {
        var chip = el('span', 'display:inline-flex;gap:.25rem;align-items:center;padding:.05rem .45rem;border:1px solid var(--border,#444);border-radius:999px;font-size:.85rem');
        var a = el('a', '', '📍 ' + loc.name);
        a.href = loc.url;
        chip.appendChild(a);
        if (gm) {
          if (!loc.visible) chip.appendChild(el('span', 'opacity:.6;font-size:.72rem', '(hidden from players)'));
          chip.appendChild(button('✕', 'Unlink this Location', function () {
            api('POST', '/api/entities/' + loc.entity_id + '/maps/delete', { kind: kind, ref: ref, floor: loc.floor || '' }).then(function (r) { if (r.ok) load(); });
          }));
        }
        chips.appendChild(chip);
      });
    }

    function load() {
      api('GET', query()).then(function (r) { if (r.ok) draw(r.data.locations || []); });
    }

    function buildEditor(locations) {
      var pick = select(locations.map(function (l) { return { name: l.name, value: l.id }; }), 'Link a Location…');
      var vis = el('label', 'font-size:.8rem;display:inline-flex;gap:.25rem;align-items:center');
      var visBox = el('input');
      visBox.type = 'checkbox';
      vis.appendChild(visBox);
      vis.appendChild(document.createTextNode('players can see'));
      var add = button('Link', 'Link the chosen Location to this map', function () {
        if (!pick.value) return;
        api('POST', '/api/entities/' + pick.value + '/maps', { kind: kind, ref: ref, floor: floor, visible: visBox.checked }).then(function (r) {
          if (r.ok) { pick.value = ''; load(); }
        });
      });
      editor = el('span', 'display:inline-flex;gap:.35rem;align-items:center;margin-left:.4rem');
      [pick, vis, add].forEach(function (n) { editor.appendChild(n); });
      root.appendChild(editor);
    }

    load();
    if (gm) api('GET', '/api/map-links/choices').then(function (r) { if (r.ok) buildEditor(r.data.locations || []); });
    // A page whose map changes without a reload (the Map Maker studio's floors) can ask for a new look.
    root.addEventListener('location-links-refresh', function (e) {
      if (e && e.detail) { ref = e.detail.ref || ref; floor = e.detail.floor || ''; }
      load();
    });
  }

  Array.prototype.forEach.call(document.querySelectorAll('#entity-maps'), entityWidget);
  Array.prototype.forEach.call(document.querySelectorAll('#map-location'), mapWidget);
})();
