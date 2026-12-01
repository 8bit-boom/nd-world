"use strict";
// The Session Room page (templates/sessions/room.html): what the GM pinned for one session, as cards grouped in sections, with a viewer that opens a
// card beside the board. The server owns the data (/api/session-room/<id>); this file draws it, and every change is one request whose answer is the
// whole room again. The pure parts (grouping, the order sent after a drag, the keys) are at the top; tests/session_room.js runs them under Node.
(function (root) {
  const UNSORTED = '';
  const MAX_VIEWER_TABS = 16;

  // Cards grouped by section, sections in the order they first appear in the room's own order.
  function groupBySection(items) {
    const order = [], by = new Map();
    items.forEach((it) => {
      const k = it.section || UNSORTED;
      if (!by.has(k)) { by.set(k, []); order.push(k); }
      by.get(k).push(it);
    });
    return order.map((name) => ({ name, items: by.get(name) }));
  }

  // The arrangement after a drag: the dragged card goes before `beforeId` (or to the end) of `section`. Returns [{id, section}] for the whole room.
  function moveItem(items, id, section, beforeId) {
    const rest = items.filter((i) => i.id !== id);
    const moved = items.find((i) => i.id === id);
    if (!moved) return items.map((i) => ({ id: i.id, section: i.section }));
    // sections keep the order they had before the card left (taking a section's first card out must not move the section)
    const groups = groupBySection(items).map((g) => ({ name: g.name, items: rest.filter((i) => (i.section || UNSORTED) === g.name) }));
    if (!groups.some((g) => g.name === section)) groups.push({ name: section, items: [] });
    const g = groups.find((x) => x.name === section);
    const at = beforeId == null ? -1 : g.items.findIndex((i) => i.id === beforeId);
    const entry = Object.assign({}, moved, { section });
    if (at < 0) g.items.push(entry); else g.items.splice(at, 0, entry);
    return [].concat.apply([], groups.map((x) => x.items)).map((i) => ({ id: i.id, section: i.section }));
  }

  // What Alt+1..9 opens: the first nine cards in the order they are drawn.
  function drawnOrder(items) { return [].concat.apply([], groupBySection(items).map((g) => g.items)); }

  // Next / previous index in a list of `n` results, wrapping.
  function step(i, n, dir) { return n === 0 ? -1 : (i + dir + n) % n; }

  const core = { groupBySection, moveItem, drawnOrder, step, MAX_VIEWER_TABS };
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  root.sessionRoomCore = core;
  if (typeof document === 'undefined') return;

  const wrap = document.getElementById('sr-wrap');
  if (!wrap) return;
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  let SID = Number(wrap.getAttribute('data-session'));
  let room = null, tabs = [], active = null, dockOn = true, undo = null;
  let runMode = localStorage.getItem('nd_session_room_mode') === 'run';
  let searchKind = '';
  const say = (t) => { $('sr-status').textContent = t || ''; };
  function applyMode() {
    $('sr-wrap').classList.toggle('sr-run', runMode);
    const button = $('sr-mode');
    button.textContent = runMode ? 'Run' : 'Prepare';
    button.setAttribute('aria-pressed', String(runMode));
    button.title = runMode ? 'Running view; switch to preparation' : 'Running view; switch to run mode';
  }
  applyMode();
  $('sr-mode').addEventListener('click', () => {
    runMode = !runMode;
    localStorage.setItem('nd_session_room_mode', runMode ? 'run' : 'prepare');
    applyMode();
  });

  async function api(method, path, body) {
    const res = await fetch(path, { method, headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: body === undefined ? undefined : JSON.stringify(body) });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.detail || ('HTTP ' + res.status));
    return data;
  }
  const base = () => '/api/session-room/' + SID;

  function take(data) {
    room = data;
    tabs = tabs.filter((id) => room.items.some((i) => i.id === id));
    if (active != null && !tabs.includes(active)) active = tabs[tabs.length - 1] || null;
    draw();
    return data;
  }
  async function change(job, okText) {
    try { const d = await job(); take(d); if (okText) say(okText); return d; }
    catch (e) { say('⚠ ' + e.message); throw e; }
  }

  // ---- drawing -------------------------------------------------------------------------------------------------------------------------------

  function draw() {
    const sel = $('sr-sessions');
    sel.replaceChildren();
    room.sessions.forEach((s) => { const o = el('option', '', (s.num != null ? '#' + s.num + ' · ' : '') + s.title + (s.date ? ' · ' + s.date : '')); o.value = s.id; if (s.id === SID) o.selected = true; sel.appendChild(o); });
    $('sr-title').textContent = '🗝 Session Room — ' + room.session.title;
    document.title = 'Session Room — ' + room.session.title;
    $('sr-open-session').href = '/sessions/' + SID;
    const secs = Array.from(new Set(room.items.map((i) => i.section).filter(Boolean)));
    const dl = $('sr-seclist'); dl.replaceChildren(); secs.concat(['Opening', 'Scenes', 'NPCs', 'Locations', 'Maps', 'Handouts', 'Music & sound', 'If they go off-script'].filter((x) => !secs.includes(x))).forEach((s) => { const o = document.createElement('option'); o.value = s; dl.appendChild(o); });
    const board = $('sr-board');
    board.replaceChildren();
    if (!room.items.length) {
      board.appendChild(el('p', 'sr-empty', 'Nothing is pinned for this session yet. Press / and type a name: entities, maps, battle maps, quests, music, anything. Or ⧉ copy what an earlier session had.'));
    }
    const numbered = drawnOrder(room.items).map((i) => i.id);
    groupBySection(room.items).forEach((g) => board.appendChild(drawSection(g, numbered)));
    drawTabs();
  }

  function drawSection(g, numbered) {
    const sec = el('section', 'sr-sec'); sec.dataset.section = g.name;
    const collapsedKey = 'nd_sr_collapsed:' + SID + ':' + g.name;
    sec.classList.toggle('sr-collapsed', localStorage.getItem(collapsedKey) === '1');
    const h = el('h2'); h.append(el('span', '', g.name || 'Pinned'), el('span', 'sr-count', String(g.items.length)));
    const collapse = el('button', 'sr-btn sr-collapse', sec.classList.contains('sr-collapsed') ? '▸' : '▾');
    collapse.type = 'button'; collapse.title = sec.classList.contains('sr-collapsed') ? 'Expand section' : 'Collapse section';
    collapse.addEventListener('click', () => {
      const on = !sec.classList.contains('sr-collapsed');
      sec.classList.toggle('sr-collapsed', on);
      localStorage.setItem(collapsedKey, on ? '1' : '0');
      collapse.textContent = on ? '▸' : '▾';
      collapse.title = on ? 'Expand section' : 'Collapse section';
    });
    h.appendChild(collapse);
    const rename = el('button', 'sr-btn', '✏'); rename.type = 'button'; rename.title = 'Rename this section'; rename.style.cssText = 'padding:0 .35rem;font-size:.7rem';
    rename.addEventListener('click', () => editSection(g));
    h.appendChild(rename);
    const cards = el('div', 'sr-cards');
    g.items.forEach((it) => cards.appendChild(drawCard(it, numbered.indexOf(it.id) + 1)));
    sec.append(h, cards);
    sec.addEventListener('dragover', (e) => { if (dragId != null) { e.preventDefault(); sec.classList.add('sr-over'); } });
    sec.addEventListener('dragleave', (e) => { if (!sec.contains(e.relatedTarget)) sec.classList.remove('sr-over'); });
    sec.addEventListener('drop', (e) => {
      if (dragId == null) return;
      e.preventDefault(); sec.classList.remove('sr-over');
      const over = e.target.closest('.sr-card');
      const beforeId = over && over.dataset.id ? Number(over.dataset.id) : null;
      dropOn(g.name, beforeId === dragId ? null : beforeId);
    });
    return sec;
  }

  let dragId = null;
  async function dropOn(section, beforeId) {
    const id = dragId; dragId = null;
    const order = moveItem(room.items, id, section, beforeId);
    try { await change(() => api('POST', base() + '/order', { order })); } catch (e) { /* said */ }
  }

  function drawCard(it, n) {
    const c = el('div', 'sr-card' + (it.missing ? ' sr-gone' : '') + (it.id === active ? ' sr-active' : ''));
    c.dataset.id = it.id; c.tabIndex = 0; c.draggable = true;
    c.setAttribute('role', 'button'); c.setAttribute('aria-label', 'Open ' + it.title);
    c.append(el('div', 'sr-t', it.icon + ' ' + it.title), el('div', 'sr-s', it.subtitle));
    if (it.note) c.appendChild(el('div', 'sr-n', it.note));
    if (n && n <= 9) c.appendChild(el('span', 'sr-num', 'Alt+' + n));
    const k = el('div', 'sr-k');
    if (it.url) { const a = el('a', '', '↗'); a.href = it.url; a.target = '_blank'; a.rel = 'noopener'; a.title = 'Open in a new tab'; a.addEventListener('click', (e) => e.stopPropagation()); k.appendChild(a); }
    const ed = el('button', '', '✏'); ed.type = 'button'; ed.title = 'Label, section, note'; ed.addEventListener('click', (e) => { e.stopPropagation(); editItem(it); });
    const rm = el('button', '', '✕'); rm.type = 'button'; rm.title = 'Take it out of the room'; rm.addEventListener('click', (e) => { e.stopPropagation(); remove(it); });
    k.append(ed, rm); c.appendChild(k);
    c.addEventListener('click', () => open(it.id));
    c.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); open(it.id); } if (e.key === 'Delete') remove(it); });
    c.addEventListener('dragstart', (e) => { dragId = it.id; c.classList.add('sr-dragging'); e.dataTransfer.effectAllowed = 'move'; try { e.dataTransfer.setData('text/plain', String(it.id)); } catch (x) { /* ok */ } });
    c.addEventListener('dragend', () => { dragId = null; c.classList.remove('sr-dragging'); document.querySelectorAll('.sr-over').forEach((s) => s.classList.remove('sr-over')); });
    return c;
  }

  // ---- the viewer ----------------------------------------------------------------------------------------------------------------------------

  function open(id) {
    const it = room.items.find((i) => i.id === id);
    if (!it) return;
    if (!it.url && !it.media && it.kind !== 'note') { say('That one has nothing to open.'); return; }
    if (!tabs.includes(id)) tabs.push(id);
    if (tabs.length > MAX_VIEWER_TABS) tabs.shift();
    active = id;
    if (!dockOn) toggleDock(true);
    draw();
  }
  function closeTab(id) {
    tabs = tabs.filter((t) => t !== id);
    if (active === id) active = tabs[tabs.length - 1] || null;
    draw();
  }
  function stepViewer(dir) {
    const cards = drawnOrder(room.items);
    if (!cards.length) return;
    const current = cards.findIndex((i) => i.id === active);
    open(cards[step(current < 0 ? (dir > 0 ? -1 : 0) : current, cards.length, dir)].id);
  }
  function drawTabs() {
    const bar = $('sr-tabs'); bar.replaceChildren();
    tabs.forEach((id) => {
      const it = room.items.find((i) => i.id === id); if (!it) return;
      const t = el('div', 'sr-tab'); t.setAttribute('role', 'tab'); t.setAttribute('aria-selected', String(id === active)); t.title = it.title;
      t.append(el('span', '', it.icon + ' ' + it.title));
      const x = el('button', 'sr-x', '✕'); x.type = 'button'; x.setAttribute('aria-label', 'Close'); x.addEventListener('click', (e) => { e.stopPropagation(); closeTab(id); });
      t.appendChild(x);
      t.addEventListener('click', () => { active = id; draw(); });
      bar.appendChild(t);
    });
    let nav = document.querySelector('.sr-view-nav');
    if (!nav) {
      nav = el('div', 'sr-view-nav');
      const prev = el('button', 'sr-btn', '‹'); prev.type = 'button'; prev.title = 'Previous card'; prev.setAttribute('aria-label', 'Previous card');
      const label = el('span', '', '');
      const next = el('button', 'sr-btn', '›'); next.type = 'button'; next.title = 'Next card'; next.setAttribute('aria-label', 'Next card');
      prev.addEventListener('click', () => stepViewer(-1));
      next.addEventListener('click', () => stepViewer(1));
      nav.append(prev, label, next); $('sr-dock').insertBefore(nav, $('sr-view'));
    }
    const navLabel = nav.querySelector('span');
    const itNav = room.items.find((i) => i.id === active);
    const navIndex = itNav ? drawnOrder(room.items).findIndex((i) => i.id === active) : -1;
    navLabel.textContent = itNav ? ((navIndex + 1) + ' / ' + room.items.length + ' · ' + (itNav.section || 'Pinned')) : '';
    const view = $('sr-view');
    const it = room.items.find((i) => i.id === active);
    const shown = view.getAttribute('data-shown');
    const key = it ? it.id + '|' + (it.embed_url || it.media || it.note) : '';
    if (shown === key) return;      // the same page stays loaded, so a map or a chat keeps its place
    view.setAttribute('data-shown', key);
    view.replaceChildren();
    if (!it) { view.appendChild(el('p', 'sr-empty', 'Click a card to open it here.')); return; }
    if (it.embed_url) {
      const f = document.createElement('iframe'); f.src = it.embed_url; f.title = it.title; f.loading = 'eager';
      view.appendChild(f);
    } else if (it.media) {
      const box = el('div', 'sr-media'); box.appendChild(el('strong', '', it.icon + ' ' + it.title));
      const m = document.createElement(it.kind === 'video' ? 'video' : 'audio'); m.controls = true; m.src = it.media; m.preload = 'metadata';
      box.appendChild(m); view.appendChild(box);
    } else {
      view.appendChild(el('div', 'sr-notebody', it.note || '(an empty note — press ✏ on its card)'));
    }
  }
  function toggleDock(on) {
    dockOn = on == null ? !dockOn : on;
    $('sr-main').classList.toggle('sr-nodock', !dockOn);
    $('sr-dock-toggle').setAttribute('aria-pressed', String(dockOn));
  }
  $('sr-dock-toggle').addEventListener('click', () => toggleDock());

  // ---- changing the room ---------------------------------------------------------------------------------------------------------------------

  async function add(payload, okText) {
    const section = ($('sr-addsec').value || '').trim();
    const d = await change(() => api('POST', base() + '/items', Object.assign({ section }, payload)), okText);
    return d;
  }
  async function remove(it) {
    undo = { kind: it.kind, ref: it.ref, section: it.section, label: it.label, note: it.note };
    await change(() => api('POST', base() + '/items/' + it.id + '/delete', {}));
    const s = $('sr-status'); s.textContent = 'Removed “' + it.title + '”. ';
    const b = el('button', 'sr-btn', 'Undo'); b.type = 'button'; b.addEventListener('click', async () => { if (!undo) return; const u = undo; undo = null; try { await change(() => api('POST', base() + '/items', u), 'Put back.'); } catch (e) { /* said */ } });
    s.appendChild(b);
  }

  function modal(title, fields, onSave) {
    const back = el('div', 'sr-modal'); const f = el('form');
    f.appendChild(el('strong', '', title));
    const inputs = {};
    fields.forEach((fd) => {
      const l = el('label', '', fd.label);
      const i = fd.area ? document.createElement('textarea') : document.createElement('input');
      if (fd.area) i.rows = 5; if (fd.list) i.setAttribute('list', fd.list);
      i.value = fd.value || ''; i.maxLength = fd.max || 200; i.placeholder = fd.placeholder || '';
      inputs[fd.name] = i; l.appendChild(i); f.appendChild(l);
    });
    const row = el('div', 'sr-row');
    const cancel = el('button', 'sr-btn', 'Cancel'); cancel.type = 'button';
    const ok = el('button', 'sr-btn', 'Save'); ok.type = 'submit'; ok.style.borderColor = 'var(--neon)';
    row.append(cancel, ok); f.appendChild(row); back.appendChild(f); document.body.appendChild(back);
    const shut = () => { back.remove(); document.removeEventListener('keydown', onKey, true); };
    const onKey = (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); shut(); } };
    document.addEventListener('keydown', onKey, true);
    cancel.addEventListener('click', shut);
    back.addEventListener('mousedown', (e) => { if (e.target === back) shut(); });
    f.addEventListener('submit', async (e) => {
      e.preventDefault();
      const v = {}; Object.keys(inputs).forEach((k) => { v[k] = inputs[k].value; });
      try { await onSave(v); shut(); } catch (x) { /* said in the status line */ }
    });
    const first = Object.values(inputs)[0]; if (first) { first.focus(); first.select && first.select(); }
  }
  function editItem(it) {
    const fields = [{ name: 'label', label: it.kind === 'note' ? 'Title' : 'Label (leave empty to use its own name)', value: it.label, max: 120 },
      { name: 'section', label: 'Section', value: it.section, list: 'sr-seclist', max: 60 }, { name: 'note', label: 'Note (what you want to remember at the table)', value: it.note, area: true, max: 4000 }];
    if (it.kind === 'link') fields.splice(1, 0, { name: 'ref', label: 'Address (a page of this site)', value: it.ref, max: 300 });
    modal('Edit ' + it.title, fields, (v) => change(() => api('POST', base() + '/items/' + it.id, v), 'Saved.'));
  }
  function editSection(g) {
    modal('Rename section', [{ name: 'name', label: 'Section name (empty = “Pinned”)', value: g.name, list: 'sr-seclist', max: 60 }], async (v) => {
      const order = room.items.map((i) => ({ id: i.id, section: i.section === g.name ? v.name.trim() : i.section }));
      await change(() => api('POST', base() + '/order', { order }), 'Renamed.');
    });
  }
  $('sr-note').addEventListener('click', () => modal('New note', [{ name: 'label', label: 'Title', max: 120 }, { name: 'note', label: 'Note', area: true, max: 4000 }],
    async (v) => { const d = await add({ kind: 'note', label: v.label, note: v.note }, 'Note added.'); if (d && d.added) open(d.added); }));
  $('sr-link').addEventListener('click', () => modal('Link to a page of this site', [{ name: 'ref', label: 'Address, e.g. /tables/12 or /handouts', placeholder: '/…', max: 300 }, { name: 'label', label: 'Label', max: 120 }],
    async (v) => { const d = await add({ kind: 'link', ref: v.ref.trim(), label: v.label }, 'Link added.'); if (d && d.added) open(d.added); }));
  $('sr-copy').addEventListener('click', () => {
    const others = room.sessions.filter((s) => s.id !== SID);
    if (!others.length) { say('There is no other session to copy from.'); return; }
    const back = el('div', 'sr-modal'); const f = el('form'); f.appendChild(el('strong', '', 'Pin what another session had pinned'));
    const l = el('label', '', 'From'); const s = document.createElement('select'); others.forEach((o) => { const x = el('option', '', (o.num != null ? '#' + o.num + ' · ' : '') + o.title); x.value = o.id; s.appendChild(x); }); l.appendChild(s); f.appendChild(l);
    const preview = el('p', '', 'Loading preview…'); preview.style.cssText = 'font-size:.8rem;color:var(--text-dim);margin:.2rem 0'; f.appendChild(preview);
    const refreshPreview = async () => {
      preview.textContent = 'Loading preview…';
      try {
        const source = await api('GET', '/api/session-room/' + s.value);
        const duplicates = source.items.filter((it) => room.items.some((x) => x.kind === it.kind && x.ref === it.ref)).length;
        preview.textContent = source.items.length + ' pin' + (source.items.length === 1 ? '' : 's') + ' · ' + duplicates + ' duplicate' + (duplicates === 1 ? '' : 's') + ' will be skipped';
      } catch (e) { preview.textContent = 'Preview unavailable'; }
    };
    s.addEventListener('change', refreshPreview); refreshPreview();
    const row = el('div', 'sr-row'); const cancel = el('button', 'sr-btn', 'Cancel'); cancel.type = 'button'; const ok = el('button', 'sr-btn', 'Copy'); ok.type = 'submit'; row.append(cancel, ok); f.appendChild(row); back.appendChild(f); document.body.appendChild(back);
    cancel.addEventListener('click', () => back.remove());
    f.addEventListener('submit', async (e) => { e.preventDefault(); back.remove(); try { const d = await change(() => api('POST', base() + '/copy-from', { from: Number(s.value) })); say(d.copied + ' pinned from that session.'); } catch (x) { /* said */ } });
    s.focus();
  });
  $('sr-sessions').addEventListener('change', (e) => { window.location.href = '/sessions/' + e.target.value + '/room'; });

  // ---- finding things to add -----------------------------------------------------------------------------------------------------------------

  let results = [], sel = -1, timer = null, seq = 0;
  const box = $('sr-results'), q = $('sr-q');
  function drawResults() {
    box.replaceChildren();
    if (!results.length) { box.hidden = !q.value.trim(); if (!box.hidden) box.appendChild(el('div', 'sr-res-h', 'Nothing found')); return; }
    box.hidden = false;
    let lastKind = null;
    results.forEach((r, i) => {
      if (r.kind !== lastKind) { box.appendChild(el('div', 'sr-res-h', r.kind === 'entity' ? 'Entities' : r.kind)); lastKind = r.kind; }
      const row = el('div', 'sr-res'); row.setAttribute('role', 'option'); row.setAttribute('aria-selected', String(i === sel)); row.dataset.i = i;
      const has = room.items.some((x) => x.kind === r.kind && x.ref === r.ref);
      row.append(el('span', '', r.icon), el('span', '', r.title), el('small', '', has ? 'already here' : r.subtitle));
      row.addEventListener('mousedown', (e) => { e.preventDefault(); pick(i); });
      box.appendChild(row);
    });
  }
  async function find() {
    const my = ++seq;
    const text = q.value.trim();
    if (!text) { results = []; sel = -1; box.hidden = true; return; }
    box.hidden = false;
    box.replaceChildren(el('div', 'sr-res-h', 'Searching…'));
    try {
      const d = await api('GET', '/api/session-room/search?q=' + encodeURIComponent(text) + (searchKind ? '&kind=' + encodeURIComponent(searchKind) : ''));
      if (my !== seq) return;
      results = d.results; sel = results.length ? 0 : -1; drawResults();
    } catch (e) { say('⚠ ' + e.message); if (my === seq) { results = []; box.replaceChildren(el('div', 'sr-res-h', 'Search unavailable — try again')); } }
  }
  async function pick(i) {
    const r = results[i]; if (!r) return;
    if (room.items.some((x) => x.kind === r.kind && x.ref === r.ref)) { const ex = room.items.find((x) => x.kind === r.kind && x.ref === r.ref); open(ex.id); q.value = ''; results = []; box.hidden = true; return; }
    try { const d = await add({ kind: r.kind, ref: r.ref }, 'Pinned “' + r.title + '”.'); q.value = ''; results = []; box.hidden = true; if (d && d.added) { const c = document.querySelector('.sr-card[data-id="' + d.added + '"]'); if (c) { c.scrollIntoView({ block: 'nearest' }); c.style.outline = '2px solid var(--neon)'; setTimeout(() => { c.style.outline = ''; }, 1200); } } q.focus(); }
    catch (e) { /* said */ }
  }
  q.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(find, 120); });
  $('sr-kind').addEventListener('change', (e) => { searchKind = e.target.value; if (q.value.trim()) find(); });
  q.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); sel = step(sel, results.length, e.key === 'ArrowDown' ? 1 : -1); drawResults(); const s = box.querySelector('[aria-selected=true]'); if (s) s.scrollIntoView({ block: 'nearest' }); }
    else if (e.key === 'Enter') { e.preventDefault(); if (sel >= 0) pick(sel); }
    else if (e.key === 'Escape') { q.value = ''; results = []; box.hidden = true; q.blur(); }
  });
  q.addEventListener('blur', () => setTimeout(() => { box.hidden = true; }, 120));
  q.addEventListener('focus', () => { if (q.value.trim()) find(); });

  // ---- keys ----------------------------------------------------------------------------------------------------------------------------------

  document.addEventListener('keydown', (e) => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test((e.target.tagName || '')) || e.target.isContentEditable;
    if (e.altKey && /^[1-9]$/.test(e.key) && room) { const it = drawnOrder(room.items)[Number(e.key) - 1]; if (it) { e.preventDefault(); open(it.id); } return; }
    if ((e.key === '/' && !typing) || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k')) { e.preventDefault(); q.focus(); q.select(); return; }
    if (e.key === 'Escape' && !typing && !document.querySelector('.sr-modal')) { toggleDock(false); }
  });

  api('GET', base()).then(take).catch((e) => say('⚠ ' + e.message));
})(typeof window !== 'undefined' ? window : globalThis);
