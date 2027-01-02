// The Workbench page's start-up (static/js/workbench.js): the ?source= / ?ask= / ?new= handlers are top-level and run on load. They had ended up inside
// deleteWorkbenchProject, so a link from an entity page did nothing.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const SOURCE = fs.readFileSync(path.join(__dirname, '../../../static/js/workbench.js'), 'utf8');

async function load(search) {
  const posted = [], opened = [], drafts = [], hiddenLoads = [], goal = { value: '' };
  const element = () => new Proxy({ style: {}, dataset: {}, classList: { toggle() {} } }, {
    get: (o, k) => (k in o ? o[k] : () => element()),
  });
  const els = { 'project-agent-goal': goal };
  const loc = { search, pathname: '/workbench', hash: '' };
  const sandbox = {
    URLSearchParams, location: loc, console,
    history: { replaceState: (a, b, url) => { const u = new URL(url, 'http://x'); loc.search = u.search; loc.hash = u.hash; } },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    setInterval() {}, confirm: () => true,
    document: { getElementById: (id) => els[id] || (els[id] = element()), querySelector: () => null, querySelectorAll: () => [], createElement: element, addEventListener() {} },
    window: { addEventListener() {}, wbEntities: { load() {}, newDraft: async (o) => drafts.push(o) } },
    showProjectWorkbenchPanel: (name) => opened.push(name),
    fetch: async (url, opts) => {
      if (opts && opts.method === 'POST') posted.push([url, JSON.parse(opts.body)]);
      return { ok: true, json: async () => (url === '/api/ai/projects' ? { projects: [{ id: 7, name: 'P' }] } : { asks: [] }) };
    },
  };
  for (const name of ['loadProjectSources', 'loadProjectJobs', 'loadProjectChanges', 'loadProjectMedia', 'loadProjectSchedule', 'loadProjectReports']) sandbox[name] = async () => { hiddenLoads.push(name); };
  vm.createContext(sandbox);
  vm.runInContext(SOURCE, sandbox);
  for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r));
  return { sandbox, posted, opened, drafts, hiddenLoads, goal, loc };
}

test('the link handlers are top-level functions', async () => {
  const { sandbox } = await load('');
  for (const name of ['wbAddSourceFromUrl', 'wbAskFromUrl', 'wbEntitiesFromUrl', 'deleteWorkbenchProject']) assert.equal(typeof sandbox[name], 'function', name);
});

test('the default project opens without loading hidden panels', async () => {
  const { hiddenLoads, opened } = await load('');
  assert.deepEqual(hiddenLoads, []);
  assert.equal(opened.at(-1), 'chat');
});

test('the project attention summary accepts the server counts safely', async () => {
  const { sandbox } = await load('');
  assert.deepEqual(
    JSON.parse(JSON.stringify(sandbox.wbAttention({ attention: { drafts: '2', jobs: 1, asks: 'bad' } }))),
    { drafts: 2, jobs: 1, asks: 0, findings: 0 }
  );
});

test('?source= pins the page on load and opens Sources', async () => {
  const r = await load('?source=entity:12');
  assert.deepEqual(r.posted, [['/api/ai/projects/7/sources', { kind: 'entity', ref: '12', pinned: true }]]);
  assert.equal(r.opened.at(-1), 'sources');
  assert.deepEqual(r.hiddenLoads, []);
  assert.equal(r.loc.search, '');
});

test('a source the Workbench cannot pin still opens Sources', async () => {
  for (const s of ['party:3', 'map:suggest', 'fact:suggest']) {
    const r = await load('?source=' + s);
    assert.deepEqual(r.posted, [], s);
    assert.equal(r.opened.at(-1), 'sources', s);
  }
});

test('?ask= becomes the agent goal on load', async () => {
  const r = await load('?ask=the%20harbour');
  assert.match(r.goal.value, /the harbour$/);
  assert.equal(r.opened.at(-1), 'agent');
});

test('?new=1 and ?idea= start a draft in the Entities tab', async () => {
  const made = await load('?new=1');
  assert.equal(made.drafts.length, 1);
  assert.equal(made.opened.at(-1), 'entities');
  assert.equal(made.loc.search, '', 'a reload does not start another');
  const idea = await load('?idea=a%20smuggler');
  assert.equal(idea.drafts[0].idea, 'a smuggler');
  const none = await load('');
  assert.equal(none.drafts.length, 0);
});
