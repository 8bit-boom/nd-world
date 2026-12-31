"use strict";
// Drafts & Changes: the review list. Grouped cards that fit a phone, an edit form, "merge instead" for duplicates, diffs for updates, a sticky bar to apply or
// discard the ticked ones with a result per draft, and an Undo that asks before it forces. Logic lives in workbench-drafts.js (wbDrafts); this file is the DOM.
(function (root) {
  const D = root.wbDrafts;
  const keptNew = new Set();   // drafts the GM said to keep as new even though a duplicate was found
  const openIds = new Set();   // cards that are open
  const ticked = new Set();
  let lastResult = '';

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
    const text = p.summary || p.content || p.body || p.description || '';
    if (text) box.appendChild(el('div', '', String(text).slice(0, 280) + (String(text).length > 280 ? '…' : '')));
    const bits = [p.kind, p.subtype, Array.isArray(p.tags) ? p.tags.map((t) => '#' + t).join(' ') : p.tags].filter(Boolean);
    if (bits.length) box.appendChild(el('div', 'wb-dr-meta', bits.join(' · ')));
    return box;
  }

  function form(pid, change, reload) {
    const fields = D.fieldsFor(change.kind, null, change.action);
    const wrap = el('div', 'wb-dr-form');
    const inputs = {};
    fields.forEach((f) => {
      const row = el('label', 'wb-dr-row');
      row.appendChild(el('span', 'wb-dr-label', f.label));
      let inp;
      if (f.type === 'area') { inp = el('textarea', 'wb-input'); inp.rows = f.rows || 4; inp.value = D.formValue(change.payload, f); }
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
    bar.appendChild(btn('Save and apply', async () => { if (await save()) await applyIds(pid, [change.id]); reload(); }, 'wb-dr-main'));
    bar.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); openIds.delete(change.id); reload(); }));
    wrap.appendChild(bar);
    return wrap;
  }

  async function applyIds(pid, ids) {
    if (!ids.length) return;
    const r = await post('/api/ai/projects/' + pid + '/changes/apply-many', { ids });
    if (!r.ok) { lastResult = 'Could not apply: ' + (r.data.detail || r.status); return; }
    lastResult = D.resultText(r.data.results);
    (r.data.results || []).forEach((x) => { if (x.ok) ticked.delete(x.id); });
  }

  function mergeBox(pid, change, m, reload) {
    const box = el('div', 'wb-dr-dupes');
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
      row.appendChild(btn('Keep as new', () => { keptNew.add(change.id); reload(); }));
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

  // (WB-26) what the world says about this draft: new names, unresolved relations, quoted conflicts, and the button that asks the model (never automatic)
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
    if (change.status === 'draft') { const lb = loreBox(pid, change, m, reload); if (lb) wrap.appendChild(lb); }
    if (openIds.has(change.id)) {
      if (change.action === 'update') wrap.appendChild(diffBox(change)); else wrap.appendChild(summaryBox(change));
      if (m.canEdit) wrap.appendChild(form(pid, change, reload));
    } else if (change.status === 'draft') wrap.appendChild(summaryBox(change));
    const acts = el('div', 'wb-dr-actions');
    if (change.status === 'draft' && !openIds.has(change.id)) {
      acts.appendChild(btn('Apply', async () => { await applyIds(pid, [change.id]); reload(); }, 'wb-dr-main'));
      acts.appendChild(btn('Edit', () => { openIds.add(change.id); reload(true); }));
      acts.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); reload(); }));
    } else if (change.status === 'error') {
      acts.appendChild(btn('Try again', async () => { await applyIds(pid, [change.id]); reload(); }));
      acts.appendChild(btn('Discard', async () => { await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/discard'); reload(); }));
    } else if (m.canUndo) {
      const link = typeof wbPageLink === 'function' ? wbPageLink(change) : '';
      if (link) { const a = el('a', 'new-chat-btn wb-dr-btn', 'Open'); a.href = link; a.target = '_blank'; a.rel = 'noopener'; acts.appendChild(a); }
      acts.appendChild(btn('Undo', async () => { await undo(pid, change, reload); }));
    }
    if (acts.childNodes.length) wrap.appendChild(acts);
    return wrap;
  }

  async function undo(pid, change, reload) {
    let r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/undo');
    if (r.status === 409) {
      const why = (r.data.reasons || []).concat(r.data.fields ? ['these fields were changed since: ' + Object.keys(r.data.fields).join(', ')] : []);
      const text = (r.data.detail || 'Something changed after this was applied.') + (why.length && !r.data.detail ? '\n' + why.join('\n') : '');
      if (change.kind === 'entity' && change.action === 'update' && confirm(text + '\n\nUndo anyway and put the old text back?')) r = await post('/api/ai/projects/' + pid + '/changes/' + change.id + '/undo', { force: true });
      else { lastResult = 'Not undone: ' + text.replace(/\n/g, ' '); reload(); return; }
    }
    lastResult = r.ok ? 'Undone.' : 'Could not undo: ' + (r.data.detail || r.status);
    reload();
  }

  async function load(pid, box) {
    const r = await fetch('/api/ai/projects/' + pid + '/changes', { credentials: 'same-origin' });
    const d = await r.json();
    window.__wbChanges = d.changes || [];
    paint(pid, box, window.__wbChanges);
  }

  function paint(pid, box, changes) {
    const reload = (local) => (local ? paint(pid, box, changes) : load(pid, box));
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
        const ids = (n ? [...ticked] : waitingIds).slice().sort((a, b) => a - b);
        if (!n && !confirm('Apply all ' + ids.length + ' drafts to the world? Each one can be undone afterwards.')) return;
        await applyIds(pid, ids);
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
    section('Applied', g.applied.slice(0, 30));
    if (!changes.some((c) => ['draft', 'applied', 'error'].includes(c.status))) box.appendChild(el('div', 'wb-dr-empty', 'No staged world changes.'));
  }

  root.wbReview = { render: load };
})(typeof window !== 'undefined' ? window : globalThis);
