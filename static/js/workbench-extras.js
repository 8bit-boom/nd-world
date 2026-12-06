"use strict";
// World Workbench conveniences that sit on top of the panels: filters and bulk actions for the sources, "run again" for finished jobs, comparing two reports,
// saved prompts, a quick switcher (Alt+K; Ctrl+K is the site's own palette) with tab shortcuts (Alt+1..9), and a browser notification when something finishes while the tab is in the background.
// Loaded after workbench-panels.js / workbench-chat.js / workbench.js, whose functions it wraps.
(function () {
  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const store = { get(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }, set(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* ok */ } } };
  const project = () => (typeof _wbProject !== 'undefined' && _wbProject) || null;
  const fmt = (n) => n >= 10000 ? Math.round(n / 1000) + 'k' : n >= 1000 ? (n / 1000).toFixed(1) + 'k' : String(n);

  // ── notifications when a long job finishes in a background tab ──
  function wbAskNotify() { try { if ('Notification' in window && Notification.permission === 'default') Notification.requestPermission(); } catch (e) { /* ok */ } }
  window.wbNotify = function (body) {
    try { if (document.hidden && 'Notification' in window && Notification.permission === 'granted') new Notification('World Workbench', { body: String(body).slice(0, 160) }); } catch (e) { /* ok */ }
  };
  if (typeof wbToast === 'function') { const t = wbToast; window.wbToast = wbToast = function (msg, bad) { window.wbNotify(msg); return t(msg, bad); }; }
  ['_runProjectJob', 'runProjectPlaybook'].forEach((n) => { const f = window[n]; if (typeof f === 'function') window[n] = function () { wbAskNotify(); return f.apply(this, arguments); }; });

  // ── sources: filter, size hints, bulk actions ──
  const F = { q: '', kind: '', only: false };
  function decorateSources() {
    const list = $('project-source-list'); if (!list || typeof _projectSourcesCache === 'undefined' || !_projectSourcesCache) return;
    const sources = _projectSourcesCache.sources || [];
    const wraps = Array.from(list.children);
    let bar = $('wb-src-bar');
    if (!bar) {
      bar = el('div', 'wb-src-bar'); bar.id = 'wb-src-bar';
      const q = el('input', 'wb-input'); q.type = 'search'; q.placeholder = 'Filter sources…'; q.id = 'wb-src-q'; q.setAttribute('aria-label', 'Filter sources');
      const kind = el('select', 'wb-input'); kind.id = 'wb-src-kind'; kind.setAttribute('aria-label', 'Filter by kind');
      const only = el('label', 'wb-src-only'); const cb = el('input'); cb.type = 'checkbox'; cb.id = 'wb-src-only'; only.append(cb, document.createTextNode(' included only'));
      const info = el('span', 'wb-src-info'); info.id = 'wb-src-info';
      const acts = el('div', 'wb-src-acts'); acts.id = 'wb-src-acts';
      bar.append(q, kind, only, info, acts);
      list.parentNode.insertBefore(bar, list);
      q.addEventListener('input', () => { F.q = q.value.trim().toLowerCase(); decorateSources(); });
      kind.addEventListener('change', () => { F.kind = kind.value; decorateSources(); });
      cb.addEventListener('change', () => { F.only = cb.checked; decorateSources(); });
    }
    const kindSel = $('wb-src-kind'), kinds = Array.from(new Set(sources.map((s) => s.kind))).sort();
    if (Array.from(kindSel.options).map((o) => o.value).join() !== [''].concat(kinds).join()) {
      kindSel.replaceChildren(); [''].concat(kinds).forEach((k) => { const o = el('option', '', k || 'All kinds'); o.value = k; kindSel.appendChild(o); }); kindSel.value = F.kind;
    }
    const shown = [];
    sources.forEach((s, i) => {
      const w = wraps[i]; if (!w) return;
      const hay = (s.title + ' ' + s.kind + ' ' + (s.ref || '')).toLowerCase();
      const ok = (!F.q || hay.includes(F.q)) && (!F.kind || s.kind === F.kind) && (!F.only || s.included);
      w.style.display = ok ? '' : 'none';
      if (ok) shown.push(s);
      const chars = (s.full_text || '').length;
      const span = w.querySelector('span');
      if (span && s.kind !== 'world' && chars && !span.dataset.sized) { span.dataset.sized = '1'; span.textContent += ' · ' + fmt(chars); }
    });
    const incl = sources.filter((s) => s.included && s.kind !== 'world');
    $('wb-src-info').textContent = shown.length + ' of ' + sources.length + ' shown · ' + incl.length + ' files/pages included (' + fmt(incl.reduce((n, s) => n + (s.full_text || '').length, 0)) + ' characters)';
    const acts = $('wb-src-acts'); acts.replaceChildren();
    const real = shown.filter((s) => s.kind !== 'world');
    const bulk = (label, title, patchFor, confirmText) => {
      const b = el('button', 'new-chat-btn', label); b.type = 'button'; b.title = title; b.style.cssText = 'margin:0;padding:.15rem .45rem;font-size:.74rem';
      b.disabled = !real.length;
      b.onclick = async () => {
        if (confirmText && !confirm(confirmText(real.length))) return;
        const pid = _projectSourcesCache.id;
        for (const s of real) {
          const p = patchFor(s); if (!p) continue;
          if (p === 'delete') await fetch('/api/ai/projects/' + pid + '/sources/' + s.id + '/delete', { method: 'POST', credentials: 'same-origin' });
          else await fetch('/api/ai/projects/' + pid + '/sources/' + s.id, { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(p) });
        }
        await loadProjectSources(pid);
      };
      acts.appendChild(b);
    };
    bulk('Include shown', 'Switch on every shown source', () => ({ included: true }));
    bulk('Exclude shown', 'Switch off every shown source (they stay listed)', () => ({ included: false }));
    bulk('Pin shown', 'Pin every shown source for every answer', () => ({ pinned: true }));
    bulk('Unpin shown', 'Unpin every shown source', () => ({ pinned: false }));
    bulk('Remove shown…', 'Remove every shown source from the project', () => 'delete', (n) => 'Remove ' + n + ' source' + (n === 1 ? '' : 's') + ' from this project? (The pages themselves are not touched.)');
  }
  if (typeof renderProjectSources === 'function') { const o = renderProjectSources; window.renderProjectSources = renderProjectSources = function () { o.apply(this, arguments); decorateSources(); }; }

  // ── jobs: run again, at any Think level ──
  function rerunBar(job) {
    const res = job.result || {};
    const bar = el('div', 'wb-rerun'); bar.style.cssText = 'display:flex;gap:.4rem;align-items:center;margin-top:.4rem;flex-wrap:wrap';
    const lv = el('select', 'wb-input'); lv.style.width = 'auto'; lv.setAttribute('aria-label', 'Think level for the new run');
    (typeof _wbLevels !== 'undefined' ? _wbLevels : ['off', 'low', 'medium', 'high']).forEach((l) => { const o = el('option', '', 'Think: ' + l); o.value = l; lv.appendChild(o); });
    lv.value = (typeof wbThink === 'function' && wbThink()) || 'off';
    const go = el('button', 'new-chat-btn', '↻ Run again'); go.type = 'button'; go.style.margin = '0';
    const say = el('span', 'wb-src-info');
    go.onclick = async () => {
      const pid = project() && project().id; if (!pid) return;
      go.disabled = true;
      const body = { think: lv.value, preserve_thinking: typeof wbPreserve === 'function' && wbPreserve() && lv.value !== 'off' };
      try {
        if (job.playbook === 'agent') { if (!res.goal) { say.textContent = 'The goal was not kept.'; return; } wbAskNotify(); _runProjectJob('/agent', Object.assign({ goal: res.goal }, body), 'Agent', say); }
        else if (job.playbook === 'deep_audit') { wbAskNotify(); _runProjectJob('/audit/deep', body, 'Deep audit', say); }
        else {
          wbAskNotify();
          const r = await fetch('/api/ai/projects/' + pid + '/playbooks/' + encodeURIComponent(job.playbook) + '/run', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(Object.assign({ goal: res.goal || '' }, body)) });
          say.textContent = r.ok ? 'Started.' : 'Could not start it.'; loadProjectJobs(pid);
        }
      } finally { setTimeout(() => { go.disabled = false; }, 1500); }
    };
    bar.append(go, lv, say);
    return bar;
  }
  if (typeof _jobDetails === 'function') { const o = _jobDetails; window._jobDetails = _jobDetails = function (job) { const d = o.apply(this, arguments); if (!['pending', 'generating', 'running'].includes(job.status)) d.appendChild(rerunBar(job)); return d; }; }

  // ── reports: tick two to compare them side by side ──
  const lines = (t) => String(t || '').split('\n').map((l) => l.trim()).filter(Boolean);
  function compareModal(a, b) {
    const back = el('div', 'wb-dialog-back'), dlg = el('div', 'wb-dialog'); dlg.style.maxWidth = '1100px'; dlg.style.width = '96vw';
    dlg.appendChild(el('h3', '', 'Compare reports'));
    const set = (t) => new Set(lines(t).map((l) => l.toLowerCase()));
    const sa = set(a.body), sb = set(b.body);
    const col = (r, other) => {
      const c = el('div', 'wb-cmp-col'); c.appendChild(el('strong', '', r.title + (r.created_at ? ' — ' + new Date(r.created_at * 1000).toLocaleString() : '')));
      lines(r.body).forEach((l) => { const d = el('div', other.has(l.toLowerCase()) ? '' : 'wb-cmp-new', l); c.appendChild(d); });
      return c;
    };
    const grid = el('div', 'wb-cmp'); grid.append(col(a, sb), col(b, sa)); dlg.appendChild(grid);
    dlg.appendChild(el('div', 'wb-src-info', 'Highlighted lines appear in only one of the two.'));
    const x = el('button', 'new-chat-btn', 'Close'); x.type = 'button'; x.onclick = () => back.remove(); dlg.appendChild(x);
    back.appendChild(dlg); back.addEventListener('mousedown', (e) => { if (e.target === back) back.remove(); });
    document.addEventListener('keydown', function esc(e) { if (e.key === 'Escape') { back.remove(); document.removeEventListener('keydown', esc); } });
    document.body.appendChild(back);
  }
  async function decorateReports(pid) {
    const box = $('project-report-list'); if (!box) return;
    let list = []; try { list = (await (await fetch('/api/ai/projects/' + pid + '/artifacts', { credentials: 'same-origin' })).json()).artifacts || []; } catch (e) { return; }
    const dets = Array.from(box.querySelectorAll(':scope > details')); if (dets.length < 2) return;
    const picked = new Set();
    let btn = $('wb-cmp-btn');
    if (!btn) { btn = el('button', 'new-chat-btn', 'Compare the 2 ticked'); btn.id = 'wb-cmp-btn'; btn.type = 'button'; btn.style.cssText = 'margin:.3rem 0;display:none'; box.parentNode.insertBefore(btn, box); }
    btn.style.display = 'none';
    btn.onclick = () => { const [x, y] = Array.from(picked).map((i) => list[i]); if (x && y) compareModal(x, y); };
    dets.forEach((d, i) => {
      const s = d.querySelector('summary'); if (!s || !list[i]) return;
      const cb = el('input'); cb.type = 'checkbox'; cb.title = 'Tick two reports to compare them'; cb.style.marginRight = '.4rem';
      cb.addEventListener('click', (e) => e.stopPropagation());
      cb.addEventListener('change', () => { if (cb.checked) picked.add(i); else picked.delete(i); btn.style.display = picked.size === 2 ? '' : 'none'; if (picked.size > 2) { cb.checked = false; picked.delete(i); } });
      s.prepend(cb);
    });
  }
  if (typeof loadProjectReports === 'function') { const o = loadProjectReports; window.loadProjectReports = loadProjectReports = async function (pid) { await o.apply(this, arguments); if (pid) decorateReports(pid); }; }

  // ── saved prompts: this project's (kept with it) and this browser's ──
  const GKEY = 'wb_prompts_global';
  const globalPrompts = () => { try { return JSON.parse(store.get(GKEY) || '[]'); } catch (e) { return []; } };
  const projectPrompts = () => { const p = project(); return (p && p.instructions && Array.isArray(p.instructions.prompts)) ? p.instructions.prompts : []; };
  async function saveProjectPrompts(list) {
    const p = project(); if (!p) return false;
    const ins = Object.assign({}, p.instructions || {}, { prompts: list.slice(0, 40) });
    const r = await fetch('/api/ai/projects/' + p.id, { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify({ name: p.name, notes: p.notes || '', instructions: ins }) });
    if (r.ok) p.instructions = ins;
    return r.ok;
  }
  function promptMenu(anchor, onPick, currentText) {
    document.querySelectorAll('.wb-pmenu').forEach((m) => m.remove());
    const m = el('div', 'wb-pmenu'); m.setAttribute('role', 'menu');
    const rows = [].concat(projectPrompts().map((p, i) => ({ p, scope: 'project', i })), globalPrompts().map((p, i) => ({ p, scope: 'global', i })));
    if (!rows.length) m.appendChild(el('div', 'wb-src-info', 'No saved prompts yet. Type one, then “Save this prompt”.'));
    rows.forEach(({ p, scope, i }) => {
      const r = el('div', 'wb-prow');
      const b = el('button', 'wb-pick', (scope === 'project' ? '⭐ ' : '🖥 ') + p.title); b.type = 'button'; b.title = p.text; b.onclick = () => { m.remove(); onPick(p.text); };
      const d = el('button', 'wb-pdel', '✕'); d.type = 'button'; d.title = 'Delete this saved prompt';
      d.onclick = async (e) => { e.stopPropagation(); if (scope === 'project') { const l = projectPrompts().slice(); l.splice(i, 1); await saveProjectPrompts(l); } else { const l = globalPrompts(); l.splice(i, 1); store.set(GKEY, JSON.stringify(l)); } m.remove(); };
      r.append(b, d); m.appendChild(r);
    });
    if (currentText && currentText.trim()) {
      const s = el('button', 'wb-psave', '＋ Save this prompt…'); s.type = 'button';
      s.onclick = async () => {
        const title = (prompt('Name for this prompt?', currentText.trim().slice(0, 40)) || '').trim(); if (!title) return;
        const forProject = confirm('Keep it with this project?\n\nOK = this project (any device)\nCancel = this browser only (every project)');
        const item = { title: title.slice(0, 60), text: currentText.trim().slice(0, 2000) };
        if (forProject) await saveProjectPrompts(projectPrompts().concat([item])); else store.set(GKEY, JSON.stringify(globalPrompts().concat([item]).slice(0, 40)));
        m.remove(); if (typeof wbToast === 'function') wbToast('Saved “' + item.title + '”.');
      };
      m.appendChild(s);
    }
    const r = anchor.getBoundingClientRect(); m.style.left = Math.max(8, Math.min(r.left, innerWidth - 300)) + 'px'; m.style.top = Math.max(8, r.top - 8) + 'px'; m.style.transform = 'translateY(-100%)';
    document.body.appendChild(m);
    setTimeout(() => document.addEventListener('click', function off(e) { if (!m.contains(e.target)) { m.remove(); document.removeEventListener('click', off); } }), 0);
  }
  function addPromptButtons() {
    const send = $('wb-chat-send'), input = $('wb-chat-input');
    if (send && input && !$('wb-chat-prompts')) {
      const b = el('button', 'new-chat-btn', '⭐'); b.id = 'wb-chat-prompts'; b.type = 'button'; b.title = 'Saved prompts'; b.style.margin = '0';
      b.onclick = (e) => { e.stopPropagation(); promptMenu(b, (t) => { input.value = t; input.focus(); }, input.value); };
      send.parentNode.insertBefore(b, send);
    }
    const goal = $('project-agent-goal');
    if (goal && !$('wb-goal-prompts')) {
      const b = el('button', 'new-chat-btn', '⭐ Saved goals'); b.id = 'wb-goal-prompts'; b.type = 'button'; b.style.cssText = 'margin:.3rem 0 0';
      b.onclick = (e) => { e.stopPropagation(); promptMenu(b, (t) => { goal.value = t; goal.focus(); }, goal.value); };
      goal.parentNode.insertBefore(b, goal.nextSibling);
    }
  }
  addPromptButtons();
  const chatInput = $('wb-chat-input');
  if (chatInput) chatInput.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); const s = $('wb-chat-send'); if (s) s.click(); } });

  // ── Alt+K: switch project or tab; Alt+1..9: the tabs ──
  function panelButtons() { return Array.from(document.querySelectorAll('#project-workbench-tabs [data-wb-panel]')); }
  function quickSwitch() {
    if ($('wb-quick')) { $('wb-quick').remove(); return; }
    const back = el('div', 'wb-dialog-back'); back.id = 'wb-quick'; const dlg = el('div', 'wb-dialog');
    const input = el('input', 'wb-input'); input.placeholder = 'Go to a tab or a project…'; input.setAttribute('aria-label', 'Go to');
    const list = el('div', 'wb-quick-list'); dlg.append(input, list); back.appendChild(dlg); document.body.appendChild(back);
    const items = [];
    panelButtons().forEach((b) => items.push({ label: '➜ ' + b.textContent.trim(), run: () => b.click() }));
    (typeof _wbProjects !== 'undefined' ? _wbProjects : []).forEach((p) => items.push({ label: '📁 ' + p.name, run: () => wbSelect(p.id) }));
    let sel = 0, shown = [];
    const draw = () => {
      const q = input.value.trim().toLowerCase(); shown = items.filter((i) => !q || i.label.toLowerCase().includes(q)).slice(0, 12); sel = Math.min(sel, Math.max(0, shown.length - 1));
      list.replaceChildren(); shown.forEach((i, k) => { const r = el('div', 'wb-quick-row' + (k === sel ? ' on' : ''), i.label); r.onclick = () => { back.remove(); i.run(); }; list.appendChild(r); });
    };
    input.addEventListener('input', () => { sel = 0; draw(); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') { back.remove(); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); sel = Math.min(sel + 1, shown.length - 1); draw(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); sel = Math.max(sel - 1, 0); draw(); }
      else if (e.key === 'Enter' && shown[sel]) { e.preventDefault(); back.remove(); shown[sel].run(); }
    });
    back.addEventListener('mousedown', (e) => { if (e.target === back) back.remove(); });
    draw(); input.focus();
  }
  document.addEventListener('keydown', (e) => {
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === 'k' && $('wb-work')) { e.preventDefault(); quickSwitch(); return; }
    if (e.altKey && !e.ctrlKey && !e.metaKey && /^[1-9]$/.test(e.key) && $('wb-work') && $('wb-work').style.display !== 'none') { const b = panelButtons()[Number(e.key) - 1]; if (b) { e.preventDefault(); b.click(); } }
  });
})();
