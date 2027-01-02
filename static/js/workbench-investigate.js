// The deep investigation shell (/workbench/investigate?project=&job=): one agent run at a time, followed step by step. It uses the same routes as the
// Workbench's Agent tab (agent, jobs, cancel, restart, answer, skip), so permissions, the source ledger, recovery after a reload or restart and
// cancelling are the same. Opening the page starts nothing.
(function (root) {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const t = (s, v) => {
    let out = root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s;
    Object.keys(v || {}).forEach((k) => { out = out.split('{' + k + '}').join(v[k]); });
    return out;
  };
  const GOAL_KEY = 'nd-wb-investigate-goal';
  const LIVE = ['pending', 'generating', 'running'];
  const STATUS = { running: 'Running', waiting: 'Waiting for your answer', completed: 'Finished', error: 'Failed', failed: 'Failed', cancelled: 'Cancelled', incomplete: 'Stopped at its step limit', interrupted: 'Interrupted: it can be continued' };
  const SEEN_BY = { gm: 'GM only', players: 'Players can see it', mixed: 'Partly hidden from players', some: 'Some players can see it' };
  let pid = 0, jid = 0, timer = 0, shown = '', askShown = 0, serial = 0;

  const el = (tag, cls, text) => { const n = document.createElement(tag); if (cls) n.className = cls; if (text != null) n.textContent = text; return n; };
  async function api(path, body) {
    const r = await fetch('/api/ai/projects' + path, body === undefined ? { credentials: 'same-origin' }
      : { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const d = await r.json().catch(() => ({}));
    return { ok: r.ok, status: r.status, d };
  }
  function address() {
    const q = new URLSearchParams();
    if (pid) q.set('project', pid);
    if (jid) q.set('job', jid);
    history.replaceState(null, '', location.pathname + (q.toString() ? '?' + q : ''));
    $('wbi-back').href = '/workbench' + (pid ? '?project=' + pid + '#agent' : '');
  }
  const say = (s) => { $('wbi-msg').textContent = s ? t(s) : ''; };
  function safeHref(url) { return typeof url === 'string' && (/^\/(?![\/\\])/.test(url) || /^https?:\/\//i.test(url)) ? url : ''; }

  async function runs() {
    const mine = pid;
    const r = await api('/' + mine + '/jobs');
    if (mine !== pid) return;
    const box = $('wbi-runs');
    box.replaceChildren();
    const list = (r.d.jobs || []).filter((j) => j.playbook === 'agent');
    list.forEach((j) => {
      const b = el('button', 'wbi-run-item' + (j.id === jid ? ' on' : ''));
      b.type = 'button';
      b.dataset.job = j.id;
      b.appendChild(el('span', 'wbi-run-state', t(STATUS[j.status] || j.status)));
      const goal = el('span', 'wbi-run-goal', (j.result && j.result.goal) || '#' + j.id);
      goal.setAttribute('data-i18n-skip', '');
      b.appendChild(goal);
      b.onclick = () => open(j.id);
      box.appendChild(b);
    });
    if (!list.length) box.textContent = t('No investigations yet.');
  }

  function render(d) {
    const job = d.job, res = job.result || {};
    $('wbi-empty').hidden = true;
    $('wbi-run').hidden = false;
    $('wbi-cols').classList.add('has-run');
    $('wbi-status').textContent = t(STATUS[job.status] || job.status) + (res.total ? ' · ' + (res.done || 0) + '/' + res.total : '') + (job.error ? ' — ' + job.error : '');
    $('wbi-status').dataset.state = job.status;
    $('wbi-goal-shown').textContent = res.goal || '';
    const actions = $('wbi-actions');
    const button = (label, fn) => { const b = el('button', 'new-chat-btn', t(label)); b.type = 'button'; b.dataset.act = label; b.onclick = async () => { b.disabled = true; await fn(); }; actions.appendChild(b); };
    const act = (verb) => async () => { const r = await api('/' + pid + '/jobs/' + job.id + '/' + verb, {}); say(r.ok ? '' : r.d.detail || 'That did not work'); shown = ''; await refresh(); };
    actions.replaceChildren();
    if (LIVE.includes(job.status) || job.status === 'waiting') button('Cancel', act('cancel'));
    if (job.status === 'interrupted') { button('Continue', act('restart')); button('Cancel', act('cancel')); }
    const log = $('wbi-log');
    log.replaceChildren();
    // a read step's summary is the raw result: what was asked says more
    (res.log || []).forEach((l) => {
      const raw = /^\s*[\[{]/.test(l.summary || '');
      const what = raw ? Object.values(l.args || {}).join(', ') : l.summary;
      log.appendChild(el('li', '', l.action + (what ? ' — ' + what : '')));
    });
    const askBox = $('wbi-ask');
    // an open card is left alone while the run waits: what the GM typed in it stays
    if (!d.ask) { askBox.replaceChildren(); askShown = 0; }
    else if (askShown !== res.ask_id) { askShown = res.ask_id; askCard(askBox, d.ask, job.id); }
    $('wbi-report-wrap').hidden = !d.report;
    $('wbi-report').textContent = d.report || '';
    const checks = $('wbi-checks');
    checks.replaceChildren();
    const c = res.evidence_check;
    if (c) {
      const warn = (s, v) => checks.appendChild(el('div', 'wbi-warn', '⚠ ' + t(s, v)));
      if (c.no_sources) warn('Nothing in your sources was read for this answer. Treat its facts as unchecked.');
      if (c.cites_none) warn('This answer cites none of the passages read. Treat its facts as unchecked.');
      if (c.uncited_count) warn('Statements that name a source but cite none: {n}.', { n: c.uncited_count });
      if ((c.unknown || []).length) warn('Labels that match no source: {list}.', { list: c.unknown.join(', ') });
      if ((c.generated || []).length) warn("Cites text the AI wrote earlier, which is not your world's own: {list}.", { list: c.generated.join(', ') });
    }
    const drafts = $('wbi-drafts');
    drafts.replaceChildren();
    if ((res.staged || []).length) {
      const a = el('a', 'wbi-link', t('Review drafts ({n})', { n: res.staged.length }));
      a.href = '/workbench?project=' + pid + '#changes';
      drafts.appendChild(a);
      if ((res.applied || []).length) drafts.appendChild(el('div', 'wbi-warn', t('This project writes drafts into the world at once; undo is under Review drafts.')));
    }
    const ledger = $('wbi-ledger');
    ledger.replaceChildren();
    (d.ledger || []).forEach((s) => {
      const li = el('li');
      li.appendChild(el('span', 'wbi-labels', '[' + (s.ids || []).join(', ') + '] '));
      const href = safeHref(s.url);
      const name = el(href ? 'a' : 'span', '', s.title || s.source);
      if (href) { name.href = href; name.target = '_blank'; name.rel = 'noopener'; }
      li.appendChild(name);
      li.appendChild(el('span', 'wbi-meta', ' · ' + s.source + (SEEN_BY[s.visibility] ? ' · ' + t(SEEN_BY[s.visibility]) : '')));
      ledger.appendChild(li);
    });
    $('wbi-ledger-wrap').hidden = !(d.ledger || []).length;
  }

  function askCard(box, ask, id) {
    box.innerHTML = root.wbAsk.cardHtml(ask, { disabled: false });
    const form = box.querySelector('form.wb-ask');
    if (!form) return;
    const send = async (skipped, accept) => {
      let body = {};
      if (accept) body.accept_recommended = true;
      else if (!skipped) {
        body = root.wbAsk.collect(root.wbAsk.values(form, ask), (form.querySelector('input[name="note"]') || {}).value);
        if (!root.wbAsk.validate(ask, body).ok) { say(root.wbAsk.NOTHING); return; }
        const remember = root.wbAsk.values(form, ask).filter((v) => v.remember).map((v) => v.id);
        if (remember.length) body.remember = remember;
      }
      const r = await api('/' + pid + '/jobs/' + id + (skipped ? '/skip' : '/answer'), body);
      say(r.ok ? '' : r.d.detail || 'That did not work');
      if (r.ok) { askShown = 0; shown = ''; root.dispatchEvent(new CustomEvent('wb-asks-changed')); await refresh(); }
    };
    form.addEventListener('submit', (e) => { e.preventDefault(); send(false); });
    const skip = form.querySelector('.wb-ask-skip');
    if (skip) skip.onclick = (e) => { e.preventDefault(); send(true); };
    const accept = form.querySelector('.wb-ask-accept');
    if (accept) accept.onclick = (e) => { e.preventDefault(); send(false, true); };
    root.wbAsk.enhance(form);
  }

  async function refresh() {
    clearTimeout(timer);
    if (!pid || !jid) return;
    const mine = ++serial;
    const r = await api('/' + pid + '/jobs/' + jid);
    if (mine !== serial) return;
    if (!r.ok) {
      if (r.status === 404) { jid = 0; address(); $('wbi-run').hidden = true; $('wbi-cols').classList.remove('has-run'); $('wbi-empty').hidden = false; say('No such investigation in this project'); await runs(); return; }
      timer = setTimeout(refresh, 5000);
      return;
    }
    const sig = JSON.stringify([r.d.job, r.d.ask && r.d.ask.status]);
    if (sig !== shown) { shown = sig; render(r.d); await runs(); }
    // a finished run is not asked again; a waiting one may be answered on another device
    if (LIVE.includes(r.d.job.status)) timer = setTimeout(refresh, 1500);
    else if (r.d.job.status === 'waiting') timer = setTimeout(refresh, 5000);
  }

  async function open(id) {
    jid = Number(id) || 0;
    shown = '';
    askShown = 0;
    $('wbi-ask').replaceChildren();
    address();
    say('');
    await runs();
    await refresh();
  }

  async function choose(id) {
    pid = Number(id) || 0;
    jid = 0;
    serial++;
    clearTimeout(timer);
    $('wbi-run').hidden = true;
    $('wbi-cols').classList.remove('has-run');
    $('wbi-empty').hidden = false;
    address();
    if (!pid) return;
    const web = await fetch('/api/ai/web', { credentials: 'same-origin' }).then((r) => r.json()).catch(() => ({}));
    $('wbi-web-wrap').hidden = !web.enabled;
    $('wbi-web').checked = false;
    await runs();
  }

  async function start() {
    const goal = $('wbi-goal').value.trim();
    if (!pid) { say('Make a project in the Workbench first'); return; }
    if (!goal) { say('Write the agent a goal first.'); return; }
    const btn = $('wbi-start');
    btn.disabled = true;
    const web = !$('wbi-web-wrap').hidden && $('wbi-web').checked;
    const r = await api('/' + pid + '/agent', { goal, intent: $('wbi-intent').value, max_steps: Number($('wbi-steps').value) || undefined, web: web || undefined, web_lang: web && root.ndI18n ? root.ndI18n.lang : undefined });
    btn.disabled = false;
    if (!r.ok) { say(r.d.detail || 'Could not start the agent'); return; }
    try { sessionStorage.removeItem(GOAL_KEY); } catch (e) { /* private window */ }
    $('wbi-goal').value = '';
    await open(r.d.job_id);
  }

  async function init() {
    const params = new URLSearchParams(location.search);
    const list = await api('');
    const projects = list.d.projects || [];
    const select = $('wbi-project');
    projects.forEach((p) => { const o = el('option', '', p.name); o.value = p.id; o.setAttribute('data-i18n-skip', ''); select.appendChild(o); });
    try { $('wbi-goal').value = sessionStorage.getItem(GOAL_KEY) || ''; } catch (e) { /* private window */ }
    const wanted = Number(params.get('project')), job = Number(params.get('job'));
    const chosen = projects.find((p) => p.id === wanted) || projects[0];
    if (!chosen) { say('Make a project in the Workbench first'); return; }
    select.value = chosen.id;
    await choose(chosen.id);
    if (job && chosen.id === wanted) await open(job);
    select.onchange = () => choose(select.value);
    $('wbi-start').onclick = start;
  }
  document.addEventListener('DOMContentLoaded', init);
}(window));
