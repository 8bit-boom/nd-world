"use strict";
// The Campaign Room page (templates/campaign_room.html): what the GM pinned for the campaign, as cards grouped in sections, with a viewer that opens a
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

  // The arrangement after a section is dragged before another (or to the end): the whole room, [{id, section}], sections in the new order.
  function reorderSections(items, name, beforeName) {
    const groups = groupBySection(items);
    const from = groups.findIndex((g) => g.name === name);
    if (from < 0) return items.map((i) => ({ id: i.id, section: i.section }));
    const [moved] = groups.splice(from, 1);
    const at = beforeName == null ? -1 : groups.findIndex((g) => g.name === beforeName);
    if (at < 0) groups.push(moved); else groups.splice(at, 0, moved);
    return [].concat.apply([], groups.map((g) => g.items)).map((i) => ({ id: i.id, section: i.section }));
  }
  // One section A-Z by title (the others keep their places).
  function sortSection(items, name) {
    const groups = groupBySection(items).map((g) => g.name === name ? { name: g.name, items: g.items.slice().sort((a, b) => String(a.title || '').localeCompare(String(b.title || ''), undefined, { sensitivity: 'base' })) } : g);
    return [].concat.apply([], groups.map((g) => g.items)).map((i) => ({ id: i.id, section: i.section }));
  }
  // Several pins to one section, in the order they have now.
  function moveMany(items, ids, section) {
    let cur = items.map((i) => Object.assign({}, i));
    items.filter((i) => ids.includes(i.id)).forEach((i) => {
      const order = moveItem(cur, i.id, section, null);
      cur = order.map((o) => Object.assign({}, cur.find((c) => c.id === o.id), { section: o.section }));
    });
    return cur.map((i) => ({ id: i.id, section: i.section }));
  }

  function sessionAction(current) {
    if (!current) {
      return { href: '/sessions/new', label: '＋ Start first session', title: 'Create the first session for this world' };
    }
    const identity = current.num != null ? '#' + current.num : 'session';
    const detail = current.num != null ? 'session ' + identity : 'session';
    return {
      href: '/sessions/' + current.id,
      label: '▶ Continue ' + identity,
      title: current.title ? 'Continue ' + detail + ': ' + current.title : 'Continue ' + detail
    };
  }

  // The screens where a card's three small buttons would cover the card and cannot be hovered: narrow windows and touch screens. There the card is one
  // large tap target that opens it, and ↗ ✏ ✕ live in one ⋯ menu (the same query is in campaign_room.html's CSS).
  const TOUCH_QUERY = '(max-width: 720px), (hover: none), (pointer: coarse)';

  // The kinds of pin that can show what they are connected to (relations, parties, quests).
  const RELATED_KINDS = ['entity', 'party', 'quest'];
  const hasRelated = (it) => !!(it && RELATED_KINDS.includes(it.kind) && !it.missing);

  // What a card's ⋯ menu offers, in order: open in a new window (only when the pin has a page of its own), what it is connected to (entities, parties and
  // quests), edit, remove.
  function cardMenuItems(it) {
    const out = [];
    if (it && it.url) out.push({ key: 'new-window', label: 'Open in a new window', href: it.url });
    if (hasRelated(it)) out.push({ key: 'related', label: '🔗 Connected…' });
    out.push({ key: 'edit', label: 'Edit label, section, note…' });
    out.push({ key: 'remove', label: 'Remove from the room', danger: true });
    return out;
  }

  // Arrow keys in the ⋯ menu: the index to focus next (wrapping), or -1 for a key the menu does not use.
  function menuKey(index, count, key) {
    if (!count) return -1;
    if (key === 'ArrowDown') return (index + 1 + count) % count;
    if (key === 'ArrowUp') return index < 0 ? count - 1 : (index - 1 + count) % count;
    if (key === 'Home') return 0;
    if (key === 'End') return count - 1;
    return -1;
  }

  // Where the menu goes: under the ⋯ button, right edges together, kept inside the window (above the button when there is no room below).
  function menuPlace(btn, size, view) {
    const m = 8;
    const left = Math.max(m, Math.min(btn.right - size.w, view.w - size.w - m));
    const below = btn.bottom + 4, above = btn.top - size.h - 4;
    const top = below + size.h + m <= view.h ? below : (above >= m ? above : Math.max(m, view.h - size.h - m));
    return { left, top };
  }

  // The campaign the page remembers is kept per world (one global key made a campaign of another world answer 404 after a world switch).
  function campaignKey(world) { return 'nd_campaign_id:' + (world || ''); }
  // The first positive whole number of the address value and the stored value, else 0 (= the world's first campaign).
  function pickCampaign(qsValue, stored) {
    for (const v of [qsValue, stored]) { const n = Number(v); if (Number.isInteger(n) && n > 0) return n; }
    return 0;
  }

  // Folded sections are remembered per campaign (the old key was one for all of them).
  function collapseKey(cid, name) { return 'nd_sr_collapsed:' + cid + ':' + name; }

  // ---- finding things in the room (the filter row) ----
  // Lower case without accents, so "Mara" finds "mará" and "SOLDIER" finds "Soldier".
  function normalizeText(s) { return String(s == null ? '' : s).normalize('NFD').replace(/\p{Diacritic}/gu, '').toLowerCase(); }
  const KIND_LABELS = { entity: 'Entities', map: 'Maps', schematic: 'Battle maps', project: 'Map Maker', quest: 'Quests', party: 'Parties', fight: 'Fights', page: 'Pages', audio: 'Audio', video: 'Video', note: 'Notes', link: 'Links' };
  // The chips the filter row offers: one per kind that is pinned (in the server's kind order), with how many, plus the gone pins.
  function kindChips(items) {
    const count = {}; let gone = 0;
    (items || []).forEach((i) => { count[i.kind] = (count[i.kind] || 0) + 1; if (i.missing) gone++; });
    const order = Object.keys(KIND_LABELS);
    const chips = Object.keys(count).sort((a, b) => (order.indexOf(a) < 0 ? 99 : order.indexOf(a)) - (order.indexOf(b) < 0 ? 99 : order.indexOf(b)))
      .map((k) => ({ kind: k, label: KIND_LABELS[k] || k, count: count[k] }));
    return { chips, gone };
  }
  // What stays in view: `q` must be found (every word) in the title, subtitle, note, section or label; `kinds` (empty = every kind) narrows to those kinds;
  // `gone` keeps only the pins whose thing no longer exists. The room's own order is kept.
  function filterItems(items, f) {
    const opt = f || {};
    const words = normalizeText(opt.q || '').split(/\s+/).filter(Boolean);
    const kinds = opt.kinds && (opt.kinds.size != null ? Array.from(opt.kinds) : opt.kinds) || [];
    return (items || []).filter((i) => {
      if (opt.gone && !i.missing) return false;
      if (kinds.length && !kinds.includes(i.kind)) return false;
      if (!words.length) return true;
      const hay = normalizeText([i.title, i.subtitle, i.note, i.section, i.label].join(' \n '));
      return words.every((w) => hay.includes(w));
    });
  }
  function filterActive(f) { const o = f || {}; return !!(normalizeText(o.q || '').trim() || (o.kinds && (o.kinds.size != null ? o.kinds.size : o.kinds.length)) || o.gone); }
  // "3 of 12" when something is filtered, else "12".
  function filterCount(shown, total, active) { return active ? shown + ' of ' + total : String(total); }

  // The arrangement after a card is moved one place with the keyboard: up (-1) or down (1) inside its section, or (`acrossSections`) to the end of the
  // previous / next section. Returns [{id, section}] for the whole room, or null when nothing would change (first card up, last card down, no such section).
  function moveByStep(items, id, dir, acrossSections) {
    const groups = groupBySection(items);
    const gi = groups.findIndex((g) => g.items.some((i) => i.id === id));
    if (gi < 0 || (dir !== -1 && dir !== 1)) return null;
    const g = groups[gi], idx = g.items.findIndex((i) => i.id === id);
    let next;
    if (acrossSections) {
      const target = groups[gi + dir];
      if (!target) return null;
      next = moveItem(items, id, target.name, null);
    } else {
      const to = idx + dir;
      if (to < 0 || to >= g.items.length) return null;
      next = moveItem(items, id, g.name, dir < 0 ? g.items[to].id : (g.items[to + 1] ? g.items[to + 1].id : null));
    }
    const same = next.length === items.length && next.every((n, k) => n.id === items[k].id && (n.section || UNSORTED) === (items[k].section || UNSORTED));
    return same ? null : next;
  }

  // ---- the printed run-sheet ----
  const escHtml = (t) => String(t == null ? '' : t).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
  // The body of the printed page: the campaign's name, tonight's session when asked (prep, featured, open quests, the play log), then the pins by section
  // with their notes and, when asked, the entities' summaries. Everything that comes from the room is escaped.
  function printSections(room, opts) {
    const o = opts || {};
    const items = o.items || (room && room.items) || [];
    let html = '<h1>' + escHtml(room && room.campaign ? room.campaign.name : 'Campaign') + '</h1>';
    const t = o.tonight;
    if (t && t.session) {
      const s = t.session;
      html += '<section class="tonight"><h2>Tonight — ' + escHtml((s.num != null ? 'Session #' + s.num + ' ' : '') + (s.title || '') + (s.date ? ' (' + s.date + ')' : '')).trim() + '</h2>';
      if (t.prep && t.prep.length) html += '<h3>Prep</h3><ul class="prep">' + t.prep.map((p) => '<li>' + (p.done ? '☑ ' : '☐ ') + escHtml(p.task) + '</li>').join('') + '</ul>';
      if (t.featured && t.featured.length) html += '<h3>Featured</h3><p>' + t.featured.map((f) => escHtml(f.title)).join(', ') + '</p>';
      if (t.open_quests && t.open_quests.length) html += '<h3>Open quests</h3><ul>' + t.open_quests.map((q) => '<li>' + escHtml(q.title) + (q.status ? ' <small>— ' + escHtml(q.status) + '</small>' : '') + '</li>').join('') + '</ul>';
      const lines = t.log && t.log.lines || [];
      if (lines.length) html += '<h3>Play log</h3><ul class="log">' + lines.map((l) => '<li>' + escHtml(l) + '</li>').join('') + '</ul>';
      html += '</section>';
    }
    html += groupBySection(items).map((g) => '<h2>' + escHtml(g.name || 'Pinned') + '</h2><ul>' + g.items.map((i) =>
      '<li><strong>' + escHtml((i.icon ? i.icon + ' ' : '') + i.title) + '</strong>' + (i.subtitle ? ' <small>— ' + escHtml(i.subtitle) + '</small>' : '')
      + (o.summaries && i.summary ? '<div class="s">' + escHtml(i.summary) + '</div>' : '')
      + (i.note ? '<div class="n">' + escHtml(i.note) + '</div>' : '') + '</li>').join('') + '</ul>').join('');
    return html;
  }
  // The whole printable page. One column on narrow paper; a heading is kept with what follows it.
  function printDocument(name, body) {
    return '<!doctype html><meta charset="utf-8"><title>' + escHtml(name) + '</title><style>body{font:14px/1.45 system-ui,sans-serif;margin:1.5rem;color:#111}h1{font-size:1.4rem;margin:0 0 .6rem}h2{font-size:1rem;margin:1rem 0 .3rem;border-bottom:1px solid #999;text-transform:uppercase;letter-spacing:.05em;break-after:avoid;page-break-after:avoid}h3{font-size:.85rem;margin:.6rem 0 .2rem;break-after:avoid;page-break-after:avoid}ul{margin:0;padding-left:1.1rem;columns:2}ul.prep,ul.log{columns:1;list-style:none;padding-left:0}li{break-inside:avoid;margin:.15rem 0}small{color:#555}.n{white-space:pre-wrap;border-left:3px solid #999;padding-left:.5rem;margin:.15rem 0 .3rem;font-size:.9em}.s{color:#333;font-size:.9em;margin:.1rem 0}.tonight{border:1px solid #999;padding:.2rem .7rem .5rem;margin:.6rem 0}.tonight h2{border:0;margin-top:.4rem}@media (max-width:600px){ul{columns:1}body{margin:1rem}}@media print{body{margin:0}}</style>' + body;
  }

  // ---- undo ----
  // What is needed to put pins back in their places: kind, thing, section, label, note and sort, in the order they had.
  function undoRecords(items, ids) {
    const want = new Set(ids);
    return (items || []).filter((i) => want.has(i.id)).sort((a, b) => (a.sort - b.sort) || (a.id - b.id))
      .map((i) => ({ kind: i.kind, ref: i.ref, section: i.section, label: i.label, note: i.note, sort: i.sort }));
  }
  // The whole arrangement as it is now, to be sent back by Undo.
  function previousOrder(items) { return (items || []).map((i) => ({ id: i.id, section: i.section })); }
  // The earlier arrangement limited to pins that are still in the room (a pin added meanwhile makes the server answer 409: nothing is undone then).
  function undoOrder(prev, items) { const here = new Set((items || []).map((i) => i.id)); return (prev || []).filter((p) => here.has(p.id)); }

  // ---- tonight's session strip ----
  function prepProgress(prep) {
    const list = Array.isArray(prep) ? prep : [];
    return { done: list.filter((p) => p && p.done).length, total: list.length };
  }
  // The one line shown when the strip is folded: "Session #12 · 3 of 7 prep done · 5 log lines".
  function tonightSummary(t) {
    if (!t || !t.session) return 'No session yet';
    const s = t.session, out = [s.num != null ? 'Session #' + s.num : (s.title || 'Session')];
    const p = prepProgress(t.prep);
    if (p.total) out.push(p.done + ' of ' + p.total + ' prep done');
    const log = t.log || {};
    const n = log.count != null ? log.count : (log.lines || []).length;
    if (n) out.push(n + (n === 1 ? ' log line' : ' log lines'));
    return out.join(' · ');
  }

  const core = { printSections, printDocument, escHtml, moveByStep, undoRecords, previousOrder, undoOrder, prepProgress, tonightSummary, hasRelated, RELATED_KINDS, normalizeText, kindChips, filterItems, filterActive, filterCount, KIND_LABELS, campaignKey, pickCampaign, collapseKey, groupBySection, moveItem, drawnOrder, step, reorderSections, sortSection, moveMany, sessionAction, cardMenuItems, menuKey, menuPlace, TOUCH_QUERY, MAX_VIEWER_TABS };
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  root.sessionRoomCore = core;
  if (typeof document === 'undefined') return;

  const wrap = document.getElementById('sr-wrap');
  if (!wrap) return;
  const RW = root.roomWindowCore;          // room-window.js: the pure part of the full-screen / new-window buttons
  const CS = root.campaignSummaryCore;     // campaign-summary.js: the pure part of the summary box
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const qs = new URLSearchParams(location.search);
  const IN_COCKPIT = qs.get('cockpit') === '1' && window.parent !== window;   // shown as a window of the GM Cockpit: a click opens a cockpit window
  const store = { get(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }, set(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* ok */ } }, remove(k) { try { localStorage.removeItem(k); } catch (e) { /* ok */ } } };
  if (IN_COCKPIT) ['sr-layout', 'sr-addsec', 'sr-mode', 'sr-open-session', 'sr-dock-toggle', 'sr-title', 'sr-tonight'].forEach((i) => { const n = document.getElementById(i); if (n) n.style.display = 'none'; });
  const WORLD = (document.body && document.body.dataset && document.body.dataset.worldSlug) || '';
  const CKEY = campaignKey(WORLD);
  let CID = pickCampaign(qs.get('c'), store.get(CKEY) || store.get('nd_campaign_id'));     // 0 = the world's first campaign
  let room = null, tabs = [], active = null, dockOn = true;
  let runMode = store.get('nd_session_room_mode') === 'run';
  let searchKind = '';
  // The filter row (per viewer, per campaign, kept in sessionStorage for the tab only; a convenience, never state that matters)
  const sstore = { get(k) { try { return sessionStorage.getItem(k); } catch (e) { return null; } }, set(k, v) { try { sessionStorage.setItem(k, v); } catch (e) { /* ok */ } } };
  const filterKey = () => 'nd_sr_filter:' + CID;
  const filt = { q: '', kinds: new Set(), gone: false };
  let filterFor = null;
  function loadFilter() {
    filterFor = CID; filt.q = ''; filt.kinds = new Set(); filt.gone = false;
    try { const v = JSON.parse(sstore.get(filterKey()) || 'null'); if (v) { filt.q = String(v.q || '').slice(0, 100); filt.kinds = new Set(Array.isArray(v.kinds) ? v.kinds.map(String) : []); filt.gone = !!v.gone; } } catch (e) { /* none */ }
  }
  function saveFilter() { sstore.set(filterKey(), JSON.stringify({ q: filt.q, kinds: Array.from(filt.kinds), gone: filt.gone })); }
  const filterOn = () => filterActive(filt);
  const visibleItems = () => (room ? filterItems(room.items, filt) : []);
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
    store.set('nd_session_room_mode', runMode ? 'run' : 'prepare');
    applyMode();
    if (typeof drawTonight === 'function' && room) drawTonight();
  });

  async function api(method, path, body) {
    const res = await fetch(path, { method, headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: body === undefined ? undefined : JSON.stringify(body) });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) { const e = new Error(data.detail || ('HTTP ' + res.status)); e.status = res.status; e.data = data; throw e; }
    return data;
  }
  const base = () => '/api/campaign-room/' + CID;

  function take(data) {
    room = data;
    if (room.campaign) { CID = room.campaign.id; store.set(CKEY, String(CID)); }
    tabs = tabs.filter((id) => room.items.some((i) => i.id === id));
    if (active != null && !tabs.includes(active)) active = tabs[tabs.length - 1] || null;
    draw();
    restoreWindows();
    if (!IN_COCKPIT && sumFor !== CID) loadSummary();
    if (!IN_COCKPIT) loadTonight();
    return data;
  }
  async function change(job, okText) {
    try { const d = await job(); take(d); if (okText) say(okText); return d; }
    catch (e) {
      // the room changed under the page (another tab, or the summary pinned its note): show the current room, then ask for the drag again
      if (e.status === 409 && e.data && e.data.room) { try { take(e.data.room); } catch (x) { /* shown on the next load */ } }
      say('⚠ ' + e.message); throw e;
    }
  }

  // ---- drawing -------------------------------------------------------------------------------------------------------------------------------

  // the tab's title; "✓ Summary ready" replaces it while the page was hidden when a summary finished, until the page is seen again
  let titleNote = '';
  function setTitle() { document.title = titleNote || ('Campaign Room' + (room && room.campaign ? ' — ' + room.campaign.name : '')); }
  function draw() {
    closeCardMenu(false);
    $('sr-title').textContent = '🗝 Campaign Room';
    setTitle();
    drawCampaigns();
    const session = sessionAction(room.current_session);
    $('sr-open-session').href = session.href;
    $('sr-open-session').textContent = session.label;
    $('sr-open-session').title = session.title;
    const secs = Array.from(new Set(room.items.map((i) => i.section).filter(Boolean)));
    const dl = $('sr-seclist'); dl.replaceChildren(); secs.concat(['NPCs', 'Locations', 'Organizations', 'Creatures', 'Items', 'Notes', 'Maps', 'Quests', 'Music & sound'].filter((x) => !secs.includes(x))).forEach((s) => { const o = document.createElement('option'); o.value = s; dl.appendChild(o); });
    const layout = layoutNow();
    $('sr-main').classList.toggle('sr-l-compact', layout === 'compact');
    $('sr-main').classList.toggle('sr-l-focus', layout === 'focus');
    $('sr-board').classList.toggle('sr-compact', layout !== 'board');
    $('sr-layout').value = (room.campaign && room.campaign.layout) || 'board';
    const board = $('sr-board');
    board.replaceChildren();
    if (!room.items.length) {
      board.appendChild(el('p', 'sr-empty', 'Nothing is pinned for the campaign yet. Press / and type a name: NPCs, locations, organizations, creatures, items, maps, quests, music, notes, anything. Pins sort themselves into sections by type.'));
    }
    if (filterFor !== CID) loadFilter();
    drawFilter();
    const shown = visibleItems();
    const numbered = drawnOrder(shown).map((i) => i.id);
    if (room.items.length && !shown.length) board.appendChild(el('p', 'sr-empty', 'Nothing in the room matches the filter. Press Esc in the filter box to clear it.'));
    groupBySection(shown).forEach((g) => board.appendChild(drawSection(g, numbered)));
    drawTabs();
  }

  // The filter row above the board: a text box, one chip per kind pinned, a "Gone" chip when a pin points at nothing, and "3 of 12".
  function drawFilter() {
    const bar = $('sr-filterbar'); if (!bar) return;
    const info = kindChips(room.items);
    // a chip for a kind that is no longer pinned must not keep filtering
    Array.from(filt.kinds).forEach((k) => { if (!info.chips.some((c) => c.kind === k)) filt.kinds.delete(k); });
    if (!info.gone) filt.gone = false;
    bar.hidden = !room.items.length;
    const input = $('sr-filter');
    if (document.activeElement !== input) input.value = filt.q;
    const chips = $('sr-chips'); chips.replaceChildren();
    const chip = (text, on, fn) => { const b = el('button', 'sr-chip', text); b.type = 'button'; b.setAttribute('aria-pressed', String(on)); b.addEventListener('click', fn); chips.appendChild(b); return b; };
    info.chips.forEach((c) => chip(c.label + ' ' + c.count, filt.kinds.has(c.kind), () => { if (filt.kinds.has(c.kind)) filt.kinds.delete(c.kind); else filt.kinds.add(c.kind); refilter(); }));
    if (info.gone) chip('Gone ' + info.gone, filt.gone, () => { filt.gone = !filt.gone; refilter(); });
    const active = filterOn();
    $('sr-filter-count').textContent = filterCount(visibleItems().length, room.items.length, active);
    const clear = $('sr-filter-clear'); clear.hidden = !active;
    // the tidy-up button: only while the Gone chip is on
    let tidy = $('sr-gone-tidy');
    if (filt.gone && info.gone) {
      if (!tidy) { tidy = el('button', 'sr-btn', ''); tidy.type = 'button'; tidy.id = 'sr-gone-tidy'; tidy.addEventListener('click', removeGone); $('sr-filter-row').appendChild(tidy); }
      tidy.textContent = 'Remove all gone pins (' + info.gone + ')';
    } else if (tidy) tidy.remove();
    bar.classList.toggle('sr-filtering', active);
  }
  function refilter() { saveFilter(); if (room) draw(); }
  async function removeGone() {
    const gone = room.items.filter((i) => i.missing);
    if (!gone.length) return;
    if (!confirm('Take ' + gone.length + ' gone pin' + (gone.length === 1 ? '' : 's') + ' (things that no longer exist) out of the room?')) return;
    filt.gone = false; saveFilter();
    try { await removePins(gone, gone.length + ' gone pins removed.'); } catch (e) { /* said */ }
  }

  let secSeq = 0;
  function drawSection(g, numbered) {
    const sec = el('section', 'sr-sec'); sec.dataset.section = g.name;
    const collapsedKey = collapseKey(CID, g.name);
    // the old key (one for every campaign) is read once as a fallback
    const saved = store.get(collapsedKey);
    // a filtered room shows its matches even in a section that is folded (the folded state itself is not changed)
    sec.classList.toggle('sr-collapsed', !filterOn() && (saved === null ? store.get('nd_sr_collapsed:campaign:' + g.name) : saved) === '1');
    const h = el('h2');
    const grip = el('span', 'sr-grip', '⠿'); grip.title = filterOn() ? 'Dragging is off while the room is filtered' : 'Drag to move this section'; grip.draggable = !touchLayout() && !filterOn();
    grip.addEventListener('dragstart', (e) => { dragSec = g.name; e.dataTransfer.effectAllowed = 'move'; try { e.dataTransfer.setData('text/plain', 'section'); } catch (x) { /* ok */ } });
    grip.addEventListener('dragend', () => { dragSec = null; document.querySelectorAll('.sr-sec-over').forEach((s) => s.classList.remove('sr-sec-over')); });
    h.append(grip, el('span', '', g.name || 'Pinned'), el('span', 'sr-count', String(g.items.length)));
    const shownName = g.name || 'Pinned';
    const cardsId = 'sr-cards-' + (++secSeq);
    const collapse = el('button', 'sr-btn sr-collapse', sec.classList.contains('sr-collapsed') ? '▸' : '▾');
    collapse.type = 'button'; collapse.title = sec.classList.contains('sr-collapsed') ? 'Expand section' : 'Collapse section';
    collapse.setAttribute('aria-expanded', String(!sec.classList.contains('sr-collapsed'))); collapse.setAttribute('aria-controls', cardsId);
    collapse.setAttribute('aria-label', 'Section ' + shownName);
    collapse.addEventListener('click', () => {
      const on = !sec.classList.contains('sr-collapsed');
      sec.classList.toggle('sr-collapsed', on);
      store.set(collapsedKey, on ? '1' : '0');
      collapse.textContent = on ? '▸' : '▾';
      collapse.title = on ? 'Expand section' : 'Collapse section';
      collapse.setAttribute('aria-expanded', String(!on));
      if (!on) fill();
    });
    h.appendChild(collapse);
    const rename = el('button', 'sr-btn', '✏'); rename.type = 'button'; rename.title = 'Rename this section'; rename.setAttribute('aria-label', 'Rename section ' + shownName); rename.style.cssText = 'padding:0 .35rem;font-size:.7rem';
    rename.addEventListener('click', () => editSection(g));
    h.appendChild(rename);
    if (g.items.length > 1) {
      const az = el('button', 'sr-btn', 'A–Z'); az.type = 'button'; az.title = 'Sort this section by name'; az.setAttribute('aria-label', 'Sort section ' + shownName + ' by name'); az.style.cssText = 'padding:0 .35rem;font-size:.7rem';
      az.addEventListener('click', () => arrange(sortSection(room.items, g.name), 'Sorted.').catch(() => {}));
      h.appendChild(az);
    }
    const cards = el('div', 'sr-cards'); cards.id = cardsId;
    // a folded section does not build its cards until it is opened (cheap for a big room)
    const fill = () => { if (!cards.childElementCount) g.items.forEach((it) => cards.appendChild(drawCard(it, numbered.indexOf(it.id) + 1))); };
    if (!sec.classList.contains('sr-collapsed')) fill();
    sec.append(h, cards);
    sec.addEventListener('dragover', (e) => { if (dragSec != null && dragSec !== g.name) { e.preventDefault(); sec.classList.add('sr-sec-over'); } else if (dragId != null) { e.preventDefault(); sec.classList.add('sr-over'); } });
    sec.addEventListener('dragleave', (e) => { if (!sec.contains(e.relatedTarget)) { sec.classList.remove('sr-over'); sec.classList.remove('sr-sec-over'); } });
    sec.addEventListener('drop', (e) => {
      if (dragSec != null) {
        e.preventDefault(); sec.classList.remove('sr-sec-over');
        const name = dragSec; dragSec = null;
        if (name !== g.name) arrange(reorderSections(room.items, name, g.name), 'Section moved.').catch(() => {});
        return;
      }
      if (dragId == null) return;
      e.preventDefault(); sec.classList.remove('sr-over');
      const over = e.target.closest('.sr-card');
      const beforeId = over && over.dataset.id ? Number(over.dataset.id) : null;
      dropOn(g.name, beforeId === dragId ? null : beforeId);
    });
    return sec;
  }

  let dragId = null, dragSec = null;
  async function dropOn(section, beforeId) {
    const id = dragId; dragId = null;
    const order = moveItem(room.items, id, section, beforeId);
    try { await arrange(order, 'Moved.'); } catch (e) { /* said */ }
  }

  function drawCard(it, n) {
    const c = el('div', 'sr-card' + (it.missing ? ' sr-gone' : '') + (it.id === active ? ' sr-active' : ''));
    // a tap must never start a drag: on a touch screen / narrow window cards are not draggable (the ⋯ menu's Edit has the section)
    c.dataset.id = it.id; c.tabIndex = 0; c.draggable = !touchLayout() && !filterOn();
    if (filterOn()) c.title = 'Dragging is off while the room is filtered';
    c.setAttribute('role', 'button'); c.setAttribute('aria-label', 'Open ' + it.title);
    c.append(el('div', 'sr-t', it.icon + ' ' + it.title), el('div', 'sr-s', it.subtitle));
    if (it.note) c.appendChild(el('div', 'sr-n', it.note));
    if (n && n <= 9) c.appendChild(el('span', 'sr-num', 'Alt+' + n));
    const k = el('div', 'sr-k');
    if (it.url) { const a = el('a', '', '↗'); a.href = it.url; a.target = '_blank'; a.rel = 'noopener'; a.title = 'Open in a new tab'; a.addEventListener('click', (e) => e.stopPropagation()); k.appendChild(a); }
    if (hasRelated(it)) { const rl = el('button', '', '🔗'); rl.type = 'button'; rl.title = 'Connected to this: relations, parties, quests'; rl.setAttribute('aria-label', 'Connected to ' + it.title); rl.addEventListener('click', (e) => { e.stopPropagation(); showRelated(it); }); k.appendChild(rl); }
    const ed = el('button', '', '✏'); ed.type = 'button'; ed.title = 'Label, section, note'; ed.addEventListener('click', (e) => { e.stopPropagation(); editItem(it); });
    const rm = el('button', '', '✕'); rm.type = 'button'; rm.title = 'Take it out of the room'; rm.addEventListener('click', (e) => { e.stopPropagation(); remove(it); });
    k.append(ed, rm); c.appendChild(k);
    // touch / narrow: one ⋯ button holds the three actions (CSS shows it instead of the hover buttons)
    const more = el('button', 'sr-more', '⋯'); more.type = 'button'; more.title = 'More actions';
    more.setAttribute('aria-label', 'More actions for ' + it.title); more.setAttribute('aria-haspopup', 'menu'); more.setAttribute('aria-expanded', 'false');
    more.addEventListener('click', (e) => { e.stopPropagation(); if (cardMenuFor === more) closeCardMenu(true); else openCardMenu(it, more, e.detail === 0); });
    more.addEventListener('keydown', (e) => { e.stopPropagation(); if (e.key === 'ArrowDown') { e.preventDefault(); openCardMenu(it, more, true); } });
    c.appendChild(more);
    if (picked.has(it.id)) c.classList.add('sr-picked');
    c.addEventListener('click', () => { if (selecting) togglePick(it.id); else open(it.id); });
    // only keys pressed on the card itself: Enter on one of its buttons is that button's, not "open the card"
    c.addEventListener('keydown', (e) => {
      if (e.target !== c) return;
      // Alt+Up / Alt+Down move the card one place; with Shift to the end of the previous / next section (only when a card has focus)
      if (e.altKey && !e.ctrlKey && !e.metaKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
        e.preventDefault();
        if (filterOn()) { say('Moving cards with the keyboard is off while the room is filtered.'); return; }
        const order = moveByStep(room.items, it.id, e.key === 'ArrowUp' ? -1 : 1, e.shiftKey);
        if (!order) { say(e.shiftKey ? 'There is no section that way.' : 'It is already ' + (e.key === 'ArrowUp' ? 'first' : 'last') + ' in its section.'); return; }
        arrange(order, 'Moved “' + it.title + '”.').then(() => { const n = document.querySelector('.sr-card[data-id="' + it.id + '"]'); if (n) n.focus(); }).catch(() => {});
        return;
      }
      if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); if (selecting) togglePick(it.id); else open(it.id); } if (e.key === 'Delete') remove(it); });
    c.addEventListener('dragstart', (e) => { dragId = it.id; c.classList.add('sr-dragging'); e.dataTransfer.effectAllowed = 'move'; try { e.dataTransfer.setData('text/plain', String(it.id)); } catch (x) { /* ok */ } });
    c.addEventListener('dragend', () => { dragId = null; c.classList.remove('sr-dragging'); document.querySelectorAll('.sr-over').forEach((s) => s.classList.remove('sr-over')); });
    return c;
  }

  // ---- the ⋯ menu of a card (touch / narrow) ---------------------------------------------------------------------------------------------------

  const touchMq = window.matchMedia ? window.matchMedia(TOUCH_QUERY) : null;
  function touchLayout() { return !!(touchMq && touchMq.matches); }
  if (touchMq && touchMq.addEventListener) touchMq.addEventListener('change', () => { closeCardMenu(false); if (room) draw(); });

  let cardMenu = null, cardMenuFor = null;
  function closeCardMenu(refocus) {
    if (!cardMenu) return;
    document.removeEventListener('pointerdown', menuOutside, true);
    document.removeEventListener('keydown', menuEsc, true);
    window.removeEventListener('resize', menuResize);
    cardMenu.remove(); cardMenu = null;
    if (cardMenuFor) { cardMenuFor.setAttribute('aria-expanded', 'false'); if (refocus && cardMenuFor.isConnected) cardMenuFor.focus(); }
    cardMenuFor = null;
  }
  function menuOutside(e) { if (cardMenu && !cardMenu.contains(e.target) && e.target !== cardMenuFor) closeCardMenu(false); }
  function menuEsc(e) { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeCardMenu(true); } }
  function menuResize() { closeCardMenu(false); }
  function openCardMenu(it, btn, focusFirst) {
    closeCardMenu(false);
    const m = el('div', 'sr-cardmenu'); m.setAttribute('role', 'menu'); m.setAttribute('aria-label', 'Actions for ' + it.title);
    cardMenuItems(it).forEach((mi) => {
      const n = mi.href ? el('a', '', mi.label) : el('button', mi.danger ? 'sr-danger' : '', mi.label);
      if (mi.href) { n.href = mi.href; n.target = '_blank'; n.rel = 'noopener noreferrer'; } else n.type = 'button';
      n.setAttribute('role', 'menuitem'); n.tabIndex = -1; n.dataset.act = mi.key;
      n.addEventListener('click', (e) => {
        e.stopPropagation();
        closeCardMenu(!mi.href && mi.key !== 'edit' && mi.key !== 'remove' && mi.key !== 'related');
        if (mi.key === 'edit') editItem(it); else if (mi.key === 'remove') remove(it); else if (mi.key === 'related') showRelated(it);
      });
      m.appendChild(n);
    });
    m.addEventListener('keydown', (e) => {
      const nodes = Array.from(m.querySelectorAll('[role=menuitem]'));
      if (e.key === 'Tab') { closeCardMenu(true); return; }
      const next = menuKey(nodes.indexOf(document.activeElement), nodes.length, e.key);
      if (next >= 0) { e.preventDefault(); nodes[next].focus(); }
    });
    m.style.visibility = 'hidden';
    document.body.appendChild(m);
    const pos = menuPlace(btn.getBoundingClientRect(), { w: m.offsetWidth, h: m.offsetHeight }, { w: window.innerWidth, h: window.innerHeight });
    m.style.left = pos.left + 'px'; m.style.top = pos.top + 'px'; m.style.visibility = '';
    cardMenu = m; cardMenuFor = btn; btn.setAttribute('aria-expanded', 'true');
    document.addEventListener('pointerdown', menuOutside, true);
    document.addEventListener('keydown', menuEsc, true);
    window.addEventListener('resize', menuResize);
    if (focusFirst) { const f = m.querySelector('[role=menuitem]'); if (f) f.focus(); }
  }

  // ---- the viewer ----------------------------------------------------------------------------------------------------------------------------

  function open(id) {
    const it = room.items.find((i) => i.id === id);
    if (!it) return;
    if (!it.url && !it.media && it.kind !== 'note') { say('That one has nothing to open.'); return; }
    if (IN_COCKPIT && it.url) {
      window.parent.postMessage({ nd: 'campaign-open', kind: it.kind, ref: it.ref, url: it.url, title: it.icon + ' ' + it.title }, location.origin);
      return;
    }
    if (layoutNow() === 'compact') { openWindow(it); return; }
    if (!tabs.includes(id)) tabs.push(id);
    if (tabs.length > MAX_VIEWER_TABS) tabs.shift();
    active = id;
    if (!dockOn) toggleDock(true);
    draw();
    // stacked layout (phone): the viewer is below the board, so bring it into view or a tap on a card would seem to do nothing
    if (window.matchMedia && window.matchMedia('(max-width: 1100px)').matches && $('sr-dock')) {
      const dock = $('sr-dock'), r = dock.getBoundingClientRect();
      if (r.top > window.innerHeight * 0.6 || r.bottom < 0) dock.scrollIntoView({ block: 'start', behavior: 'smooth' });
    }
  }
  const layoutNow = () => (IN_COCKPIT ? 'compact' : (room && room.campaign && room.campaign.layout) || 'board');

  // ---- campaigns and layouts -----------------------------------------------------------------------------------------------------------------

  function drawCampaigns() {
    const sel = $('sr-campaign'); sel.replaceChildren();
    (room.campaigns || []).forEach((c) => { const o = el('option', '', c.name + ' (' + c.items + ')'); o.value = c.id; if (c.id === CID) o.selected = true; sel.appendChild(o); });
    // windows of things that are no longer pinned close
    Object.keys(wins).forEach((k) => { if (!room.items.some((i) => i.id === Number(k))) closeWindow(Number(k)); });
  }
  // Loads the room of CID. A campaign that is gone (deleted elsewhere, or of another world) falls back once to the world's first campaign.
  async function fetchRoom() {
    try { return take(await api('GET', base())); }
    catch (e) {
      if (e.status !== 404 || !CID) throw e;
      CID = 0;
      store.remove(CKEY); store.remove('nd_campaign_id');
      const d = take(await api('GET', base()));
      say('That campaign is gone; showing ' + ((d.campaign && d.campaign.name) || 'the first campaign') + '.');
      return d;
    }
  }
  async function loadCampaign(id) {
    stopSumPolling(); sumFor = null; closeAllWindows(); tabs = []; active = null; $('sr-view').removeAttribute('data-shown');
    CID = id;
    if ($('sr-tn-log')) $('sr-tn-log').value = '';
    try { await fetchRoom(); if (!/gone/.test($('sr-status').textContent)) say(''); } catch (e) { say('⚠ ' + e.message); }
  }
  $('sr-campaign').addEventListener('change', (e) => loadCampaign(Number(e.target.value)));
  $('sr-layout').addEventListener('change', async (e) => {
    closeAllWindows(); tabs = []; active = null; $('sr-view').removeAttribute('data-shown');
    try { await change(() => api('POST', '/api/campaign-room/campaigns/' + CID, { layout: e.target.value }), 'Layout saved with this campaign.'); } catch (x) { /* said */ }
  });
  let campMenu = null;
  function closeCampMenu() { if (campMenu) { campMenu.remove(); campMenu = null; } }
  $('sr-camp-menu').addEventListener('click', (e) => {
    e.stopPropagation();
    if (campMenu) { closeCampMenu(); return; }
    const m = el('div', 'sr-campmenu'); m.setAttribute('role', 'menu');
    const item = (label, fn) => { const b = el('button', '', label); b.type = 'button'; b.setAttribute('role', 'menuitem'); b.addEventListener('click', () => { closeCampMenu(); fn(); }); m.appendChild(b); };
    item('＋ New campaign…', () => modal('New campaign', [{ name: 'name', label: 'Name', max: 80, placeholder: 'e.g. The Duchy of Yorm' }], async (v) => {
      const d = await api('POST', '/api/campaign-room/campaigns', { name: v.name, layout: layoutNow() }); closeAllWindows(); tabs = []; active = null; take(d); say('Campaign created.');
    }));
    item('✏ Rename…', () => modal('Rename campaign', [{ name: 'name', label: 'Name', value: room.campaign.name, max: 80 }], (v) => change(() => api('POST', '/api/campaign-room/campaigns/' + CID, { name: v.name }), 'Renamed.')));
    item('⧉ Duplicate', async () => { try { const d = await api('POST', '/api/campaign-room/campaigns/' + CID + '/duplicate', {}); closeAllWindows(); tabs = []; active = null; take(d); say('Duplicated.'); } catch (x) { say('⚠ ' + x.message); } });
    item('🗑 Delete…', () => {
      if ((room.campaigns || []).length <= 1) { say('A world keeps at least one campaign.'); return; }
      if (!confirm('Delete the campaign “' + room.campaign.name + '” and its pins? (The things themselves stay.)')) return;
      api('POST', '/api/campaign-room/campaigns/' + CID + '/delete', {}).then((d) => { closeAllWindows(); tabs = []; active = null; take(d); say('Campaign deleted.'); }).catch((x) => say('⚠ ' + x.message));
    });
    const r = $('sr-camp-menu').getBoundingClientRect(); m.style.left = Math.max(4, Math.min(r.left, innerWidth - 190)) + 'px'; m.style.top = (r.bottom + 4) + 'px';
    document.body.appendChild(m); campMenu = m;
  });
  document.addEventListener('click', closeCampMenu);

  // ---- selecting several pins, the "More" menu: add many, export, print, fold ------------------------------------------------------------------

  let selecting = false;
  const picked = new Set();
  function togglePick(id) { if (picked.has(id)) picked.delete(id); else picked.add(id); drawSelBar(); const c = document.querySelector('.sr-card[data-id="' + id + '"]'); if (c) c.classList.toggle('sr-picked', picked.has(id)); }
  function setSelecting(on) { selecting = on; if (!on) picked.clear(); $('sr-board').classList.toggle('sr-selecting', on); drawSelBar(); if (room) draw(); }
  function drawSelBar() {
    const bar = $('sr-selbar'); bar.hidden = !selecting; bar.replaceChildren();
    if (!selecting) return;
    bar.appendChild(el('span', '', picked.size + ' selected'));
    const all = el('button', 'sr-btn', 'All'); all.type = 'button'; all.onclick = () => { visibleItems().forEach((i) => picked.add(i.id)); draw(); drawSelBar(); };
    const sec = document.createElement('input'); sec.setAttribute('list', 'sr-seclist'); sec.placeholder = 'Move to section…'; sec.maxLength = 60;
    const mv = el('button', 'sr-btn', 'Move'); mv.type = 'button';
    mv.onclick = async () => { if (!picked.size) return; try { await arrange(moveMany(room.items, Array.from(picked), sec.value.trim()), 'Moved.'); picked.clear(); drawSelBar(); } catch (e) { /* said */ } };
    const del = el('button', 'sr-btn', 'Remove'); del.type = 'button';
    del.onclick = async () => { if (!picked.size) return; const ids = Array.from(picked); if (!confirm('Take ' + ids.length + ' pin' + (ids.length === 1 ? '' : 's') + ' out of the room?')) return; try { await removePins(room.items.filter((i) => ids.includes(i.id)), ids.length + ' removed.'); picked.clear(); drawSelBar(); } catch (e) { /* said */ } };
    const done = el('button', 'sr-btn', 'Done'); done.type = 'button'; done.onclick = () => setSelecting(false);
    bar.append(all, sec, mv, del, done);
  }
  function addMany() {
    const back = el('div', 'sr-modal'); const f = el('form'); f.appendChild(el('strong', '', 'Add many to the room'));
    const mode = document.createElement('select');
    [['kind', 'Every entity of a type'], ['session', 'What a session features']].forEach(([v, t]) => { const o = el('option', '', t); o.value = v; mode.appendChild(o); });
    const what = document.createElement('select');
    const secIn = document.createElement('input'); secIn.placeholder = 'Section (empty = by type)'; secIn.maxLength = 60; secIn.setAttribute('list', 'sr-seclist');
    const fill = async () => {
      what.replaceChildren();
      if (mode.value === 'kind') { ['npc', 'character', 'location', 'organization', 'creature', 'item', 'event'].forEach((k) => { const o = el('option', '', k === 'npc' ? 'NPCs' : k.charAt(0).toUpperCase() + k.slice(1) + 's'); o.value = k; what.appendChild(o); }); return; }
      try { (room.sessions || []).forEach((x) => { const o = el('option', '', (x.num != null ? '#' + x.num + ' · ' : '') + x.title); o.value = x.id; what.appendChild(o); }); } catch (e) { /* below */ }
      if (!what.options.length) what.appendChild(el('option', '', 'No sessions found'));
    };
    mode.addEventListener('change', fill); fill();
    const l1 = el('label', '', 'Add'); l1.appendChild(mode); const l2 = el('label', '', 'Which'); l2.appendChild(what); const l3 = el('label', '', 'Into section'); l3.appendChild(secIn);
    const row = el('div', 'sr-row'); const cancel = el('button', 'sr-btn', 'Cancel'); cancel.type = 'button'; const ok = el('button', 'sr-btn', 'Add'); ok.type = 'submit'; row.append(cancel, ok);
    f.append(l1, l2, l3, row); back.appendChild(f); document.body.appendChild(back);
    cancel.addEventListener('click', () => back.remove());
    f.addEventListener('submit', async (e) => {
      e.preventDefault(); back.remove();
      const body = mode.value === 'kind' ? { from: 'kind', kind: what.value } : { from: 'session', id: Number(what.value) };
      body.section = secIn.value.trim();
      try { const d = await change(() => api('POST', base() + '/bulk', body)); say(d.bulk_added + ' added' + (d.bulk_added ? '.' : ' (everything there is pinned already).')); } catch (x) { /* said */ }
    });
  }
  // The print dialog: what goes on the run-sheet. The pure builder is printSections (tested under Node).
  function printRoom() {
    const back = el('div', 'sr-modal'); const f = el('form'); f.setAttribute('role', 'dialog'); f.setAttribute('aria-label', 'Print the run-sheet');
    f.appendChild(el('strong', '', '🖨 Print the run-sheet'));
    const box = (text, checked, disabled) => { const cb = document.createElement('input'); cb.type = 'checkbox'; cb.checked = !!checked; cb.disabled = !!disabled; const l = el('label', 'sr-check'); l.append(cb, document.createTextNode(' ' + text)); f.appendChild(l); return cb; };
    const tonightCb = box('Tonight’s session (prep, featured, open quests, play log)', !IN_COCKPIT, IN_COCKPIT);
    const filtered = filterOn();
    const onlyCb = box('Only the filtered pins (' + visibleItems().length + ' of ' + room.items.length + ')', filtered, !filtered);
    const fullCb = box('Include each entity’s summary (the first 600 characters)', false, false);
    const row = el('div', 'sr-row'); const cancel = el('button', 'sr-btn', 'Cancel'); cancel.type = 'button'; const ok = el('button', 'sr-btn', 'Print'); ok.type = 'submit'; ok.style.borderColor = 'var(--neon)'; row.append(cancel, ok);
    f.appendChild(row); back.appendChild(f); document.body.appendChild(back);
    const shut = () => { back.remove(); document.removeEventListener('keydown', onKey, true); };
    const onKey = (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); shut(); } };
    document.addEventListener('keydown', onKey, true);
    cancel.addEventListener('click', shut);
    back.addEventListener('mousedown', (e) => { if (e.target === back) shut(); });
    ok.focus();
    f.addEventListener('submit', async (e) => {
      e.preventDefault(); ok.disabled = true;
      // the window is opened inside the click, before anything is fetched, or the browser blocks it
      const w = window.open('', '_blank');
      if (!w) { shut(); say('Allow pop-ups to print.'); return; }
      try {
        let items = onlyCb.checked ? visibleItems() : room.items;
        if (fullCb.checked) {
          const d = await api('GET', base() + '?full=1');
          const by = new Map(d.items.map((i) => [i.id, i.summary]));
          items = items.map((i) => Object.assign({}, i, { summary: by.get(i.id) || '' }));
        }
        let tonight = null;
        if (tonightCb.checked) { try { tonight = await api('GET', base() + '/tonight'); } catch (x) { /* printed without it */ } }
        w.document.write(printDocument(room.campaign.name, printSections(room, { items, tonight, summaries: fullCb.checked })));
        w.document.close(); w.focus(); setTimeout(() => w.print(), 300);
        shut();
      } catch (x) { w.close(); say('⚠ ' + x.message); shut(); }
    });
  }
  function setAllCollapsed(on) { groupBySection(room.items).forEach((g) => store.set(collapseKey(CID, g.name), on ? '1' : '0')); draw(); }
  $('sr-more').addEventListener('click', (e) => {
    e.stopPropagation();
    if (campMenu) { closeCampMenu(); return; }
    const m = el('div', 'sr-campmenu'); m.setAttribute('role', 'menu');
    const item = (label, fn) => { const b = el('button', '', label); b.type = 'button'; b.setAttribute('role', 'menuitem'); b.addEventListener('click', () => { closeCampMenu(); fn(); }); m.appendChild(b); };
    item('✨ Campaign summary…', summaryDialog);
    if (window.ndAiStatsBulk) item('🎲 AI stats for pinned…', () => window.ndAiStatsBulk.open(CID));
    if (window.ndDocImport) item('📄 Import entities from a document…', () => window.ndDocImport.open());
    item('＋ Add many…', addMany);
    item(selecting ? '☑ Stop selecting' : '☑ Select pins…', () => setSelecting(!selecting));
    item('⬇ Export as Markdown', () => { window.location.href = base() + '/export.md'; });
    item('🖨 Print the run-sheet', printRoom);
    item('▸ Collapse all sections', () => setAllCollapsed(true));
    item('▾ Expand all sections', () => setAllCollapsed(false));
    const r = $('sr-more').getBoundingClientRect(); m.style.left = Math.max(4, Math.min(r.left, innerWidth - 200)) + 'px'; m.style.top = (r.bottom + 4) + 'px';
    document.body.appendChild(m); campMenu = m;
  });

  // ---- floating windows (the compact layout): a click on a name opens it in a window you can move, resize, fold and leave open together --------

  const wins = {};
  let winZ = 9000, winN = 0;   // above the site's own header and menus
  // Windows come back as you left them: which are open, and where (kept in this browser, per campaign).
  const openKey = () => 'nd_cr_open:' + CID, geoKey = (id) => 'nd_cr_win:' + CID + ':' + id;
  function rememberOpen() { store.set(openKey(), JSON.stringify(Object.keys(wins).map(Number))); }
  function rememberGeo(id) { const w = wins[id]; if (w && RW.persistable(w._rw)) store.set(geoKey(id), JSON.stringify({ l: w.offsetLeft, t: w.offsetTop, w: w.offsetWidth, h: w.offsetHeight, min: w.classList.contains('sr-min') })); }
  function closeWindow(id, quiet) { const w = wins[id]; if (w) { w.remove(); delete wins[id]; syncFullLock(); if (!quiet) rememberOpen(); } }
  function closeAllWindows() { Object.keys(wins).forEach((k) => closeWindow(Number(k), true)); }
  let restoredFor = null;
  function restoreWindows() {
    if (IN_COCKPIT || layoutNow() !== 'compact' || restoredFor === CID) return;
    restoredFor = CID;
    let ids = []; try { ids = JSON.parse(store.get(openKey()) || '[]'); } catch (e) { ids = []; }
    ids.forEach((id) => { const it = room.items.find((i) => i.id === id); if (it) openWindow(it, true); });
  }
  function raise(w) { w.style.zIndex = ++winZ; }
  function openWindow(it, restoring) {
    if (wins[it.id]) { wins[it.id].classList.remove('sr-min'); raise(wins[it.id]); return; }
    const ids = Object.keys(wins); if (ids.length >= 8) closeWindow(Number(ids[0]));
    const w = el('div', 'sr-win'); w.setAttribute('role', 'dialog'); w.setAttribute('aria-label', it.title);
    const vw = innerWidth, vh = innerHeight, n = winN++ % 8;
    const W = Math.min(520, vw - 20), H = Math.min(560, vh - 90);
    w.style.cssText += 'width:' + W + 'px;height:' + H + 'px;left:' + Math.max(8, vw - W - 16 - n * 26) + 'px;top:' + Math.max(8, Math.min(vh - H - 8, 70 + n * 26)) + 'px;';
    const head = el('div', 'sr-win-head'); head.appendChild(el('strong', '', it.icon + ' ' + it.title));
    const mk = (txt, title, fn, cls) => { const b = el('button', cls || '', txt); b.type = 'button'; b.title = title; b.setAttribute('aria-label', title); b.addEventListener('click', (e) => { e.stopPropagation(); fn(); }); b.addEventListener('pointerdown', (e) => e.stopPropagation()); head.appendChild(b); return b; };
    mk('─', 'Fold', () => w.classList.toggle('sr-min'), 'sr-wbtn-fold');
    // two ways to see it bigger: its own page in a new browser window, or this window filling the whole page
    if (RW.pageUrl(it)) mk('↗', 'Open in a new browser window', () => openInBrowserWindow(it), 'sr-wbtn-new');
    const fullBtn = mk('⤢', '', () => setWinFull(w, fullBtn, !(w._rw && w._rw.full)), 'sr-wbtn-full');
    w._fullBtn = fullBtn; w._rw = RW.initial(); paintFullButton(fullBtn, false);
    mk('✕', 'Close', () => closeWindow(it.id));
    const body = el('div', 'sr-win-body');
    if (it.embed_url) { const f = document.createElement('iframe'); f.src = it.embed_url; f.title = it.title; body.appendChild(f); }
    else if (it.media) { const box = el('div', 'sr-media'); const m = document.createElement(it.kind === 'video' ? 'video' : 'audio'); m.controls = true; m.src = it.media; m.preload = 'metadata'; box.appendChild(m); body.appendChild(box); }
    else body.appendChild(el('div', 'sr-notebody', it.note || '(an empty note)'));
    w.append(head, body);
    w.addEventListener('pointerdown', () => raise(w));
    let drag = null;
    head.addEventListener('pointerdown', (e) => { if (e.button || (w._rw && w._rw.full)) return; drag = { dx: e.clientX - w.offsetLeft, dy: e.clientY - w.offsetTop }; head.setPointerCapture(e.pointerId); raise(w); });
    head.addEventListener('pointermove', (e) => { if (!drag) return; w.style.left = Math.max(0, Math.min(innerWidth - 80, e.clientX - drag.dx)) + 'px'; w.style.top = Math.max(0, Math.min(innerHeight - 40, e.clientY - drag.dy)) + 'px'; });
    head.addEventListener('mousedown', (e) => { if (!e.target.closest('button, a')) e.preventDefault(); });   // no text selection / native drag while moving a window
    head.addEventListener('pointerup', () => { drag = null; });
    head.addEventListener('dblclick', (e) => { if (e.target.closest('button, a')) return; if (w._rw && w._rw.full) setWinFull(w, fullBtn, false); else w.classList.toggle('sr-min'); });
    raise(w); $('sr-wins').appendChild(w); wins[it.id] = w;
    // where it was last time (kept inside the screen), and remember every move, resize and fold from now on
    try {
      const g = JSON.parse(store.get(geoKey(it.id)) || 'null');
      if (g && innerWidth > 720) {
        w.style.width = Math.min(g.w, innerWidth - 16) + 'px'; w.style.height = Math.min(g.h, innerHeight - 16) + 'px';
        w.style.left = Math.max(0, Math.min(g.l, innerWidth - 100)) + 'px'; w.style.top = Math.max(0, Math.min(g.t, innerHeight - 60)) + 'px';
        w.classList.toggle('sr-min', !!g.min);
      }
    } catch (e) { /* default place */ }
    let saveT = null; const later = () => { clearTimeout(saveT); saveT = setTimeout(() => rememberGeo(it.id), 250); };
    head.addEventListener('pointerup', later); head.addEventListener('dblclick', later);
    if (window.ResizeObserver) new ResizeObserver(later).observe(w);
    w.querySelectorAll('.sr-win-head button').forEach((b) => b.addEventListener('click', later));
    if (!restoring) rememberOpen();
  }
  // ---- "Open in a new browser window" and "Full screen on this page" (for the compact windows and the viewer) ------------------------------------

  function openInBrowserWindow(it) {
    const href = RW.pageUrl(it);
    if (!href) { say('That one has no page of its own to open.'); return; }
    // a new window (not a tab) of a sensible size, with no link back to this page; the viewer and the windows here stay as they are
    window.open(href, '_blank', RW.popupFeatures(innerWidth, innerHeight));
    say('Opened “' + it.title + '” in a new browser window. If nothing appeared, allow pop-ups for this site.');
  }
  function paintFullButton(btn, full) {
    const l = RW.fullLabels(full);
    btn.textContent = l.text; btn.title = l.title; btn.setAttribute('aria-label', l.aria); btn.classList.toggle('sr-wbtn-restore', full);
  }
  // while anything is full screen the page behind does not scroll
  function syncFullLock() {
    const any = dockFull || Object.keys(wins).some((k) => wins[k]._rw && wins[k]._rw.full);
    document.body.classList.toggle('sr-fs-lock', any);
  }
  function setWinFull(w, btn, on) {
    const st = w._rw || RW.initial();
    if (on === st.full) return;
    if (on) {
      w._rw = RW.enter(st, { l: w.offsetLeft, t: w.offsetTop, w: w.offsetWidth, h: w.offsetHeight, min: w.classList.contains('sr-min') });
      w.classList.remove('sr-min'); w.classList.add('sr-full'); raise(w);
    } else {
      const back = RW.leave(st, innerWidth, innerHeight);
      w._rw = back.state; w.classList.remove('sr-full');
      const g = back.geo;
      w.style.left = g.l + 'px'; w.style.top = g.t + 'px'; w.style.width = g.w + 'px'; w.style.height = g.h + 'px';
      w.classList.toggle('sr-min', !!g.min);
    }
    paintFullButton(btn, on); syncFullLock();
    btn.focus();
    // only the normal place is ever saved: the full-screen one never is
    const id = Object.keys(wins).find((k) => wins[k] === w);
    if (!on && id != null) rememberGeo(Number(id));
  }
  // the viewer beside the board can be full screen too (the page in it stays loaded; only its box grows)
  let dockFull = false;
  function setDockFull(on) {
    dockFull = !!on && dockOn;
    $('sr-dock').classList.toggle('sr-dock-full', dockFull);
    syncFullLock(); paintDockButtons();
    const b = document.querySelector('.sr-view-nav .sr-wbtn-full'); if (b) b.focus();
  }
  function paintDockButtons() {
    const full = document.querySelector('.sr-view-nav .sr-wbtn-full'), neu = document.querySelector('.sr-view-nav .sr-wbtn-new');
    const it = room && room.items.find((i) => i.id === active);
    if (full) { paintFullButton(full, dockFull); full.disabled = !it; }
    if (neu) neu.disabled = !(it && RW.pageUrl(it));
    const relBtn = document.querySelector('.sr-view-nav .sr-wbtn-rel'); if (relBtn) relBtn.disabled = !hasRelated(it);
    const label = document.querySelector('.sr-view-nav span');
    if (label && it && dockFull) label.textContent = it.icon + ' ' + it.title;
  }
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || document.querySelector('.sr-modal')) return;
    const list = Object.keys(wins).map((k) => ({ id: Number(k), z: Number(wins[k].style.zIndex), full: !!(wins[k]._rw && wins[k]._rw.full) }));
    const act = RW.escapeAction(list, dockFull, layoutNow() === 'compact');
    if (!act) return;
    e.preventDefault();
    if (act.action === 'dock') setDockFull(false);
    else if (act.action === 'restore') setWinFull(wins[act.id], wins[act.id]._fullBtn, false);
    else closeWindow(act.id);
  });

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
      const neu = el('button', 'sr-btn sr-wbtn-new', '↗'); neu.type = 'button'; neu.title = 'Open in a new browser window'; neu.setAttribute('aria-label', 'Open in a new browser window');
      neu.addEventListener('click', () => { const cur = room.items.find((i) => i.id === active); if (cur) openInBrowserWindow(cur); });
      const rel = el('button', 'sr-btn sr-wbtn-rel', '🔗'); rel.type = 'button'; rel.title = 'Connected to this card'; rel.setAttribute('aria-label', 'Connected to this card');
      rel.addEventListener('click', () => { const cur = room.items.find((i) => i.id === active); if (cur) showRelated(cur); });
      const full = el('button', 'sr-btn sr-wbtn-full', '⤢'); full.type = 'button';
      full.addEventListener('click', () => setDockFull(!dockFull));
      nav.append(prev, label, next, rel, neu, full); $('sr-dock').insertBefore(nav, $('sr-view'));
    }
    const navLabel = nav.querySelector('span');
    const itNav = room.items.find((i) => i.id === active);
    const navIndex = itNav ? drawnOrder(room.items).findIndex((i) => i.id === active) : -1;
    navLabel.textContent = itNav ? ((navIndex + 1) + ' / ' + room.items.length + ' · ' + (itNav.section || 'Pinned')) : '';
    paintDockButtons();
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
    if (!dockOn && dockFull) setDockFull(false);
    $('sr-main').classList.toggle('sr-nodock', !dockOn);
    $('sr-dock-toggle').setAttribute('aria-pressed', String(dockOn));
  }
  $('sr-dock-toggle').addEventListener('click', () => toggleDock());
  // the filter box (Esc clears it)
  let filterTimer = null;
  $('sr-filter').addEventListener('input', (e) => { filt.q = e.target.value.slice(0, 100); clearTimeout(filterTimer); filterTimer = setTimeout(refilter, 120); });
  $('sr-filter').addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); clearFilter(); e.target.blur(); } });
  $('sr-filter-clear').addEventListener('click', clearFilter);
  function clearFilter() { filt.q = ''; filt.kinds = new Set(); filt.gone = false; $('sr-filter').value = ''; refilter(); }

  // ---- changing the room ---------------------------------------------------------------------------------------------------------------------

  async function add(payload, okText) {
    const section = ($('sr-addsec').value || '').trim();
    const d = await change(() => api('POST', base() + '/items', Object.assign({ section }, payload)), okText);
    return d;
  }
  // Undo lives in the status line for 30 seconds (per page: it is lost on reload). `fn` does the undoing and says what happened.
  let undoToken = 0, undoTimer = null;
  function offerUndo(text, fn) {
    const my = ++undoToken; clearTimeout(undoTimer);
    const st = $('sr-status'); st.textContent = text + ' ';
    const b = el('button', 'sr-btn', 'Undo'); b.type = 'button';
    b.addEventListener('click', async () => { if (my !== undoToken) return; undoToken++; clearTimeout(undoTimer); b.disabled = true; try { await fn(); } catch (e) { /* said */ } });
    st.appendChild(b);
    undoTimer = setTimeout(() => { if (my === undoToken) { undoToken++; b.remove(); } }, 30000);
  }
  // Takes pins out; Undo puts them back where they were (kind, thing, section, label, note and place are kept by the page).
  async function removePins(list, okText) {
    const records = undoRecords(room.items, list.map((i) => i.id));
    await change(() => api('POST', base() + '/bulk-delete', { ids: list.map((i) => i.id) }), okText);
    offerUndo(okText, async () => {
      const d = await change(() => api('POST', base() + '/items/restore', { items: records }));
      say(d.restored === records.length ? 'Put back.' : d.restored + ' of ' + records.length + ' put back (the rest are pinned again already, or gone).');
    });
  }
  // One arrangement change (drag, A–Z, section drag, rename, Move) with an Undo that posts the previous arrangement back.
  async function arrange(order, okText) {
    const prev = previousOrder(room.items);
    const d = await change(() => api('POST', base() + '/order', { order }), okText);
    offerUndo(okText || 'Rearranged.', async () => {
      try { take(await api('POST', base() + '/order', { order: undoOrder(prev, room.items) })); say('Undone.'); }
      catch (e) {
        if (e.status === 409) { if (e.data && e.data.room) { try { take(e.data.room); } catch (x) { /* next load */ } } say('The room changed; cannot undo.'); }
        else say('⚠ ' + e.message);
      }
    });
    return d;
  }
  async function remove(it) { await removePins([it], 'Removed “' + it.title + '”.'); }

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
  // 🔗 "Connected…": what the pin is related to (the server reads relations, parties and quests), each with Open and ＋ Pin.
  async function showRelated(it) {
    const back = el('div', 'sr-modal'); const f = el('form'); f.setAttribute('role', 'dialog'); f.setAttribute('aria-label', 'Connected to ' + it.title);
    f.appendChild(el('strong', '', '🔗 Connected to ' + it.title));
    const list = el('div', 'sr-related'); list.setAttribute('role', 'list'); list.appendChild(el('p', 'sr-sum-help', 'Looking…')); f.appendChild(list);
    const row = el('div', 'sr-row'); const close = el('button', 'sr-btn', 'Close'); close.type = 'button'; row.appendChild(close); f.appendChild(row);
    back.appendChild(f); document.body.appendChild(back);
    const shut = () => { back.remove(); document.removeEventListener('keydown', onKey, true); };
    const onKey = (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); shut(); } };
    document.addEventListener('keydown', onKey, true);
    close.addEventListener('click', shut);
    back.addEventListener('mousedown', (e) => { if (e.target === back) shut(); });
    close.focus();
    try {
      const d = await api('GET', base() + '/items/' + it.id + '/related');
      list.replaceChildren();
      if (!d.related.length) list.appendChild(el('p', 'sr-sum-help', 'Nothing is connected to this yet (no relations, no party, no quest that names it).'));
      d.related.forEach((r) => {
        const line = el('div', 'sr-rel-row'); line.setAttribute('role', 'listitem');
        const txt = el('div', 'sr-rel-t'); txt.append(el('strong', '', r.title), el('small', '', [r.subtitle, r.why].filter(Boolean).join(' · ')));
        const open = el('a', 'sr-btn', 'Open'); open.href = r.url; open.target = '_blank'; open.rel = 'noopener';
        const pin = el('button', 'sr-btn', r.pinned_item_id ? 'Pinned' : '＋ Pin'); pin.type = 'button'; pin.disabled = !!r.pinned_item_id;
        pin.addEventListener('click', async () => {
          pin.disabled = true;
          try { await change(() => api('POST', base() + '/items', { kind: r.kind, ref: r.ref }), 'Pinned “' + r.title + '”.'); pin.textContent = 'Pinned'; }
          catch (e) { pin.disabled = false; }
        });
        line.append(txt, open, pin); list.appendChild(line);
      });
    } catch (e) { list.replaceChildren(el('p', 'sr-sum-help', '⚠ ' + e.message)); }
  }
  function editSection(g) {
    modal('Rename section', [{ name: 'name', label: 'Section name (empty = “Pinned”)', value: g.name, list: 'sr-seclist', max: 60 }], async (v) => {
      const order = room.items.map((i) => ({ id: i.id, section: i.section === g.name ? v.name.trim() : i.section }));
      await arrange(order, 'Renamed.');
    });
  }
  $('sr-note').addEventListener('click', () => modal('New note', [{ name: 'label', label: 'Title', max: 120 }, { name: 'note', label: 'Note', area: true, max: 4000 }],
    async (v) => { const d = await add({ kind: 'note', label: v.label, note: v.note }, 'Note added.'); if (d && d.added) open(d.added); }));
  $('sr-link').addEventListener('click', () => modal('Link to a page of this site', [{ name: 'ref', label: 'Address, e.g. /tables/12 or /handouts', placeholder: '/…', max: 300 }, { name: 'label', label: 'Label', max: 120 }],
    async (v) => { const d = await add({ kind: 'link', ref: v.ref.trim(), label: v.label }, 'Link added.'); if (d && d.added) open(d.added); }));

  // ---- 🎲 Tonight: the session this campaign runs (prep checklist, featured entities, open quests) and a quick play log -------------------------------

  let tn = null, tnSeq = 0;
  const tnKey = () => 'nd_sr_tonight:' + CID, logDraftKey = () => 'nd_sr_logdraft:' + CID;
  // open by default in Run mode, folded in Prepare mode; what the GM chose for this campaign wins
  function tnIsOpen() { const v = store.get(tnKey()); return v === null ? runMode : v === '1'; }
  async function loadTonight() {
    if (IN_COCKPIT || !$('sr-tonight')) return;
    const my = ++tnSeq;
    try { const d = await api('GET', base() + '/tonight'); if (my === tnSeq) { tn = d; drawTonight(); } }
    catch (e) { if (my === tnSeq) { tn = null; drawTonight(); } }
  }
  function tnChip(text, title, fn) { const b = el('button', 'sr-chip sr-tn-chip', text); b.type = 'button'; b.title = title; b.addEventListener('click', fn); return b; }
  function drawTonight() {
    const box = $('sr-tonight'); if (!box || !room) return;
    box.hidden = false;
    const open = tnIsOpen();
    $('sr-tn-body').hidden = !open;
    const toggle = $('sr-tn-toggle');
    toggle.setAttribute('aria-expanded', String(open));
    $('sr-tn-caret').textContent = open ? '▾' : '▸';
    $('sr-tn-label').textContent = tn ? tonightSummary(tn) : '';
    if (!open || !tn) return;
    const s = tn.session;
    // the session and "change…"
    const sess = $('sr-tn-session'); sess.replaceChildren();
    sess.appendChild(el('strong', '', s ? ((s.num != null ? '#' + s.num + ' · ' : '') + (s.title || 'Untitled session') + (s.date ? ' · ' + s.date : '')) : 'No session yet'));
    if (s) { const a = el('a', 'sr-btn', 'Open the session'); a.href = '/sessions/' + s.id; sess.appendChild(a); }
    const pick = document.createElement('select'); pick.setAttribute('aria-label', 'Which session this campaign runs tonight'); pick.title = 'Change the session this campaign runs tonight';
    const dflt = el('option', '', 'Newest session (default)'); dflt.value = '0'; pick.appendChild(dflt);
    (room.sessions || []).forEach((x) => { const o = el('option', '', (x.num != null ? '#' + x.num + ' · ' : '') + x.title); o.value = x.id; pick.appendChild(o); });
    pick.value = tn.chosen && s ? String(s.id) : '0';
    pick.addEventListener('change', () => change(() => api('POST', '/api/campaign-room/campaigns/' + CID, { session_id: Number(pick.value) }), 'Tonight now follows that session.').catch(() => {}));
    sess.appendChild(pick);
    // prep checklist (the session page's own routes)
    const prepBox = $('sr-tn-prep'); prepBox.replaceChildren();
    if (!tn.prep.length) prepBox.appendChild(el('p', 'sr-sum-help', s ? 'No prep tasks yet.' : 'Start a session to keep a prep list.'));
    tn.prep.forEach((p, i) => {
      const row = el('label', 'sr-tn-prepitem'); const cb = document.createElement('input'); cb.type = 'checkbox'; cb.checked = !!p.done;
      cb.addEventListener('change', async () => {
        try { const d = await api('POST', '/api/sessions/' + s.id + '/prep/toggle', { index: i }); tn.prep = d.prep; drawTonight(); } catch (e) { cb.checked = !cb.checked; say('⚠ ' + e.message); }
      });
      const t = el('span', p.done ? 'sr-tn-done' : '', p.task); row.append(cb, t); prepBox.appendChild(row);
    });
    $('sr-tn-prepadd').hidden = !s;
    // featured entities and open quests: tap = open (pin it first when it is not pinned yet)
    const feat = $('sr-tn-feat'); feat.replaceChildren();
    if (!tn.featured.length) feat.appendChild(el('span', 'sr-sum-help', 'No entities featured by this session.'));
    tn.featured.forEach((f) => feat.appendChild(tnChip((f.pinned_item_id ? '' : '＋ ') + f.title, f.pinned_item_id ? 'Open it in the viewer' : 'Pin it to the room and open it', async () => {
      if (f.pinned_item_id) { open(f.pinned_item_id); return; }
      try { const d = await change(() => api('POST', base() + '/items', { kind: 'entity', ref: String(f.entity_id) }), 'Pinned “' + f.title + '”.'); if (d && d.added) open(d.added); } catch (e) { /* said */ }
    })));
    const qs2 = $('sr-tn-quests'); qs2.replaceChildren();
    if (!tn.open_quests.length) qs2.appendChild(el('span', 'sr-sum-help', 'No open quests are pinned.'));
    tn.open_quests.forEach((q) => qs2.appendChild(tnChip('🎯 ' + q.title, q.status ? 'Status: ' + q.status : 'Open it in the viewer', () => open(q.pinned_item_id))));
    // the play log: the last five lines, and a way to open the whole note
    const lines = $('sr-tn-lines'); lines.replaceChildren();
    (tn.log.lines || []).slice(-5).forEach((l) => lines.appendChild(el('li', '', l)));
    const ol = $('sr-tn-openlog'); ol.hidden = !tn.log.item_id; ol.onclick = () => { if (tn.log.item_id) open(tn.log.item_id); };
    $('sr-tn-log').disabled = !s;
    if (!$('sr-tn-log').value) { const dr = store.get(logDraftKey()); if (dr) $('sr-tn-log').value = dr; }
  }
  $('sr-tn-toggle').addEventListener('click', () => { store.set(tnKey(), tnIsOpen() ? '0' : '1'); drawTonight(); });
  $('sr-tn-prepadd').addEventListener('submit', async (e) => {
    e.preventDefault();
    const input = $('sr-tn-prepin'), task = input.value.trim();
    if (!task || !tn || !tn.session) return;
    try { const d = await api('POST', '/api/sessions/' + tn.session.id + '/prep/add', { task }); tn.prep = d.prep; input.value = ''; drawTonight(); } catch (x) { say('⚠ ' + x.message); }
  });
  // "What just happened?": Enter sends one line; an unsent line stays in the box (and in this browser) until it has been saved
  let logBusy = false;
  $('sr-tn-log').addEventListener('input', (e) => { const v = e.target.value; if (v) store.set(logDraftKey(), v); else store.remove(logDraftKey()); $('sr-tn-logmsg').textContent = ''; });
  $('sr-tn-logform').addEventListener('submit', async (e) => {
    e.preventDefault();
    const input = $('sr-tn-log'), text = input.value.trim();
    if (!text || logBusy) return;
    logBusy = true;
    const now = new Date(), at = String(now.getHours()).padStart(2, '0') + ':' + String(now.getMinutes()).padStart(2, '0');
    try {
      const d = await api('POST', base() + '/log', { text, at });
      input.value = ''; store.remove(logDraftKey()); $('sr-tn-logmsg').textContent = '';
      take(d);
    } catch (x) { $('sr-tn-logmsg').textContent = 'Not sent — kept here, press Enter to retry. (' + x.message + ')'; }
    finally { logBusy = false; }
  });

  // ---- ✨ Campaign summary: a server-side job (the page only starts it and follows it; closing the page does not stop it) ------------------------

  let sumRun = null, sumTimer = null, sumFails = 0, sumFor = null, sumLang = 'English', sumBusy = false;
  const sumBox = () => $('sr-sum');
  const sumUrl = () => base() + '/summary';
  const dismissKey = () => 'nd_sr_sum_dismissed:' + CID;
  function sumDismissed() { try { return JSON.parse(store.get(dismissKey()) || 'null'); } catch (e) { return null; } }
  function stopSumPolling() { clearTimeout(sumTimer); sumTimer = null; }
  function scheduleSum() {
    stopSumPolling();
    if (!sumRun || sumRun.status !== 'running') return;
    sumTimer = setTimeout(refreshSummary, CS.pollDelay(sumFails));
  }
  async function refreshSummary() {
    stopSumPolling();
    const was = sumRun && sumRun.status;
    try {
      const d = await api('GET', sumUrl());
      sumFails = 0; sumLang = d.language || sumLang; sumRun = d.run || null;
      if (was === 'running' && sumRun && sumRun.status === 'done') { try { take(await api('GET', base())); } catch (e) { /* the pin shows on the next load */ } }
      // finished while this tab was in the background: say so in the tab's title and, when alerts are on in this browser, with a notification
      const news = CS.announce(was, sumRun);
      if (news && document.hidden) {
        titleNote = news.pageTitle; setTitle();
        try { if (window.ndNotify && window.ndNotify.enabled()) window.ndNotify.notify(news); } catch (e) { /* the title is enough */ }
      }
    } catch (e) { sumFails++; if (sumRun) say('Reconnecting to the summary…'); }
    drawSummary(); scheduleSum();
  }
  function loadSummary() { sumFor = CID; sumRun = null; sumFails = 0; drawSummary(); refreshSummary(); }
  function drawSummary() {
    const box = sumBox(); if (!box) return;
    box.replaceChildren();
    const show = CS.shouldShow(sumRun, Math.floor(Date.now() / 1000), sumDismissed());
    box.hidden = !show; if (!show) return;
    const d = CS.describe(sumRun);
    box.dataset.status = d.status;
    const head = el('div', 'sr-sum-head');
    head.append(el('strong', '', '✨ ' + d.title));
    const x = el('button', 'sr-btn sr-sum-x', '✕'); x.type = 'button'; x.title = d.running ? 'Hide this box (the summary keeps being written)' : 'Hide this box'; x.setAttribute('aria-label', x.title);
    x.addEventListener('click', () => { if (sumRun) store.set(dismissKey(), JSON.stringify(sumRun.id)); box.hidden = true; });
    head.appendChild(x);
    box.appendChild(head);
    const bar = document.createElement('progress'); bar.className = 'sr-sum-bar'; bar.max = 100; bar.value = d.percent;
    bar.setAttribute('aria-label', 'Campaign summary progress'); bar.setAttribute('aria-valuetext', d.percent + ' percent'); box.appendChild(bar);
    const line = el('div', 'sr-sum-line', d.line); line.setAttribute('role', 'status'); box.appendChild(line);
    const facts = [d.progress, d.reused, d.meta].filter(Boolean).join(' · ');
    if (facts) box.appendChild(el('div', 'sr-sum-meta', facts));
    if (d.warning) box.appendChild(el('div', 'sr-sum-warn', '⚠ ' + d.warning + ' (they are not in the pinned text; see the note’s last lines)'));
    const row = el('div', 'sr-sum-actions');
    const btn = (text, title, fn, cls) => { const b = el('button', 'sr-btn' + (cls ? ' ' + cls : ''), text); b.type = 'button'; b.title = title; b.addEventListener('click', fn); row.appendChild(b); return b; };
    if (d.link) { const a = el('a', 'sr-btn sr-sum-open', d.link.text + ' ↗'); a.href = d.link.href; a.title = 'Opens the GM-only note “Campaign Summary” like any other entity'; row.appendChild(a); }
    if (d.canCancel) btn('Cancel', 'Stop writing the summary (what is done is kept)', cancelSummary);
    if (d.canContinue) btn('Continue', 'Carry on from the saved parts', () => startSummary({ continue: true }), 'sr-sum-go');
    if (d.canRestart) btn(d.status === 'done' ? 'Run again…' : 'New summary…', 'Choose the options and write it again', summaryDialog);
    box.appendChild(row);
    if (d.skipped.length) {
      const det = document.createElement('details'); det.className = 'sr-sum-skipped';
      det.appendChild(el('summary', '', d.skipped.length + ' pinned thing(s) were not read'));
      const ul = el('ul'); d.skipped.forEach((t) => ul.appendChild(el('li', '', t))); det.appendChild(ul); box.appendChild(det);
    }
  }
  async function startSummary(body) {
    if (sumBusy) return; sumBusy = true;
    try {
      const d = await api('POST', sumUrl(), body);
      sumRun = d.run; sumFails = 0; say(''); drawSummary(); scheduleSum();
      if (sumBox()) sumBox().scrollIntoView({ block: 'nearest' });
    } catch (e) { say('⚠ ' + e.message); }
    finally { sumBusy = false; }
  }
  async function cancelSummary() {
    try { const d = await api('POST', sumUrl() + '/cancel', {}); sumRun = d.run; } catch (e) { say('⚠ ' + e.message); }
    drawSummary(); stopSumPolling();
  }
  function summaryDialog() {
    if (sumRun && sumRun.status === 'running') { say('A summary is already being written for this campaign: see the box above.'); drawSummary(); return; }
    const back = el('div', 'sr-modal'); const f = el('form'); f.setAttribute('role', 'dialog'); f.setAttribute('aria-label', 'Campaign summary');
    f.appendChild(el('strong', '', '✨ Campaign summary'));   // the kinds below write other notes from the same reading
    f.appendChild(el('p', 'sr-sum-help', 'The AI reads everything pinned in this campaign, in parts, and writes one GM-only note you can open like any other (“Campaign Summary — ' + (room.campaign ? room.campaign.name : '') + '”). It keeps working if you leave this page.'));
    const lab = (text, input) => { const l = el('label', '', text); l.appendChild(input); f.appendChild(l); return input; };
    const kind = document.createElement('select');
    [['overview', 'Overview: the whole campaign'], ['threads', 'Open threads: quests, hooks, questions'], ['npcs', 'NPC cheat sheet: a table of people'], ['secrets', 'Secrets: who knows what']].forEach(([v, t]) => { const o = el('option', '', t); o.value = v; kind.appendChild(o); });
    lab('What to write (the notes the AI reads are shared, so a second kind is quick)', kind);
    const detail = document.createElement('select');
    [['short', 'Short: the essentials'], ['standard', 'Standard'], ['detailed', 'Detailed: every named thing']].forEach(([v, t]) => { const o = el('option', '', t); o.value = v; if (v === 'standard') o.selected = true; detail.appendChild(o); });
    lab('Detail level', detail);
    const focus = document.createElement('textarea'); focus.rows = 3; focus.maxLength = 1500; focus.placeholder = 'e.g. the war with the Red Hand, or: what the players do not know yet (optional)';
    lab('Focus or instructions (optional)', focus);
    const media = document.createElement('input'); media.type = 'checkbox'; media.checked = true;
    const ml = el('label', 'sr-check'); ml.append(media, document.createTextNode(' Include cached picture descriptions and clip transcripts')); f.appendChild(ml);
    const estBox = el('div', 'sr-sum-est'); estBox.setAttribute('role', 'status'); f.appendChild(estBox);
    // the text lines refresh with every estimate; the list of big pins is kept between them (a ticked pin leaves the server's "biggest" list,
    // so it must stay here, ticked, or it could never be unticked)
    const estText = el('div', '', 'Estimating…'), estChanged = el('div', 'sr-sum-meta', ''), estHead = el('div', 'sr-sum-meta', ''), estList = el('div', 'sr-sum-pins');
    estHead.hidden = true; estChanged.hidden = true;
    estBox.append(estText, estChanged, estHead, estList);
    let estTimer = null, estSeq = 0;
    const leftOut = new Set();
    const known = new Map();   // item_id -> { title, tokens } of every big pin seen in an estimate
    const paintPins = () => {
      const rows = [...known.entries()].map(([id, b]) => ({ id, title: b.title, tokens: b.tokens }));
      rows.sort((a, b) => (b.tokens - a.tokens) || String(a.title).localeCompare(String(b.title)));
      const shown = rows.filter((r, i) => i < 8 || leftOut.has(r.id));
      estHead.hidden = !shown.length;
      estHead.textContent = 'Biggest pins (tick the ones to leave out of this summary):';
      estList.replaceChildren(...shown.map((b) => {
        const cb = document.createElement('input'); cb.type = 'checkbox'; cb.checked = leftOut.has(b.id);
        cb.addEventListener('change', () => { if (cb.checked) leftOut.add(b.id); else leftOut.delete(b.id); askEstimate(); });
        const l = el('label', 'sr-check'); l.append(cb, document.createTextNode(' ' + b.title + ' (' + b.tokens + ' tokens)'));
        return l;
      }));
    };
    const askEstimate = () => {
      clearTimeout(estTimer);
      estTimer = setTimeout(async () => {
        const my = ++estSeq;
        estText.textContent = 'Estimating…';
        try {
          const e = await api('GET', sumUrl() + '/estimate?' + CS.estimateQuery({ detail: detail.value, focus: focus.value, media: media.checked, exclude: [...leftOut] }));
          if (my !== estSeq) return;
          estText.textContent = CS.estimateText(e);
          const ch = CS.changedText(e); estChanged.textContent = ch || ''; estChanged.hidden = !ch;
          if (Array.isArray(e.biggest)) e.biggest.forEach((b) => { if (b && b.item_id != null) known.set(b.item_id, { title: b.title, tokens: b.tokens }); });
          paintPins();
        } catch (err) { if (my === estSeq) estText.textContent = 'No estimate: ' + err.message; }
      }, 300);
    };
    detail.addEventListener('change', askEstimate); media.addEventListener('change', askEstimate); askEstimate();
    if (window.ndNotify && window.ndNotify.supported) {
      const alertBtn = el('button', 'sr-btn', ''); alertBtn.type = 'button';
      const paint = () => { const st = window.ndNotify.state(); alertBtn.textContent = st === 'on' ? '🔔 Alert me when it is ready: on' : st === 'denied' ? '🔕 Alerts are blocked in this browser' : '🔔 Alert me when it is ready (this browser)'; alertBtn.disabled = st === 'denied'; };
      paint(); alertBtn.addEventListener('click', async () => { try { await window.ndNotify.toggle(); } catch (e) { /* said by the state */ } paint(); });
      f.appendChild(alertBtn);
      f.appendChild(el('div', 'sr-sum-help', 'Only while this page stays open in a background tab: there is no push server, so a closed browser cannot be alerted.'));
    }
    f.appendChild(el('div', 'sr-sum-help', 'Language: ' + sumLang + ' (the app’s language setting).' + (sumRun && sumRun.status === 'done' ? ' Running it again refreshes the same note; the old text is kept in the note’s History.' : '')));
    const row = el('div', 'sr-row');
    const cancel = el('button', 'sr-btn', 'Cancel'); cancel.type = 'button';
    const ok = el('button', 'sr-btn', 'Write the summary'); ok.type = 'submit'; ok.style.borderColor = 'var(--neon)';
    row.append(cancel, ok); f.appendChild(row); back.appendChild(f); document.body.appendChild(back);
    const shut = () => { back.remove(); document.removeEventListener('keydown', onKey, true); };
    const onKey = (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); shut(); } };
    document.addEventListener('keydown', onKey, true);
    cancel.addEventListener('click', shut);
    back.addEventListener('mousedown', (e) => { if (e.target === back) shut(); });
    f.addEventListener('submit', (e) => {
      e.preventDefault();
      const body = CS.requestBody({ detail: detail.value, focus: focus.value, media: media.checked, exclude: [...leftOut], kind: kind.value }, 0);   // the server uses the window Studio reports
      shut(); startSummary(body);
    });
    kind.focus();
  }
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { titleNote = ''; if (room) setTitle(); } if (!document.hidden && sumFor === CID) refreshSummary(); });
  window.addEventListener('online', () => { if (sumFor === CID) refreshSummary(); });
  window.addEventListener('pageshow', () => { if (sumFor === CID) refreshSummary(); });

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
      const d = await api('GET', '/api/campaign-room/search?q=' + encodeURIComponent(text) + (searchKind ? '&kind=' + encodeURIComponent(searchKind) : ''));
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
    if (e.altKey && /^[1-9]$/.test(e.key) && room) { const it = drawnOrder(visibleItems())[Number(e.key) - 1]; if (it) { e.preventDefault(); open(it.id); } return; }
    if (e.key === 'f' && !typing && !e.ctrlKey && !e.metaKey && !e.altKey && !document.querySelector('.sr-modal') && $('sr-filter') && !$('sr-filterbar').hidden) { e.preventDefault(); $('sr-filter').focus(); $('sr-filter').select(); return; }
    if ((e.key === '/' && !typing) || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k')) { e.preventDefault(); q.focus(); q.select(); return; }
    if (e.key === 'Escape' && !typing && !e.defaultPrevented && !document.querySelector('.sr-modal')) { toggleDock(false); }
  });

  fetchRoom().catch((e) => say('⚠ ' + e.message));
})(typeof window !== 'undefined' ? window : globalThis);
