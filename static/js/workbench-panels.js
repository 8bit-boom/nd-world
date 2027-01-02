// The World Workbench page's panels (static/js/workbench.js drives the page; the markup is templates/workbench/_panels.html). Every panel talks to
// /api/ai/projects/{id}/...; `_projectSourcesCache` belongs only to the Sources panel.
let _projectSourcesCache = null;
let _jobPoll = null;
let _wbAnswerSettingsPid = 0;
let _wbAnswerSettingsPromise = null;

function wbProjectId() {
  return typeof _wbProject !== 'undefined' && _wbProject ? Number(_wbProject.id) || 0 : 0;
}
window.wbProjectId = wbProjectId;

const wbPanelData = window.wbData && window.wbData.create({
  chat: (pid) => typeof wbChatLoad === 'function'
    ? wbChatLoad(pid, Number(new URLSearchParams(location.search).get('chat')) || 0).then(() => true)
    : true,
  sources: loadProjectSources,
  plan: loadProjectJobs,
  changes: loadProjectChanges,
  media: loadProjectMedia,
  audit: (pid, valid) => Promise.all([loadProjectSchedule(pid, valid), window.wbFindings ? window.wbFindings.load(pid, valid) : true]).then((r) => r.every((x) => x !== false)),
  reports: loadProjectReports,
}, wbProjectId);

function wbLoadPanelData(name, force) {
  return wbPanelData ? wbPanelData.load(name, force) : Promise.resolve(true);
}
function wbInvalidatePanelData(name) {
  if (wbPanelData) wbPanelData.invalidate(name);
}
function wbResetPanelData() {
  clearTimeout(_jobPoll);
  _jobPoll = null;
  _projectSourcesCache = null;
  _wbAnswerSettingsPid = 0;
  _wbAnswerSettingsPromise = null;
  wbAnswerSettingsBusy(true);
  if (window.wbSamplingCancel) window.wbSamplingCancel();
  if (window.wbImage && window.wbImage.cancel) window.wbImage.cancel();
  if (window.wbStyle && window.wbStyle.cancel) window.wbStyle.cancel();
  if (wbPanelData) wbPanelData.reset();
}
window.wbLoadPanelData = wbLoadPanelData;
window.wbInvalidatePanelData = wbInvalidatePanelData;
window.wbResetPanelData = wbResetPanelData;

function wbAnswerSettingsBusy(on, ids) {
  (ids || ['wb-sampling', 'wb-ig', 'wb-sg']).forEach((id) => {
    const box = document.getElementById(id);
    if (!box) return;
    box.inert = on;
    box.classList.toggle('wb-settings-loading', on);
    if (on) box.setAttribute('aria-busy', 'true');
    else box.removeAttribute('aria-busy');
  });
}

async function wbLoadAnswerSettings() {
  const pid = wbProjectId();
  if (!pid) return false;
  if (_wbAnswerSettingsPid === pid && _wbAnswerSettingsPromise) return _wbAnswerSettingsPromise;
  _wbAnswerSettingsPid = pid;
  wbAnswerSettingsBusy(true);
  const modules = [
    ['wb-sampling', window.wbSamplingLoad ? window.wbSamplingLoad(pid) : true],
    ['wb-ig', window.wbImage ? window.wbImage.load(pid) : true],
    ['wb-sg', window.wbStyle ? window.wbStyle.load(pid) : true],
  ];
  const promise = Promise.all(modules.map(([id, task]) => Promise.resolve(task).then((result) => {
    if (wbProjectId() === pid && _wbAnswerSettingsPid === pid) wbAnswerSettingsBusy(result === false, [id]);
    return result !== false;
  }))).then((results) => {
    if (wbProjectId() !== pid || _wbAnswerSettingsPid !== pid) return false;
    const ok = results.every((result) => result !== false);
    if (!ok) _wbAnswerSettingsPromise = null;
    return ok;
  });
  _wbAnswerSettingsPromise = promise;
  return promise;
}
window.wbLoadAnswerSettings = wbLoadAnswerSettings;

// a short message at the bottom of the page (a job finished, something was saved)
function wbToast(msg, bad) {
  const n = document.createElement('div');
  n.className = 'wb-toast' + (bad ? ' wb-toast-bad' : '');
  n.setAttribute('role', 'status');
  n.textContent = msg;
  document.body.appendChild(n);
  setTimeout(() => n.remove(), bad ? 7000 : 4000);
}
// save text as a file (Markdown) in the browser
function wbDownload(filename, text) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type: 'text/markdown;charset=utf-8' }));
  a.download = (filename || 'workbench').replace(/[\\/:*?"<>|\n]+/g, ' ').trim().slice(0, 80) + '.md';
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 2000);
}
// where a page the Workbench made or changed lives
function wbPageLink(change) {
  const id = change.action === 'create' ? change.result_ref : change.ref;
  if (!id && ['entity', 'quest', 'session', 'entity_note'].includes(change.kind)) return '';
  return { entity: '/entity/' + id, entity_note: '/entity/' + id, quest: '/quests/' + id, session: '/sessions/' + id, fact: '/facts', rule: '/rules', random_table: '/tables' }[change.kind] || '';
}

async function loadProjectSources(pid, valid) {
  const editor = document.getElementById('project-source-editor');
  const list = document.getElementById('project-source-list');
  if (!pid) {
    editor.style.display = 'none';
    list.replaceChildren();
    return;
  }
  wbShowSection(editor);
  list.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/sources', { credentials: 'same-origin' });
    const d = await r.json();
    if ((valid && !valid()) || wbProjectId() !== pid) return false;
    if (!r.ok) throw new Error(d.detail || 'Could not load sources');
    _projectSourcesCache = { id: pid, sources: d.sources || [] };
    renderProjectSources();
    loadMediaCoverage(pid);
    return true;
  } catch (e) {
    if (valid && !valid()) return false;
    list.textContent = 'Could not load sources';
    return false;
  }
}

function renderProjectSources() {
  const list = document.getElementById('project-source-list');
  list.replaceChildren();
  if (!_projectSourcesCache) return;
  const sources = _projectSourcesCache.sources;
  if (!sources.length) {
    list.textContent = 'No evidence sources yet.';
    return;
  }
  sources.forEach((s) => {
    const row = document.createElement('div');
    row.style.cssText = 'display:flex;align-items:center;gap:.35rem;font-size:.76rem';
    const wrap = document.createElement('div');
    const text = document.createElement('span');
    text.style.cssText = 'flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;cursor:pointer';
    text.textContent = (s.pinned ? '📌 ' : '') + s.title + ' (' + s.kind + ', ' + (s.status || 'live') + ')';
    text.title = 'Click to read what the AI reads from this source';
    // what the AI reads from it: the text kept for the source (a built-in group is searched live, so it shows what it covers)
    text.onclick = () => {
      const open = wrap.querySelector('.wb-src-preview');
      if (open) { open.remove(); return; }
      const box = document.createElement('div');
      box.className = 'wb-src-preview';
      const body = (s.kind === 'world' ? (s.excerpt || '') : (s.full_text || s.excerpt || '')).trim();
      const meta = s.kind === 'world' ? '' : (body.length + ' characters' + (s.retrieved_at ? ' · read ' + new Date(s.retrieved_at * 1000).toLocaleString() : '') + '\n\n');
      box.textContent = meta + (body ? body.slice(0, 6000) + (body.length > 6000 ? '…' : '') : '(no text kept)');
      wrap.appendChild(box);
    };
    const pin = document.createElement('button');
    pin.type = 'button'; pin.className = 'new-chat-btn'; pin.style.cssText = 'margin:0;padding:.15rem .35rem';
    pin.textContent = s.pinned ? 'Unpin' : 'Pin'; pin.title = s.pinned ? 'Remove pin' : 'Pin for every answer';
    pin.onclick = () => updateProjectSource(s.id, { pinned: !s.pinned });
    const include = document.createElement('button');
    include.type = 'button'; include.className = 'new-chat-btn'; include.style.cssText = 'margin:0;padding:.15rem .35rem';
    include.textContent = s.included ? 'Exclude' : 'Include';
    include.onclick = () => updateProjectSource(s.id, { included: !s.included });
    const refresh = document.createElement('button');
    refresh.type = 'button'; refresh.className = 'new-chat-btn'; refresh.style.cssText = 'margin:0;padding:.15rem .35rem';
    refresh.textContent = 'Refresh';
    refresh.onclick = () => updateProjectSource(s.id, { refresh: true });
    const del = document.createElement('button');
    del.type = 'button'; del.className = 'session-del'; del.textContent = '✕'; del.title = 'Remove source';
    del.onclick = () => deleteProjectSource(s.id);
    if (s.kind === 'world') {
      // built-in: the whole world, searched live — only the switch applies
      text.textContent = '🌐 ' + s.title + (s.included ? '' : ' — off');
      text.style.opacity = s.included ? '1' : '.55';
      row.append(text, include);
    } else {
      row.append(text, pin, include, refresh, del);
    }
    wrap.prepend(row);
    list.appendChild(wrap);
  });
}

// read every source again (a page that changed since it was added)
async function refreshAllSources() {
  if (!_projectSourcesCache) return;
  const cache = _projectSourcesCache, pid = cache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/refresh', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: '{}' });
  const d = await r.json().catch(() => ({}));
  if (_projectSourcesCache !== cache || wbProjectId() !== pid) return;
  if (!r.ok) { wbToast(d.detail || 'Could not refresh', true); return; }
  cache.sources = d.sources || cache.sources;
  renderProjectSources();
  wbToast('Sources refreshed.');
}

async function updateProjectSource(id, patch) {
  if (!_projectSourcesCache) return;
  const cache = _projectSourcesCache, pid = cache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources/' + id, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify(patch),
  });
  if (_projectSourcesCache !== cache || wbProjectId() !== pid) return;
  if (r.ok) {
    const d = await r.json();
    cache.sources = d.sources || [];
    renderProjectSources();
  }
}

async function deleteProjectSource(id) {
  if (!_projectSourcesCache) return;
  const cache = _projectSourcesCache, pid = cache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources/' + id + '/delete', {
    method: 'POST',
    credentials: 'same-origin',
  });
  if (_projectSourcesCache !== cache || wbProjectId() !== pid) return;
  if (r.ok) {
    const d = await r.json();
    cache.sources = d.sources || [];
    renderProjectSources();
  }
}

// Adding a source by name: typing in the box searches the world (entities, quests, sessions, facts) and lists matches to click, instead of asking for an ID.
(function () {
  const TOOL = { entity: ['search_entities', 'entities', (x) => x.name + ' (' + x.kind + ')'], quest: ['list_quests', 'quests', (x) => x.title + ' (' + x.status + ')'],
    session: ['list_sessions', 'sessions', (x) => 'Session ' + x.session_num + ': ' + x.title], fact: ['search_facts', 'facts', (x) => (x.content || '').slice(0, 90)] };
  let timer = null, seq = 0;
  function setup() {
    const input = document.getElementById('project-source-ref'), kind = document.getElementById('project-source-kind');
    if (!input || !kind || input.dataset.suggest) return;
    input.dataset.suggest = '1';
    const list = document.createElement('div');
    list.id = 'project-source-suggest';
    list.style.cssText = 'display:none;grid-column:1 / -1;max-height:220px;overflow:auto;border:1px solid var(--border);border-radius:4px;background:var(--bg2);font-size:.78rem';
    input.parentNode.appendChild(list);
    const hint = () => { input.placeholder = TOOL[kind.value] ? 'Search by name…' : kind.value === 'web' ? 'https://… (public page)' : 'ID'; };
    kind.addEventListener('change', () => { hint(); list.style.display = 'none'; });
    hint();
    const search = async () => {
      const t = TOOL[kind.value];
      const q = input.value.trim();
      if (!t || q.length < 2 || !_projectSourcesCache) { list.style.display = 'none'; return; }
      const mine = ++seq;
      const r = await fetch('/api/ai/projects/' + _projectSourcesCache.id + '/tools/' + t[0] + '/run', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ query: q, limit: 12 }) }).catch(() => null);
      if (!r || !r.ok || mine !== seq) return;
      const d = await r.json().catch(() => ({}));
      const rows = d[t[1]] || [];
      list.replaceChildren();
      rows.forEach((x) => {
        const b = document.createElement('button');
        b.type = 'button'; b.textContent = t[2](x);
        b.style.cssText = 'display:block;width:100%;text-align:left;background:none;border:0;color:var(--text);padding:.3rem .5rem;cursor:pointer;font:inherit';
        b.onmouseenter = () => { b.style.background = 'var(--bg3)'; }; b.onmouseleave = () => { b.style.background = 'none'; };
        b.onclick = () => { input.value = String(x.id); list.style.display = 'none'; addProjectSource(); };
        list.appendChild(b);
      });
      if (!rows.length) { const n = document.createElement('div'); n.style.cssText = 'padding:.3rem .5rem;color:var(--text-dim)'; n.textContent = 'Nothing matches “' + q + '”.'; list.appendChild(n); }
      list.style.display = '';
    };
    input.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(search, 250); });
    document.addEventListener('click', (e) => { if (!list.contains(e.target) && e.target !== input) list.style.display = 'none'; });
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', setup); else setup();
})();

async function addProjectSource() {
  if (!_projectSourcesCache) return;
  const kind = document.getElementById('project-source-kind').value;
  const ref = document.getElementById('project-source-ref').value.trim();
  if (!ref) return;
  const cache = _projectSourcesCache, pid = cache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify({ kind, ref }),
  });
  if (_projectSourcesCache !== cache || wbProjectId() !== pid) return;
  const d = await r.json().catch(() => ({}));
  if (!r.ok) {
    alert(d.detail || 'Could not add source');
    return;
  }
  document.getElementById('project-source-ref').value = '';
  cache.sources = d.sources || [];
  renderProjectSources();
}

async function loadProjectSchedule(pid, valid) {
  const editor=document.getElementById('project-schedule-editor');
  if(!pid){editor.style.display='none';return;}
  wbShowSection(editor);
  try{
    const r=await fetch('/api/ai/projects/'+pid+'/schedule',{credentials:'same-origin'});
    const d=await r.json();
    if ((valid && !valid()) || wbProjectId() !== pid) return false;
    if (!r.ok) return false;
    document.getElementById('project-schedule-enabled').checked=!!d.enabled;
    document.getElementById('project-schedule-mode').value=d.mode||'refresh';
    document.getElementById('project-schedule-hours').value=d.interval_hours||24;
    document.getElementById('project-schedule-model').checked=!!d.use_model;
    document.getElementById('project-schedule-live').checked=!!d.live_start;
    wbScheduleModeSync();
    if(window.wbLive)window.wbLive.paint(pid);
    return true;
  }catch(_){if (valid && !valid()) return false;return false;}
}

// the deep investigation opens on the chosen project and takes the goal typed here with it (kept in this tab, not in the address)
document.addEventListener('click',(e)=>{
  const a=e.target&&e.target.closest&&e.target.closest('#wb-investigate-link');
  if(!a)return;
  const pid=wbProjectId(),goal=(document.getElementById('project-agent-goal')||{}).value||'';
  a.href='/workbench/investigate'+(pid?'?project='+pid:'');
  try{if(goal.trim())sessionStorage.setItem('nd-wb-investigate-goal',goal);}catch(_){}
});
// the model box only means something for an audit
function wbScheduleModeSync(){
  const wrap=document.getElementById('project-schedule-model-wrap');
  if(wrap)wrap.hidden=document.getElementById('project-schedule-mode').value!=='audit';
}
document.addEventListener('change',(e)=>{if(e.target&&e.target.id==='project-schedule-mode')wbScheduleModeSync();});

async function saveProjectSchedule(){
  const pid=wbProjectId();
  if(!pid)return;
  await fetch('/api/ai/projects/'+pid+'/schedule',{
    method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin',
    body:JSON.stringify({
      enabled:document.getElementById('project-schedule-enabled').checked,
      mode:document.getElementById('project-schedule-mode').value,
      interval_hours:Number(document.getElementById('project-schedule-hours').value)||24,
      use_model:document.getElementById('project-schedule-model').checked,
      live_start:document.getElementById('project-schedule-live').checked
    })
  });
  await loadProjectSchedule(pid);
  if(window.wbLive)window.wbLive.paint(pid);
}

async function retrieveProjectEvidence() {
  const pid = wbProjectId();
  if (!pid) return;
  const box = document.getElementById('project-evidence-list');
  const query = prompt('Evidence search');
  if (!query) return;
  box.textContent = 'Retrieving…';
  const r = await fetch('/api/ai/projects/' + pid + '/evidence', {
    method: 'POST',
    headers: {'Content-Type':'application/json'},
    credentials: 'same-origin',
    body: JSON.stringify({query, limit: 12}),
  });
  const d = await r.json().catch(() => ({}));
  if (wbProjectId() !== pid) return;
  box.replaceChildren();
  if (!r.ok) { box.textContent = d.detail || 'Evidence retrieval failed'; return; }
  (d.matches || []).forEach((match) => {
    const row = document.createElement('div');
    row.style.cssText = 'margin:.25rem 0';
    row.textContent = '[' + match.citation + '] ' + match.title + ' — ' + match.excerpt;
    box.appendChild(row);
  });
  if (!(d.matches || []).length) box.textContent = 'No matching evidence.';
}

async function runProjectAudit() {
  const pid = wbProjectId();
  if (!pid) return;
  const box = document.getElementById('project-audit-list');
  box.textContent = 'Auditing…';
  const r = await fetch('/api/ai/projects/' + pid + '/audit', {
    method:'POST', headers:{'Content-Type':'application/json'}, credentials:'same-origin', body:'{}'
  });
  const d = await r.json().catch(() => ({}));
  if (wbProjectId() !== pid) return;
  box.replaceChildren();
  if (!r.ok) { box.textContent = d.detail || 'Audit failed'; return; }
  (d.findings || []).slice(0, 30).forEach((finding) => {
    const row = document.createElement('div');
    row.style.cssText = 'margin:.25rem 0';
    row.textContent = finding.severity + ' · ' + finding.title + ' — ' + finding.suggested_repair;
    box.appendChild(row);
  });
  if (!(d.findings || []).length) box.textContent = 'No continuity findings.';
}

// Start a background job (the deep audit or the agent), follow its progress in the job list, and say what it produced when it ends.
async function _runProjectJob(path, body, label, statusEl) {
  const pid = wbProjectId();
  if (!pid) return;
  statusEl.textContent = label + ' starting…';
  const r = await fetch('/api/ai/projects/' + pid + path, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(body),
  });
  const d = await r.json().catch(() => ({}));
  if (wbProjectId() !== pid) return;
  if (!r.ok) { statusEl.textContent = d.detail || (label + ' failed to start'); return; }
  loadProjectJobs(pid);
  for (let i = 0; i < 900; i++) {
    await new Promise((res) => setTimeout(res, 2000));
    if (wbProjectId() !== pid) return;
    const jr = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' }).then((x) => x.json()).catch(() => ({}));
    const job = (jr.jobs || []).find((j) => j.id === d.job_id);
    if (!job) return;
    const res = job.result || {};
    if (job.status === 'running') {
      statusEl.textContent = label + (job.waiting_for_chat ? ' waiting for the chat… ' : ' running… ') + (res.done || 0) + '/' + (res.total || '?');
      continue;
    }
    loadProjectJobs(pid);
    loadProjectReports(pid);
    if (job.status === 'failed') { statusEl.textContent = label + ' failed: ' + (job.error || 'unknown error'); return; }
    if (job.status === 'cancelled') { statusEl.textContent = label + ' cancelled.'; return; }
    if (path === '/agent') {
      statusEl.textContent = label + ' ' + job.status + ' in ' + (res.done || 0) + ' steps; ' + ((res.staged || []).length) + ' draft(s) staged for review (Changes). The report is in Reports.';
      loadProjectChanges(pid);
    } else {
      statusEl.textContent = label + ' done: ' + (res.findings || 0) + ' finding(s) (' + (res.rule_findings || 0) + ' rule-based, ' + (res.model_findings || 0) + ' by the model, to be checked)' + (res.model_note ? ' — ' + res.model_note : '') + '. See Reports.';
    }
    return;
  }
}
// a ready-made goal for the agent: written into the box to read and change before running
function wbPreset(text) { const g = document.getElementById('project-agent-goal'); if (g) { g.value = text; g.focus(); } }
function wbAgentGoalUser() { return document.body.dataset.userId || ''; }
function wbAgentGoalStorage() { try { return window.localStorage; } catch (e) { return null; } }
function wbRestoreAgentGoal(projectId) {
  const box = document.getElementById('project-agent-goal');
  if (!box) return;
  box.value = window.wbInputMemory ? window.wbInputMemory.read(wbAgentGoalStorage(), wbAgentGoalUser(), projectId) : '';
}
function clearProjectAgentGoal() {
  const box = document.getElementById('project-agent-goal');
  if (window.wbInputMemory && _wbProject) window.wbInputMemory.clear(wbAgentGoalStorage(), wbAgentGoalUser(), _wbProject.id);
  if (box) { box.value = ''; box.focus(); }
  const status = document.getElementById('project-agent-status');
  if (status) status.textContent = 'Saved goal cleared.';
}
// How hard the AI thinks for what you start here (chat, agent, audits, playbooks). One choice per project, remembered in this browser; a project's
// "Default think" (Project tab) is where it starts.
const WB_THINK_HINTS = {
  off: 'One quick pass. Fastest.',
  low: 'The model\'s lightest thinking level; one pass, told to reason in the open first. Reads a few more passages.',
  medium: 'A middle level: thinks first (working notes from the sources: facts, gaps, risks, a plan), then answers from them. More passages; the agent gets 8 steps (16 for a large model).',
  high: 'The model\'s deepest level: thinks, checks its own notes against the sources, then answers. The most passages; the agent gets 12 steps (24 for a large model). Slowest.',
};
// The levels are the model's own (Settings > the model's override > Thinking levels); how much extra work a level does follows its place in the list.
let _wbThinkLevel = 'off';
let _wbLevels = ['off', 'low', 'medium', 'high'];
let _wbNative = false;   // the model has its own Effort levels (Studio reports them): no extra written-notes passes unless asked
function wbExtraPasses() { const c = document.getElementById('wb-extra-passes'); return !!(c && c.checked); }
function wbThink() { return _wbThinkLevel; }
function wbPreserve() { const c = document.getElementById('wb-preserve'); return !!(c && c.checked && _wbThinkLevel !== 'off'); }
let _wbReport = {};      // the server's think-levels report: off_sends, same_strength
let _wbThinkSeq = 0;
// the level's name as Studio shows it (Minimal, Low, Medium, High, XHigh, Max) and the tier it does extra work at (static/js/effort-levels.js, tested in Node)
function wbLevelLabel(l) { return window.NdEffort ? window.NdEffort.levelLabel(l, _wbReport) : l.charAt(0).toUpperCase() + l.slice(1); }
function wbThinkTier(level) { return window.NdEffort ? window.NdEffort.tier(level, _wbLevels) : (level && level !== 'off' && _wbLevels.includes(level) ? 'medium' : 'off'); }
function wbThinkHint(level) {
  const extra = window.NdEffort ? window.NdEffort.hint(level, _wbReport) : '';
  if (_wbReport.switch_only && level !== 'off') return extra;
  return (WB_THINK_HINTS[wbThinkTier(level)] || '') + (extra ? ' ' + extra : '');
}
function wbThinkDraw() {
  const seg = document.getElementById('wb-think-seg'); if (!seg) return;
  seg.replaceChildren();
  _wbLevels.forEach((l) => {
    const b = document.createElement('button'); b.type = 'button'; b.dataset.think = l;
    b.textContent = wbLevelLabel(l);
    b.title = wbThinkHint(l);
    b.setAttribute('aria-pressed', String(l === _wbThinkLevel));
    seg.appendChild(b);
  });
  const sel = document.getElementById('project-think-input');
  if (sel) { const cur = sel.value; sel.replaceChildren(); _wbLevels.forEach((l) => { const o = document.createElement('option'); o.value = l; o.textContent = 'Default effort: ' + wbLevelLabel(l); sel.appendChild(o); }); sel.value = _wbLevels.includes(cur) ? cur : 'off'; }
}
// a level saved for another model: the nearest one this model has, else Off
function wbLevelFor(level) {
  if (_wbLevels.includes(level)) return level;
  return (level && window.NdEffort && window.NdEffort.nearest(level, _wbLevels)) || 'off';
}
function wbThinkSet(level, remember) {
  level = wbLevelFor(level);
  _wbThinkLevel = level;
  document.querySelectorAll('#wb-think-seg [data-think]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.think === level)));
  const h = document.getElementById('wb-think-hint'); if (h) h.textContent = wbThinkHint(level);
  const keep = document.getElementById('wb-think-keep'); if (keep) keep.style.display = level === 'off' ? 'none' : '';
  if (remember && typeof _wbProject !== 'undefined' && _wbProject) { try { localStorage.setItem('wb_think:' + _wbProject.id, level); } catch (e) { /* ok */ } wbRunSave({ think: level }); }
}
// the Think level and its switches are kept with the project as well, so new tasks, agent runs and other devices use them
function wbRunSave(run) {
  if (typeof _wbProject === 'undefined' || !_wbProject) return;
  fetch('/api/ai/projects/' + _wbProject.id + '/wb-settings', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ run }) }).catch(() => {});
}
async function wbThinkInit(project) {
  const mine = ++_wbThinkSeq, pid = Number(project.id) || 0;
  let d = null;
  try {
    const r = await fetch('/api/ai/projects/' + project.id + '/think-levels', { credentials: 'same-origin' });
    d = r.ok ? await r.json() : null;
  } catch (e) { /* the usual four */ }
  let run = {};
  try {
    const r = await fetch('/api/ai/projects/' + project.id + '/wb-settings', { credentials: 'same-origin', cache: 'no-store' });
    if (r.ok) run = ((await r.json()).settings || {}).run || {};
  } catch (e) { /* this browser's copy */ }
  if (mine !== _wbThinkSeq || wbProjectId() !== pid) return;
  if (d && Array.isArray(d.levels) && d.levels.length) _wbLevels = window.NdEffort ? window.NdEffort.normalize(d.levels) : d.levels;
  _wbReport = d || {};
  _wbNative = !!(d && d.native);
  const extra = document.getElementById('wb-extra-passes-wrap'); if (extra) extra.style.display = _wbNative ? '' : 'none';
  let saved = null;
  try { saved = localStorage.getItem('wb_think:' + project.id); } catch (e) { /* ok */ }
  const want = [run.think, saved, project.instructions && project.instructions.think].map((l) => (l ? wbLevelFor(l) : '')).find((l) => l) || 'off';
  wbThinkDraw();
  try { const c = document.getElementById('wb-preserve'); if (c) c.checked = localStorage.getItem('wb_preserve:' + project.id) === '1'; } catch (e) { /* ok */ }
  if (window.wbInputMemory) {
    [['deep', 'wb-deep'], ['extra_passes', 'wb-extra-passes'], ['add_files', 'wb-add-files']].forEach(([name, id]) => {
      const el = document.getElementById(id);
      if (el) el.checked = typeof run[name] === 'boolean' ? run[name] : window.wbInputMemory.readFlag(localStorage, name, project.id);
    });
  }
  if (typeof run.preserve === 'boolean') { const c = document.getElementById('wb-preserve'); if (c) c.checked = run.preserve; }
  wbThinkSet(want, false);
  const sel = document.getElementById('project-think-input'); if (sel) sel.value = wbLevelFor(project.instructions && project.instructions.think);
}
document.addEventListener('change', (e) => { if (e.target && e.target.id === 'wb-preserve') { try { localStorage.setItem('wb_preserve:' + (_wbProject ? _wbProject.id : ''), e.target.checked ? '1' : ''); } catch (x) { /* ok */ } wbRunSave({ preserve: e.target.checked }); } });
document.addEventListener('change', (e) => {
  const id = e.target && e.target.id;
  if ((id === 'wb-deep' || id === 'wb-extra-passes' || id === 'wb-add-files') && typeof _wbProject !== 'undefined' && _wbProject && window.wbInputMemory) {
    window.wbInputMemory.saveFlag(localStorage, id === 'wb-deep' ? 'deep' : id === 'wb-add-files' ? 'add_files' : 'extra_passes', _wbProject.id, e.target.checked);
    if (id !== 'wb-add-files') wbRunSave({ [id === 'wb-deep' ? 'deep' : 'extra_passes']: e.target.checked });
  }
});
document.addEventListener('click', (e) => { const b = e.target.closest && e.target.closest('#wb-think-seg [data-think]'); if (b) wbThinkSet(b.dataset.think, true); });
function runProjectDeepAudit() { _runProjectJob('/audit/deep', { think: wbThink(), preserve_thinking: wbPreserve(), extra_passes: wbExtraPasses() }, 'Deep audit', document.getElementById('project-audit-list')); }
// a sentence with figures in it: the English form, {name} for each figure, is what static/i18n holds
function wbText(text, values) {
  const t = window.ndI18n ? window.ndI18n.t(text) : text;
  return t.replace(/\{(\w+)\}/g, (m, k) => (values && values[k] != null ? values[k] : m));
}
// (LM-15) the full audit reads every piece: say how many and how long first
async function runProjectFullAudit() {
  const pid = wbProjectId();
  if (!pid) return;
  const box = document.getElementById('project-audit-list');
  const body = { mode: 'full', think: wbThink(), preserve_thinking: wbPreserve(), extra_passes: wbExtraPasses() };
  box.textContent = 'Measuring the world…';
  const r = await fetch('/api/ai/projects/' + pid + '/audit/deep/estimate', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(body) });
  const d = await r.json().catch(() => ({}));
  if (wbProjectId() !== pid) return;
  if (!r.ok || !d.full) { box.textContent = d.detail || wbText('Could not estimate the audit'); return; }
  box.textContent = '';
  const ask = [wbText('The full audit reads {pieces} piece(s): about {requests} requests, roughly {minutes} minutes.', d.full), wbText(d.assumption || ''), wbText('Start it?')];
  if (!confirm(ask.filter(Boolean).join(' '))) return;
  _runProjectJob('/audit/deep', body, wbText('Full audit'), box);
}
function runProjectAgent() {
  const goal = (document.getElementById('project-agent-goal').value || '').trim();
  const el = document.getElementById('project-agent-status');
  if (!goal) { el.textContent = 'Write the agent a goal first.'; return; }
  if (window.wbInputMemory && _wbProject) window.wbInputMemory.save(wbAgentGoalStorage(), wbAgentGoalUser(), _wbProject.id, goal);
  const webBox = document.getElementById('project-agent-web');
  const web = !!(webBox && webBox.checked && window.wbWeb && window.wbWeb.enabled());
  _runProjectJob('/agent', { goal, intent: (document.getElementById('project-agent-intent') || {}).value || undefined, think: wbThink(), preserve_thinking: wbPreserve(), extra_passes: wbExtraPasses(), web: web || undefined, web_lang: web && window.ndI18n ? window.ndI18n.lang : undefined }, 'Agent', el);
}

// The reports a project has produced (plans, agent runs, audits): newest first, each opens to its text, findings and citations.
async function loadProjectReports(pid, valid) {
  const box = document.getElementById('project-report-list');
  if (!box) return;
  if (!pid) { box.replaceChildren(); return; }
  box.textContent = 'Loading…';
  let list = [];
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/artifacts', { credentials: 'same-origin' });
    const d = await r.json().catch(() => ({}));
    if ((valid && !valid()) || wbProjectId() !== pid) return false;
    if (!r.ok) throw new Error(d.detail || 'Could not load reports');
    list = d.artifacts || [];
  } catch (_) { if (valid && !valid()) return false; box.textContent = 'Could not load reports'; return false; }
  box.replaceChildren();
  if (!list.length) { box.textContent = 'No reports yet. Run the agent, a plan or an audit.'; return; }
  list.forEach((a) => {
    const det = document.createElement('details');
    det.style.cssText = 'border:1px solid var(--border);border-radius:4px;padding:.3rem .5rem';
    const sum = document.createElement('summary');
    sum.style.cursor = 'pointer';
    const when = a.created_at ? new Date(a.created_at * 1000).toLocaleString() : '';
    sum.textContent = '[' + a.kind + '] ' + a.title + (when ? ' — ' + when : '');
    det.appendChild(sum);
    const del = document.createElement('button');
    del.type = 'button'; del.className = 'new-chat-btn'; del.style.cssText = 'margin:.3rem 0;float:right'; del.textContent = 'Delete report';
    del.onclick = async () => {
      if (!confirm('Delete this report? Drafts it staged stay in Drafts & Changes.')) return;
      await fetch('/api/ai/projects/' + pid + '/artifacts/' + a.id + '/delete', { method: 'POST', credentials: 'same-origin' });
      loadProjectReports(pid);
    };
    det.appendChild(del);
    const dl = document.createElement('button');
    dl.type = 'button'; dl.className = 'new-chat-btn'; dl.style.cssText = 'margin:.3rem .4rem;float:right'; dl.textContent = 'Download .md';
    if (a.kind === 'file') dl.style.display = 'none';
    dl.onclick = () => {
      let text = '# ' + a.title + '\n\n';
      let findings = null;
      if (a.kind === 'audit') { try { findings = JSON.parse(a.body); } catch (_) { /* plain text */ } }
      if (Array.isArray(findings)) {
        text += findings.map((f) => '## ' + (f.severity || '') + ': ' + (f.title || '') + '\n' + (f.detail ? f.detail + '\n' : '') + (f.quotes || []).map((q) => '> ' + q + '\n').join('') + (f.suggested_repair ? '\nSuggested: ' + f.suggested_repair + '\n' : '')).join('\n') || 'No findings.\n';
      } else {
        text += (a.body || '') + '\n';
      }
      const cites = a.citations || [];
      if (cites.length) text += '\n## Evidence\n' + cites.map((x) => '- [' + (x.id || '?') + '] ' + (x.title || '')).join('\n') + '\n';
      wbDownload(a.title, text);
    };
    det.appendChild(dl);
    if (a.file && window.wbFiles) {
      const fl = document.createElement('div');
      fl.style.cssText = 'margin:.4rem 0;clear:both';
      fl.innerHTML = window.wbFiles.reportButtons(pid, a);
      det.appendChild(fl);
    }
    let findings = null;
    if (a.kind === 'audit') { try { findings = JSON.parse(a.body); } catch (_) {} }
    if (Array.isArray(findings)) {
      if (!findings.length) { const e = document.createElement('div'); e.textContent = 'No findings.'; det.appendChild(e); }
      findings.forEach((f) => {
        const row = document.createElement('div');
        row.style.cssText = 'margin:.3rem 0;padding-left:.4rem;border-left:3px solid ' + (f.severity === 'high' ? '#f55' : f.severity === 'medium' ? '#fa4' : 'var(--border)');
        const head = document.createElement('div');
        head.style.fontWeight = '600';
        head.textContent = (f.severity || '') + ' · ' + (f.title || '') + (f.source === 'model' ? ' (model finding — check it)' : '');
        row.appendChild(head);
        if (f.detail) { const d = document.createElement('div'); d.textContent = f.detail; row.appendChild(d); }
        (f.quotes || []).forEach((q) => { const d = document.createElement('div'); d.style.cssText = 'font-style:italic;color:var(--text-dim)'; d.textContent = '“' + q + '”'; row.appendChild(d); });
        if (f.suggested_repair) { const d = document.createElement('div'); d.style.color = 'var(--text-dim)'; d.textContent = '→ ' + f.suggested_repair; row.appendChild(d); }
        det.appendChild(row);
      });
    } else {
      const body = document.createElement('div');
      body.style.cssText = 'white-space:pre-wrap;margin:.3rem 0';
      body.textContent = a.body || '';
      det.appendChild(body);
    }
    const cites = a.citations || [];
    if (cites.length) {
      const c = document.createElement('div');
      c.style.cssText = 'font-size:.72rem;color:var(--text-dim);margin-top:.3rem';
      c.textContent = 'Evidence: ' + cites.map((x) => '[' + (x.id || '?') + '] ' + (x.title || '')).join(' · ');
      det.appendChild(c);
    }
    box.appendChild(det);
  });
  return true;
}

function _jobLine(job) {
  const r = job.result || {};
  if ((job.playbook === 'create_batch' || job.playbook === 'long_text') && window.wbBatch) return [job.playbook === 'long_text' ? 'long text' : 'batch', (r.goal || '').slice(0, 80), window.wbBatch.progressLine(job)].filter(Boolean).join(' · ');
  if (job.playbook === 'fill_thin' && window.wbThin) return [r.goal, window.wbThin.progressLine(job)].filter(Boolean).join(' · ');
  const bits = [job.waiting_for_chat ? 'waiting for the chat' : job.status, job.playbook === 'agent' ? 'agent' : job.playbook === 'deep_audit' ? 'deep audit' : job.playbook === 'media_read' ? 'media read' : job.playbook === 'scheduled_audit' ? 'audit' : job.playbook];
  if (job.result && job.result.think && job.result.think !== 'off') bits.push('🧠 ' + job.result.think);
  if (r.goal) bits.push(r.goal.slice(0, 90));
  if (job.status === 'running' && r.total) bits.push((r.done || 0) + '/' + r.total);
  if (r.text) bits.push(r.text.replace(/[*_`#>]/g, '').split('\n').map((x) => x.trim()).filter(Boolean)[0].slice(0, 120));
  return bits.join(' · ');
}
// what an agent run was held to (the server records it), and what its report claims without support
function _jobRules(r) {
  const say = (s, v) => { let out = window.ndI18n ? window.ndI18n.t(s) : s; Object.keys(v || {}).forEach((k) => { out = out.split('{' + k + '}').join(v[k]); }); return out; };
  const LORE = { lore: 'stick to my lore', gaps: 'fill gaps', inventive: 'inventive', wild: 'wild' };
  const o = r.options, c = r.evidence_check, lines = [];
  if (o) {
    const parts = [say('Think') + ': ' + (o.think === 'off' ? say('Off') : o.think)];
    if (o.intent === 'create') parts.push(say('new material allowed'), say('Lore') + ': ' + say(LORE[o.creativity] || o.creativity));
    else parts.push(say('facts only'));
    lines.push(say('Used') + ': ' + parts.join(' · '));
  }
  if (c) {
    if (c.no_sources) lines.push('⚠ ' + say('Nothing in your sources was read for this answer. Treat its facts as unchecked.'));
    if (c.cites_none) lines.push('⚠ ' + say('This answer cites none of the passages read. Treat its facts as unchecked.'));
    if (c.uncited_count) lines.push('⚠ ' + say('Statements that name a source but cite none: {n}.', { n: c.uncited_count }));
    if ((c.unknown || []).length) lines.push('⚠ ' + say('Labels that match no source: {list}.', { list: c.unknown.join(', ') }));
    if ((c.generated || []).length) lines.push('⚠ ' + say("Cites text the AI wrote earlier, which is not your world's own: {list}.", { list: c.generated.join(', ') }));
  }
  return lines;
}
function _jobDetails(job) {
  const r = job.result || {};
  const box = document.createElement('div');
  box.style.cssText = 'margin:.2rem 0 .3rem 1rem;padding-left:.5rem;border-left:2px solid var(--border);font-size:.74rem;color:var(--text-dim)';
  const add = (t) => { const d = document.createElement('div'); d.textContent = t; box.appendChild(d); };
  if (job.error) add('Error: ' + job.error);
  if (job.playbook === 'fill_thin' && window.wbThin) { window.wbThin.itemLines(job).forEach(add); return box; }
  if ((job.playbook === 'create_batch' || job.playbook === 'long_text') && window.wbBatch) { window.wbBatch.itemLines(job).forEach(add); if (!box.childNodes.length) add('No items yet.'); return box; }
  if (r.goal && job.playbook !== 'agent') add('Goal: ' + r.goal);
  if (job.playbook === 'agent') _jobRules(r).forEach((line) => { const d = document.createElement('div'); d.setAttribute('data-i18n-skip', ''); d.textContent = line; box.appendChild(d); });
  if (r.text) {
    const body = document.createElement('div');
    body.style.cssText = 'white-space:pre-wrap;margin:.3rem 0;padding:.4rem .5rem;border:1px solid var(--border);border-radius:4px;color:var(--text);max-height:340px;overflow:auto';
    body.textContent = r.text;
    box.appendChild(body);
    const bar = document.createElement('div');
    bar.style.cssText = 'display:flex;gap:.4rem;margin-bottom:.3rem';
    const mk = (label, fn) => { const b = document.createElement('button'); b.type = 'button'; b.className = 'new-chat-btn'; b.style.cssText = 'margin:0;padding:.15rem .45rem'; b.textContent = label; b.onclick = fn; bar.appendChild(b); };
    mk('Copy', () => { try { navigator.clipboard.writeText(r.text); } catch (e) { /* no clipboard */ } });
    mk('Save to Reports', async (ev) => {
      const pid = wbProjectId();
      if (!pid) return;
      ev.target.disabled = true;
      await fetch('/api/ai/projects/' + pid + '/artifacts', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ kind: 'playbook', title: job.playbook.replace(/_/g, ' ') + (r.goal ? ': ' + r.goal.slice(0, 70) : ''), body: r.text, citations: r.citations || [] }) });
      ev.target.textContent = 'Saved'; loadProjectReports(pid);
    });
    box.appendChild(bar);
  }
  if (r.citations && r.citations.length && r.text) add('Evidence: ' + r.citations.map((c) => '[' + c.id + '] ' + c.title).join(' · '));
  (r.log || []).forEach((l) => {
    if (window.wbFiles && (l.file || l.script)) {
      const d = document.createElement('div');
      d.innerHTML = window.wbFiles.logHtml(job.project_id || wbProjectId(), l);
      box.appendChild(d);
    } else add(l.step + '. ' + l.action + (l.summary ? ' — ' + l.summary : ''));
  });
  if (r.staged && r.staged.length) add('Staged drafts: ' + r.staged.map((id) => '#' + id).join(', ') + (r.applied && r.applied.length ? ' (applied: ' + r.applied.map((id) => '#' + id).join(', ') + ')' : ''));
  if (r.findings != null) add('Findings: ' + r.findings + ' (' + (r.rule_findings || 0) + ' by rules, ' + (r.model_findings || 0) + ' by the model)' + (r.model_note ? ' — ' + r.model_note : ''));
  if (r.pieces_in_world) add(wbText(r.compared ? 'Read {done} of {total} piece(s), then compared across pieces.' : 'Read {done} of {total} piece(s).', { done: r.pieces_scanned != null ? r.pieces_scanned : r.done || 0, total: r.pieces_in_world }));
  if (r.unread_pieces) add(wbText('{n} piece(s) could not be read: the model gave no usable answer.', { n: r.unread_pieces }));
  if (r.rejected_findings) add(wbText('{n} serious finding(s) did not hold up when asked again and were dropped.', { n: r.rejected_findings }));
  if (r.unconfirmed_findings) add(wbText('{n} serious finding(s) could not be confirmed and are marked medium.', { n: r.unconfirmed_findings }));
  if (r.truncated) add(wbText('The world is larger than a quick audit reads: use the full audit for the rest.'));
  if (!box.childNodes.length) add('No details recorded.');
  return box;
}
async function loadProjectJobs(pid, valid) {
  const box = document.getElementById('project-job-list');
  const editor = document.getElementById('project-playbook-editor');
  clearTimeout(_jobPoll);
  if (!pid) {
    editor.style.display = 'none';
    box.replaceChildren();
    return;
  }
  wbShowSection(editor);
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' });
    const d = await r.json();
    if ((valid && !valid()) || wbProjectId() !== pid) return false;
    if (!r.ok) throw new Error(d.detail || 'Could not load jobs');
    // keep the details that were open across a refresh
    const open = new Set(Array.from(box.querySelectorAll('[data-job][data-open="1"]')).map((e) => e.dataset.job));
    box.replaceChildren();
    const jobs = d.jobs || [];
    if (window.wbSetProjectAttention && Number.isFinite(Number(d.active_jobs))) window.wbSetProjectAttention(pid, 'jobs', Number(d.active_jobs));
    // tell the person when something they started has finished
    window._wbJobStates = window._wbJobStates || {};
    jobs.forEach((j) => {
      const was = window._wbJobStates[j.id];
      if (was && ['pending', 'generating', 'running'].includes(was) && !['pending', 'generating', 'running'].includes(j.status)) {
        const what = j.playbook === 'entity_step' ? 'The Entities tab step' : j.playbook === 'create_batch' ? 'The batch' : j.playbook === 'long_text' ? 'The long text' : j.playbook === 'agent' ? 'The agent' : j.playbook === 'deep_audit' ? 'The deep audit' : j.playbook === 'media_read' ? 'The media read' : j.playbook === 'scheduled_audit' ? 'The audit' : 'The ' + j.playbook.replace(/_/g, ' ') + ' playbook';
        wbToast(what + (['failed', 'error'].includes(j.status) ? ' failed.' : j.status === 'cancelled' ? ' was cancelled.' : ' finished.'), ['failed', 'error'].includes(j.status));
      }
      window._wbJobStates[j.id] = j.status;
    });
    jobs.slice(0, 20).forEach((job) => {
      const wrap = document.createElement('div');
      wrap.dataset.job = job.id;
      const row = document.createElement('div');
      row.style.cssText = 'margin:.25rem 0;display:flex;align-items:flex-start;gap:.35rem';
      const text = document.createElement('span');
      text.style.cssText = 'flex:1;cursor:pointer';
      text.textContent = _jobLine(job);
      text.title = 'Show or hide the details';
      row.appendChild(text);
      const btn = (label, fn) => {
        const b = document.createElement('button');
        b.type = 'button'; b.className = 'new-chat-btn'; b.style.cssText = 'margin:0;padding:.15rem .35rem';
        b.textContent = label; b.onclick = fn; row.appendChild(b);
      };
      // an agent or audit job is 'running'; a playbook is 'pending' / 'generating': all of them can be stopped
      if (['pending', 'generating', 'running'].includes(job.status)) {
        btn('Cancel', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/cancel', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
      }
      if (job.status === 'interrupted' && job.playbook === 'agent') {
        btn('Continue…', async () => {
          const pending = (job.result && job.result.state && job.result.state.pending_action) ? ' The server stopped during a possible write; continuing tells the agent to verify it before repeating.' : '';
          if (!confirm('Continue this agent from its saved checkpoint?' + pending)) return;
          await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', { method: 'POST', credentials: 'same-origin' });
          await loadProjectJobs(pid);
        });
      }
      if (job.playbook === 'agent') btn(job.status === 'waiting' ? 'Answer its question' : 'Open investigation', () => { location.href = '/workbench/investigate?project=' + pid + '&job=' + job.id; });
      if (job.playbook === 'scheduled_audit') {
        if (job.status === 'running') btn('Pause', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/pause', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
        if (job.status === 'paused' || job.status === 'interrupted') {
          btn('Continue', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
          btn('Cancel', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/cancel', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
        }
      }
      if (job.playbook === 'create_batch' || job.playbook === 'long_text') {
        if (window.wbBatch && window.wbBatch.canContinue(job)) btn('Continue', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
      } else if (job.playbook === 'fill_thin') {
        if (window.wbThin && window.wbThin.canContinue(job)) btn('Continue', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
      } else if ((job.status === 'cancelled' || job.status === 'error') && !['agent', 'deep_audit', 'media_read', 'entity_step', 'scheduled_audit'].includes(job.playbook)) {
        btn('Restart', async () => { await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', { method: 'POST', credentials: 'same-origin' }); await loadProjectJobs(pid); });
      }
      wrap.appendChild(row);
      const toggle = () => {
        const shown = wrap.querySelector('[data-details]');
        if (shown) { shown.remove(); wrap.dataset.open = '0'; return; }
        const det = _jobDetails(job); det.dataset.details = '1'; wrap.appendChild(det); wrap.dataset.open = '1';
      };
      text.onclick = toggle;
      if (open.has(String(job.id))) toggle();
      box.appendChild(wrap);
    });
    if (!jobs.length) box.textContent = 'No jobs yet.';
    // while something runs, look again every few seconds
    if (jobs.some((j) => ['pending', 'generating', 'running'].includes(j.status))) {
      _jobPoll = setTimeout(() => {
        if (wbProjectId() === pid && document.querySelector("#project-workbench-tabs [data-wb-panel='plan'][aria-selected='true']")) loadProjectJobs(pid);
      }, 3000);
    }
    return true;
  } catch (_) {
    if (valid && !valid()) return false;
    box.textContent = 'Could not load jobs';
    return false;
  }
}

async function runProjectPlaybook(name) {
  const pid = wbProjectId();
  if (!pid) return;
  const goalBox = document.getElementById('project-playbook-goal');
  const r = await fetch('/api/ai/projects/' + pid + '/playbooks/' + encodeURIComponent(name) + '/run', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify({ goal: goalBox ? goalBox.value.trim() : '', think: wbThink(), preserve_thinking: wbPreserve() }),
  });
  if (wbProjectId() !== pid) return;
  if (!r.ok) {
    const d = await r.json().catch(() => ({}));
    alert(d.detail || 'Could not start playbook');
    return;
  }
  await loadProjectJobs(pid);
}

async function createProjectAgentPlan() {
  const pid = wbProjectId();
  if (!pid) return;
  const goal = prompt('What should the bounded plan accomplish?');
  if (!goal) return;
  const mode = document.getElementById('project-role-input').value || 'continuity_sweep';
  const r = await fetch('/api/ai/projects/' + pid + '/plan', {
    method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin',
    body:JSON.stringify({goal,mode})
  });
  const d = await r.json().catch(() => ({}));
  if (wbProjectId() !== pid) return;
  if (!r.ok) { alert(d.detail || 'Could not create plan'); return; }
  const box = document.getElementById('project-plan-box');
  box.style.display = '';
  box.replaceChildren();
  const list = document.createElement('ol');
  (d.plan.steps || []).forEach((step) => {
    const item = document.createElement('li');
    item.textContent = step.detail + ' (' + step.tool + ')';
    list.appendChild(item);
  });
  const approve = document.createElement('button');
  approve.type='button'; approve.className='save-chat-btn'; approve.textContent='Approve and run';
  approve.onclick=async()=>{
    const common={method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin'};
    const [rr,evidenceResponse,auditResponse]=await Promise.all([
      fetch('/api/ai/projects/'+pid+'/plan/execute',{...common,body:JSON.stringify({approved:true,goal})}),
      fetch('/api/ai/projects/'+pid+'/evidence',{...common,body:JSON.stringify({query:goal,limit:12})}),
      fetch('/api/ai/projects/'+pid+'/audit',{...common,body:'{}'}),
    ]);
    const [result,evidence,audit]=await Promise.all([
      rr.json().catch(()=>({})),
      evidenceResponse.json().catch(()=>({})),
      auditResponse.json().catch(()=>({}))
    ]);
    if (wbProjectId() !== pid) return;
    await fetch('/api/ai/projects/'+pid+'/artifacts',{...common,body:JSON.stringify({
      kind:mode,title:'Parallel research: '+goal,
      body:JSON.stringify({plan:result,evidence,audit}),
      citations:evidence.citations||[]
    })});
    box.textContent=result.ok?'Plan executed; review artifacts and staged changes.':(result.detail||'Plan execution failed');
  };
  box.append(list,approve);
}

async function loadProjectChanges(pid, valid) {
  if (!window.wbReview) {
    if (window.wbInvalidatePanelData) window.wbInvalidatePanelData('changes');
    return false;
  }
  const box = document.getElementById('project-change-list');
  const editor = document.getElementById('project-change-editor');
  if (!pid) { editor.style.display = 'none'; box.replaceChildren(); return; }
  wbShowSection(editor);
  if (!box.firstChild) box.textContent = 'Loading…';
  try {
    const ok = await wbReview.render(pid, box, () => (!valid || valid()) && wbProjectId() === pid);   // static/js/workbench-review.js
    return ok !== false;
  } catch (_) {
    if (valid && !valid()) return false;
    box.textContent = 'Could not load staged changes';
    return false;
  }
}

async function applyProjectChange(pid, cid) {
  await fetch('/api/ai/projects/' + pid + '/changes/' + cid + '/apply', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: '{}',
  });
  await loadProjectChanges(pid);
}

async function undoProjectChange(pid, cid) {
  await fetch('/api/ai/projects/' + pid + '/changes/' + cid + '/undo', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: '{}',
  });
  await loadProjectChanges(pid);
}

function im_is_image(u) { return /\.(jpe?g|png|webp|avif|gif)(\?|$)/i.test(u || ''); }

async function loadProjectMedia(pid, valid) {
  const box = document.getElementById('project-media-list');
  const editor = document.getElementById('project-media-editor');
  if (!pid) { editor.style.display = 'none'; box.replaceChildren(); return; }
  wbShowSection(editor);
  box.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/media', { credentials: 'same-origin' });
    const d = await r.json();
    if ((valid && !valid()) || wbProjectId() !== pid) return false;
    if (!r.ok) throw new Error(d.detail || 'Could not load media artifacts');
    box.replaceChildren();
    (d.media || []).slice(0, 12).forEach((item) => {
      const row = document.createElement('div');
      row.style.cssText = 'display:flex;align-items:flex-start;gap:.35rem;margin:.25rem 0';
      // a picture shows as a thumbnail; a click opens it in the lightbox at full resolution
      if (item.file_url && /\.(jpe?g|png|webp|avif|gif)(\?|$)/i.test(item.file_url)) {
        const im = document.createElement('img');
        im.src = item.file_url; im.alt = item.title || 'Generated image'; im.loading = 'lazy';
        im.style.cssText = 'width:72px;height:72px;object-fit:cover;border-radius:4px;border:1px solid var(--border);cursor:zoom-in;flex:none';
        im.title = 'Open full size';
        im.onclick = () => { if (typeof openLightbox === 'function') openLightbox(item.file_url, item.title || ''); else window.open(item.file_url, '_blank'); };
        row.appendChild(im);
      }
      const text = document.createElement('span');
      text.style.cssText = 'flex:1';
      text.textContent = item.status + ' · ' + item.kind + ' · ' + item.title + (item.file_url && !im_is_image(item.file_url) ? ' — ' + item.file_url : '');
      row.appendChild(text);
      const del = document.createElement('button');
      del.type = 'button'; del.className = 'session-del'; del.textContent = '✕'; del.title = 'Delete media artifact';
      del.onclick = () => deleteProjectMedia(pid, item.id);
      row.appendChild(del);
      if (item.kind === 'image' || item.kind === 'video') {
        const regen = document.createElement('button');
        regen.type = 'button'; regen.className = 'new-chat-btn'; regen.style.cssText = 'margin:0;padding:.15rem .35rem';
        regen.textContent = 'Regenerate';
        regen.onclick = async () => {
          await fetch('/api/ai/projects/' + pid + '/media/' + item.id + '/regenerate', {
            method:'POST', headers:{'Content-Type':'application/json'}, credentials:'same-origin', body:'{}'
          });
          await loadProjectMedia(pid);
        };
        row.appendChild(regen);
      }
      const attach = document.createElement('button');
      attach.type = 'button'; attach.className = 'new-chat-btn'; attach.style.cssText = 'margin:0;padding:.15rem .35rem';
      attach.textContent = 'Attach';
      attach.onclick = async () => {
        const kind = prompt('Attachment kind: entity, quest, session, fact, gallery or handout');
        const ref = kind ? prompt(kind === 'gallery' || kind === 'handout' ? 'URL or identifier' : 'World object ID') : '';
        if (!kind || !ref) return;
        await fetch('/api/ai/projects/' + pid + '/media/' + item.id + '/attach', {
          method:'POST', headers:{'Content-Type':'application/json'}, credentials:'same-origin',
          body:JSON.stringify({kind,ref})
        });
        await loadProjectMedia(pid);
      };
      row.appendChild(attach);
      box.appendChild(row);
    });
    if (!(d.media || []).length) box.textContent = 'No media artifacts yet.';
    return true;
  } catch (_) {
    if (valid && !valid()) return false;
    box.textContent = 'Could not load media artifacts';
    return false;
  }
}

async function deleteProjectMedia(pid, mid) {
  await fetch('/api/ai/projects/' + pid + '/media/' + mid + '/delete', {
    method: 'POST',
    credentials: 'same-origin',
  });
  await loadProjectMedia(pid);
}


// A panel that has just loaded is shown only when its tab is the one open: an applied change reloads Drafts & Changes while the GM is in the chat
function wbShowSection(editor) {
  const tab = document.querySelector("#project-workbench-tabs [data-wb-panel][aria-selected='true']");
  editor.style.display = editor.dataset.wbSection === (tab ? tab.dataset.wbPanel : 'chat') ? '' : 'none';
}

async function showProjectWorkbenchPanel(name) {
  const secondary = document.getElementById('wb-secondary-panels');
  const fromSecondary = !!(secondary && secondary.contains(document.activeElement));
  try { history.replaceState(null, '', '#' + name); } catch (_) {}
  if (window.wbCloseMorePanels) window.wbCloseMorePanels();
  // the button that was pressed is hidden with its menu: the focus goes back at once, not when the panel has loaded
  if (fromSecondary) {
    requestAnimationFrame(() => {
      const more = document.getElementById('wb-more-panels');
      const menu = document.getElementById('wb-menu-btn');
      const target = more && more.getClientRects().length ? more : menu && menu.getClientRects().length ? menu : null;
      if (target) target.focus();
    });
  }
  document.querySelectorAll('[data-wb-section]').forEach((panel) => {
    panel.style.display = panel.dataset.wbSection === name ? '' : 'none';
  });
  document.querySelectorAll('#project-workbench-tabs [data-wb-panel]').forEach((button) => {
    button.setAttribute('aria-selected', button.dataset.wbPanel === name ? 'true' : 'false');
    button.style.outline = button.dataset.wbPanel === name ? '1px solid var(--neon)' : '';
  });
  const more = document.getElementById('wb-more-panels');
  const active = document.querySelector("#project-workbench-tabs [data-wb-panel='" + name + "'][data-wb-secondary]");
  if (more) {
    more.classList.toggle('wb-nav-more-active', !!active);
    if (window.wbSyncMoreLabel) window.wbSyncMoreLabel(name);
  }
  if (window.wbLoadPanel) {
    const panel = name === 'entities' ? document.getElementById('wb-ent') : null;
    const controls = panel && !window.wbEntities ? Array.from(panel.querySelectorAll('button,input,select,textarea')).filter((control) => !control.disabled) : [];
    if (panel && controls.length) {
      panel.classList.add('wb-panel-loading');
      panel.setAttribute('aria-busy', 'true');
      controls.forEach((control) => { control.dataset.wbLoadingDisabled = '1'; control.disabled = true; });
    }
    let loadFailed = false;
    try { await window.wbLoadPanel(name); }
    catch (_) { loadFailed = true; }
    finally {
      if (panel) {
        panel.classList.remove('wb-panel-loading');
        panel.removeAttribute('aria-busy');
        controls.forEach((control) => { if (control.dataset.wbLoadingDisabled) { delete control.dataset.wbLoadingDisabled; control.disabled = false; } });
      }
    }
    if (loadFailed) return;
  }
  if (window.wbLoadPanelData) await window.wbLoadPanelData(name, name === 'plan');
  if (name === 'entities' && window.wbEntities) window.wbEntities.shown();
}


// ── Read entity media: how much of the entities' pictures and recordings is read, and a button that reads more (a background job) ──
async function loadMediaCoverage(pid) {
  const line = document.getElementById('project-media-read-count');
  if (!line || !window.wbMedia) return;
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/media/coverage', { credentials: 'same-origin' });
    const d = await r.json();
    if (wbProjectId() !== pid) return;
    line.textContent = r.ok ? 'Entity media: ' + wbMedia.coverageLine(d) : (d.detail || 'Could not count the media');
    const btn = document.getElementById('project-media-read-btn');
    if (btn) btn.disabled = !r.ok || !(d.pending > 0) || d.policy_allows === false;
  } catch (_) { line.textContent = 'Could not count the media'; }
}

async function readEntityMedia() {
  const pid = wbProjectId();
  if (!pid || !window.wbMedia) return;
  const status = document.getElementById('project-media-read-status');
  const max = wbMedia.perRun(document.getElementById('project-media-read-max').value, 25, 100);
  status.textContent = 'Starting…';
  const r = await fetch('/api/ai/projects/' + pid + '/media/read', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify({ max_items: max }),
  });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) { status.textContent = d.detail || 'Could not start reading the media'; return; }
  if (!d.job_id) { status.textContent = d.message || 'Nothing left to read.'; loadMediaCoverage(pid); return; }
  loadProjectJobs(pid);
  for (let i = 0; i < 900; i++) {
    await new Promise((res) => setTimeout(res, 2000));
    if (wbProjectId() !== pid) return;
    const jr = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' }).then((x) => x.json()).catch(() => ({}));
    const job = (jr.jobs || []).find((j) => j.id === d.job_id);
    if (!job) return;
    status.textContent = wbMedia.progressLine(job);
    if (job.status !== 'running') { loadProjectJobs(pid); loadMediaCoverage(pid); return; }
  }
}
