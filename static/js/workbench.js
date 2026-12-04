// World Workbench page: the project list, the project's settings, and the panels (workbench-panels.js) for the project in use.
let _wbProjects = [];
let _wbProject = null;

function _wbEl(id) { return document.getElementById(id); }

async function wbLoadProjects(selectId) {
  const side = _wbEl('wb-project-list');
  try {
    const r = await fetch('/api/ai/projects', { credentials: 'same-origin' });
    _wbProjects = (await r.json()).projects || [];
  } catch (_) { side.textContent = 'Could not load projects'; return; }
  side.replaceChildren();
  _wbProjects.forEach((p) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'wb-proj' + (_wbProject && _wbProject.id === p.id ? ' active' : '');
    b.textContent = p.name || ('Project ' + p.id);
    b.onclick = () => wbSelect(p.id);
    side.appendChild(b);
  });
  _wbEl('wb-empty').style.display = _wbProjects.length ? 'none' : '';
  _wbEl('wb-work').style.display = _wbProjects.length ? '' : 'none';
  if (!_wbProjects.length) return;
  let want = selectId || Number(new URLSearchParams(location.search).get('project')) || 0;
  if (!want) { try { want = Number(localStorage.getItem('wb-project')) || 0; } catch (_) {} }
  const p = _wbProjects.find((x) => x.id === want) || _wbProjects[0];
  wbSelect(p.id);
}

function wbFillSettings(p) {
  const ins = p.instructions || {};
  const pol = _wbEl('project-agent-policy');
  if (pol) pol.textContent = (ins.write_policy === 'auto_apply') ? '⚡ Auto-apply is ON for this project: what the agent stages is written into the world at once. Undo it in Drafts & Changes.' : '';
  _wbEl('project-name-input').value = p.name || '';
  _wbEl('project-notes-input').value = p.notes || '';
  _wbEl('project-role-input').value = ins.role || '';
  _wbEl('project-write-policy-input').value = ins.write_policy || 'propose_only';
  _wbEl('project-goal-input').value = ins.goal || '';
  _wbEl('project-scope-input').value = ins.scope || '';
  _wbEl('project-source-policy-input').value = ins.source_policy || 'world_plus_project';
  _wbEl('project-output-policy-input').value = ins.output_policy || 'report';
  _wbEl('project-style-input').value = ins.style || '';
  _wbEl('project-player-boundary-input').value = ins.player_boundary || 'separate';
}

function wbSelect(id) {
  const p = _wbProjects.find((x) => x.id === id);
  if (!p) return;
  _wbProject = p;
  try { localStorage.setItem('wb-project', String(id)); } catch (_) {}
  document.querySelectorAll('#wb-project-list .wb-proj').forEach((b, i) => b.classList.toggle('active', _wbProjects[i].id === id));
  _wbEl('wb-title').textContent = p.name || ('Project ' + id);
  const chat = _wbEl('wb-chat-link');
  if (chat) chat.href = '/ai';
  wbFillSettings(p);
  _wbEl('project-audit-list').replaceChildren();
  _wbEl('project-agent-status').textContent = '';
  _wbEl('project-workbench-tabs').style.display = 'flex';
  loadProjectSources(id);
  loadProjectJobs(id);
  loadProjectChanges(id);
  loadProjectMedia(id);
  loadProjectSchedule(id);
  loadProjectReports(id);
  if (typeof wbChatLoad === 'function') wbChatLoad(id);
  const hash = (location.hash || '').replace('#', '');
  showProjectWorkbenchPanel(document.querySelector('[data-wb-section="' + hash + '"]') ? hash : 'chat');
}

async function wbNewProject() {
  const name = (prompt('Name for the new project?', 'World Workbench') || '').trim();
  if (!name) return;
  const r = await fetch('/api/ai/projects', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify({ name, notes: '', instructions: {} }) });
  const d = await r.json().catch(() => ({}));
  if (!r.ok || !d.id) { alert(d.detail || 'Could not create the project'); return; }
  await wbLoadProjects(d.id);
  showProjectWorkbenchPanel('project');
}

async function saveWorkbenchProject() {
  if (!_wbProject) return;
  const body = {
    name: _wbEl('project-name-input').value.trim(),
    notes: _wbEl('project-notes-input').value,
    instructions: {
      role: _wbEl('project-role-input').value,
      goal: _wbEl('project-goal-input').value.trim(),
      scope: _wbEl('project-scope-input').value.trim(),
      write_policy: _wbEl('project-write-policy-input').value,
      source_policy: _wbEl('project-source-policy-input').value,
      output_policy: _wbEl('project-output-policy-input').value,
      style: _wbEl('project-style-input').value.trim(),
      player_boundary: _wbEl('project-player-boundary-input').value,
    },
  };
  const st = _wbEl('project-settings-status');
  const r = await fetch('/api/ai/projects/' + _wbProject.id, { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify(body) });
  st.textContent = r.ok ? 'Saved.' : 'Could not save.';
  if (r.ok) await wbLoadProjects(_wbProject.id);
}

async function deleteWorkbenchProject() {
  if (!_wbProject) return;
  if (!confirm('Delete “' + (_wbProject.name || 'this project') + '”? Its chats are kept (ungrouped); its sources, drafts and reports are removed.')) return;
  await fetch('/api/ai/projects/' + _wbProject.id, { method: 'DELETE', credentials: 'same-origin' });
  _wbProject = null;
  try { localStorage.removeItem('wb-project'); } catch (_) {}
  history.replaceState(null, '', location.pathname);
  await // ?source=entity:12 (from "World Workbench" buttons on pages): pin that page as a source of the project in use, then open the Sources tab
async function wbAddSourceFromUrl() {
  const params = new URLSearchParams(location.search);
  const src = params.get('source');
  if (!src || !_wbProject) return;
  const parts = src.split(':');
  if (parts.length === 2 && ['entity', 'quest', 'fact', 'session', 'rule'].includes(parts[0]) && /^\d+$/.test(parts[1])) {
    await fetch('/api/ai/projects/' + _wbProject.id + '/sources', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: JSON.stringify({ kind: parts[0], ref: parts[1], pinned: true }) }).catch(() => {});
    await loadProjectSources(_wbProject.id);
    showProjectWorkbenchPanel('sources');
  }
  params.delete('source');
  const q = params.toString();
  history.replaceState(null, '', location.pathname + (q ? '?' + q : '') + location.hash);
}

// ?ask=... (from "Ask the Workbench about this" in a page's right-click menu): the text becomes the agent's goal
function wbAskFromUrl() {
  const params = new URLSearchParams(location.search);
  const ask = params.get('ask');
  if (!ask || !_wbProject) return;
  const goal = document.getElementById('project-agent-goal');
  if (goal) goal.value = 'About this text from my world, find what the world says and what is missing or contradictory:\n\n' + ask;
  showProjectWorkbenchPanel('agent');
  params.delete('ask');
  const q = params.toString();
  history.replaceState(null, '', location.pathname + (q ? '?' + q : '') + '#agent');
}

wbLoadProjects().then(wbAddSourceFromUrl).then(wbAskFromUrl);
}

wbLoadProjects();
