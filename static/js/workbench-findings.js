// Audit findings (Audit tab): what the audits reported, each with the pages it is about; the GM dismisses or marks them resolved, and nothing in the
// world is changed. GET/POST /api/ai/projects/{id}/findings, POST …/audit/run.
(function (root) {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const t = (s, v) => {
    let out = root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s;
    Object.keys(v || {}).forEach((k) => { out = out.split('{' + k + '}').join(v[k]); });
    return out;
  };
  // only the app's own pages are linked: an address from the data is never followed elsewhere
  function safeHref(url) { return typeof url === 'string' && /^\/(?![\/\\])/.test(url) ? url : ''; }
  function card(pid, f) {
    const box = document.createElement('div');
    box.className = 'wb-find-card wb-find-' + (['high', 'medium'].includes(f.severity) ? f.severity : 'low');
    box.dataset.finding = f.id;
    const head = document.createElement('div');
    head.className = 'wb-find-title';
    head.setAttribute('data-i18n-skip', '');
    head.textContent = t(f.severity) + ' · ' + f.title + (f.source === 'model' ? ' — ' + t('model finding, check it') : '');
    box.appendChild(head);
    const line = (cls, text) => { if (!text) return; const d = document.createElement('div'); d.className = cls; d.setAttribute('data-i18n-skip', ''); d.textContent = text; box.appendChild(d); };
    line('wb-find-detail', f.detail);
    (f.quotes || []).forEach((q) => line('wb-find-quote', '“' + q + '”'));
    line('wb-find-repair', f.suggested_repair ? '→ ' + f.suggested_repair : '');
    const links = document.createElement('div');
    links.className = 'wb-find-links';
    (f.links || []).forEach((l) => {
      const href = safeHref(l.url);
      if (!href) return;
      const a = document.createElement('a');
      a.href = href; a.textContent = l.title || href; a.title = l.source || '';
      a.setAttribute('data-i18n-skip', '');
      links.appendChild(a);
    });
    if (links.childNodes.length) box.appendChild(links);
    const bar = document.createElement('div');
    bar.className = 'wb-find-actions';
    const act = (label, status) => {
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'new-chat-btn'; b.textContent = label;
      b.onclick = async () => {
        b.disabled = true;
        const r = await fetch('/api/ai/projects/' + pid + '/findings/' + f.id, { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ status }) });
        if (!r.ok) { b.disabled = false; return; }
        await load(pid);
      };
      bar.appendChild(b);
    };
    if (f.status === 'open') { act('Resolved', 'resolved'); act('Dismiss', 'dismissed'); } else act('Reopen', 'open');
    box.appendChild(bar);
    return box;
  }
  async function load(pid, valid) {
    const list = $('wb-find-list');
    if (!list || !pid) return true;
    const status = $('wb-find-status').value || 'open';
    let d;
    try {
      const r = await fetch('/api/ai/projects/' + pid + '/findings?status=' + status, { credentials: 'same-origin' });
      d = await r.json();
      if (!r.ok) throw new Error(d.detail || '');
    } catch (e) { list.textContent = t('Could not load the findings'); return false; }
    if ((valid && !valid()) || (root.wbProjectId && root.wbProjectId() !== pid)) return false;
    list.replaceChildren();
    (d.findings || []).forEach((f) => list.appendChild(card(pid, f)));
    if (!(d.findings || []).length) list.textContent = t(status === 'open' ? 'Nothing to review.' : 'Nothing here.');
    if (root.wbSetProjectAttention && d.counts) root.wbSetProjectAttention(pid, 'findings', d.counts.open);
    if (window.ndI18n) window.ndI18n.pass(list);
    return true;
  }
  async function run() {
    const pid = root.wbProjectId ? root.wbProjectId() : 0;
    const msg = $('wb-find-msg'), btn = $('wb-find-run');
    if (!pid || btn.disabled) return;
    btn.disabled = true;
    msg.textContent = t('Checking…');
    try {
      const r = await fetch('/api/ai/projects/' + pid + '/audit/run', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ model: $('wb-find-model').checked }) });
      const d = await r.json().catch(() => ({}));
      if (!r.ok) { msg.textContent = t(d.detail || 'Audit failed'); return; }
      // the rule checks are done when the answer arrives; the model's reading goes on as a job
      for (let i = 0; i < 900; i++) {
        const jobs = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' }).then((x) => x.json()).catch(() => ({}));
        if (root.wbProjectId() !== pid) return;
        const job = (jobs.jobs || []).find((j) => j.id === d.job_id);
        await load(pid);
        if (!job) return;
        const res = job.result || {};
        if (job.status === 'running') { msg.textContent = t('Audit running… {done}/{total}', { done: res.done || 0, total: res.total || '?' }); await new Promise((ok) => setTimeout(ok, 2000)); continue; }
        if (job.status === 'paused') msg.textContent = t('Audit paused. Continue it in Plan & Jobs.');
        else if (job.status === 'completed') msg.textContent = t('Audit done: {n} open finding(s).', { n: res.findings || 0 }) + (res.model_note ? ' — ' + res.model_note : '');
        else msg.textContent = t('Audit stopped.');
        return;
      }
    } finally { btn.disabled = false; }
  }
  document.addEventListener('click', (e) => { if (e.target && e.target.closest && e.target.closest('#wb-find-run')) run(); });
  document.addEventListener('change', (e) => { if (e.target && e.target.id === 'wb-find-status') load(root.wbProjectId()); });
  root.wbFindings = { load, safeHref };
}(typeof window !== 'undefined' ? window : this));
