"use strict";
// Filtering the Media tab of an entity page (templates/entities/_media.html) - for every viewer, not only the ones who may edit. Each item carries
// data-em-type (image|audio|video), data-em-folder ("Maps/Handouts"; "/" nests) and data-em-tags ("a|b"); this script only shows and hides them,
// so it works on whatever the server rendered and again after the tab patches itself (the "nd-media-change" event).
(function (root) {
  const NONE = '__none__';

  // Does an item pass the filter? item {type, name, folder, tags[], hidden}; f {q, type, folder, tags[], vis}
  function matches(item, f) {
    if (f.type && item.type !== f.type) return false;
    if (f.vis === 'players' && item.hidden) return false;
    if (f.vis === 'gm' && !item.hidden) return false;
    if (f.folder === NONE) { if (item.folder) return false; }
    else if (f.folder && !(item.folder === f.folder || item.folder.indexOf(f.folder + '/') === 0)) return false;
    const have = item.tags.map((t) => t.toLowerCase());
    if ((f.tags || []).some((t) => have.indexOf(t.toLowerCase()) < 0)) return false;
    const hay = (item.name + ' ' + item.folder + ' ' + item.tags.join(' ')).toLowerCase();
    return String(f.q || '').toLowerCase().split(/\s+/).filter(Boolean).every((w) => hay.indexOf(w) >= 0);
  }

  // The folders (every level of a nested one) and the tags with how many items carry each: tags most used first.
  function facets(items) {
    const folders = new Set(), tags = new Map(), names = new Map();
    items.forEach((it) => {
      if (it.folder) { const parts = it.folder.split('/'); for (let i = 1; i <= parts.length; i++) folders.add(parts.slice(0, i).join('/')); }
      it.tags.forEach((t) => { const k = t.toLowerCase(); tags.set(k, (tags.get(k) || 0) + 1); if (!names.has(k)) names.set(k, t); });
    });
    return {
      folders: Array.from(folders).sort((a, b) => a.localeCompare(b)),
      tags: Array.from(tags.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([k, n]) => ({ tag: names.get(k), count: n })),
      unfiled: items.filter((it) => !it.folder).length,
    };
  }

  const core = { matches, facets, NONE };
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  root.entityMediaFilter = core;
  if (typeof document === 'undefined') return;

  const section = document.getElementById('entity-media');
  const bar = document.getElementById('em-filter');
  if (!section || !bar) return;
  const $ = (id) => document.getElementById(id);
  const state = { q: '', type: '', folder: '', tags: [], vis: '' };

  const readItems = () => Array.from(section.querySelectorAll('.em-item[data-em-key]')).map((node) => ({
    node,
    type: node.getAttribute('data-em-type') || '',
    name: ((node.querySelector('.em-caption') || {}).textContent || '').trim(),
    folder: node.getAttribute('data-em-folder') || '',
    tags: (node.getAttribute('data-em-tags') || '').split('|').filter(Boolean),
    hidden: node.hasAttribute('data-em-hidden'),
  }));

  function drawFacets(items) {
    const f = facets(items);
    const sel = $('em-folder'), keep = state.folder;
    sel.replaceChildren();
    const opt = (v, t) => { const o = document.createElement('option'); o.value = v; o.textContent = t; sel.appendChild(o); };
    opt('', 'All folders');
    if (f.folders.length) opt(NONE, 'Not in a folder (' + f.unfiled + ')');
    f.folders.forEach((p) => opt(p, '  '.repeat(p.split('/').length - 1) + '📁 ' + p.split('/').pop()));
    sel.hidden = !f.folders.length;
    sel.value = f.folders.indexOf(keep) >= 0 || keep === NONE ? keep : '';
    state.folder = sel.value;
    const bag = $('em-tagbar');
    bag.replaceChildren();
    state.tags = state.tags.filter((t) => f.tags.some((x) => x.tag.toLowerCase() === t.toLowerCase()));
    f.tags.forEach(({ tag, count }) => {
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'em-tag'; b.textContent = '#' + tag + ' ' + count;
      b.setAttribute('aria-pressed', String(state.tags.some((t) => t.toLowerCase() === tag.toLowerCase())));
      b.addEventListener('click', () => toggleTag(tag));
      bag.appendChild(b);
    });
  }

  function apply() {
    const items = readItems();
    let shown = 0;
    items.forEach((it) => {
      const ok = matches(it, state);
      if (ok) { shown++; it.node.removeAttribute('data-em-filtered-out'); } else it.node.setAttribute('data-em-filtered-out', '1');
    });
    const active = !!(state.q || state.type || state.folder || state.tags.length || state.vis);
    $('em-shown').textContent = active ? shown + ' of ' + items.length + ' shown' : items.length + ' item' + (items.length === 1 ? '' : 's');
    $('em-clear').hidden = !active;
    bar.querySelectorAll('[data-em-type-btn]').forEach((b) => b.setAttribute('aria-pressed', String(b.getAttribute('data-em-type-btn') === state.type)));
    bar.querySelectorAll('#em-tagbar .em-tag').forEach((b) => {
      const tag = b.textContent.replace(/^#/, '').replace(/ \d+$/, '');
      b.setAttribute('aria-pressed', String(state.tags.some((t) => t.toLowerCase() === tag.toLowerCase())));
    });
    section.dispatchEvent(new CustomEvent('nd-media-filtered', { bubbles: true, detail: { shown, total: items.length } }));
  }

  function toggleTag(tag) {
    const at = state.tags.findIndex((t) => t.toLowerCase() === tag.toLowerCase());
    if (at >= 0) state.tags.splice(at, 1); else state.tags.push(tag);
    apply();
  }

  function rebuild() { drawFacets(readItems()); apply(); }

  $('em-q').addEventListener('input', (e) => { state.q = e.target.value; apply(); });
  $('em-folder').addEventListener('change', (e) => { state.folder = e.target.value; apply(); });
  const vis = $('em-vis');
  if (vis) vis.addEventListener('change', (e) => { state.vis = e.target.value; apply(); });
  bar.querySelectorAll('[data-em-type-btn]').forEach((b) => b.addEventListener('click', () => { state.type = b.getAttribute('data-em-type-btn'); apply(); }));
  $('em-clear').addEventListener('click', () => {
    state.q = ''; state.type = ''; state.folder = ''; state.tags = []; state.vis = '';
    $('em-q').value = ''; $('em-folder').value = ''; if (vis) vis.value = '';
    apply();
  });
  // a tag chip on an item filters by it
  section.addEventListener('click', (e) => {
    const chip = e.target.closest('.em-item .em-tag[data-em-tag]');
    if (chip) toggleTag(chip.getAttribute('data-em-tag'));
  });
  section.addEventListener('nd-media-change', rebuild);
  rebuild();
})(typeof window !== 'undefined' ? window : globalThis);
