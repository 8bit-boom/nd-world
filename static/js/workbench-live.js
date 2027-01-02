// Starting a project's automation at session time (Audit tab, Schedule). The server decides: turned on for the project, a GM's request, a confirmed
// session of this world, once per session. This page asks when the GM opens the project; no other page does.
(function (root) {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const t = (s, v) => {
    let out = root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s;
    Object.keys(v || {}).forEach((k) => { out = out.split('{' + k + '}').join(v[k]); });
    return out;
  };
  const current = (pid) => !root.wbProjectId || root.wbProjectId() === pid;
  const url = (pid) => '/api/ai/projects/' + pid + '/live-start';
  async function read(pid) {
    try {
      const r = await fetch(url(pid), { credentials: 'same-origin' });
      return r.ok ? await r.json() : null;
    } catch (e) { return null; }
  }
  async function send(pid, planId) {
    const r = await fetch(url(pid), { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(planId ? { plan_id: planId } : {}) });
    const d = await r.json().catch(() => ({}));
    const title = d.session ? d.session.title : '';
    if (r.ok && root.wbToast) root.wbToast(t(d.mode === 'audit' ? 'Audit started for {title}.' : 'Sources refreshed for {title}.', { title }));
    return { ok: r.ok, d };
  }
  const when = (s) => s.title + ' — ' + new Date(s.starts_at * 1000).toLocaleString();
  function show(d) {
    const box = $('wb-live');
    if (!box) return;
    box.hidden = !d.enabled;
    const now = $('wb-live-now');
    now.textContent = d.active ? t(d.started ? 'On now and already started: {title}' : 'On now: {title}', { title: d.active.title }) : t('No session is on now.');
    const select = $('wb-live-session');
    select.replaceChildren();
    (d.sessions || []).forEach((s) => { const o = document.createElement('option'); o.value = s.plan_id; o.textContent = when(s); o.setAttribute('data-i18n-skip', ''); select.appendChild(o); });
    if (d.active) select.value = d.active.plan_id;
    select.hidden = $('wb-live-start').hidden = !(d.sessions || []).length;
  }
  async function paint(pid) {
    const d = pid && await read(pid);
    if (d && current(pid)) show(d);
  }
  async function check(pid) {
    const d = await read(pid);
    if (!d || !current(pid)) return;
    if (d.enabled && d.active && !d.started) { await send(pid); await paint(pid); } else show(d);
  }
  document.addEventListener('click', async (e) => {
    const btn = e.target && e.target.closest && e.target.closest('#wb-live-start');
    if (!btn) return;
    const pid = root.wbProjectId ? root.wbProjectId() : 0;
    const plan = Number($('wb-live-session').value);
    if (!pid || !plan) return;
    btn.disabled = true;
    const r = await send(pid, plan);
    btn.disabled = false;
    if (!r.ok) $('wb-live-now').textContent = t(r.d.detail || 'Could not start');
    else await paint(pid);
  });
  root.wbLive = { check, paint };
}(typeof window !== 'undefined' ? window : this));
