// World Workbench page: the project list, the project's settings, and the panels (workbench-panels.js) for the project in use.
let _wbProjects = [];
let _wbProject = null;

function _wbEl(id) { return document.getElementById(id); }
const _wbPanelLoads = {};
const _wbLoadedScripts = new Set();

function _wbLoadScript(src) {
  return new Promise((resolve, reject) => {
    if (_wbLoadedScripts.has(src)) { resolve(); return; }
    const s = document.createElement('script');
    s.src = src;
    s.dataset.wbPanelScript = '1';
    s.onload = () => { _wbLoadedScripts.add(src); resolve(); };
    s.onerror = () => { s.remove(); reject(new Error('Could not load ' + src.split('?')[0].split('/').pop())); };
    document.head.appendChild(s);
  });
}

async function wbLoadPanel(name) {
  const assets = (typeof WB_PANEL_ASSETS !== 'undefined' && WB_PANEL_ASSETS[name]) || [];
  if (!assets.length) return true;
  if (!_wbPanelLoads[name]) {
    _wbPanelLoads[name] = (async () => {
      for (const src of assets) await _wbLoadScript(src);
      return true;
    })().catch((error) => {
      delete _wbPanelLoads[name];
      wbToast(error.message, true);
      throw error;
    });
  }
  await _wbPanelLoads[name];
  if (name === 'entities' && window.wbEntities && _wbProject) window.wbEntities.load(_wbProject.id);
  return true;
}
window.wbLoadPanel = wbLoadPanel;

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
  if (!_wbProjects.length) {
    _wbEl("wb-ask-strip").style.display = "none";
    const policy = _wbEl("wb-write-policy");
    if (policy) policy.hidden = true;
    return;
  }
  wbLoadAsks();
  let want = selectId || Number(new URLSearchParams(location.search).get('project')) || 0;
  if (!want) { try { want = Number(localStorage.getItem('wb-project')) || 0; } catch (_) {} }
  const p = _wbProjects.find((x) => x.id === want) || _wbProjects[0];
  wbSelect(p.id);
}

function wbFillSettings(p) {
  const ins = p.instructions || {};
  const t = (text) => (window.ndI18n && window.ndI18n.t ? window.ndI18n.t(text) : text);
  const pol = _wbEl('project-agent-policy');
  if (pol) pol.textContent = (ins.write_policy === 'auto_apply') ? '⚡ Auto-apply is ON for this project: what the agent stages is written into the world at once. Undo it in Drafts & Changes.' : '';
  const policy = _wbEl('wb-write-policy');
  if (policy) {
    const auto = ins.write_policy === 'auto_apply';
    policy.hidden = false;
    policy.classList.toggle('wb-policy-auto', auto);
    policy.textContent = (auto ? '⚡ ' : '✓ ') + t(auto ? 'Agent may write immediately' : 'Review before writing');
    policy.title = auto
      ? 'The Agent auto-applies staged changes. Review and Undo remain available in Drafts & Changes.'
      : 'Workbench drafts stay in Drafts & Changes until you apply them.';
  }
  _wbEl('project-name-input').value = p.name || '';
  _wbEl('project-notes-input').value = p.notes || '';
  _wbEl('project-role-input').value = ins.role || '';
  _wbEl('project-write-policy-input').value = ins.write_policy || 'propose_only';
  _wbEl('project-think-input').value = ins.think || 'off';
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
  if (typeof wbThinkInit === 'function') wbThinkInit(p);
  if (typeof wbRestoreAgentGoal === 'function') wbRestoreAgentGoal(id);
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
  if (window.wbEntities) window.wbEntities.load(id);
  if (typeof wbChatLoad === 'function') wbChatLoad(id, Number(new URLSearchParams(location.search).get('chat')) || 0);
  const hash = (location.hash || '').replace('#', '');
  showProjectWorkbenchPanel(document.querySelector('[data-wb-section="' + hash + '"]') ? hash : 'chat');
}

// ── questions waiting for the GM ────────────────────────────────────────────────────────────────────────────────
// An agent job or a stats run can ask while the GM is on another page; the list makes it visible here.
let _wbAsks = [];
async function wbLoadAsks() {
  const strip = _wbEl('wb-ask-strip');
  if (!strip) return;
  let list = [];
  try {
    const r = await fetch('/api/ai/asks', { credentials: 'same-origin' });
    list = (await r.json()).asks || [];
  } catch (_) { return; }
  _wbAsks = list;
  strip.replaceChildren();
  const head = document.createElement('span');
  head.textContent = '⏳ Waiting for your answer: ';
  strip.appendChild(head);
  list.slice(0, 6).forEach((a) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'wb-ask-jump';
    b.textContent = (a.count > 1 ? a.first_question + ' (+' + (a.count - 1) + ')' : a.first_question) || 'A question';
    b.title = a.origin === 'job' ? 'An agent job is waiting' : a.origin === 'turn' ? 'A chat answer is waiting' : 'A stats draft is waiting';
    b.onclick = () => { location.href = a.url; };
    strip.appendChild(b);
  });
  strip.style.display = list.length ? 'flex' : 'none';
  document.querySelectorAll('#wb-project-list .wb-proj').forEach((btn, i) => {
    const p = _wbProjects[i];
    const n = list.filter((a) => a.project_id === (p && p.id)).length;
    let badge = btn.querySelector('.wb-ask-badge');
    if (!n && badge) badge.remove();
    if (n) {
      if (!badge) { badge = document.createElement('span'); badge.className = 'wb-ask-badge'; btn.appendChild(badge); }
      badge.textContent = '⏳' + n;
    }
  });
}
if (typeof document !== 'undefined') {
  document.addEventListener('DOMContentLoaded', () => { wbLoadAsks(); setInterval(wbLoadAsks, 60000); });
  window.addEventListener('wb-asks-changed', wbLoadAsks);
}

// what a new project can start as: its role, goal and style are filled in (all of it can be changed in the Project tab)
const WB_TEMPLATES = [
  { id: 'blank', label: 'Blank project', hint: 'Nothing preset; the whole world is already in as sources.', ins: {} },
  { id: 'lore', label: 'Lore architect', hint: 'Develop and connect the world\'s lore; propose new pages that fit what exists.', ins: { role: 'lore_architect', goal: 'Develop and connect the lore of this world without contradicting what is established.', write_policy: 'propose_only', output_policy: 'entities' } },
  { id: 'continuity', label: 'Continuity editor', hint: 'Find contradictions, duplicates and loose ends, and suggest fixes.', ins: { role: 'continuity_editor', goal: 'Keep the world consistent: find contradictions, duplicates and loose threads and say how to resolve them.', write_policy: 'propose_only', output_policy: 'report' } },
  { id: 'session', label: 'Session designer', hint: 'Prepare sessions: scenes, NPC notes, clues and twists from what is established.', ins: { role: 'session_designer', goal: 'Prepare the next session from the open quests, factions and NPCs.', write_policy: 'propose_only', output_policy: 'quests' } },
  { id: 'rules', label: 'Rules analyst', hint: 'Check the rules text for gaps and clashes and suggest precise wording.', ins: { role: 'rules_analyst', goal: 'Review the rules for ambiguity and contradiction and propose precise rewrites.', write_policy: 'propose_only', output_policy: 'report' } },
];
function wbNewProject() {
  const back = document.createElement('div');
  back.className = 'wb-dialog-back';
  const dlg = document.createElement('div');
  dlg.className = 'wb-dialog';
  dlg.setAttribute('role', 'dialog'); dlg.setAttribute('aria-modal', 'true');
  const h = document.createElement('h3'); h.textContent = 'New project';
  const name = document.createElement('input'); name.className = 'wb-input'; name.placeholder = 'Project name'; name.maxLength = 128; name.value = 'World Workbench';
  const list = document.createElement('div'); list.className = 'wb-templates';
  let chosen = WB_TEMPLATES[0];
  WB_TEMPLATES.forEach((t) => {
    const b = document.createElement('button'); b.type = 'button'; b.className = 'wb-template'; b.setAttribute('aria-pressed', String(t === chosen));
    b.textContent = t.label; const sm = document.createElement('small'); sm.textContent = t.hint; b.appendChild(sm);
    b.onclick = () => { chosen = t; list.querySelectorAll('.wb-template').forEach((x) => x.setAttribute('aria-pressed', String(x === b))); if (name.value === 'World Workbench' || WB_TEMPLATES.some((x) => x.label === name.value)) name.value = t.id === 'blank' ? 'World Workbench' : t.label; };
    list.appendChild(b);
  });
  const row = document.createElement('div'); row.style.cssText = 'display:flex;gap:.5rem;justify-content:flex-end;margin-top:.6rem';
  const cancel = document.createElement('button'); cancel.type = 'button'; cancel.className = 'new-chat-btn'; cancel.style.cssText = 'margin:0;width:auto;display:inline-block'; cancel.textContent = 'Cancel';
  const create = document.createElement('button'); create.type = 'button'; create.className = 'save-chat-btn'; create.style.margin = '0'; create.textContent = 'Create';
  const close = () => back.remove();
  cancel.onclick = close;
  back.addEventListener('mousedown', (e) => { if (e.target === back) close(); });
  back.addEventListener('keydown', (e) => { if (e.key === 'Escape') close(); if (e.key === 'Enter' && e.target === name) create.click(); });
  create.onclick = async () => {
    const nm = name.value.trim();
    if (!nm) { name.focus(); return; }
    create.disabled = true;
    const r = await fetch('/api/ai/projects', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin', body: JSON.stringify({ name: nm, notes: '', instructions: chosen.ins }) });
    const d = await r.json().catch(() => ({}));
    if (!r.ok || !d.id) { create.disabled = false; wbToast(d.detail || 'Could not create the project', true); return; }
    close();
    await wbLoadProjects(d.id);
    showProjectWorkbenchPanel('chat');
  };
  row.append(cancel, create);
  dlg.append(h, name, list, row);
  back.appendChild(dlg);
  document.body.appendChild(back);
  if (window.ndI18n) window.ndI18n.pass(back);
  name.focus(); name.select();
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
      think: _wbEl('project-think-input').value,
      prompts: ((_wbProject.instructions || {}).prompts) || [],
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

async function duplicateWorkbenchProject() {
  if (!_wbProject) return;
  const st = _wbEl('project-settings-status');
  const r = await fetch('/api/ai/projects/' + _wbProject.id + '/duplicate', { method: 'POST', credentials: 'same-origin' });
  const d = await r.json().catch(() => ({}));
  if (!r.ok || !d.id) { if (st) st.textContent = d.detail || 'Could not duplicate the project.'; return; }
  await wbLoadProjects(d.id);
  wbToast('Duplicated as “' + d.name + '”. Chats, reports and drafts stayed with the original.');
}

async function deleteWorkbenchProject() {
  if (!_wbProject) return;
  if (!confirm('Delete “' + (_wbProject.name || 'this project') + '”? Its chats are kept (ungrouped); its sources, drafts and reports are removed.')) return;
  await fetch('/api/ai/projects/' + _wbProject.id, { method: 'DELETE', credentials: 'same-origin' });
  _wbProject = null;
  try { localStorage.removeItem('wb-project'); } catch (_) {}
  history.replaceState(null, '', location.pathname);
  await wbLoadProjects();
}

// ?source=entity:12 (from "World Workbench" buttons on pages): pin that page as a source of the project in use, then open the Sources tab
async function wbAddSourceFromUrl() {
  const params = new URLSearchParams(location.search);
  const src = params.get('source');
  if (!src || !_wbProject) return;
  const parts = src.split(':');
  if (parts.length === 2 && ['entity', 'quest', 'fact', 'session', 'rule'].includes(parts[0]) && /^\d+$/.test(parts[1])) {
    await fetch('/api/ai/projects/' + _wbProject.id + '/sources', { method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: JSON.stringify({ kind: parts[0], ref: parts[1], pinned: true }) }).catch(() => {});
    await loadProjectSources(_wbProject.id);
  }
  // party:…, map:suggest, fact:suggest pin nothing (no such source kind), but still land on Sources
  showProjectWorkbenchPanel('sources');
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

// ?new=1 (the entity list's button) and ?idea=…: a new draft in the Entities tab
async function wbEntitiesFromUrl() {
  const params = new URLSearchParams(location.search);
  const idea = params.get('idea');
  if ((!idea && !params.get('new')) || !_wbProject) return;
  params.delete('new');
  params.delete('idea');
  const q = params.toString();
  history.replaceState(null, '', location.pathname + (q ? '?' + q : '') + '#entities');
  await showProjectWorkbenchPanel('entities');
  if (!window.wbEntities) return;
  await window.wbEntities.newDraft({ idea });
}

function wbCloseMorePanels() {
  const box = _wbEl('wb-secondary-panels');
  const button = _wbEl('wb-more-panels');
  if (!box || !button) return;
  box.hidden = true;
  button.setAttribute('aria-expanded', 'false');
}

function wbWirePanelNav() {
  const button = _wbEl('wb-more-panels');
  const box = _wbEl('wb-secondary-panels');
  if (!button || !box || button.dataset.wired) return;
  button.dataset.wired = '1';
  button.addEventListener('click', () => {
    box.hidden = !box.hidden;
    button.setAttribute('aria-expanded', String(!box.hidden));
  });
  document.addEventListener('pointerdown', (event) => {
    if (!box.hidden && !box.contains(event.target) && !button.contains(event.target)) wbCloseMorePanels();
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !box.hidden) { wbCloseMorePanels(); button.focus(); }
  });
}
window.wbCloseMorePanels = wbCloseMorePanels;
wbWirePanelNav();

wbLoadProjects().then(wbAddSourceFromUrl).then(wbAskFromUrl).then(wbEntitiesFromUrl);
