let history = [];
let activeModel = "";
let _presets = [];
let _chatPresetOptions = {};
let _chatPresetSystemExtra = '';
const chatAttachments = ndAiAttachments(document.getElementById('ai-attach-list'), document.getElementById('ai-jobs-panel'), () => {
  document.getElementById('ai-send').disabled = chatAttachments.hasPending();
});
let activeReader = null;
let currentSessionId = null;
// Spans BOTH the RAG lookup (buildChatMessagesWithContext, the "⏳ Finding
// lore…" phase) and the /api/ai/stream fetch that follows it — activeReader
// alone only exists once the stream fetch has already returned, so Stop
// used to be a no-op during the (often slower, if a vault vector-search
// embed call is involved) lore-lookup phase, and nothing guarded against a
// second sendMessage() call landing in that same window either.
let _sendController = null;

function stopStream() {
  if (_sendController) _sendController.abort();
  if (activeReader) activeReader.cancel();
}

// ── Chat history ──────────────────────────────────────────────────────────────

async function loadSessions(autoLoadLatest = false) {
  const el = document.getElementById('session-list');
  try {
    const r = await fetch('/api/ai/sessions');
    const d = await r.json();
    el.innerHTML = '';
    // Chats in a project are listed under it in the Projects section, not
    // here — the main History list is the ungrouped ones.
    const ungrouped = d.sessions.filter((s) => !s.project_id);
    if (!ungrouped.length) {
      el.textContent = 'No saved chats yet.';
      return;
    }
    for (const s of ungrouped) {
      const item = document.createElement('div');
      item.className = 'session-item';
      item.id = 'session-' + s.id;

      const link = document.createElement('button');
      link.className = 'session-link' + (s.id === currentSessionId ? ' active' : '');
      link.textContent = s.title;
      link.title = s.title;
      link.onclick = () => loadSession(s.id, link);

      const move = document.createElement('button');
      move.className = 'session-del';
      move.textContent = '📁';
      move.title = 'Move to a project';
      move.onclick = (e) => { e.stopPropagation(); openProjectMove(s.id); };

      const del = document.createElement('button');
      del.className = 'session-del';
      del.textContent = '✕';
      del.title = 'Delete chat';
      del.onclick = (e) => { e.stopPropagation(); deleteSession(s.id, item); };

      item.appendChild(link);
      item.appendChild(move);
      item.appendChild(del);
      el.appendChild(item);
    }
    if (autoLoadLatest && !currentSessionId && ungrouped.length) {
      const latest = ungrouped[0];
      const link = el.querySelector('.session-link');
      loadSession(latest.id, link);
    }
  } catch(_) {
    el.textContent = '✗ Unavailable';
  }
}

async function autoSave() {
  if (!history.length) return;
  try {
    const r = await fetch('/api/ai/sessions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ session_id: currentSessionId, messages: history, project_id: _activeProjectId || null })
    });
    const d = await r.json();
    currentSessionId = d.id;
    loadSessions();
  } catch(_) {}
}

async function loadSession(id, linkEl) {
  try {
    const r = await fetch('/api/ai/sessions/' + id);
    const d = await r.json();
    currentSessionId = d.id;
    history = d.messages;
    setActiveProject(d.project_id || null);
    const box = document.getElementById('ai-messages');
    box.innerHTML = '';
    for (const m of d.messages) {
      addMessage(m.role, m.content, false);
    }
    box.scrollTop = box.scrollHeight;
    document.querySelectorAll('.session-link').forEach(l => l.classList.remove('active'));
    if (linkEl) linkEl.classList.add('active');
  } catch(e) {
    alert('Failed to load session: ' + e.message);
  }
}

async function deleteSession(id, itemEl) {
  if (!confirm('Delete this chat?')) return;
  try {
    await fetch('/api/ai/sessions/' + id, { method: 'DELETE' });
    if (currentSessionId === id) {
      currentSessionId = null;
      history = [];
      const box = document.getElementById('ai-messages');
      box.innerHTML = '';
      addMessage('assistant', 'Chat cleared — ask me anything about your world.', false);
    }
    itemEl.remove();
    loadProjects();
    const el = document.getElementById('session-list');
    if (!el.children.length) el.textContent = 'No saved chats yet.';
  } catch(e) {
    alert('Failed to delete: ' + e.message);
  }
}

function newChat() {
  if (history.length && !currentSessionId) autoSave();
  currentSessionId = null;
  setActiveProject(null);
  history = [];
  const box = document.getElementById('ai-messages');
  box.innerHTML = '';
  addMessage('assistant', 'New chat started — ask me anything about your world.', false);
  document.querySelectorAll('.session-link').forEach(l => l.classList.remove('active'));
  const ctxEl = document.getElementById('ctx-status');
  ctxEl.style.color = 'var(--text-dim)';
  ctxEl.textContent = '○ Ready';
}

// ── Projects (the sidebar's Projects section) ────────────────────────────────
// A project groups chats and carries notes that ride into every chat's
// system prompt (buildChatMessagesWithContext appends them the same way it
// does chat-preset system extras). The server honors project_id on a save
// only when the save CREATES the chat row; moving an existing chat goes
// through POST /api/ai/sessions/{id}/project, so a stale replayed save can
// never undo a move. Deleting a project keeps its chats, just ungrouped.

let _projects = [];
let _activeProjectId = null;
let _activeProjectNotes = '';
const _openProjects = new Set();
let _projectsLoadedOnce = false;
let _projectWorkbenchPoll = null;

function _findProject(id) { return _projects.find((p) => p.id === id) || null; }

function setActiveProject(pid) {
  _activeProjectId = pid || null;
  const p = _findProject(_activeProjectId);
  _activeProjectNotes = p ? (p.notes || '') : '';
  _projectFilesCache = null;   // the files' text is fetched again for the next message
  _projectSourcesCache = null;
  const source = new URLSearchParams(location.search).get('source');
  if (pid && source && !_workbenchEntrySourcesAdded.has(pid + ':' + source)) {
    _workbenchEntrySourcesAdded.add(pid + ':' + source);
    const parts = source.split(':');
    if (parts.length === 2 && ['entity','quest','fact','session','rule'].includes(parts[0]) && /^\d+$/.test(parts[1])) {
      fetch('/api/ai/projects/' + pid + '/sources', {
        method:'POST', headers:{'Content-Type':'application/json'}, credentials:'same-origin',
        body:JSON.stringify({kind:parts[0],ref:parts[1],pinned:true})
      }).catch(() => {});
    }
  }
}

// ── Project files ─────────────────────────────────────────────────────────────
// Text files (txt, md, html, json, csv, pdf, docx ...) attached to a project: the server keeps only their text, and it rides into the system prompt
// of every chat in the project, after the notes, up to PROJECT_FILES_BUDGET characters (what does not fit is named, so the model knows it is missing).
const PROJECT_FILES_BUDGET = 60000;
const PROJECT_FILE_ACCEPT = '.txt,.md,.markdown,.html,.htm,.json,.jsonl,.csv,.tsv,.xml,.yaml,.yml,.toml,.ini,.log,.rst,.tex,.srt,.vtt,.pdf,.docx,text/*';
let _projectFilesCache = null;   // { id, files: [{name, text}] } for the active project
let _projectSourcesCache = null;
const _workbenchEntrySourcesAdded = new Set();

async function _projectFilesContext(signal) {
  if (!_activeProjectId) return '';
  const p = _findProject(_activeProjectId);
  if (!p || !(p.files || []).length) return '';
  if (!_projectFilesCache || _projectFilesCache.id !== _activeProjectId) {
    try {
      const r = await fetch('/api/ai/projects/' + _activeProjectId + '/files', { signal });
      const d = await r.json();
      _projectFilesCache = { id: _activeProjectId, files: d.files || [] };
    } catch (e) {
      if (e.name === 'AbortError') throw e;
      return '';
    }
  }
  let left = PROJECT_FILES_BUDGET;
  const parts = [];
  const skipped = [];
  for (const f of _projectFilesCache.files) {
    const text = f.text || '';
    if (left < 500) { skipped.push(f.name); continue; }
    const head = '### File: ' + f.name + '\n';
    if (text.length + head.length <= left) {
      parts.push(head + text);
      left -= text.length + head.length;
    } else {
      parts.push(head + text.slice(0, left - head.length) + '\n[… cut here: the rest does not fit]');
      left = 0;
    }
  }
  let out = '\n\nProject files (reference material attached to this project; use it when it is relevant):\n\n' + parts.join('\n\n');
  if (skipped.length) out += '\n\n(Not included, there was no room: ' + skipped.join(', ') + ')';
  return out;
}

async function addProjectFiles(p, fileList) {
  const files = [...fileList];
  if (!files.length) return;
  const errors = [];
  let done = 0;
  const label = (n) => { const b = document.getElementById('project-add-' + p.id); if (b) b.textContent = n; };
  for (const f of files) {
    label('Reading ' + (++done) + '/' + files.length + '…');
    const fd = new FormData();
    fd.append('file', f, f.name);
    try {
      const r = await fetch('/api/ai/projects/' + p.id + '/files', { method: 'POST', body: fd });
      if (!r.ok) {
        let why = 'HTTP ' + r.status;
        try { const d = await r.json(); if (d.detail) why = d.detail; } catch (_) {}
        errors.push(f.name + ': ' + why);
      }
    } catch (e) {
      errors.push(f.name + ': ' + e.message);
    }
  }
  _projectFilesCache = null;
  await loadProjects();
  if (errors.length) alert(errors.join('\n'));
}

async function loadProjectSources(pid) {
  const editor = document.getElementById('project-source-editor');
  const list = document.getElementById('project-source-list');
  if (!pid) {
    editor.style.display = 'none';
    list.replaceChildren();
    return;
  }
  editor.style.display = '';
  list.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/sources', { credentials: 'same-origin' });
    const d = await r.json();
    if (!r.ok) throw new Error(d.detail || 'Could not load sources');
    _projectSourcesCache = { id: pid, sources: d.sources || [] };
    renderProjectSources();
  } catch (e) {
    list.textContent = 'Could not load sources';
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
    const text = document.createElement('span');
    text.style.cssText = 'flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap';
    text.textContent = (s.pinned ? '📌 ' : '') + s.title + ' (' + s.kind + ', ' + (s.status || 'live') + ')';
    text.title = s.excerpt || s.title;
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
    row.append(text, pin, include, refresh, del); list.appendChild(row);
  });
}

async function updateProjectSource(id, patch) {
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources/' + id, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify(patch),
  });
  if (r.ok) {
    const d = await r.json();
    _projectSourcesCache.sources = d.sources || [];
    renderProjectSources();
  }
}

async function deleteProjectSource(id) {
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources/' + id + '/delete', {
    method: 'POST',
    credentials: 'same-origin',
  });
  if (r.ok) {
    const d = await r.json();
    _projectSourcesCache.sources = d.sources || [];
    renderProjectSources();
  }
}

async function addProjectSource() {
  if (!_projectSourcesCache) return;
  const kind = document.getElementById('project-source-kind').value;
  const ref = document.getElementById('project-source-ref').value.trim();
  if (!ref) return;
  const pid = _projectSourcesCache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/sources', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: JSON.stringify({ kind, ref }),
  });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) {
    alert(d.detail || 'Could not add source');
    return;
  }
  document.getElementById('project-source-ref').value = '';
  _projectSourcesCache.sources = d.sources || [];
  renderProjectSources();
}

async function loadProjectSchedule(pid) {
  const editor=document.getElementById('project-schedule-editor');
  if(!pid){editor.style.display='none';return;}
  editor.style.display='';
  try{
    const r=await fetch('/api/ai/projects/'+pid+'/schedule',{credentials:'same-origin'});
    const d=await r.json();
    document.getElementById('project-schedule-enabled').checked=!!d.enabled;
    document.getElementById('project-schedule-mode').value=d.mode||'refresh';
    document.getElementById('project-schedule-hours').value=d.interval_hours||24;
  }catch(_){}
}

async function saveProjectSchedule(){
  if(!_projectSourcesCache)return;
  const pid=_projectSourcesCache.id;
  await fetch('/api/ai/projects/'+pid+'/schedule',{
    method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin',
    body:JSON.stringify({
      enabled:document.getElementById('project-schedule-enabled').checked,
      mode:document.getElementById('project-schedule-mode').value,
      interval_hours:Number(document.getElementById('project-schedule-hours').value)||24
    })
  });
  await loadProjectSchedule(pid);
}

async function retrieveProjectEvidence() {
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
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
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
  const box = document.getElementById('project-audit-list');
  box.textContent = 'Auditing…';
  const r = await fetch('/api/ai/projects/' + pid + '/audit', {
    method:'POST', headers:{'Content-Type':'application/json'}, credentials:'same-origin', body:'{}'
  });
  const d = await r.json().catch(() => ({}));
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
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
  statusEl.textContent = label + ' starting…';
  const r = await fetch('/api/ai/projects/' + pid + path, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(body),
  });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) { statusEl.textContent = d.detail || (label + ' failed to start'); return; }
  loadProjectJobs(pid);
  for (let i = 0; i < 900; i++) {
    await new Promise((res) => setTimeout(res, 2000));
    if (!_projectSourcesCache || _projectSourcesCache.id !== pid) return;
    const jr = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' }).then((x) => x.json()).catch(() => ({}));
    const job = (jr.jobs || []).find((j) => j.id === d.job_id);
    if (!job) return;
    const res = job.result || {};
    if (job.status === 'running') {
      statusEl.textContent = label + ' running… ' + (res.done || 0) + '/' + (res.total || '?');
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
function runProjectDeepAudit() { _runProjectJob('/audit/deep', {}, 'Deep audit', document.getElementById('project-audit-list')); }
function runProjectAgent() {
  const goal = (document.getElementById('project-agent-goal').value || '').trim();
  const el = document.getElementById('project-agent-status');
  if (!goal) { el.textContent = 'Write the agent a goal first.'; return; }
  _runProjectJob('/agent', { goal, max_steps: 6 }, 'Agent', el);
}

// The reports a project has produced (plans, agent runs, audits): newest first, each opens to its text, findings and citations.
async function loadProjectReports(pid) {
  const box = document.getElementById('project-report-list');
  if (!box) return;
  if (!pid) { box.replaceChildren(); return; }
  box.textContent = 'Loading…';
  let list = [];
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/artifacts', { credentials: 'same-origin' });
    list = (await r.json()).artifacts || [];
  } catch (_) { box.textContent = 'Could not load reports'; return; }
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
}

// Open the Workbench for this world: the project in use (else the first, else a new "World Workbench" one).
async function openWorkbench() {
  if (!_projects.length) await loadProjects();
  let p = _findProject(_activeProjectId) || _projects[0];
  if (!p) {
    try {
      const r = await fetch('/api/ai/projects', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'World Workbench', notes: '', instructions: {} }) });
      const d = await r.json();
      await loadProjects();
      p = _findProject(d.id);
    } catch (_) {}
  }
  if (!p) { alert('Could not open the World Workbench'); return; }
  setActiveProject(p.id);
  openProjectDialog(p);
}

async function loadProjectJobs(pid) {
  const box = document.getElementById('project-job-list');
  const editor = document.getElementById('project-playbook-editor');
  if (!pid) {
    editor.style.display = 'none';
    box.replaceChildren();
    return;
  }
  editor.style.display = '';
  box.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/jobs', { credentials: 'same-origin' });
    const d = await r.json();
    box.replaceChildren();
    (d.jobs || []).slice(0, 8).forEach((job) => {
      const row = document.createElement('div');
      row.style.cssText = 'margin:.25rem 0';
      const text = document.createElement('span');
      text.textContent = job.status + ' · ' + job.playbook + (job.result && job.result.text ? ' — ' + job.result.text.slice(0, 160) : '');
      row.appendChild(text);
      if (job.status === 'pending' || job.status === 'generating') {
        const cancel = document.createElement('button');
        cancel.type = 'button'; cancel.className = 'new-chat-btn'; cancel.style.cssText = 'margin:0 0 0 .35rem;padding:.15rem .35rem';
        cancel.textContent = 'Cancel';
        cancel.onclick = async () => {
          await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/cancel', {method:'POST',credentials:'same-origin'});
          await loadProjectJobs(pid);
        };
        row.appendChild(cancel);
      }
      if (job.status === 'cancelled' || job.status === 'error') {
        const restart = document.createElement('button');
        restart.type = 'button'; restart.className = 'new-chat-btn'; restart.style.cssText = 'margin:0 0 0 .35rem;padding:.15rem .35rem';
        restart.textContent = 'Restart';
        restart.onclick = async () => {
          await fetch('/api/ai/projects/' + pid + '/jobs/' + job.id + '/restart', {method:'POST',credentials:'same-origin'});
          await loadProjectJobs(pid);
        };
        row.appendChild(restart);
      }
      box.appendChild(row);
    });
    if (!(d.jobs || []).length) box.textContent = 'No playbook jobs yet.';
  } catch (_) {
    box.textContent = 'Could not load playbook jobs';
  }
}

async function runProjectPlaybook(name) {
  if (!_projectSourcesCache) return;
  const pid = _projectSourcesCache.id;
  const r = await fetch('/api/ai/projects/' + pid + '/playbooks/' + encodeURIComponent(name) + '/run', {
    method: 'POST',
    credentials: 'same-origin',
  });
  if (!r.ok) {
    const d = await r.json().catch(() => ({}));
    alert(d.detail || 'Could not start playbook');
    return;
  }
  await loadProjectJobs(pid);
}

async function createProjectAgentPlan() {
  if (!_projectSourcesCache) return;
  const goal = prompt('What should the bounded plan accomplish?');
  if (!goal) return;
  const pid = _projectSourcesCache.id;
  const mode = document.getElementById('project-role-input').value || 'continuity_sweep';
  const r = await fetch('/api/ai/projects/' + pid + '/plan', {
    method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin',
    body:JSON.stringify({goal,mode})
  });
  const d = await r.json().catch(() => ({}));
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
    await fetch('/api/ai/projects/'+pid+'/artifacts',{...common,body:JSON.stringify({
      kind:mode,title:'Parallel research: '+goal,
      body:JSON.stringify({plan:result,evidence,audit}),
      citations:evidence.citations||[]
    })});
    box.textContent=result.ok?'Plan executed; review artifacts and staged changes.':(result.detail||'Plan execution failed');
  };
  box.append(list,approve);
}

async function loadProjectChanges(pid) {
  const box = document.getElementById('project-change-list');
  const editor = document.getElementById('project-change-editor');
  if (!pid) { editor.style.display = 'none'; box.replaceChildren(); return; }
  editor.style.display = '';
  box.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/changes', { credentials: 'same-origin' });
    const d = await r.json();
    box.replaceChildren();
    (d.changes || []).slice(0, 12).forEach((change) => {
      const row = document.createElement('div');
      row.style.cssText = 'display:flex;align-items:flex-start;gap:.35rem;margin:.25rem 0';
      const text = document.createElement('span');
      text.style.cssText = 'flex:1';
      text.textContent = change.status + ' · ' + change.action + ' ' + change.kind + ' · ' + change.title;
      row.appendChild(text);
      if (change.status === 'draft') {
        const apply = document.createElement('button');
        apply.type = 'button'; apply.className = 'new-chat-btn'; apply.style.cssText = 'margin:0;padding:.15rem .35rem';
        apply.textContent = 'Apply';
        apply.onclick = () => applyProjectChange(pid, change.id);
        row.appendChild(apply);
      }
      if (change.status === 'applied') {
        const undo = document.createElement('button');
        undo.type = 'button'; undo.className = 'new-chat-btn'; undo.style.cssText = 'margin:0;padding:.15rem .35rem';
        undo.textContent = 'Undo';
        undo.onclick = () => undoProjectChange(pid, change.id);
        row.appendChild(undo);
      }
      box.appendChild(row);
    });
    if (!(d.changes || []).length) box.textContent = 'No staged world changes.';
  } catch (_) {
    box.textContent = 'Could not load staged changes';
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

async function loadProjectMedia(pid) {
  const box = document.getElementById('project-media-list');
  const editor = document.getElementById('project-media-editor');
  if (!pid) { editor.style.display = 'none'; box.replaceChildren(); return; }
  editor.style.display = '';
  box.textContent = 'Loading…';
  try {
    const r = await fetch('/api/ai/projects/' + pid + '/media', { credentials: 'same-origin' });
    const d = await r.json();
    box.replaceChildren();
    (d.media || []).slice(0, 12).forEach((item) => {
      const row = document.createElement('div');
      row.style.cssText = 'display:flex;align-items:flex-start;gap:.35rem;margin:.25rem 0';
      const text = document.createElement('span');
      text.style.cssText = 'flex:1';
      text.textContent = item.status + ' · ' + item.kind + ' · ' + item.title + (item.file_url ? ' — ' + item.file_url : '');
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
  } catch (_) {
    box.textContent = 'Could not load media artifacts';
  }
}

async function deleteProjectMedia(pid, mid) {
  await fetch('/api/ai/projects/' + pid + '/media/' + mid + '/delete', {
    method: 'POST',
    credentials: 'same-origin',
  });
  await loadProjectMedia(pid);
}

// The project's sources, ranked against this message: the server cuts every included source into passages, scores them by the question's words and sends
// back only the best passages as [S1], [S2] ... citations, so a big project costs its relevant paragraphs instead of its whole text.
async function _projectSourcesContext(signal, queryText) {
  _lastProjectCitations = [];
  if (!_activeProjectId) return '';
  const BUDGET = 20000;
  let cites = null;
  try {
    const r = await fetch('/api/ai/projects/' + _activeProjectId + '/evidence', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', signal,
      body: JSON.stringify({ query: queryText || '', limit: 8 }),
    });
    if (r.ok) cites = (await r.json()).citations || [];
  } catch (e) {
    if (e.name === 'AbortError') throw e;
  }
  if (!cites || !cites.length) return '';
  let used = 0, left = 0;
  const parts = [];
  cites.forEach((c) => {
    const head = '### [' + (c.kind || 'source') + '] ' + c.title + '\n';
    const room = BUDGET - used - head.length;
    if (room < 200) { left++; return; }
    const text = (c.excerpt || '').trim();
    const body = text ? (text.length > room ? text.slice(0, room) + '…' : text) : '(no text available)';
    used += head.length + body.length;
    parts.push({ id: c.id, source_id: c.source_id, title: c.title, text: head + body });
  });
  _lastProjectCitations = parts.map((p) => ({ id: p.id, source_id: p.source_id, title: p.title }));
  if (_lastProjectCitations.length) {
    ['ctx-status', 'ctx-status-mob', 'ctx-status-mob2'].forEach((id) => {
      const el = document.getElementById(id);
      if (el && el.textContent && !el.textContent.includes('source')) el.textContent += ' · ' + parts.length + ' project passage' + (parts.length > 1 ? 's' : '') + ' (' + _lastProjectCitations.map((c) => c.id).join(' ') + ')';
    });
  }
  let out = '\n\nProject evidence, the passages most relevant to this message (cite [S1], [S2], etc. when used):\n\n' + parts.map((p) => '[' + p.id + '] ' + p.text).join('\n\n');
  if (left) out += '\n\n(' + left + ' more matching source' + (left > 1 ? 's' : '') + ' did not fit)';
  return out;
}
let _lastProjectCitations = [];

async function deleteProjectFile(p, f) {
  if (!confirm('Remove “' + f.name + '” from the project?')) return;
  await fetch('/api/ai/projects/' + p.id + '/files/' + f.id + '/delete', { method: 'POST' });
  _projectFilesCache = null;
  await loadProjects();
}

async function loadProjects() {
  const el = document.getElementById('project-list');
  try {
    const r = await fetch('/api/ai/projects');
    const d = await r.json();
    _projects = d.projects || [];
    if (!_projectsLoadedOnce) {
      // First load: every project expanded, like Unsloth's.
      for (const p of _projects) _openProjects.add(p.id);
      _projectsLoadedOnce = true;
    } else {
      // Afterwards keep whatever the user collapsed (drop closed projects).
      for (const id of [..._openProjects]) if (!_findProject(id)) _openProjects.delete(id);
    }
    if (_activeProjectId) setActiveProject(_activeProjectId);
    renderProjects();
  } catch(_) {
    el.textContent = '✗ Unavailable';
  }
}

function renderProjects() {
  const el = document.getElementById('project-list');
  el.innerHTML = '';
  if (!_projects.length) {
    el.textContent = 'No projects yet.';
    return;
  }
  for (const p of _projects) {
    const open = _openProjects.has(p.id);
    const wrap = document.createElement('div');
    wrap.className = 'session-item';

    const head = document.createElement('button');
    head.className = 'session-link' + (p.id === _activeProjectId ? ' active' : '');
    head.style.textAlign = 'left';
    head.textContent = (open ? '▾ ' : '▸ ') + p.name + ' (' + p.chats.length + ')';
    head.title = 'Chats in “' + p.name + '” — its notes' + ((p.files || []).length ? ' and files' : '') + ' are added to every chat here';
    head.onclick = () => {
      if (open) _openProjects.delete(p.id); else _openProjects.add(p.id);
      renderProjects();
    };
    wrap.appendChild(head);

    const edit = document.createElement('button');
    edit.className = 'session-del';
    edit.textContent = '✎';
    edit.title = 'Rename / edit notes';
    edit.onclick = (e) => { e.stopPropagation(); openProjectDialog(p); };
    wrap.appendChild(edit);

    const del = document.createElement('button');
    del.className = 'session-del';
    del.textContent = '✕';
    del.title = 'Delete project (its chats are kept, just ungrouped)';
    del.onclick = async (e) => {
      e.stopPropagation();
      if (!confirm('Delete project “' + p.name + '”? Its chats are kept, just ungrouped.')) return;
      await fetch('/api/ai/projects/' + p.id, { method: 'DELETE' });
      if (_activeProjectId === p.id) setActiveProject(null);
      await Promise.all([loadProjects(), loadSessions()]);
    };
    wrap.appendChild(del);

    el.appendChild(wrap);

    if (!open) continue;
    if (!p.chats.length) {
      const none = document.createElement('div');
      none.style.cssText = 'padding:.15rem .4rem;opacity:.75';
      none.textContent = 'No chats';
      el.appendChild(none);
    }
    for (const c of p.chats) {
      const item = document.createElement('div');
      item.className = 'session-item';
      const link = document.createElement('button');
      link.className = 'session-link' + (c.id === currentSessionId ? ' active' : '');
      link.textContent = c.title;
      link.title = c.title;
      link.onclick = () => loadSession(c.id, link);
      const del2 = document.createElement('button');
      del2.className = 'session-del';
      del2.textContent = '✕';
      del2.title = 'Delete chat';
      del2.onclick = (e) => { e.stopPropagation(); deleteSession(c.id, item); };
      item.appendChild(link);
      item.appendChild(del2);
      el.appendChild(item);
    }
    for (const f of (p.files || [])) {
      const item = document.createElement('div');
      item.className = 'session-item';
      const label = document.createElement('span');
      label.className = 'session-link';
      label.style.cssText = 'cursor:default;opacity:.85';
      label.textContent = '📄 ' + f.name;
      label.title = f.name + ' — ' + f.size.toLocaleString() + ' characters; its text is added to every chat in this project';
      const delF = document.createElement('button');
      delF.className = 'session-del';
      delF.textContent = '✕';
      delF.title = 'Remove this file from the project';
      delF.onclick = (e) => { e.stopPropagation(); deleteProjectFile(p, f); };
      item.appendChild(label);
      item.appendChild(delF);
      el.appendChild(item);
    }
    const picker = document.createElement('input');
    picker.type = 'file';
    picker.multiple = true;
    picker.accept = PROJECT_FILE_ACCEPT;
    picker.style.display = 'none';
    picker.onchange = () => { const picked = [...picker.files]; picker.value = ''; addProjectFiles(p, picked); };
    el.appendChild(picker);
    const addb = document.createElement('button');
    addb.className = 'new-chat-btn';
    addb.id = 'project-add-' + p.id;
    addb.textContent = '+ Add files';
    addb.title = 'Attach text files (txt, md, html, json, csv, pdf, docx …): their text is added to every chat in this project';
    addb.onclick = () => picker.click();
    addb.ondragover = (e) => { e.preventDefault(); };
    addb.ondrop = (e) => { e.preventDefault(); addProjectFiles(p, e.dataTransfer.files); };
    el.appendChild(addb);
    const nb = document.createElement('button');
    nb.className = 'new-chat-btn';
    nb.textContent = '+ New chat here';
    nb.onclick = () => newChatInProject(p);
    el.appendChild(nb);
  }
}

function newChatInProject(p) {
  newChat();
  setActiveProject(p.id);
  document.getElementById('ai-messages').innerHTML = '';
  addMessage('assistant', 'New chat in “' + p.name + '” — its notes ride along in every message.', false);
}

let _projectDialogId = null;
function openProjectDialog(p) {
  _projectDialogId = p ? p.id : null;
  document.getElementById('project-dialog-title').textContent = p ? 'Edit project' : 'New project';
  document.getElementById('project-name-input').value = p ? p.name : '';
  document.getElementById('project-notes-input').value = p ? (p.notes || '') : '';
  const instructions = p && p.instructions ? p.instructions : {};
  document.getElementById('project-role-input').value = instructions.role || '';
  document.getElementById('project-write-policy-input').value = instructions.write_policy || 'propose_only';
  document.getElementById('project-goal-input').value = instructions.goal || '';
  document.getElementById('project-scope-input').value = instructions.scope || '';
  document.getElementById('project-source-policy-input').value = instructions.source_policy || 'world_plus_project';
  document.getElementById('project-output-policy-input').value = instructions.output_policy || 'report';
  document.getElementById('project-style-input').value = instructions.style || '';
  document.getElementById('project-player-boundary-input').value = instructions.player_boundary || 'separate';
  loadProjectSources(p ? p.id : null);
  loadProjectJobs(p ? p.id : null);
  loadProjectChanges(p ? p.id : null);
  loadProjectMedia(p ? p.id : null);
  loadProjectSchedule(p ? p.id : null);
  const auditEditor = document.getElementById('project-audit-editor');
  auditEditor.style.display = p ? '' : 'none';
  const tabs = document.getElementById('project-workbench-tabs');
  tabs.style.display = p ? 'flex' : 'none';
  if (p) showProjectWorkbenchPanel('sources');
  if (p) loadProjectReports(p.id);
  const ov = document.getElementById('project-dialog-overlay');
  ov.style.display = 'flex';
  document.getElementById('project-name-input').focus();
}

function showProjectWorkbenchPanel(name) {
  document.querySelectorAll('[data-wb-section]').forEach((panel) => {
    panel.style.display = panel.dataset.wbSection === name ? '' : 'none';
  });
  document.querySelectorAll('#project-workbench-tabs [data-wb-panel]').forEach((button) => {
    button.setAttribute('aria-selected', button.dataset.wbPanel === name ? 'true' : 'false');
    button.style.outline = button.dataset.wbPanel === name ? '1px solid var(--neon)' : '';
  });
}

function closeProjectDialog() {
  document.getElementById('project-dialog-overlay').style.display = 'none';
}

async function saveProjectDialog() {
  const name = document.getElementById('project-name-input').value.trim();
  const notes = document.getElementById('project-notes-input').value;
  const instructions = {
    role: document.getElementById('project-role-input').value,
    goal: document.getElementById('project-goal-input').value.trim(),
    scope: document.getElementById('project-scope-input').value.trim(),
    write_policy: document.getElementById('project-write-policy-input').value,
    source_policy: document.getElementById('project-source-policy-input').value,
    output_policy: document.getElementById('project-output-policy-input').value,
    style: document.getElementById('project-style-input').value.trim(),
    player_boundary: document.getElementById('project-player-boundary-input').value,
  };
  closeProjectDialog();
  try {
    if (_projectDialogId) {
      await fetch('/api/ai/projects/' + _projectDialogId, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ name, notes, instructions }),
      });
    } else {
      const r = await fetch('/api/ai/projects', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ name, notes, instructions }),
      });
      const d = await r.json();
      _activeProjectId = d.id;
      _projectSourcesCache = { id: d.id, sources: [] };
      loadProjectSources(d.id);
      loadProjectJobs(d.id);
      loadProjectChanges(d.id);
      loadProjectMedia(d.id);
    }
  } catch(_) {}
  loadProjects();
}

let _moveSessionId = null;
function openProjectMove(sessionId) {
  _moveSessionId = sessionId;
  const list = document.getElementById('project-move-list');
  list.innerHTML = '';
  const mk = (label, pid) => {
    const b = document.createElement('button');
    b.className = 'new-chat-btn';
    b.style.margin = '0';
    b.textContent = label;
    b.onclick = async () => {
      const sid = _moveSessionId;
      closeProjectMove();
      try {
        await fetch('/api/ai/sessions/' + sid + '/project', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ project_id: pid }),
        });
      } catch(_) { return; }
      if (sid === currentSessionId) setActiveProject(pid);
      await Promise.all([loadProjects(), loadSessions()]);
    };
    list.appendChild(b);
  };
  for (const p of _projects) mk(p.name, p.id);
  mk('No project (remove from project)', null);
  document.getElementById('project-move-overlay').style.display = 'flex';
}

function closeProjectMove() {
  document.getElementById('project-move-overlay').style.display = 'none';
}

loadSessions(true);
loadProjects().then(() => { if (new URLSearchParams(location.search).get('workbench')) openWorkbench(); });

// ── Mobile sidebar drawer ────────────────────────────────────────────────────
// Below 700px .ai-sidebar (History/New/Save/Compact/Clear, plus Quick
// prompts/Model/Presets/RAG limits/Debug) slides in as an off-canvas drawer
// instead of being display:none and totally unreachable — see ai-chat.css's
// .ai-sidebar drawer rules for the actual show/hide styling.
function openAiSidebarDrawer() {
  const sidebar = document.getElementById('ai-page-sidebar');
  if (!sidebar) return;
  sidebar.classList.add('open');
  const backdrop = document.getElementById('ai-sidebar-backdrop');
  if (backdrop) backdrop.classList.add('open');
  const toggle = document.getElementById('ai-sidebar-toggle');
  if (toggle) toggle.setAttribute('aria-expanded', 'true');
}
function closeAiSidebarDrawer() {
  const sidebar = document.getElementById('ai-page-sidebar');
  if (!sidebar) return;
  sidebar.classList.remove('open');
  const backdrop = document.getElementById('ai-sidebar-backdrop');
  if (backdrop) backdrop.classList.remove('open');
  const toggle = document.getElementById('ai-sidebar-toggle');
  if (toggle) toggle.setAttribute('aria-expanded', 'false');
}
function toggleAiSidebarDrawer() {
  const sidebar = document.getElementById('ai-page-sidebar');
  if (!sidebar) return;
  if (sidebar.classList.contains('open')) closeAiSidebarDrawer();
  else openAiSidebarDrawer();
}
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') closeAiSidebarDrawer();
});

// ── Chat presets ─────────────────────────────────────────────────────────────
// A GM-defined {model, temperature/top_p, persona} bundle a conversation can
// switch to on the fly — e.g. "Lorekeeper" (low temperature, factual) vs
// "NPC improv" (high temperature, playful) — without a trip to Settings >
// System, which applies instance-wide to every AI feature, not just this
// conversation. Applying a preset sets the active model, layers its options
// over the instance-wide defaults for every message sent from here on (see
// sendMessage's options: _chatPresetOptions), and appends its persona text
// to the system prompt.

async function loadPresets() {
  try {
    const d = await fetch('/api/ai/presets').then(r => r.json());
    _presets = d.presets || [];
    const sel = document.getElementById('preset-select');
    const current = sel.value;
    sel.innerHTML = '<option value="">— none —</option>' +
      _presets.map(p => `<option value="${p.label}">${p.label}</option>`).join('');
    if (_presets.some(p => p.label === current)) sel.value = current;
  } catch (e) { /* presets are optional — a failed fetch just leaves none available */ }
}

function applyPreset(label) {
  if (!label) {
    _chatPresetOptions = {};
    _chatPresetSystemExtra = '';
    return;
  }
  const preset = _presets.find(p => p.label === label);
  if (!preset) return;
  _chatPresetOptions = preset.options || {};
  _chatPresetSystemExtra = preset.system_extra || '';
  if (preset.model) {
    activeModel = preset.model;
    const shortId = preset.model.split('/').pop().split(':')[0] || preset.model;
    const label2 = document.getElementById('active-model-label');
    if (label2) label2.textContent = shortId;
  }
  document.getElementById('preset-label').value = preset.label;
  document.getElementById('preset-temperature').value = preset.options && preset.options.temperature !== undefined ? preset.options.temperature : '';
  document.getElementById('preset-top-p').value = preset.options && preset.options.top_p !== undefined ? preset.options.top_p : '';
  document.getElementById('preset-system-extra').value = preset.system_extra || '';
}

function togglePresetManager() {
  const el = document.getElementById('preset-manager');
  el.style.display = el.style.display === 'none' ? 'flex' : 'none';
}

async function savePreset() {
  const label = document.getElementById('preset-label').value.trim();
  if (!label) { alert('Enter a preset name.'); return; }
  const temp = document.getElementById('preset-temperature').value;
  const topP = document.getElementById('preset-top-p').value;
  const options = {};
  if (temp !== '') options.temperature = parseFloat(temp);
  if (topP !== '') options.top_p = parseFloat(topP);
  try {
    const r = await fetch('/api/ai/presets', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        label, model: activeModel || '', options,
        system_extra: document.getElementById('preset-system-extra').value.trim(),
      }),
    });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    await loadPresets();
    document.getElementById('preset-select').value = label;
    applyPreset(label);
  } catch (e) {
    alert('Could not save preset: ' + e.message);
  }
}

async function deletePreset() {
  const label = document.getElementById('preset-select').value;
  if (!label) return;
  if (!confirm(`Delete preset "${label}"?`)) return;
  await fetch('/api/ai/presets/' + encodeURIComponent(label), { method: 'DELETE' });
  document.getElementById('preset-label').value = '';
  await loadPresets();
  applyPreset('');
}

loadPresets();

// ── Debug panel ───────────────────────────────────────────────────────────────

function toggleDebug() {
  const p = document.getElementById('debug-panel');
  p.style.display = p.style.display === 'none' ? 'block' : 'none';
  if (p.style.display === 'block') loadDebug();
}

async function loadDebug() {
  const el = document.getElementById('debug-content');
  el.textContent = '⏳ Fetching…';
  try {
    const r = await fetch('/api/ai/debug');
    const d = await r.json();
    const w = d.stt || {};
    const lines = [
      'URL: ' + d.ollama_url,
      'Reachable: ' + (d.ollama_reachable ? '✓ yes' : '✗ no'),
      d.error ? 'Error: ' + d.error : null,
      'Default: ' + d.default_model,
      '',
      'Downloaded (' + (d.loaded_models || []).length + '):',
      ...(d.loaded_models || []).map(m => '  · ' + m),
      '',
      'Speech-to-text (Unsloth Studio): ' + (w.url ? w.url : '(not configured)'),
      w.url ? 'Speech-to-text reachable: ' + (w.ok ? '✓ yes' : '✗ no' + (w.reason ? ' — ' + w.reason : '')) : null,
    ].filter(l => l !== null);
    el.textContent = lines.join('\n');
  } catch(e) {
    el.textContent = '✗ ' + e.message;
  }
}

async function testModel() {
  const el = document.getElementById('debug-content');
  el.textContent = '⏳ Testing model: ' + (activeModel || '(default)') + '…';
  try {
    const url = '/api/ai/test-chat' + (activeModel ? '?model=' + encodeURIComponent(activeModel) : '');
    const r = await fetch(url);
    const d = await r.json();
    el.textContent = [
      'Requested: ' + (d.requested || '(empty)'),
      'Resolved:  ' + d.resolved,
      'Result:    ' + d.result,
    ].join('\n');
  } catch(e) {
    el.textContent = '✗ Test failed: ' + e.message;
  }
}

async function testSse() {
  const el = document.getElementById('debug-content');
  el.textContent = '⏳ Testing SSE…';
  try {
    const res = await fetch('/api/ai/ping');
    if (!res.ok) { el.textContent = '✗ HTTP ' + res.status; return; }
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    let tokens = [];
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split('\n\n'); buf = parts.pop();
      for (const p of parts) {
        if (!p.startsWith('data: ')) continue;
        const payload = p.slice(6);
        if (payload === '[DONE]') break;
        try { const t = JSON.parse(payload).token; if (typeof t === 'string') tokens.push(t); } catch(_) {}
      }
    }
    el.textContent = tokens.length
      ? '✓ SSE OK — ' + tokens.length + ' tokens received:\n' + tokens.join('')
      : '✗ SSE connected but no tokens received';
  } catch(e) {
    el.textContent = '✗ SSE failed: ' + e.message;
  }
}

async function loadModels() {
  const list = document.getElementById('model-list');
  try {
    const r = await fetch('/api/ai/models');
    const d = await r.json();
    if (!activeModel) {
      const preferredId  = (d.defaults && d.defaults.chat) || d.default;
      const defaultLoaded = d.models.find(m => m.id === preferredId && m.loaded);
      const firstLoaded   = d.models.find(m => m.loaded);
      activeModel = (defaultLoaded || firstLoaded || d.models[0] || {id: preferredId}).id;
    }
    const shortId = activeModel.split('/').pop().split(':')[0] || activeModel;
    document.getElementById('active-model-label').textContent = shortId;
    list.innerHTML = '';
    for (const m of d.models) {
      const row = document.createElement('div');
      row.className = 'model-row';

      const dot = document.createElement('span');
      dot.className = 'model-dot ' + (m.loaded ? 'model-dot--loaded' : 'model-dot--unloaded');
      dot.id = 'dot-' + btoa(m.id).replace(/=/g,'');

      const label = document.createElement('button');
      label.className = 'model-label' + (m.id === activeModel ? ' active' : '');
      label.textContent = m.label;
      label.title = m.id;
      label.onclick = () => selectModel(m.id, label);

      row.appendChild(dot);
      row.appendChild(label);

      if (!m.loaded) {
        const btn = document.createElement('button');
        btn.className = 'model-pull-btn';
        btn.textContent = '⬇ Pull';
        btn.id = 'pull-' + btoa(m.id).replace(/=/g,'');
        btn.onclick = () => pullModel(m.id, btn, dot);
        row.appendChild(btn);
      } else {
        const btn = document.createElement('button');
        btn.className = 'model-pull-btn';
        btn.textContent = '↺ Re-dl';
        btn.title = 'Force re-download — fixes corrupted models';
        btn.onclick = () => forceRepull(m.id, btn, dot, row);
        row.appendChild(btn);
      }

      const del = document.createElement('button');
      del.className = 'model-del-btn';
      del.textContent = '✕';
      del.title = 'Remove model';
      del.onclick = () => removeModel(m.id, row, m.loaded);
      row.appendChild(del);

      list.appendChild(row);
    }

    // Add-model form
    const form = document.createElement('div');
    form.className = 'model-add-form';
    form.innerHTML =
      '<input id="model-add-id" placeholder="Model ID (e.g. llama3:8b or hf.co/…)" />' +
      '<button onclick="addModel()">+ Add model</button>' +
      '<button onclick="resetModels()" style="color:#888;border-color:#333">↺ Restore defaults</button>';
    list.appendChild(form);

    // Populate mobile model selector
    const mobSel  = document.getElementById('mobile-model-sel');
    const mobDot  = document.getElementById('mobile-ollama-dot');
    if (mobSel) {
      mobSel.innerHTML = d.models.map(m =>
        `<option value="${m.id}"${m.id === activeModel ? ' selected' : ''}>${m.label || m.id}${m.loaded ? '' : ' ⬇'}</option>`
      ).join('');
      if (!d.models.length) mobSel.innerHTML = '<option value="">No models — go to 🤖 Models tab</option>';
    }
    if (mobDot) {
      const hasLoaded = d.models.some(m => m.loaded);
      mobDot.style.background = hasLoaded ? '#4f4' : '#c44';
      mobDot.title = hasLoaded ? 'Ollama has loaded models' : 'No models loaded — visit 🤖 Models tab';
    }
  } catch(e) {
    list.textContent = '✗ Unavailable';
    const mobSel = document.getElementById('mobile-model-sel');
    if (mobSel) mobSel.innerHTML = '<option value="">Ollama unavailable</option>';
    const mobDot = document.getElementById('mobile-ollama-dot');
    if (mobDot) { mobDot.style.background = '#c44'; mobDot.title = 'Ollama unreachable'; }
  }
}

function selectModel(id, labelEl) {
  activeModel = id;
  document.querySelectorAll('.model-label').forEach(l => l.classList.remove('active'));
  labelEl.classList.add('active');
  const shortId = id.split('/').pop().split(':')[0] || id;
  document.getElementById('active-model-label').textContent = shortId;
  _syncMobileModelSel();
}

function mobileSelectModel(id) {
  if (!id) return;
  activeModel = id;
  const shortId = id.split('/').pop().split(':')[0] || id;
  document.getElementById('active-model-label').textContent = shortId;
  document.querySelectorAll('.model-label').forEach(l => {
    l.classList.toggle('active', l.title === id);
  });
}

function _syncMobileModelSel() {
  const sel = document.getElementById('mobile-model-sel');
  if (sel) sel.value = activeModel || '';
}

async function pullModel(modelId, btn, dot) {
  btn.disabled = true;
  btn.textContent = '⏳ 0%';
  try {
    const res = await fetch('/api/ai/pull', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ model_id: modelId })
    });
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split('\n\n');
      buf = parts.pop();
      for (const p of parts) {
        if (!p.startsWith('data: ')) continue;
        const payload = p.slice(6);
        if (payload === '[DONE]') break;
        let obj;
        try { obj = JSON.parse(payload); } catch (_) { continue; }
        // A pull failure (bad model ID, disk full, registry error) arrives
        // as its own {"error": ...} SSE frame (see /api/ai/pull's own
        // _gen()) — this must always surface as a real failure, never get
        // silently absorbed the way a malformed/partial JSON chunk is
        // above, or the UI falsely reports the model as loaded when it
        // never actually downloaded.
        if (obj.error) throw new Error(obj.error);
        if (obj.total && obj.completed) {
          btn.textContent = '⏳ ' + Math.round(obj.completed / obj.total * 100) + '%';
        } else if (obj.status) {
          btn.textContent = obj.status.slice(0, 12);
        }
      }
    }
    dot.className = 'model-dot model-dot--loaded';
    btn.remove();
  } catch(e) {
    btn.textContent = '✗ Failed';
    btn.disabled = false;
  }
}
async function forceRepull(modelId, btn, dot, row) {
  // Deliberately does NOT delete the model from Ollama first (that used
  // to happen here, before this pull even started) — Ollama's own model
  // store is content-addressed and a normal pull already re-verifies
  // every layer against the registry, re-fetching anything that doesn't
  // match, which is the standard way to repair a corrupted model. Pre-
  // deleting only added a real data-loss window: if the re-download then
  // failed for any reason (network hiccup, registry hiccup, disk full),
  // the GM was left with no model at all instead of the corrupted-but-
  // still-present one they started with. Not deleting means a failed
  // re-pull here leaves the existing file exactly as it was.
  if (!confirm('Re-download "' + modelId + '"?\n\nOllama re-verifies every file against the registry and re-fetches anything that doesn\'t match, which fixes most corrupted model files. The existing file is left untouched unless the download succeeds.')) return;
  btn.disabled = true;
  dot.className = 'model-dot model-dot--unloaded';
  btn.textContent = '⏳ 0%';
  try {
    const res = await fetch('/api/ai/pull', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ model_id: modelId })
    });
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split('\n\n');
      buf = parts.pop();
      for (const p of parts) {
        if (!p.startsWith('data: ')) continue;
        const payload = p.slice(6);
        if (payload === '[DONE]') break;
        let obj;
        try { obj = JSON.parse(payload); } catch (_) { continue; }
        // See pullModel's identical check above — must always surface a
        // real pull failure, never silently absorb it into "succeeded".
        if (obj.error) throw new Error(obj.error);
        if (obj.total && obj.completed) {
          btn.textContent = '⏳ ' + Math.round(obj.completed / obj.total * 100) + '%';
        } else if (obj.status) {
          btn.textContent = obj.status.slice(0, 12);
        }
      }
    }
    dot.className = 'model-dot model-dot--loaded';
    btn.textContent = '🔄';
    btn.disabled = false;
  } catch(e) {
    // The model was never deleted (see this function's own comment
    // above), so a failed re-pull leaves the existing file exactly as it
    // was — restore the dot to "loaded" rather than leaving it on the
    // "unloaded" state set before the pull started, which would now
    // wrongly suggest the model is gone.
    dot.className = 'model-dot model-dot--loaded';
    btn.textContent = '✗ Pull failed';
    btn.disabled = false;
  }
}

async function resetModels() {
  try {
    await fetch('/api/ai/models/reset', { method: 'POST' });
    loadModels();
  } catch(e) {
    alert('Failed: ' + e.message);
  }
}

async function addModel() {
  const input = document.getElementById('model-add-id');
  const id = (input?.value || '').trim();
  if (!id) return;
  try {
    await fetch('/api/ai/models/add', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id })
    });
    input.value = '';
    loadModels();
  } catch(e) {
    alert('Failed to add model: ' + e.message);
  }
}

async function removeModel(modelId, row, isLoaded) {
  const deleteFromOllama = isLoaded && confirm('Also delete this model from Ollama storage?\n(Frees disk space but requires re-downloading to use again)');
  try {
    await fetch('/api/ai/models/remove', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ model_id: modelId, delete_from_ollama: deleteFromOllama })
    });
    if (activeModel === modelId) activeModel = '';
    loadModels(); // refreshes list and auto-selects first loaded model if activeModel is now empty
  } catch(e) {
    alert('Failed to remove model: ' + e.message);
  }
}

loadModels();

function mdToHtml(text) {
  let h = text
    .replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;')
    .replace(/```[\s\S]*?```/g, m => '<pre><code>' + m.slice(3, -3).replace(/^\w+\n/,'') + '</code></pre>')
    .replace(/`([^`\n]+)`/g,'<code>$1</code>')
    .replace(/\*\*\*(.+?)\*\*\*/g,'<strong><em>$1</em></strong>')
    .replace(/\*\*(.+?)\*\*/g,'<strong>$1</strong>')
    .replace(/\*(.+?)\*/g,'<em>$1</em>')
    .replace(/^### (.+)$/gm,'<h3>$1</h3>')
    .replace(/^## (.+)$/gm,'<h2>$1</h2>')
    .replace(/^# (.+)$/gm,'<h1>$1</h1>')
    .replace(/^[-*] (.+)$/gm,'<li>$1</li>')
    .replace(/(<li>[\s\S]+?<\/li>)/g,'<ul>$1</ul>')
    .replace(/\n\n/g,'</p><p>')
    .replace(/\n/g,'<br>');
  return '<p>' + h + '</p>';
}

function addMessage(role, text, isThinking, attachments) {
  const box = document.getElementById('ai-messages');
  const wrap = document.createElement('div');
  wrap.className = 'ai-msg ai-msg--' + role + (isThinking ? ' ai-thinking' : '');
  const bubble = document.createElement('div');
  bubble.className = 'ai-bubble';
  bubble.innerHTML = isThinking ? text : (role === 'user' ? escHtml(text).replace(/\n/g,'<br>') : mdToHtml(text));
  if (attachments && attachments.length) bubble.appendChild(ndAiRenderAttachmentChips(attachments));
  wrap.appendChild(bubble);
  box.appendChild(wrap);
  box.scrollTop = box.scrollHeight;
  return bubble;
}

function escHtml(s) {
  return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
}

// The model's live reasoning trace, shown while think=true and the model is
// actually producing "thinking" pieces (see sendMessage's SSE loop below) —
// same pattern as entities/detail.html's epEnsureReasoning for the "Ask
// this entity" panel. Inserted as a sibling BEFORE the bubble (not inside
// it — the bubble's own innerHTML gets replaced wholesale every token)
// within the same .ai-msg wrapper, which is why .ai-msg--assistant needs
// flex-direction:column (see static/css/ai-chat.css).
function ndEnsureReasoning(bubble) {
  const w = bubble.parentElement;
  let det = w.querySelector('.ai-reasoning');
  if (!det) {
    det = document.createElement('details');
    det.className = 'ai-reasoning';
    det.open = true;
    const sum = document.createElement('summary');
    sum.textContent = '🧠 Thinking…';
    det.appendChild(sum);
    const pre = document.createElement('div');
    pre.className = 'ai-reasoning-text';
    det.appendChild(pre);
    w.insertBefore(det, bubble);
  }
  return det.querySelector('.ai-reasoning-text');
}

function addSaveBtn(wrap, text) {
  const btn = document.createElement('button');
  btn.className = 'save-note-btn';
  btn.textContent = '💾 Save as note';
  btn.onclick = () => saveNote(text, btn);
  wrap.appendChild(btn);
}

function addIllustrateBtn(bubble, wrap, text) {
  const btn = document.createElement('button');
  btn.className = 'save-note-btn';
  btn.style.marginLeft = '.6rem';
  btn.textContent = '🎨 Illustrate';
  btn.onclick = () => illustrateMessage(text, bubble, btn);
  wrap.appendChild(btn);
}

function addSaveEntityBtn(bubble, wrap, text) {
  const btn = document.createElement('button');
  btn.className = 'save-note-btn';
  btn.style.marginLeft = '.6rem';
  btn.textContent = '📥 Save as entity';
  btn.onclick = () => draftEntityFromMessage(text, bubble, btn);
  wrap.appendChild(btn);
}

// Drafts a world entity from an assistant reply (via app.ai.parse_entity_from_text,
// the same schema-constrained-Ollama pattern the Facts page uses for recaps),
// shows an editable review card in the message bubble, and only writes the
// entity once the GM confirms — via the existing /api/import/execute route
// (same one the Import page's paste-JSON flow uses), not a new write path.
async function draftEntityFromMessage(text, bubble, btn) {
  btn.disabled = true;
  const origLabel = btn.textContent;
  btn.textContent = '✨ Drafting…';
  try {
    const res = await ndAiFetch('/api/ai/entity-from-text', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text: text.slice(0, 8000) }),
    });
    if (!res.ok) throw await ndApiErrorFrom(res);
    const draft = await res.json();
    bubble.appendChild(renderEntityDraft(draft));
  } catch (e) {
    alert('Save as entity failed: ' + (e.message || e));
  } finally {
    btn.disabled = false;
    btn.textContent = origLabel;
  }
}

function renderEntityDraft(draft) {
  const card = document.createElement('div');
  card.className = 'entity-draft';

  const kindSel = document.createElement('select');
  ENTITY_KINDS.forEach((k) => {
    const opt = document.createElement('option');
    opt.value = k;
    opt.textContent = (ENTITY_KIND_ICONS[k] || '') + ' ' + k.charAt(0).toUpperCase() + k.slice(1);
    if (k === draft.kind) opt.selected = true;
    kindSel.appendChild(opt);
  });

  const nameInput = document.createElement('input');
  nameInput.placeholder = 'Name';
  nameInput.value = draft.name || '';

  const subtypeInput = document.createElement('input');
  subtypeInput.placeholder = 'Subtype (optional)';
  subtypeInput.value = draft.subtype || '';

  const folderInput = document.createElement('input');
  folderInput.placeholder = 'Folder (optional, "A/B" to nest)';
  folderInput.value = draft.folder || '';

  const row1 = document.createElement('div');
  row1.className = 'entity-draft-row';
  row1.append(kindSel, nameInput);
  const row2 = document.createElement('div');
  row2.className = 'entity-draft-row';
  row2.append(subtypeInput, folderInput);

  const tagsInput = document.createElement('input');
  tagsInput.placeholder = 'Tags (comma-separated)';
  tagsInput.value = draft.tags || '';

  const summaryInput = document.createElement('input');
  summaryInput.placeholder = 'One-line summary';
  summaryInput.value = draft.summary || '';

  const bodyTa = document.createElement('textarea');
  bodyTa.rows = 6;
  bodyTa.placeholder = 'Full write-up (Markdown)';
  bodyTa.value = draft.body || '';

  const visLabel = document.createElement('label');
  visLabel.className = 'entity-draft-check';
  const visCb = document.createElement('input');
  visCb.type = 'checkbox';
  visCb.checked = draft.visible_to_players !== false;
  visLabel.append(visCb, document.createTextNode('Visible to players'));

  const actions = document.createElement('div');
  actions.className = 'entity-draft-actions';
  const createBtn = document.createElement('button');
  createBtn.type = 'button';
  createBtn.className = 'save-note-btn';
  createBtn.textContent = '✓ Create Entity';
  const discardBtn = document.createElement('button');
  discardBtn.type = 'button';
  discardBtn.className = 'save-note-btn';
  discardBtn.textContent = '✕ Discard';
  discardBtn.onclick = () => card.remove();
  const status = document.createElement('span');
  status.style.cssText = 'font-size:.78rem;color:var(--text-dim)';

  createBtn.onclick = async () => {
    const name = nameInput.value.trim();
    if (!name) { alert('Name is required.'); return; }
    createBtn.disabled = true;
    status.textContent = 'Creating…';
    const entityJson = {
      kind: kindSel.value,
      name,
      subtype: subtypeInput.value.trim() || undefined,
      folder: folderInput.value.trim() || undefined,
      tags: tagsInput.value.trim() || undefined,
      summary: summaryInput.value.trim() || undefined,
      body: bodyTa.value.trim() || undefined,
      visible_to_players: visCb.checked,
    };
    try {
      const res = await fetch('/api/import/execute', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ json_text: JSON.stringify(entityJson), kind: 'entity_single' }),
      });
      if (!res.ok) throw await ndApiErrorFrom(res);
      const data = await res.json();
      status.innerHTML = `✓ Created — <a href="${data.redirect}" target="_blank">view entity</a>`;
      createBtn.remove();
      discardBtn.textContent = 'Close';
    } catch (e) {
      status.textContent = 'Failed: ' + (e.message || e);
      createBtn.disabled = false;
    }
  };

  actions.append(createBtn, discardBtn, status);
  card.append(row1, row2, tagsInput, summaryInput, bodyTa, visLabel, actions);
  return card;
}

// Turns an assistant reply into an image: asks the chat model to condense it
// into an image-generation prompt (same idea as "Build from World Lore" in
// the Image Studio tab, just sourced from a chat message instead of a
// concept + lore lookup), then sends that prompt straight to the configured
// imagegen backend (SwarmUI or ComfyUI — see IMAGEGEN_TYPE) with default
// settings. The result is appended into the message bubble, same spot
// attachment chips render.
async function illustrateMessage(text, bubble, btn) {
  btn.disabled = true;
  const origLabel = btn.textContent;
  btn.textContent = '✨ Writing prompt…';
  try {
    const system = 'You are an image prompt writer for a cyberpunk-fantasy TTRPG. Given a passage of text, write ONE detailed image generation prompt depicting its central scene or subject — comma-separated tags and descriptive phrases, about 40-70 words. Output only the prompt, no explanation, no preamble, no quotes.';
    const promptRes = await ndAiFetch('/api/ai/chat', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ messages: [{ role: 'user', content: text.slice(0, 4000) }], system, model: activeModel, surface: 'chat' }),
    });
    if (!promptRes.ok) throw new Error(`Server error ${promptRes.status}`);
    const promptData = await promptRes.json();
    const imgPrompt = (promptData.result || '').trim();
    if (!imgPrompt || imgPrompt.startsWith('[AI ')) throw new Error(imgPrompt || 'Could not write an image prompt');

    btn.textContent = '🎨 Generating…';
    // Via the durable image-job engine, not the blocking /generate route:
    // a cold SwarmUI (model loading after an update) exceeds the Cloudflare
    // tunnel's ~100s ceiling, and the blocking call died with "Server error
    // 524" while SwarmUI finished the image anyway. Job rows also survive
    // tab closes; the Image Gen tab's jobs panel shows the same row.
    const jobRes = await fetch('/api/ai/imagegen/jobs', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ prompt: imgPrompt }),
    });
    if (!jobRes.ok) {
      let detail = '';
      try { detail = (await jobRes.json()).detail || ''; } catch (e) { /* non-JSON error body */ }
      throw new Error(detail || `Server error ${jobRes.status}`);
    }
    const jobId = (await jobRes.json()).job_id;
    let url = '';
    const started = Date.now();
    for (;;) {
      await new Promise(r => setTimeout(r, 1500));
      let job;
      try {
        const r = await fetch('/api/ai/imagegen/jobs/' + jobId);
        if (r.status === 404) throw new Error('job disappeared');
        job = await r.json();
      } catch (e) {
        if (Date.now() - started > 60 * 60 * 1000) throw new Error('Image job polling timed out — check the Image Gen tab.');
        continue;  // transient poll hiccup — keep waiting
      }
      if (job.status === 'done') { url = (job.urls && job.urls[0]) || ''; break; }
      if (job.status === 'error') throw new Error(job.error || 'Image generation failed');
      if (job.status === 'cancelled') throw new Error('Image generation cancelled');
      if (Date.now() - started > 60 * 60 * 1000) throw new Error('Image job still running after an hour — check the Image Gen tab.');
    }
    if (!url) throw new Error('No image returned — is an image generation backend configured and running?');

    const card = document.createElement('div');
    card.className = 'illustrate-result';
    const img = document.createElement('img');
    img.src = url;
    img.alt = imgPrompt;
    img.title = imgPrompt;
    card.appendChild(img);
    bubble.appendChild(card);
  } catch (e) {
    alert('Illustrate failed: ' + (e.message || e));
  } finally {
    btn.disabled = false;
    btn.textContent = origLabel;
  }
}

async function saveNote(text, btn) {
  const title = prompt('Note title:', 'AI note ' + new Date().toLocaleDateString());
  if (!title) return;
  btn.disabled = true;
  btn.textContent = 'Saving…';
  try {
    const r = await fetch('/api/ai/save-note', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ title, content: text })
    });
    const d = await r.json();
    btn.textContent = '✓ Saved — ' + d.name;
    btn.style.color = 'var(--neon)';
  } catch(e) {
    btn.textContent = '✗ Save failed';
    btn.disabled = false;
  }
}

function toggleMobileRag() {
  const bar = document.getElementById('mobile-rag-bar');
  const showing = bar.style.display === 'flex';
  bar.style.display = showing ? 'none' : 'flex';
}

function syncRagSliders(type, val) {
  if (type === 'entities') {
    const v = val == 250 ? 'max' : val;
    document.getElementById('ctx-limit-mob-val').textContent = v;
    const desk = document.getElementById('ctx-limit');
    if (desk) { desk.value = val; document.getElementById('ctx-limit-val').textContent = v; }
  } else {
    const v = val == 0 ? 'off' : val;
    document.getElementById('notes-limit-mob-val').textContent = v;
    const desk = document.getElementById('notes-limit');
    if (desk) { desk.value = val; document.getElementById('notes-limit-val').textContent = v; }
  }
}

function _getMobileCtxEl() {
  const isMobile = window.innerWidth <= 700;
  return isMobile
    ? document.getElementById('ctx-status-mob2')
    : document.getElementById('ctx-status');
}

function _setCtxStatus(color, text) {
  ['ctx-status','ctx-status-mob','ctx-status-mob2'].forEach(id => {
    const el = document.getElementById(id);
    if (el) { el.style.color = color; el.textContent = text; }
  });
}

// Chat context-usage indicator (plan item 4.2). History is unbounded by
// design — trimming it loses the GM's own memory of the conversation — so
// this gives visibility instead: after each send, show roughly how much
// was sent and flag it once it's in the neighborhood of the model's own
// context window, which is when a long chat actually starts forgetting
// its early turns or slowing down. `_ctxInfo` is fetched once and cached
// for the page's lifetime — it only changes if a GM edits Settings, which
// already requires a reload of everything else too.
//
// Two thresholds, not one: `baseline` is the GM's configured num_ctx (or
// the app's default assumption); `ceiling` is what POST /api/ai/stream
// actually auto-grows num_ctx up to when a caller (this page included)
// doesn't pin one explicitly (see that route's own _ctx_override_if_needed
// call) — so a message size between the two is NOT at risk of truncation,
// just a larger, slower context window. Only crossing `ceiling` is a real
// "may be getting truncated" warning worth suggesting/auto-triggering a
// compact over.
let _ctxInfo = null;
async function _getCtxInfo() {
  if (_ctxInfo != null) return _ctxInfo;
  try {
    const r = await fetch('/api/ai/context-info');
    const d = await r.json();
    _ctxInfo = { baseline: d.baseline || 4096, ceiling: d.ceiling || d.baseline || 4096 };
  } catch (_) {
    _ctxInfo = { baseline: 4096, ceiling: 4096 };
  }
  return _ctxInfo;
}

async function _updateCtxUsage(messages, system) {
  const el = document.getElementById('ctx-usage');
  if (!el) return;
  const allText = (system || '') + '\n' + messages.map((m) => m.content || '').join('\n');
  const tokens = ndEstimateTokens(allText);
  const { baseline, ceiling } = await _getCtxInfo();
  const overCeiling = tokens > ceiling;
  const overBaseline = tokens > baseline;
  el.textContent = `≈${tokens.toLocaleString()} tokens sent`;
  el.style.color = overCeiling ? '#f55' : (overBaseline ? '#fa4' : 'var(--text-dim)');
  el.title = overCeiling
    ? `Over the model's ~${ceiling.toLocaleString()}-token auto-sized context — earliest turns may be getting dropped or the reply may get slower/worse`
    : overBaseline
      ? `Over the configured ~${baseline.toLocaleString()}-token context, but still under the ~${ceiling.toLocaleString()}-token window a request this size auto-grows to — nothing should be truncated, generation may just be slower`
      : `Estimated size of what was sent, out of a ~${baseline.toLocaleString()}-token context`;

  // Pairs the indicator with a way to act on it: auto-compact silently if
  // the GM opted in (ndSetAutoCompact), otherwise just surface the link —
  // never compact without either an explicit click or that explicit opt-in.
  // Gated on overCeiling, not overBaseline — a message that's merely over
  // the configured baseline (but still under what auto-sizing would grow
  // to) isn't actually losing anything, so it shouldn't trigger a lossy
  // summarization the GM never asked for.
  const suggestBtn = document.getElementById('ctx-compact-suggest');
  if (overCeiling && history.length > COMPACT_KEEP_RECENT && !_compacting) {
    if (ndGetAutoCompact()) {
      compactChat();
    } else if (suggestBtn) {
      suggestBtn.style.display = 'inline-block';
    }
  } else if (suggestBtn) {
    suggestBtn.style.display = 'none';
  }
}

// ── Compact chat (plan follow-up to 4.2's context-usage indicator) ─────────
// Same idea as this very CLI's own auto-compaction: summarize the OLDER
// turns of a long-running conversation into one message via app.ai.
// condense_chat_history, keeping the most recent turns verbatim so nothing
// just-said is lossy-compressed. Manual by default (the 🗜 Compact chat
// button, or the "Compact now?" link _updateCtxUsage shows once usage runs
// over the model's context); ndSetAutoCompact lets a GM opt into doing this
// automatically instead, via the sidebar checkbox.
const COMPACT_KEEP_RECENT = 6;
let _compacting = false;

function ndSetAutoCompact(enabled) {
  try { localStorage.setItem('nd_ai_autocompact', enabled ? '1' : '0'); } catch (e) { /* ignore */ }
}

function ndGetAutoCompact() {
  try { return localStorage.getItem('nd_ai_autocompact') === '1'; } catch (e) { return false; }
}

// Same per-browser localStorage preference pattern as auto-compact above,
// but defaults to ON (unset === thinking enabled) rather than off — every
// Ollama model this page can select gets asked to reason by default; a GM
// who wants a specific reply fast (or is on a model that doesn't support
// thinking) can flip it off per-message via the checkbox next to the model
// label.
function ndSetThinkEnabled(enabled) {
  try { localStorage.setItem('nd_ai_think', enabled ? '1' : '0'); } catch (e) { /* ignore */ }
}

// The thinking effort the GM picked for chat replies ("" = default: Settings decides). Remembered per browser.
function ndSetThinkEffort(level) {
  try { localStorage.setItem('nd_ai_effort', level || ''); } catch (e) { /* ignore */ }
}

function ndGetThinkEffort() {
  try { return localStorage.getItem('nd_ai_effort') || ''; } catch (e) { return ''; }
}

function ndGetThinkEnabled() {
  try { return localStorage.getItem('nd_ai_think') !== '0'; } catch (e) { return true; }
}

async function compactChat() {
  if (_compacting) return;
  if (history.length <= COMPACT_KEEP_RECENT) {
    alert('Not enough conversation yet to compact.');
    return;
  }
  const older = history.slice(0, -COMPACT_KEEP_RECENT);
  const recent = history.slice(-COMPACT_KEEP_RECENT);
  _compacting = true;
  const overlay = document.getElementById('compact-dialog-overlay');
  const statusEl = document.getElementById('compact-dialog-status');
  const suggestBtn = document.getElementById('ctx-compact-suggest');
  if (suggestBtn) suggestBtn.style.display = 'none';
  if (overlay) overlay.style.display = 'flex';
  if (statusEl) statusEl.textContent = 'Summarizing older turns…';
  try {
    const res = await ndAiFetch('/api/ai/chat/compact', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ messages: older, model: activeModel, think: true }),
    });
    if (!res.ok) {
      const data = await res.json().catch(() => ({}));
      throw new Error(data.detail || `Server error ${res.status}`);
    }
    const data = await res.json();
    const summary = (data.summary || '').trim();
    if (!summary) throw new Error('No summary returned');

    history = [
      { role: 'assistant', content: `📋 *Earlier conversation, compacted:*\n\n${summary}` },
      ...recent,
    ];
    const box = document.getElementById('ai-messages');
    box.innerHTML = '';
    for (const m of history) addMessage(m.role, m.content, false, m.attachments);
    box.scrollTop = box.scrollHeight;
    autoSave();
    _updateCtxUsage(history, WORLD_SYSTEM);
  } catch (e) {
    if (statusEl) statusEl.textContent = 'Failed: ' + (e.message || e);
    await new Promise((r) => setTimeout(r, 1800));
  } finally {
    if (overlay) overlay.style.display = 'none';
    _compacting = false;
  }
}

// ── RAG transparency + pinning ───────────────────────────────────────────────
// What actually got retrieved for the last message (see sendMessage's
// world-context-smart call), and which entities/notes the GM has pinned to
// be included — full body, not just a summary line — in EVERY message of
// this conversation, regardless of whether they'd match the RAG query.
// Pins live for this browser tab only (not saved with the chat session).
let _lastRetrievedEntities = [];
const _pinnedEntities = new Map(); // id -> {id, name, kind}

function toggleCtxPanel() {
  const el = document.getElementById('ctx-panel');
  const showing = el.style.display !== 'none';
  el.style.display = showing ? 'none' : 'block';
  if (!showing) renderCtxPanel();
}

function renderCtxPanel() {
  const retrievedEl = document.getElementById('ctx-panel-retrieved');
  if (!_lastRetrievedEntities.length) {
    retrievedEl.innerHTML = '<p style="color:var(--text-dim);font-style:italic;margin:0">Nothing retrieved yet — send a message first.</p>';
  } else {
    retrievedEl.innerHTML = '';
    const heading = document.createElement('div');
    heading.style.cssText = 'color:var(--text-dim);font-size:.7rem;text-transform:uppercase;letter-spacing:.05em;margin-bottom:.25rem';
    heading.textContent = 'Retrieved for last message';
    retrievedEl.appendChild(heading);
    _lastRetrievedEntities.forEach((e) => {
      retrievedEl.appendChild(_ctxPanelRow(e, _pinnedEntities.has(e.id)));
    });
  }
  const pinnedWrap = document.getElementById('ctx-panel-pinned-wrap');
  const pinnedEl = document.getElementById('ctx-panel-pinned');
  pinnedWrap.style.display = _pinnedEntities.size ? 'block' : 'none';
  pinnedEl.innerHTML = '';
  _pinnedEntities.forEach((e) => pinnedEl.appendChild(_ctxPanelRow(e, true)));
}

function _ctxPanelRow(e, isPinned) {
  const row = document.createElement('div');
  row.style.cssText = 'display:flex;align-items:center;gap:.4rem;padding:.1rem 0';
  const label = document.createElement('span');
  label.style.cssText = 'flex:1;overflow-wrap:anywhere';
  label.textContent = e.name + (e.kind ? ' (' + e.kind + ')' : '');
  const btn = document.createElement('button');
  btn.style.cssText = 'background:none;border:none;cursor:pointer;font-size:.85rem;padding:0';
  btn.title = isPinned ? 'Unpin — stop always including this' : 'Pin — always include this (full text) in every message';
  btn.textContent = isPinned ? '📌' : '📍';
  btn.onclick = () => { isPinned ? unpinEntity(e.id) : pinEntity(e); };
  row.append(label, btn);
  return row;
}

function pinEntity(e) {
  _pinnedEntities.set(e.id, e);
  renderCtxPanel();
}

function unpinEntity(id) {
  _pinnedEntities.delete(id);
  renderCtxPanel();
}

// A pinned entity's full body goes into every single send (unlike the
// keyword-searched RAG context, which is naturally size-bounded) — three
// long write-ups could otherwise dwarf the retrieved context and (see
// docs/DYNAMIC_THINKING_AND_PIPELINE_PLAN.md Part 2 item 3.5) inflate the
// interactive context-sizing item 3.4 added every single turn.
const PINNED_ENTITY_BODY_CHAR_CAP = 4000;
const PINNED_ENTITIES_TOTAL_CHAR_CAP = 12000;

async function _pinnedEntitiesContext(signal) {
  if (!_pinnedEntities.size) return '';
  const parts = await Promise.all([..._pinnedEntities.values()].map(async (e) => {
    try {
      const d = await fetch('/api/entity/' + e.id + '/preview', { signal }).then(r => r.json());
      let body = d.body || d.summary || '';
      if (body.length > PINNED_ENTITY_BODY_CHAR_CAP) {
        body = body.slice(0, PINNED_ENTITY_BODY_CHAR_CAP) + '…[truncated — open the entity for the rest]';
      }
      return `### ${d.name}${d.kind ? ' (' + d.kind + ')' : ''}\n${body}`;
    } catch (err) {
      return '';
    }
  }));
  // Combined-budget cap, keeping insertion order — once a pinned entity
  // would push the total over PINNED_ENTITIES_TOTAL_CHAR_CAP, it (and
  // every pinned entity after it) is dropped with a visible notice rather
  // than silently missing from the model's context.
  const kept = [];
  let usedChars = 0;
  let droppedCount = 0;
  for (const part of parts) {
    if (!part) continue;
    if (usedChars + part.length > PINNED_ENTITIES_TOTAL_CHAR_CAP) {
      droppedCount++;
      continue;
    }
    kept.push(part);
    usedChars += part.length;
  }
  let result = kept.join('\n\n');
  if (droppedCount) {
    result += `\n\n…[${droppedCount} more pinned entit${droppedCount === 1 ? 'y' : 'ies'} omitted — over the context budget]`;
  }
  return result;
}

function _getCtxLimit() {
  const mob = document.getElementById('ctx-limit-mob');
  const desk = document.getElementById('ctx-limit');
  const el = (window.innerWidth <= 700 && mob) ? mob : desk;
  return parseInt(el?.value) || 25;
}

function _getNotesLimit() {
  const mob = document.getElementById('notes-limit-mob');
  const desk = document.getElementById('notes-limit');
  const el = (window.innerWidth <= 700 && mob) ? mob : desk;
  return parseInt(el?.value) || 0;
}

// Shared by the live (streamed) send and the "process in background" chat-job
// send — builds the RAG-context-injected message array + system prompt
// exactly the same way for both, including the same context-panel/status-pill
// side effects, so a backgrounded question gets identical lore grounding to
// a live one. `extraUserMsg`, if given, is appended after `history` (for the
// background-job path, which doesn't push to `history` until "Use this" is
// clicked); omit it for the live path, where the new turn is already in
// `history` by the time this is called.
async function buildChatMessagesWithContext(extraUserMsg, signal) {
  const queryText = extraUserMsg ? extraUserMsg.content : (history.length ? history[history.length - 1].content : '');
  let ctx = '';
  try {
    const cr = await fetch('/api/ai/world-context-smart', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ query: queryText, limit: _getCtxLimit(), notes_limit: _getNotesLimit() }),
      signal,
    });
    const cd = await cr.json();
    ctx = cd.context || '';
    _lastRetrievedEntities = cd.entities || [];
    if (document.getElementById('ctx-panel').style.display !== 'none') renderCtxPanel();
    if (ctx) {
      const noteLabel = cd.notes ? ` + ${cd.notes} note${cd.notes > 1 ? 's' : ''}` : '';
      _setCtxStatus('#4f4', `✓ ${cd.count} entities${noteLabel}`);
    } else {
      _setCtxStatus('var(--text-dim)', '○ No matching lore');
    }
  } catch(e) {
    // A deliberate Stop-during-lore-lookup abort must not paint "Lore
    // unavailable" — sendMessage's own catch already handles AbortError
    // by showing nothing, so just let it propagate there unchanged.
    if (e.name === 'AbortError') throw e;
    _setCtxStatus('#f55', '✗ Lore unavailable');
  }

  // Pinned entities/notes are always included in full, regardless of
  // whether they matched this message's RAG query.
  const pinnedCtx = await _pinnedEntitiesContext(signal);
  if (pinnedCtx) ctx = ctx ? (pinnedCtx + '\n\n' + ctx) : pinnedCtx;

  const base = extraUserMsg ? [...history, extraUserMsg] : [...history];
  // The lore pair is injected immediately BEFORE the final (newest) user
  // turn, not at the very front of the array. It differs every send (a
  // fresh RAG query each time), so putting it first — as this used to do —
  // made the very first messages in the array diverge from the previous
  // send on every single turn, defeating Ollama's KV-prefix cache for the
  // ENTIRE conversation: the server has to re-prefill the whole history
  // from scratch each time instead of reusing what it already computed.
  // Keeping everything before the newest turn byte-stable turn to turn
  // means only the lore pair + that one new message ever need prefilling —
  // large savings on a long-running chat, and arguably better grounding
  // too (freshest instruction closest to what it's answering). The lore
  // pair is never pushed into `history` either way, so nothing persisted
  // changes.
  const messagesWithCtx = ctx ? [
    ...base.slice(0, -1),
    { role: 'user', content: 'Relevant world lore:\n\n' + ctx },
    { role: 'assistant', content: 'Got it.' },
    ...base.slice(-1),
  ] : base;

  let presetSystem = _chatPresetSystemExtra ? WORLD_SYSTEM + '\n\n' + _chatPresetSystemExtra : WORLD_SYSTEM;
  if (_activeProjectNotes) presetSystem += '\n\nProject notes:\n' + _activeProjectNotes;
  presetSystem += await _projectFilesContext(signal);
  presetSystem += await _projectSourcesContext(signal, queryText);
  return { messages: messagesWithCtx, system: presetSystem };
}

async function sendMessage() {
  const input = document.getElementById('ai-input');
  const btn = document.getElementById('ai-send');
  const aiBar = document.getElementById('ai-bar');
  const text = input.value.trim();
  const attachments = chatAttachments.take();
  if ((!text && !attachments.length) || _sendController) return;
  input.value = '';
  autoResize(input);

  addMessage('user', text, false, attachments);
  history.push({ role: 'user', content: text, attachments });

  _sendController = new AbortController();
  btn.textContent = 'Stop ■';
  btn.classList.add('stopping');
  btn.onclick = stopStream;
  aiBar.style.display = 'block'; aiBar.className = 'active';
  _setCtxStatus('var(--text-dim)', '⏳ Finding lore…');
  const thinking = addMessage('assistant', '<span class="thinking-dots"><span></span><span></span><span></span></span>', true);
  // Declared above the try block (not inside it) so the finally block's own
  // cleanup below can actually see it — a `let` inside `try { }` is a
  // separate lexical scope from the sibling `catch`/`finally` blocks, so a
  // declaration left inside `try` silently no-ops there instead of erroring.
  let statsTimer = null;

  try {
    const { messages: messagesWithCtx, system: presetSystem } = await buildChatMessagesWithContext(undefined, _sendController.signal);
    _updateCtxUsage(messagesWithCtx, presetSystem);

    const thinkCb = document.getElementById('ai-think-checkbox');
    const res = await fetch('/api/ai/stream', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        messages: messagesWithCtx, system: presetSystem, model: activeModel, surface: 'chat',
        options: _chatPresetOptions, think: thinkCb ? thinkCb.checked : ndGetThinkEnabled(), effort: (document.getElementById('ai-effort-select') || {}).value || ndGetThinkEffort(),
      }),
      signal: _sendController.signal,
    });
    if (!res.ok) throw new Error('Server error ' + res.status);

    thinking.parentElement.classList.remove('ai-thinking');
    thinking.innerHTML = '';
    let fullText = '';
    let noteText = '';
    let streamError = '';
    let tokenCount = 0;
    let firstToken = true;
    let startTime = 0;
    let reasoning = '';
    let reasoningTextEl = null;
    const statsEl = document.getElementById('gen-stats');
    statsEl.textContent = '⏳ Connecting…';
    statsEl.style.color = 'var(--text-dim)';

    // Pulse the active model dot
    const _dotKey = 'dot-' + btoa(activeModel || '').replace(/=/g,'');
    const _activeDot = document.getElementById(_dotKey);
    if (_activeDot) _activeDot.classList.add('model-dot--active');

    const reader = res.body.getReader();
    activeReader = reader;
    const dec = new TextDecoder();
    let buf = '';
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split('\n\n');
      buf = parts.pop();
      for (const part of parts) {
        if (!part.startsWith('data: ')) continue;
        const payload = part.slice(6);
        if (payload === '[DONE]') break;
        const _obj = JSON.parse(payload);
        if (_obj.note) {
          // resolve_model substituted a different model than requested —
          // surface it instead of silently swapping (or, before this fix,
          // corrupting the reply with the literal string "undefined").
          noteText = _obj.note;
          thinking.innerHTML = `<div style="font-size:.75rem;color:var(--text-dim);margin-bottom:.4rem">ℹ️ ${escHtml(noteText)}</div>` + mdToHtml(fullText);
          continue;
        }
        if (typeof _obj.error === 'string') {
          // A backend failure (empty model response, Ollama error, etc.) —
          // this is the generator's last piece, never a real answer, so it
          // must not get merged into fullText/history as if it were one
          // (see app.ai.stream_chat's own "error" piece type).
          streamError = _obj.error;
          continue;
        }
        if (typeof _obj.thinking === 'string') {
          reasoning += _obj.thinking;
          if (!reasoningTextEl) reasoningTextEl = ndEnsureReasoning(thinking);
          reasoningTextEl.textContent = reasoning;
          document.getElementById('ai-messages').scrollTop = 99999;
          continue;
        }
        if (typeof _obj.token !== 'string') continue;
        const token = _obj.token;
        if (firstToken) {
          firstToken = false;
          startTime = Date.now();
          if (reasoningTextEl) {
            // The real answer is starting — collapse the reasoning trace so
            // it doesn't crowd out the reply, but leave it there to reopen
            // and read in full.
            const det = reasoningTextEl.closest('details');
            det.querySelector('summary').textContent = '🧠 Thought process';
            det.open = false;
          }
          statsEl.style.color = 'var(--neon)';
          statsTimer = setInterval(() => {
            const elapsed = ((Date.now() - startTime) / 1000).toFixed(1);
            statsEl.textContent = `⚡ ${tokenCount} tok · ${elapsed}s`;
          }, 250);
        }
        fullText += token;
        tokenCount++;
        thinking.innerHTML = (noteText ? `<div style="font-size:.75rem;color:var(--text-dim);margin-bottom:.4rem">ℹ️ ${escHtml(noteText)}</div>` : '') + mdToHtml(fullText);
        document.getElementById('ai-messages').scrollTop = 99999;
      }
    }

    clearInterval(statsTimer);
    if (_activeDot) _activeDot.classList.remove('model-dot--active');

    if (streamError) {
      statsEl.textContent = fullText ? '⚠ interrupted' : '';
      statsEl.style.color = '#c44';
      thinking.innerHTML = (fullText ? mdToHtml(fullText) : '') +
        '<div style="color:#c44;margin-top:.4rem">⚠ ' + escHtml(streamError) + '</div>';
    } else if (fullText && startTime) {
      const elapsedSec = (Date.now() - startTime) / 1000;
      const tps = elapsedSec > 0 ? (tokenCount / elapsedSec).toFixed(1) : '—';
      statsEl.textContent = `✓ ${tokenCount} tok · ${elapsedSec.toFixed(1)}s · ${tps}/s`;
      statsEl.style.color = 'var(--text-dim)';
    } else if (!fullText) {
      statsEl.textContent = '';
    }

    if (fullText) {
      history.push({ role: 'assistant', content: fullText });
      addSaveBtn(thinking.parentElement, fullText);
      addIllustrateBtn(thinking, thinking.parentElement, fullText);
      addSaveEntityBtn(thinking, thinking.parentElement, fullText);
      autoSave();
    }
  } catch (e) {
    thinking.parentElement.classList.remove('ai-thinking');
    if (e.name !== 'AbortError') {
      const msg = e.message || String(e);
      const isNet = msg.toLowerCase().includes('networkerror') || msg.toLowerCase().includes('fetch') || msg.toLowerCase().includes('failed to fetch');
      thinking.innerHTML = '<span style="color:#c44">⚠ ' + (isNet
        ? 'Cannot reach AI service — is Ollama running? Pull a model in the <strong>🤖 Models</strong> tab first.'
        : escHtml(msg)) + '</span>';
    }
  } finally {
    // Clean up any lingering timer / dot pulse
    if (statsTimer) clearInterval(statsTimer);
    const _dotFinal = document.getElementById('dot-' + btoa(activeModel || '').replace(/=/g,''));
    if (_dotFinal) _dotFinal.classList.remove('model-dot--active');
    aiBar.className = 'done'; setTimeout(()=>{aiBar.style.display='none';aiBar.className='';},800);
    activeReader = null;
    _sendController = null;
    btn.textContent = 'Send ↵';
    btn.classList.remove('stopping');
    btn.onclick = sendMessage;
    input.focus();
  }
}

// ── Background chat jobs ────────────────────────────────────────────────────
// An opt-in "process in background" alternative to the live-streamed send
// above — for a generation slow enough (a big local model, a long context)
// that keeping the tab open and connected isn't practical. Unlike a live
// send, nothing is added to the visible conversation/history until the GM
// clicks "Use this" on a finished job, mirroring the audio-attachment and
// image-generation background job panels' own "nothing happens until you
// explicitly use the result" convention.

let _cjJobs = [];
let _cjPollTimer = null;
const _CJ_JOB_IN_PROGRESS = new Set(['pending', 'generating']);
const _CJ_JOB_STATUS_LABEL = { pending: 'Queued…', generating: 'Generating…', done: '✓ Done', error: '✗ Failed', cancelled: 'Cancelled' };

async function sendMessageAsBackgroundJob() {
  const input = document.getElementById('ai-input');
  const btn = document.getElementById('ai-send-bg');
  const text = input.value.trim();
  const attachments = chatAttachments.take();
  if (!text && !attachments.length) return;
  input.value = '';
  autoResize(input);
  btn.disabled = true;
  try {
    const { messages, system } = await buildChatMessagesWithContext({ role: 'user', content: text, attachments });
    const res = await fetch('/api/ai/chat/jobs', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        messages, system, model: activeModel, surface: 'chat', options: _chatPresetOptions,
      }),
    });
    if (!res.ok) throw await ndApiErrorFrom(res);
    await cjLoadJobs();
  } catch (e) {
    alert('Could not start background job: ' + (e.message || e));
    input.value = text; autoResize(input);
  } finally {
    btn.disabled = false;
  }
}

async function cjLoadJobs() {
  const panel = document.getElementById('chat-jobs-panel');
  if (!panel) return;
  try {
    _cjJobs = await fetch('/api/ai/chat/jobs').then(r => r.json());
  } catch (e) { return; }
  _cjRenderJobs();
  if (_cjPollTimer !== null) { clearTimeout(_cjPollTimer); _cjPollTimer = null; }
  if (_cjJobs.some(j => _CJ_JOB_IN_PROGRESS.has(j.status))) {
    _cjPollTimer = setTimeout(cjLoadJobs, 3000);
  }
}

function _cjRenderJobs() {
  const panel = document.getElementById('chat-jobs-panel');
  if (!panel) return;
  panel.innerHTML = '';
  if (!_cjJobs.length) { panel.style.display = 'none'; return; }
  panel.style.display = 'block';
  const title = document.createElement('div');
  title.className = 'nd-jobs-title';
  title.textContent = 'Background jobs';
  panel.appendChild(title);
  _cjJobs.forEach((job) => {
    const row = document.createElement('div');
    row.className = 'nd-job-row' + (job.status === 'error' ? ' nd-job-row--error' : '');
    const label = document.createElement('span');
    label.className = 'nd-job-label';
    const shortPrompt = (job.prompt || '').slice(0, 60) + ((job.prompt || '').length > 60 ? '…' : '');
    const cjBase = _CJ_JOB_STATUS_LABEL[job.status] || job.status;
    const cjLabel = _CJ_JOB_IN_PROGRESS.has(job.status) ? ndElapsedLabel(cjBase, job.created_at) : cjBase;
    label.textContent = `${shortPrompt || 'message'} — ${cjLabel}`;
    row.appendChild(label);
    if (job.status === 'error' && job.error) {
      const err = document.createElement('span');
      err.className = 'nd-job-error';
      err.textContent = job.error;
      row.appendChild(err);
    }
    if (job.status === 'done' && job.result) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'nd-job-use-btn';
      btn.textContent = 'Use this';
      btn.onclick = () => {
        addMessage('user', job.prompt, false);
        history.push({ role: 'user', content: job.prompt });
        const bubble = addMessage('assistant', job.result, false);
        history.push({ role: 'assistant', content: job.result });
        addSaveBtn(bubble.parentElement, job.result);
        addIllustrateBtn(bubble, bubble.parentElement, job.result);
        addSaveEntityBtn(bubble, bubble.parentElement, job.result);
        autoSave();
      };
      row.appendChild(btn);
    }
    if (_CJ_JOB_IN_PROGRESS.has(job.status)) {
      const cancelBtn = document.createElement('button');
      cancelBtn.type = 'button';
      cancelBtn.className = 'nd-job-use-btn';
      cancelBtn.textContent = 'Cancel';
      cancelBtn.onclick = async () => {
        cancelBtn.disabled = true;
        try {
          await fetch('/api/ai/chat/jobs/' + job.id + '/cancel', { method: 'POST' });
        } finally {
          await cjLoadJobs();
        }
      };
      row.appendChild(cancelBtn);
    } else {
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'nd-job-use-btn';
      delBtn.textContent = '🗑';
      delBtn.title = 'Delete this job';
      delBtn.onclick = async () => {
        delBtn.disabled = true;
        try {
          const res = await fetch('/api/ai/chat/jobs/' + job.id, { method: 'DELETE' });
          if (!res.ok) throw await ndApiErrorFrom(res);
        } catch (e) {
          alert('Could not delete job: ' + e.message);
          delBtn.disabled = false;
          return;
        }
        await cjLoadJobs();
      };
      row.appendChild(delBtn);
    }
    panel.appendChild(row);
  });
}

cjLoadJobs();

function quickPrompt(text) {
  const input = document.getElementById('ai-input');
  input.value = text;
  autoResize(input);
  input.focus();
}

// ── Quick Prompts library (GM-editable, per-world) ──────────────────────────
async function loadQuickPrompts() {
  const wrap = document.getElementById('quick-prompt-list');
  try {
    const d = await fetch('/api/ai/prompt-presets?scope=chat').then(r => r.json());
    const presets = d.presets || [];
    wrap.innerHTML = '';
    presets.forEach((p) => {
      const row = document.createElement('div');
      row.style.cssText = 'display:flex;align-items:center;gap:.3rem';
      const btn = document.createElement('button');
      btn.className = 'quick-btn';
      btn.style.flex = '1';
      btn.textContent = (p.icon ? p.icon + ' ' : '') + p.label;
      btn.onclick = () => quickPrompt(p.text);
      const del = document.createElement('button');
      del.textContent = '✕';
      del.title = 'Delete this quick prompt';
      del.style.cssText = 'background:none;border:none;color:#c44;cursor:pointer;font-size:.8rem;display:none';
      del.onclick = () => deleteQuickPrompt(p.id);
      row.append(btn, del);
      row.dataset.presetId = p.id;
      wrap.appendChild(row);
    });
    _applyQuickPromptManagerVisibility();
  } catch (e) { /* quick prompts are optional — a failed fetch just leaves none available */ }
}

function _applyQuickPromptManagerVisibility() {
  const managing = document.getElementById('quick-prompt-manager').style.display !== 'none';
  document.querySelectorAll('#quick-prompt-list button[title="Delete this quick prompt"]').forEach((b) => {
    b.style.display = managing ? 'inline' : 'none';
  });
}

function toggleQuickPromptManager() {
  const el = document.getElementById('quick-prompt-manager');
  el.style.display = el.style.display === 'none' ? 'flex' : 'none';
  _applyQuickPromptManagerVisibility();
}

async function addQuickPrompt() {
  const label = document.getElementById('qp-label').value.trim();
  const text = document.getElementById('qp-text').value.trim();
  if (!label || !text) { alert('Enter both a label and a prompt.'); return; }
  const icon = document.getElementById('qp-icon').value.trim();
  try {
    const r = await fetch('/api/ai/prompt-presets', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ scope: 'chat', label, icon, text }),
    });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    document.getElementById('qp-icon').value = '';
    document.getElementById('qp-label').value = '';
    document.getElementById('qp-text').value = '';
    await loadQuickPrompts();
  } catch (e) {
    alert('Could not add quick prompt: ' + e.message);
  }
}

async function deleteQuickPrompt(id) {
  if (!confirm('Delete this quick prompt?')) return;
  await fetch('/api/ai/prompt-presets/' + id, { method: 'DELETE' });
  await loadQuickPrompts();
}

loadQuickPrompts();

function saveChat() {
  if (!history.length) return;
  const btn = document.getElementById('save-chat-btn');
  const worldName = WORLD_NAME;
  const date = new Date().toISOString().slice(0, 10);
  const lines = ['# AI Chat — ' + worldName + ' (' + date + ')\n'];
  for (const m of history) {
    lines.push(m.role === 'user' ? '**You:** ' + m.content : '**AI:** ' + m.content);
    if (m.attachments && m.attachments.length) {
      lines.push('*Attached: ' + m.attachments.map((a) => a.name).join(', ') + '*');
    }
    lines.push('');
  }
  const blob = new Blob([lines.join('\n')], { type: 'text/markdown' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'chat-' + worldName.toLowerCase().replace(/\s+/g, '-') + '-' + date + '.md';
  a.click();
  URL.revokeObjectURL(a.href);
  const orig = btn.textContent;
  btn.textContent = '✓ Downloaded';
  setTimeout(() => { btn.textContent = orig; }, 1500);
}

function clearChat() {
  history = [];
  // Same reset newChat() does — without it, the page keeps pointing at
  // whatever session was loaded (loadSessions(true) auto-loads the latest
  // on page load, so this is the common case, not an edge case), and the
  // very next reply's autoSave() silently overwrites that PREVIOUSLY
  // SAVED conversation under its old title instead of starting a new one.
  currentSessionId = null;
  document.querySelectorAll('.session-link').forEach(l => l.classList.remove('active'));
  chatAttachments.take();  // drop any not-yet-sent pending attachments too
  const box = document.getElementById('ai-messages');
  box.innerHTML = '';
  addMessage('assistant', 'Chat cleared — ask me anything about your world.', false);
  const ctxEl = document.getElementById('ctx-status');
  ctxEl.style.color = 'var(--text-dim)';
  ctxEl.textContent = '○ Ready';
}

function handleKey(e) {
  if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); sendMessage(); }
}

function autoResize(el) {
  el.style.height = 'auto';
  el.style.height = el.scrollHeight + 'px';
}

// ── Tab switching ─────────────────────────────────────────────────────────────

function switchTab(tab) {
  const chatPage      = document.querySelector('.ai-page');
  const imgPanel      = document.getElementById('image-panel');
  const modelsPanel   = document.getElementById('models-panel');
  const speechPanel   = document.getElementById('speech-panel');
  const starredPanel  = document.getElementById('starred-panel');

  chatPage.style.display     = tab === 'chat'    ? 'flex'  : 'none';
  imgPanel.style.display     = tab === 'image'   ? 'block' : 'none';
  modelsPanel.style.display  = tab === 'models'  ? 'block' : 'none';
  speechPanel.style.display  = tab === 'speech'  ? 'block' : 'none';
  starredPanel.style.display = tab === 'starred' ? 'block' : 'none';

  ['chat','image','models','speech','starred'].forEach(t => {
    document.getElementById('tab-' + t)?.classList.toggle('active', t === tab);
  });

  if (tab === 'models')  { mpLoad(); }
  if (tab === 'speech')  { spLoadStatus(); riLoadInstructions(); }
  if (tab === 'starred') igLoadStarred();
  if (tab === 'image')   { dlmLoadDownloaded(); dlrLoadDownloaded(); }
}

// Restore the auto-compact checkbox's state — same per-browser localStorage
// preference pattern base.html uses for theme/UI scale.
(function () {
  const cb = document.getElementById('autocompact-toggle');
  if (cb) cb.checked = ndGetAutoCompact();
})();

// Same restore for the Thinking checkbox (see ndGetThinkEnabled's own
// comment on why this one defaults to checked).
(function () {
  const cb = document.getElementById('ai-think-checkbox');
  if (cb) cb.checked = ndGetThinkEnabled();
})();

(function () {
  const sel = document.getElementById('ai-effort-select');
  if (sel) sel.value = ndGetThinkEffort();
})();

