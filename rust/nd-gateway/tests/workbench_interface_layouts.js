// The Workbench's interface layouts (static/js/workbench-layout.js): four for a computer and four for a phone, one set of controls.
// CI has no browser, so the rules of the plan and the markup it needs are checked here; rust/nd-gateway/tests/browser/wb_layouts.test.js drives them.
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const repo = path.join(__dirname, '../../..');
const read = (f) => fs.readFileSync(path.join(repo, f), 'utf8');
const L = require(path.join(repo, 'static/js/workbench-layout.js'));
const html = read('assets/templates/workbench.html');
const panels = read('assets/templates/workbench/_panels.html');

test('four layouts for a computer and four for a phone, Classic unless chosen otherwise', () => {
  assert.deepEqual(L.LAYOUTS.desktop, ['classic', 'focus', 'studio', 'compact']);
  assert.deepEqual(L.LAYOUTS.phone, ['classic', 'menu', 'bottom', 'reader']);
  assert.deepEqual(L.DEFAULTS, { desktop: 'classic', phone: 'menu' });
  assert.notEqual(L.KEYS.desktop, L.KEYS.phone, 'the two are remembered apart');
  assert.equal(L.pick('desktop', 'studio'), 'studio');
  assert.equal(L.pick('desktop', 'menu'), 'classic', 'a phone layout is not a computer layout');
  assert.equal(L.pick('phone', 'nonsense'), 'menu');
  assert.equal(L.pick('phone', ''), 'menu');
});

test('every layout places every block, so nothing can be left unreachable', () => {
  for (const mode of ['desktop', 'phone']) {
    for (const name of L.LAYOUTS[mode]) {
      const p = L.plan(mode, name);
      assert.deepEqual(Object.keys(p.slots).sort(), [...L.BLOCKS].sort(), mode + ' ' + name);
      const used = Object.values(p.slots);
      if (used.includes('nav')) assert.ok(p.menu, name + ': blocks in the menu need its button');
      if (used.includes('set')) assert.ok(p.set, name + ': blocks in the settings drawer need its button');
      if (used.includes('botbar')) assert.ok(p.bar, name);
    }
  }
});

test('the phone Menu layout holds every setting behind its one button', () => {
  const p = L.plan('phone', 'menu');
  assert.deepEqual([...new Set(Object.values(p.slots))], ['nav']);
  assert.ok(p.menu && !p.set && !p.bar);
  assert.deepEqual([...L.ORDER.nav].sort(), [...L.BLOCKS].sort());
});

test('the line of what is switched on names only what is on', () => {
  const t = (s) => s;
  const off = { effort: 'Off', create: false, paste: false, askFirst: false, deep: false, variants: 1, options: 0 };
  assert.equal(L.modesLine(off, t), 'Effort: Off');
  assert.equal(L.modesLine(Object.assign({}, off, { effort: 'High', create: true, askFirst: true, variants: 3, options: 2 }), t), 'Effort: High · ✨ Create · ❓ Ask me first · Variants 3 · Text options 2');
});

test('the Workbench has three primary workflows and keeps advanced panels under More', () => {
  assert.deepEqual(L.PRIMARY_PANELS, ['chat', 'entities', 'changes']);
  assert.deepEqual(L.SECONDARY_PANELS, ['sources', 'agent', 'plan', 'media', 'audit', 'reports', 'project']);
  for (const panel of L.PRIMARY_PANELS) assert.match(html, new RegExp('data-wb-panel="' + panel + '" data-wb-primary'));
  for (const panel of L.SECONDARY_PANELS) assert.match(html, new RegExp('data-wb-panel="' + panel + '" data-wb-secondary'));
  assert.match(html, /id="wb-more-panels" aria-expanded="false" aria-controls="wb-secondary-panels"/);
  assert.match(html, /id="wb-write-policy" hidden/);
  assert.match(html, /id="wb-continue" class="wb-continue" hidden/);
  assert.match(read('static/js/workbench.js'), /wbButtonCount\([\s\S]*data-wb-panel="changes"/);
  assert.match(read('static/js/workbench.js'), /More panels.*active jobs/);
  assert.match(read('static/js/workbench-panels.js'), /d\.active_jobs/);
  assert.match(read('static/js/workbench.js'), /const isMore = button\.id === 'wb-more-panels'/);
  assert.match(read('static/js/workbench.js'), /_wbPendingAskUrls/);
  assert.match(read('static/js/workbench-review.js'), /wbSetProjectAttention\(pid, 'drafts'/);
  assert.match(read('static/js/workbench-chat.js'), /▶ Resume saved answer[\s\S]*\/resume/);
});

test('the new workflow and write-policy labels exist in every Workbench language', () => {
  for (const code of ['ru', 'de', 'es', 'fr', 'ja', 'zh']) {
    const d = JSON.parse(read('static/i18n/' + code + '.json'));
    for (const key of ['Create & edit', 'Review drafts', 'Agent may write immediately', 'Review before writing']) {
      assert.ok(d[key], code + ': ' + key);
    }
  }
});

test('Classic starts with answer controls folded on a computer, while the other layouts retain their defaults', () => {
  assert.equal(L.defaultFold('desktop', 'classic', 'answer', false), true);
  assert.equal(L.defaultFold('desktop', 'focus', 'answer', false), false);
  assert.equal(L.defaultFold('phone', 'classic', 'answer', false), false);
  assert.equal(L.defaultFold('desktop', 'compact', 'answer', true), true);
});

test('the Entities scripts load only when that workflow opens', () => {
  const eager = [...html.matchAll(/<script src="([^"]*workbench-entities[^"]*)"/g)].map((m) => m[1]);
  assert.deepEqual(eager, [], 'entity workflow scripts are not eager page dependencies');
  assert.match(html, /const WB_PANEL_ASSETS = \{[\s\S]*entities: \[[\s\S]*workbench-entities-ui\.js/);
  assert.match(read('static/js/workbench.js'), /async function wbLoadPanel/);
  const loader = read('static/js/workbench.js');
  assert.match(loader, /_wbLoadedScripts\.add\(src\)/, 'successful lazy loads are remembered');
  assert.match(loader, /s\.onerror = \(\) => \{ s\.remove\(\)/, 'failed loads can be retried');
  assert.match(read('static/js/workbench-panels.js'), /await window\.wbLoadPanel\(name\)/);
  assert.match(html, /<script src="\/static\/js\/workbench-pictures\.js/, 'chat picture notes remain eagerly available');
});

test('specialized Review, Long text and Media scripts load at their action boundary', () => {
  for (const file of ['workbench-review.js', 'workbench-long.js', 'workbench-media.js']) {
    assert.doesNotMatch(html, new RegExp('<script src="[^"]*' + file.replace('.', '\\.')));
    assert.match(html, new RegExp(file.replace('.', '\\.')));
  }
  assert.match(html, /<script src="[^"]*workbench-batch\.js/, 'Batch helpers remain eager for Chat and Entities writer metadata');
  assert.match(read('static/js/workbench-chat.js'), /wbLoadPanel\('long'\)/);
  assert.match(read('static/js/workbench-panels.js'), /!window\.wbReview[\s\S]*wbInvalidatePanelData\('changes'\)/);
});

test('hidden panel data and advanced settings are loaded on demand', () => {
  const page = read('static/js/workbench.js');
  const panels = read('static/js/workbench-panels.js');
  const chat = read('static/js/workbench-chat.js');
  const select = /function wbSelect\(id\) \{([\s\S]*?)\n\}/.exec(page)[1];
  for (const call of ['loadProjectSources', 'loadProjectJobs', 'loadProjectChanges', 'loadProjectMedia', 'loadProjectSchedule', 'loadProjectReports', 'wbChatLoad']) {
    assert.doesNotMatch(select, new RegExp(call + '\\('), call + ' is not loaded for every project');
  }
  assert.match(panels, /const wbPanelData = window\.wbData[\s\S]*chat:.*wbChatLoad/);
  assert.match(panels, /await window\.wbLoadPanelData\(name, name === 'plan'\)/);
  assert.match(panels, /wbSamplingCancel\(\)[\s\S]*wbImage\.cancel[\s\S]*wbStyle\.cancel/);
  assert.match(panels, /wbAnswerSettingsBusy\(true\)[\s\S]*Promise\.all\(modules/);
  assert.match(panels, /const mine = \+\+_wbThinkSeq[\s\S]*wbProjectId\(\) !== pid/);
  assert.doesNotMatch(chat, /wbImage\.load\(pid\)|wbStyle\.load\(pid\)/);
  assert.match(read('static/js/workbench-layout.js'), /if \(\$\("wb-answer-body"\)\.getClientRects\(\)\.length\) loadAnswerSettings\(\)/);
  assert.ok([...panels.matchAll(/wbProjectId\(\) !== pid/g)].length >= 7, 'each deferred panel drops a stale project response');
  assert.match(read('static/js/workbench-review.js'), /if \(valid && !valid\(\)\) return false/);
  assert.match(read('static/js/workbench-sampling.js'), /mine === requestSeq && p === projectId/);
  assert.match(read('static/js/workbench-image.js'), /mine !== requestSeq \|\| p !== pid/);
  assert.match(chat, /projectSeq !== chatProjectSeq \|\| openSeq !== chatOpenSeq/);
  assert.match(chat, /API\(requestedPid, "\/turns"\)/, 'a turn keeps the project it was started in');
  assert.match(panels, /_projectSourcesCache !== cache \|\| wbProjectId\(\) !== pid/, 'source mutations do not update another project');
  assert.match(read('static/js/workbench-image.js'), /const p = pid[\s\S]*if \(p !== pid\) return/);
  assert.match(read('static/js/workbench-style.js'), /api\.cancel = function/);
});

test('the page has one of each control, and every slot, block and option the script uses', () => {
  const all = html.replace('{% include "workbench/_panels.html" %}', panels);
  const ids = [...all.matchAll(/\sid="([^"{]+)"/g)].map((m) => m[1]);
  const twice = ids.filter((id, i) => ids.indexOf(id) !== i);
  assert.deepEqual(twice, [], 'ids used twice');
  for (const s of ['side', 'top', 'inspector', 'nav', 'set', 'botbar', 'head', 'look', 'chathome']) assert.ok(ids.includes('wb-slot-' + s), 'slot ' + s);
  for (const id of ['wb-projects', 'project-workbench-tabs', 'wb-chat-bar', 'wb-answer', 'wb-look']) assert.ok(ids.includes(id), 'block ' + id);
  for (const mode of ['desktop', 'phone']) {
    const select = new RegExp('<select id="wb-look-' + mode + '">([\\s\\S]*?)</select>').exec(all)[1];
    assert.deepEqual([...select.matchAll(/value="(\w+)"/g)].map((m) => m[1]), L.LAYOUTS[mode]);
  }
  for (const d of ['wb-nav', 'wb-set']) assert.match(all, new RegExp('id="' + d + '" role="dialog" aria-modal="true" aria-labelledby="' + d + '-title" hidden'));
  assert.match(all, /keyboard-inset\.js[\s\S]*workbench-layout\.js/);
});

test('the style sheet honours reduced motion, safe areas and the keyboard', () => {
  const css = read('static/css/workbench-layout.css');
  const workbenchCss = read('static/css/workbench.css');
  assert.match(css, /prefers-reduced-motion:reduce\)\{\.wb-drawer\{animation:none\}/);
  assert.match(css, /env\(safe-area-inset-bottom\)/);
  assert.match(workbenchCss, /\.wb-side \.wb-nav-secondary\{[^}]*width:100%[^}]*\}/, 'Studio keeps More inside its narrow sidebar');
  assert.match(css, /html\[data-wb-kb\]\{--wb-kb:var\(--kb-inset,0px\)\}/);
  assert.doesNotMatch(css, /data-wb-panel=/, 'the tabs own that attribute');
  assert.match(css, /\.wb-hbtn\{min-height:44px/);
});

test('the built-in dictionaries name the layouts and their buttons', () => {
  const keys = ['Layout', 'Computer layout', 'Phone layout', 'Classic', 'Focus', 'Studio', 'Compact', 'Menu', 'Bottom bar', 'Reader', 'Workbench menu', 'Answer settings', 'Chat actions', 'Panels', 'More', 'Ask about your world…'];
  for (const code of ['ru', 'de', 'es', 'fr', 'ja', 'zh']) {
    const d = JSON.parse(read('static/i18n/' + code + '.json'));
    for (const k of keys) assert.ok(d[k], code + ': ' + k);
  }
});
