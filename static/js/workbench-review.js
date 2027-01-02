"use strict";
// Drafts & Changes: the review list. Grouped cards that fit a phone, an edit form, "merge instead" for duplicates, diffs for updates, a sticky bar to apply or
// discard the ticked ones with a result per draft, and an Undo that asks before it forces. Logic lives in workbench-drafts.js (wbDrafts); this file is the DOM.
(function (root) {
  const D = root.wbDrafts;
  const keptNew = new Set();   // drafts the GM said to keep as new even though a duplicate was found
  const openIds = new Set();   // cards that are open
  const ticked = new Set();
  let lastResult = '';
  const held = new Map();      // drafts "Apply all" held back as likely duplicates: id -> what the server found
  const skipped = new Set();   // held drafts the GM chose to leave for now
  const rendered = new Map();  // text -> the page's own rendering of it
  let kinds = [];
  // a sentence with a number in it, in the page's language
  const say = (s, n) => (root.ndI18n ? root.ndI18n.t(s) : s).split('{n}').join(String(n));

  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const btn = (label, fn, cls) => { const b = el('button', 'new-chat-btn wb-dr-btn' + (cls ? ' ' + cls : ''), label); b.type = 'button'; b.onclick = fn; return b; };
  const post = async (url, body) => {
    const r = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(body || {}) });
    let d = {};
    try { d = await r.json(); } catch (_) { /* not JSON */ }
    return { status: r.status, ok: r.ok, data: d };
  };

  function diffBox(change) {
    const box = el('div', 'wb-dr-diff');
    const p = change.payload || {}, was = change.before || {};
    let any = false;
    Object.keys(p).forEach((k) => {
      if (k === 'replace_lists') return;
      const now = typeof p[k] === 'string' ? p[k] : JSON.stringify(p[k]);
      const old = was[k] == null ? '' : (typeof was[k] === 'string' ? was[k] : JSON.stringify(was[k]));
      if (old === now) return;
      any = true;
      box.appendChild(el('div', 'wb-dr-field', k));
      const lines = D.foldDiff(D.diffLines(old, now), 2);
      lines.forEach((l) => {
        const row = el('div', 'wb-dr-line wb-dr-' + l.t, l.t === 'gap' ? '… ' + l.count + ' unchanged line' + (l.count > 1 ? 's' : '') + ' …' : (l.t === 'add' ? '+ ' : l.t === 'del' ? '− ' : '  ') + l.text);
        box.appendChild(row);
      });
    });
    if (!any) box.appendChild(el('div', 'wb-dr-line', 'Nothing differs from what the page has now.'));
    return box;
  }

  function summaryBox(change) {
    const p = change.payload || {};
    const box = el('div', 'wb-dr-sum');
    // a note is read whole before it is added, in the GM's own words
    const note = change.kind === 'entity_note';
    const text = (note ? p.text : p.summary || p.content || p.body || p.description) || '';
    const cap = note ? 20000 : 280;
    if (text) { const line = el('div', note ? 'wb-dr-note' : '', String(text).slice(0, cap) + (String(text).length > cap ? '…' : '')); if (note) line.setAttribute('data-i18n-skip', ''); box.appendChild(line); }
    const bits = [p.kind, p.subtype, Array.isArray(p.tags) ? p.tags.map((t) => '#' + t).join(' ') : p.tags].filter(Boolean);
    if (bits.length) box.appendChild(el('div', 'wb-dr-meta', bits.join(' · ')));
    return box;
  }

  // text shown as the entity page would show it (the server renders it; plain text until it answers)
  function markdown(pid, text) {
    const box = el('div', 'wb-dr-md rendered-md', text);
    const show = (html) => { box.innerHTML = html; box.querySelectorAll('a').forEach((a) => { a.target = '_blank'; a.rel = 'noopener'; }); };
    if (rendered.has(text)) show(rendered.get(text));
    else post('/api/ai/projects/' + pid + '/render-md', { text }).then((r) => { if (r.ok) { rendered.set(text, r.data.html); show(r.data.html); } });
    return box;
  }

  // an open draft of an entry, in full: description, what is hidden, GM note, template fields
  function viewBox(pid, change) {
    const p = change.payload || {};
    const box = el('div', 'wb-dr-view');
    const part = (label, node) => { const s = el('div', 'wb-dr-part'); s.appendChild(el('div', 'wb-dr-field', label)); s.appendChild(node); box.appendChild(s); return s; };
    const own = (text) => { const d = el('div', 'wb-dr-text', text); d.setAttribute('data-i18n-skip', ''); return d; };
    const tags = Array.isArray(p.tags) ? p.tags.map((t) => '#' + t).join(' ') : p.tags;
    const line = [p.kind, p.subtype, tags, p.folder].filter(Boolean).join(' · ');
    if (line) { const m = own(line); m.className = 'wb-dr-meta'; box.appendChild(m); }
    if (p.aliases && p.aliases.length) part('Other names', own([].concat(p.aliases).join(', ')));
    if (p.summary) part('Summary', own(p.summary));
    const body = D.splitHidden(p.body);
    if (body.open) part('Description', markdown(pid, body.open));
    if (body.gm.length) part('Secrets (GM only)', markdown(pid, body.gm.join('\n\n'))).classList.add('wb-dr-secret');
    if (body.limited.length) part('Only some readers', markdown(pid, body.limited.join('\n\n'))).classList.add('wb-dr-secret');
    if (p.gm_note) part('GM note', own(p.gm_note)).classList.add('wb-dr-secret');
    const fields = Object.assign({}, p.fields || {}, p.custom_fields || {});
    if (Object.keys(fields).length) {
      const dl = el('dl', 'wb-dr-fields'); dl.setAttribute('data-i18n-skip', '');
      Object.keys(fields).forEach((k) => { dl.appendChild(el('dt', '', k)); dl.appendChild(el('dd', '', [].concat(fields[k]).join(', '))); });
      part('Template fields', dl);
    }
    return box;
  }

  async function saveLinks(pid, change, payload, reload) {
    const r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/edit', { payload });
    lastResult = r.ok ? 'Saved #' + change.id + '.' : 'Could not save #' + change.id + ': ' + (r.data.detail || r.status);
    reload();
  }

  // "Choose entry": a search over the world (by name or other name) and the other waiting drafts
  function chooser(pid, change, index, host, reload) {
    host.replaceChildren();
    const search = el('input', 'wb-input'); search.type = 'search'; search.placeholder = 'Search all entities…'; search.setAttribute('aria-label', 'Choose entry');
    search.value = (change.links[index] || {}).to || '';
    const list = el('div', 'wb-dr-choices');
    host.append(search, list);
    let seq = 0, timer = null;
    const option = (label, to) => { const b = btn(label, () => saveLinks(pid, change, D.pointLink(change.payload, index, to), reload), 'wb-dr-choice'); b.setAttribute('data-i18n-skip', ''); list.appendChild(b); };
    const fill = async () => {
      const mine = ++seq, q = search.value.trim();
      const r = await fetch('/api/ai/projects/' + pid + '/tag-entities?q=' + encodeURIComponent(q), { credentials: 'same-origin' });
      const d = await r.json().catch(() => ({}));
      if (mine !== seq) return;
      list.replaceChildren();
      (d.entities || []).slice(0, 8).forEach((e) => option(e.name + ' · ' + e.kind, { id: e.id, name: e.name }));
      (window.__wbChanges || []).filter((c) => c.id !== change.id && c.status === 'draft' && c.kind === 'entity' && c.action === 'create' && String((c.payload || {}).name || '').toLowerCase().includes(q.toLowerCase()))
        .slice(0, 8).forEach((c) => option('✎ ' + c.payload.name + ' #' + c.id, { change: c.id, name: c.payload.name }));
      if (!list.childNodes.length) list.appendChild(el('div', 'wb-dr-meta', 'No entity found'));
    };
    search.oninput = () => { clearTimeout(timer); timer = setTimeout(fill, 150); };
    fill();
    search.focus();
  }

  // "Make a draft": a new draft under the name the connection asks for, so both can be applied together
  function maker(pid, change, link, host, reload) {
    host.replaceChildren();
    const sel = el('select', 'wb-input wb-dr-select'); sel.setAttribute('aria-label', 'Kind of the new entity');
    kinds.forEach((k) => { const o = el('option', '', k); o.value = k; sel.appendChild(o); });
    const go = btn('Create', async () => {
      go.disabled = true;
      const r = await post('/api/ai/projects/' + pid + '/changes', { kind: 'entity', action: 'create', title: link.to, operation_id: 'link-' + change.id + '-' + Date.now().toString(36), payload: { name: link.to, kind: sel.value } });
      lastResult = r.ok ? say('Draft made.') + ' ' + link.to : say('Could not make the draft.') + ' ' + (r.data.detail || r.status);
      reload();
    }, 'wb-dr-main');
    host.append(sel, go);
  }

  // the connections of a waiting draft, each marked with where it goes
  function linksBox(pid, change, m, reload) {
    const box = el('div', 'wb-dr-links');
    box.appendChild(el('div', 'wb-dr-field', 'Connections'));
    m.links.forEach((l, i) => {
      const row = el('div', 'wb-dr-link');
      row.dataset.state = l.state;
      const name = el('span', 'wb-dr-linkname', l.to + (l.type ? ' (' + l.type + ')' : '') + (l.name && l.name !== l.to ? ' → ' + l.name : ''));
      name.setAttribute('data-i18n-skip', '');
      const state = D.linkState(l.state);
      row.append(name, el('span', 'wb-dr-badge wb-dr-' + state.tone, state.text));
      const host = el('div', 'wb-dr-linkhost');
      if (change.status === 'draft') {
        row.appendChild(btn('Choose entry', () => chooser(pid, change, i, host, reload), 'wb-dr-choose'));
        if (l.state === 'missing') row.appendChild(btn('Make a draft', () => maker(pid, change, l, host, reload), 'wb-dr-make'));
      }
      box.append(row, host);
    });
    return box;
  }

  // on an applied change: the connections still waiting for another draft
  function waitingBox(m) {
    const box = el('div', 'wb-dr-waiting');
    m.waiting.forEach((w) => {
      const row = el('div', 'wb-dr-link');
      row.appendChild(el('span', 'wb-dr-meta', w.gone ? 'Connection not made, its draft was discarded:' : 'Made when this draft is applied:'));
      const name = el('span', 'wb-dr-linkname', w.to + (w.type ? ' (' + w.type + ')' : '') + ' #' + w.change);
      name.setAttribute('data-i18n-skip', '');
      row.appendChild(name);
      box.appendChild(row);
    });
    return box;
  }

  function form(pid, change, reload) {
    const fields = D.fieldsFor(change.kind, D.templateOf(change.payload), change.action);
    const wrap = el('div', 'wb-dr-form');
    const inputs = {};
    fields.forEach((f) => {
      const row = el('label', 'wb-dr-row');
      row.appendChild(el('span', 'wb-dr-label', f.label));
      let inp;
      if (f.type === 'area') { inp = el('textarea', 'wb-input'); inp.rows = f.rows || 4; inp.value = D.formValue(change.payload, f); }
      else if (f.type === 'kind' && kinds.length) {
        inp = el('select', 'wb-input');
        const now = D.formValue(change.payload, f);
        (now && !kinds.includes(now) ? [now].concat(kinds) : [''].concat(kinds)).forEach((k) => { const o = el('option', '', k || '—'); o.value = k; inp.appendChild(o); });
        inp.value = now;
      }
      else if (f.type === 'tri') {
        inp = el('select', 'wb-input');
        f.options.forEach(([v, t]) => { const o = el('option', '', t); o.value = v; inp.appendChild(o); });
        inp.value = D.formValue(change.payload, f);
      }
      else if (f.type === 'bool') { inp = el('input'); inp.type = 'checkbox'; inp.checked = D.formValue(change.payload, f) === true; row.classList.add('wb-dr-check'); }
      else { inp = el('input', 'wb-input'); inp.type = 'text'; inp.value = D.formValue(change.payload, f); if (f.type === 'list') inp.placeholder = 'separate with commas'; }
      inp.dataset.field = f.key;
      inputs[f.key] = inp;
      row.appendChild(inp);
      wrap.appendChild(row);
      // (WB-21) ✨ alternatives for the name and the summary of an entity
      if (root.wbSuggest && change.kind === 'entity' && (f.key === 'name' || f.key === 'summary')) {
        const sg = root.wbSuggest.attach(pid, f.key, inp, () => ({ name: inputs.name && inputs.name.value, summary: inputs.summary && inputs.summary.value, body: inputs.body && inputs.body.value }), () => (inputs.kind && inputs.kind.value) || (change.payload && change.payload.kind) || '');
        row.insertBefore(sg.button, inp);
        wrap.appendChild(sg.row);
      }
    });
    const read = () => {
      const values = {};
      fields.forEach((f) => { values[f.key] = f.type === 'bool' ? inputs[f.key].checked : inputs[f.key].value; });
      return D.payloadFromForm(values, fields, change.payload);
    };
    const bar = el('div', 'wb-dr-actions');
    const save = async () => {
      const r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/edit', { payload: read() });
      if (!r.ok) { lastResult = 'Could not save #' + change.id + ': ' + (r.data.detail || r.status); }
      else lastResult = 'Saved #' + change.id + '.';
      return r.ok;
    };
    bar.appendChild(btn('Save', async () => { await save(); reload(); }));
    bar.appendChild(btn('Save and apply', async () => { if (await save()) await applyIds(pid, [change.id], seenDupe(change)); reload(); }, 'wb-dr-main'));
    bar.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); openIds.delete(change.id); reload(); }));
    // Apply and Discard stay within reach on a phone: the bar belongs to the card, not to the end of the form
    bar.classList.add('wb-dr-sticky');
    return { fields: wrap, bar };
  }

  // one card's own Apply creates a duplicate only when the card already says it is one
  const seenDupe = (change) => (keptNew.has(change.id) || D.cardModel(change).dupes.some((d) => d.sure) ? [change.id] : []);

  async function applyIds(pid, ids, anyway) {
    if (!ids.length) return;
    const r = await post('/api/ai/projects/' + pid + '/changes/apply-many', { ids, allow_duplicate: anyway || [] });
    if (!r.ok) { lastResult = 'Could not apply: ' + (r.data.detail || r.status); return; }
    lastResult = D.resultText(r.data.results);
    (r.data.results || []).forEach((x) => {
      if (x.ok) { ticked.delete(x.id); held.delete(x.id); }
      if (x.held) { held.set(x.id, x); skipped.delete(x.id); }
    });
  }

  function mergeBox(pid, change, m, reload) {
    const box = el('div', 'wb-dr-dupes');
    const back = held.get(change.id);
    if (back && !skipped.has(change.id)) box.appendChild(el('div', 'wb-dr-held', 'Held back by Apply all: it looks like a duplicate.'));
    if (skipped.has(change.id)) box.appendChild(el('div', 'wb-dr-meta', 'Skipped: it stays a draft.'));
    m.dupes.forEach((d) => box.appendChild(el('div', 'wb-dr-dupe' + (d.sure ? ' wb-dr-sure' : ''), d.text + (d.id ? ' (#' + d.id + ')' : ''))));
    if (m.canMerge) {
      const row = el('div', 'wb-dr-actions');
      const target = m.mergeTarget;
      const sel = el('select', 'wb-input wb-dr-select');
      [['fill', 'Fill empty fields only'], ['append', 'Add my text after the old'], ['replace', 'Replace the fields']].forEach(([v, t]) => { const o = el('option', '', t); o.value = v; sel.appendChild(o); });
      row.appendChild(sel);
      row.appendChild(btn('Merge into #' + target + ' instead', async () => {
        const strategy = sel.value;
        if (strategy === 'replace' && !confirm('Replace the text of #' + target + ' with this draft’s? The old text stays in its history.')) return;
        const r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/retarget', { target_id: target, strategy, confirm_replace: strategy === 'replace' });
        lastResult = r.ok ? 'Draft #' + change.id + ' now merges into #' + target + '. Review what changes, then apply.' : 'Could not merge: ' + (r.data.detail || r.status);
        openIds.add(change.id);
        reload();
      }));
      if (back) {
        row.appendChild(btn('Create anyway', async () => { held.delete(change.id); await applyIds(pid, [change.id], [change.id]); reload(); }, 'wb-dr-anyway'));
        row.appendChild(btn('Skip', () => { skipped.add(change.id); ticked.delete(change.id); reload(true); }, 'wb-dr-skip'));
      } else row.appendChild(btn('Keep as new', () => { keptNew.add(change.id); reload(); }));
      box.appendChild(row);
    }
    return box;
  }

  // what Apply will not take (or did not), and the text a merge left out, which the GM can put below the entry's own
  function leftBox(pid, change, m, reload) {
    const box = el('div', 'wb-dr-left');
    box.appendChild(el('div', 'wb-dr-field', change.status === 'applied' ? 'Not applied' : 'Will not be applied'));
    const ul = el('ul');
    ul.setAttribute('data-i18n-skip', '');
    m.notApplied.forEach((text) => ul.appendChild(el('li', 'wb-dr-warn', text)));
    box.appendChild(ul);
    if (m.canAddBelow) {
      const row = el('div', 'wb-dr-actions');
      row.appendChild(btn('Add below', async () => {
        const r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/retarget', { add_below: true });
        lastResult = r.ok ? 'The new text will be added below the old one.' : 'Could not add it: ' + (r.data.detail || r.status);
        openIds.add(change.id);
        reload();
      }, 'wb-dr-addbelow'));
      box.appendChild(row);
    }
    return box;
  }

  // (WB-26) what the world says about this draft: new names, unresolved relations, quoted conflicts, and the button that asks the model (it also runs by itself after making drafts, for a model known to be large)
  const checking = new Set();
  function loreBox(pid, change, m, reload) {
    const L = m.lore;
    if (!m.canCheck && !L.names.length && !L.relations.length && !L.hiding) return null;
    const box = el('div', 'wb-lore');
    if (L.names.length) box.appendChild(el('div', 'wb-lore-line', 'Names not in your world: ' + L.names.join(', ') + '. Fine if they are new; check the spelling if they are not.'));
    if (L.relations.length) box.appendChild(el('div', 'wb-lore-line', 'Relations to something that does not exist (yet): ' + L.relations.join(', ') + '.'));
    if (L.hiding) box.appendChild(el('div', 'wb-lore-line', 'A GM-only block is opened but never closed, so everything after it would be hidden from players.'));
    L.conflicts.forEach((x) => {
      const c = el('div', 'wb-lore-conflict');
      c.appendChild(el('div', 'wb-lore-claim', x.claim));
      c.appendChild(el('blockquote', 'wb-lore-quote', '“' + x.quote + '”'));
      c.appendChild(el('div', 'wb-lore-src', 'from ' + (x.title || 'a source') + (x.label ? ' [' + x.label + ']' : '')));
      box.appendChild(c);
    });
    if (L.note) box.appendChild(el('div', 'wb-lore-line', L.note));
    else if (L.checked && !L.conflicts.length) box.appendChild(el('div', 'wb-lore-line', 'Read against the project’s sources: nothing in the draft contradicts them.' + (L.dropped ? ' (' + L.dropped + ' doubtful claim' + (L.dropped > 1 ? 's' : '') + ' without a real quote left out.)' : '')));
    if (m.canCheck) {
      const row = el('div', 'wb-dr-actions');
      const busy = checking.has(change.id);
      const b = btn(busy ? 'Checking…' : (L.checked || L.note ? 'Check again' : 'Check against the world'), async () => {
        checking.add(change.id); reload(true);
        const r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/check');
        checking.delete(change.id);
        lastResult = r.ok ? (r.data.conflicts && r.data.conflicts.length ? 'The check found ' + r.data.conflicts.length + ' conflict' + (r.data.conflicts.length > 1 ? 's' : '') + ' in “' + m.title + '”.' : (r.data.note || 'The check found no conflicts in “' + m.title + '”.')) : 'Could not check: ' + (r.data.detail || r.status);
        reload();
      });
      if (busy) b.disabled = true;
      row.appendChild(b);
      box.appendChild(row);
    }
    return box;
  }

  function card(pid, change, reload) {
    const m = D.cardModel(change);
    const wrap = el('div', 'wb-dr-card');
    wrap.dataset.id = String(change.id);
    wrap.dataset.status = change.status;
    const open = openIds.has(change.id);
    const draftForm = open && m.canEdit ? form(pid, change, reload) : null;
    if (open) wrap.classList.add('wb-dr-open');
    const head = el('div', 'wb-dr-head');
    if (m.canApply && change.status === 'draft') {
      const cb = el('input', 'wb-dr-tick'); cb.type = 'checkbox'; cb.checked = ticked.has(change.id); cb.setAttribute('aria-label', 'Select ' + m.title);
      cb.onchange = () => { cb.checked ? ticked.add(change.id) : ticked.delete(change.id); reload(true); };
      head.appendChild(cb);
    }
    const title = el('button', 'wb-dr-title');
    title.type = 'button';
    title.setAttribute('aria-expanded', openIds.has(change.id) ? 'true' : 'false');
    title.appendChild(el('span', 'wb-dr-name', m.title));
    title.appendChild(el('span', 'wb-dr-kind', m.label + (m.ref && change.action === 'update' ? ' #' + m.ref : '')));
    title.onclick = () => { openIds.has(change.id) ? openIds.delete(change.id) : openIds.add(change.id); reload(true); };
    head.appendChild(title);
    wrap.appendChild(head);
    const badges = el('div', 'wb-dr-badges');
    m.badges.filter((b) => !(keptNew.has(change.id) && b.key === 'dupes')).forEach((b) => badges.appendChild(el('span', 'wb-dr-badge wb-dr-' + b.tone, b.text)));
    if (badges.childNodes.length) wrap.appendChild(badges);
    if (m.error) wrap.appendChild(el('div', 'wb-dr-error', m.error));
    if (m.dupes.length && change.status === 'draft' && !keptNew.has(change.id)) wrap.appendChild(mergeBox(pid, change, m, reload));
    m.warnings.forEach((w) => wrap.appendChild(el('div', 'wb-dr-warn', w)));
    if (m.notApplied.length && change.status !== 'undone') wrap.appendChild(leftBox(pid, change, m, reload));
    // the connections list says which names do not exist, so the lore line about them is not said twice
    if (change.status === 'draft') { const lb = loreBox(pid, change, m.links.length ? Object.assign({}, m, { lore: Object.assign({}, m.lore, { relations: [] }) }) : m, reload); if (lb) wrap.appendChild(lb); }
    if (open) {
      if (change.action === 'update') wrap.appendChild(diffBox(change)); else wrap.appendChild(change.kind === 'entity' ? viewBox(pid, change) : summaryBox(change));
    } else if (change.status === 'draft') wrap.appendChild(summaryBox(change));
    if (m.links.length) wrap.appendChild(linksBox(pid, change, m, reload));
    if (m.waiting.length) wrap.appendChild(waitingBox(m));
    if (draftForm) wrap.appendChild(draftForm.fields);
    const acts = el('div', 'wb-dr-actions');
    if (change.status === 'draft' && !openIds.has(change.id)) {
      acts.appendChild(btn('Apply', async () => { await applyIds(pid, [change.id], seenDupe(change)); reload(); }, 'wb-dr-main'));
      acts.appendChild(btn('Edit', () => { openIds.add(change.id); reload(true); }));
      acts.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); reload(); }));
    } else if (change.status === 'error') {
      acts.appendChild(btn('Try again', async () => { await applyIds(pid, [change.id], seenDupe(change)); reload(); }));
      acts.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); reload(); }));
    } else if (m.canUndo) {
      const link = typeof wbPageLink === 'function' ? wbPageLink(change) : '';
      if (link) { const a = el('a', 'new-chat-btn wb-dr-btn', 'Open'); a.href = link; a.target = '_blank'; a.rel = 'noopener'; acts.appendChild(a); }
      acts.appendChild(btn('Undo', async () => { await undo(pid, change, reload); }));
    }
    if (acts.childNodes.length) wrap.appendChild(acts);
    if (draftForm) wrap.appendChild(draftForm.bar);
    return wrap;
  }

  async function undoSet(pid, set, n, reload) {
    if (!confirm(say('Undo all {n} changes of this set? Entries edited since stay.', n))) return;
    const r = await post('/api/ai/projects/' + pid + '/changes/undo-set', { set });
    lastResult = r.ok ? D.undoSetText(r.data) : 'Could not undo: ' + (r.data.detail || r.status);
    reload();
  }

  async function undo(pid, change, reload) {
    let r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/undo');
    if (r.status === 409) {
      const why = (r.data.reasons || []).concat(r.data.fields ? ['these fields were changed since: ' + Object.keys(r.data.fields).join(', ')] : []);
      const text = (r.data.detail || 'Something changed after this was applied.') + (why.length && !r.data.detail ? '\n' + why.join('\n') : '');
      const again = change.kind === 'entity' && change.action === 'update' ? '\n\nUndo anyway and put the old text back?' : change.kind === 'entity_note' ? '\n\nDelete the note anyway?' : '';
      if (again && confirm(text + again)) r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/undo', { force: true });
      else { lastResult = 'Not undone: ' + text.replace(/\n/g, ' '); reload(); return; }
    }
    lastResult = r.ok ? 'Undone.' : 'Could not undo: ' + (r.data.detail || r.status);
    reload();
  }

  async function load(pid, box, valid) {
    const r = await fetch('/api/ai/projects/' + pid + '/changes', { credentials: 'same-origin' });
    const d = await r.json();
    if (valid && !valid()) return false;
    window.__wbChanges = d.changes || [];
    if (root.wbSetProjectAttention) root.wbSetProjectAttention(pid, 'drafts', window.__wbChanges.filter((c) => ['draft', 'error'].includes(c.status)).length);
    kinds = d.kinds || kinds;
    paint(pid, box, window.__wbChanges, valid);
    return true;
  }

  function paint(pid, box, changes, valid) {
    const reload = (local) => (local ? paint(pid, box, changes, valid) : load(pid, box, valid));
    const g = D.groupChanges(changes);
    box.replaceChildren();
    box.classList.add('wb-dr');
    const live = el('div', 'wb-dr-result', lastResult);
    live.setAttribute('role', 'status');
    live.setAttribute('aria-live', 'polite');
    const waitingIds = [].concat(...g.waiting.map((x) => x.items.map((c) => c.id)));
    [...ticked].forEach((id) => { if (!waitingIds.includes(id)) ticked.delete(id); });
    if (g.waitingCount) {
      const bar = el('div', 'wb-dr-bar');
      const all = el('input'); all.type = 'checkbox'; all.checked = ticked.size === waitingIds.length; all.setAttribute('aria-label', 'Select all drafts');
      all.onchange = () => { ticked.clear(); if (all.checked) waitingIds.forEach((id) => ticked.add(id)); reload(true); };
      bar.appendChild(all);
      bar.appendChild(el('span', 'wb-dr-count', g.waitingCount + (g.waitingCount > 1 ? ' drafts waiting' : ' draft waiting')));
      const n = ticked.size;
      bar.appendChild(btn(n ? 'Apply ticked (' + n + ')' : 'Apply all', async () => {
        const ids = (n ? [...ticked] : waitingIds.filter((id) => !skipped.has(id))).slice().sort((a, b) => a - b);
        if (!ids.length) return;
        if (!n && !confirm('Apply all ' + ids.length + ' drafts to the world? Each one can be undone afterwards.')) return;
        await applyIds(pid, ids, ids.filter((id) => keptNew.has(id)));
        reload();
      }, 'wb-dr-main'));
      bar.appendChild(btn(n ? 'Discard ticked (' + n + ')' : 'Discard all', async () => {
        const ids = n ? [...ticked] : waitingIds;
        if (!confirm('Discard ' + ids.length + ' draft' + (ids.length > 1 ? 's' : '') + '? Nothing is changed in the world.')) return;
        for (const id of ids) { await post('/api/ai/projects/' + pid + '/changes/' + id + '/discard'); ticked.delete(id); }
        lastResult = ids.length + ' discarded.';
        reload();
      }));
      box.appendChild(bar);
    }
    box.appendChild(live);
    const section = (label, items, open) => {
      if (!items.length) return;
      const s = el('section', 'wb-dr-group');
      s.appendChild(el('h3', 'wb-dr-h', label + ' (' + items.length + ')'));
      items.forEach((c) => s.appendChild(card(pid, c, reload)));
      box.appendChild(s);
    };
    if (g.errors.length) section('Could not apply', g.errors);
    g.waiting.forEach((grp) => section(grp.label[0].toUpperCase() + grp.label.slice(1), grp.items));
    // the changes one Apply all made together can be undone together
    if (g.applied.length) {
      const s = el('section', 'wb-dr-group');
      s.appendChild(el('h3', 'wb-dr-h', 'Applied (' + Math.min(g.applied.length, 30) + ')'));
      let shown = 0;
      D.setsOf(g.applied).forEach((grp) => {
        if (shown >= 30) return;
        if (grp.set) {
          const head = el('div', 'wb-dr-set');
          head.dataset.set = String(grp.set);
          head.appendChild(el('span', 'wb-dr-count', say('Applied together ({n})', grp.items.length)));
          head.appendChild(btn('Undo this set', () => undoSet(pid, grp.set, grp.items.length, reload), 'wb-dr-undoset'));
          s.appendChild(head);
        }
        grp.items.slice(0, 30 - shown).forEach((c) => s.appendChild(card(pid, c, reload)));
        shown += grp.items.length;
      });
      box.appendChild(s);
    }
    if (!changes.some((c) => ['draft', 'applied', 'error'].includes(c.status))) box.appendChild(el('div', 'wb-dr-empty', 'No staged world changes.'));
  }

  root.wbReview = { render: load };
})(typeof window !== 'undefined' ? window : globalThis);
