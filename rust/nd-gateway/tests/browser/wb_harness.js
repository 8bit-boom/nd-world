// Browser harness for the Workbench and the AI stats dialog (docs/AI_STATS_AND_QUESTIONS_PLAN.md, AQ-10 and AQ-24).
// It reuses harness.js (the real gateway debug binary on a temp DB, Playwright lookup, login) and adds a fake chat model ("Studio").
//
// HOW TO RUN (from the repository root; CI has neither Playwright nor the binary, so these tests skip there and
// the CI glob rust/nd-gateway/tests/*.js does not include this folder):
//   cd rust && cargo build -p nd-gateway --bin nd-gateway && cd ..          # the debug binary, rebuilt only by cargo build
//   node --test rust/nd-gateway/tests/browser/wb_*.test.js
// Playwright is found through NODE_PATH, `npm root -g`, /opt/node-tools and a few usual places (harness.js findPlaywright);
// PLAYWRIGHT_BROWSERS_PATH defaults to /opt/pw-browsers when that exists. Screenshots go to ND_SHOTS_DIR (default os.tmpdir()/nd-wb-shots), never into the repo;
// ND_SHOTS_SCALE=2 takes them at deviceScaleFactor 2 (default 1: nobody reads them at that size unless asked).
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const H = require('./harness.js');

const SHOTS = process.env.ND_SHOTS_DIR || path.join(os.tmpdir(), 'nd-wb-shots');
const SCALE = Number(process.env.ND_SHOTS_SCALE) || 1;
const MODEL = 'qwen-test';

// The four looks every layout check runs in.
const LOOKS = [
  { name: 'desktop-dark', width: 1280, height: 800, scheme: 'dark' },
  { name: 'desktop-light', width: 1280, height: 800, scheme: 'light' },
  { name: 'phone-dark', width: 390, height: 844, scheme: 'dark' },
  { name: 'phone-light', width: 390, height: 844, scheme: 'light' },
];

// A fake chat model. `script` entries are queued answers: { match, reply, delayMs, repeat }.
//   match   a substring that must occur in the request body (the whole JSON text); no match = any request
//   reply   a string (the model's text) or an object (sent as JSON text); an Error-like { status, body } answers that HTTP status instead
//   repeat  keep the entry after it answered
// An empty queue answers `fallback` (default "OK."). Every request is recorded in `requests` (parsed JSON bodies).
// The chat route reads an SSE stream when `stream` is true; the stats and agent routes read plain JSON; both come from the same queue.
// `model` is the id the fake Studio says it has loaded (default MODEL).
async function startChatStudio(initial, model) {
  const id = model || MODEL;
  const requests = [];
  let queue = (initial || []).slice();
  let fallback = 'OK.';
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      const json = (status, obj) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(obj)); };
      const u = req.url.split('?')[0];
      if (req.method === 'GET' && u.endsWith('/models')) return json(200, { data: [{ id }] });
      if (u.endsWith('/api/inference/status')) return json(200, { is_vision: false, active_model: id });
      if (!u.endsWith('/chat/completions')) return json(404, { detail: 'no' });
      let body = {};
      try { body = JSON.parse(raw); } catch (e) { /* recorded as {} */ }
      requests.push(body);
      const i = queue.findIndex((q) => !q.match || raw.includes(q.match));
      let entry = { reply: fallback };
      if (i >= 0) { entry = queue[i]; if (!entry.repeat) queue.splice(i, 1); }
      const go = () => {
        // a whole choice as a real server sends it ({message: {content, reasoning_content}, finish_reason}), for models that think or run out of room
        if (entry.choice) return json(200, { choices: [entry.choice] });
        if (entry.reply && typeof entry.reply === 'object' && entry.reply.status) return json(entry.reply.status, entry.reply.body || { error: { message: 'fake model error' } });
        const text = typeof entry.reply === 'string' ? entry.reply : JSON.stringify(entry.reply);
        if (body.stream) {
          res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
          const piece = (t) => 'data: ' + JSON.stringify({ choices: [{ delta: { content: t } }] }) + '\n\n';
          for (let k = 0; k < text.length; k += 24) res.write(piece(text.slice(k, k + 24)));
          res.end('data: [DONE]\n\n');
        } else json(200, { choices: [{ message: { content: text } }] });
      };
      if (entry.delayMs) setTimeout(go, entry.delayMs); else go();
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const url = 'http://127.0.0.1:' + server.address().port;
  return {
    url, requests, model: id,
    push: (...entries) => { queue.push(...entries); },
    reset: () => { queue = []; requests.length = 0; },
    setFallback: (t) => { fallback = t; },
    pending: () => queue.length,
    stop: () => new Promise((r) => { server.closeAllConnections && server.closeAllConnections(); server.close(r); }),
  };
}

// The gateway, pointed at the fake model, with its own temp DB; `db()` opens that DB for seeding (never real data).
async function startWorld(studio) {
  const gw = await H.startGateway({ studioUrl: studio.url });
  const { DatabaseSync } = require('node:sqlite');
  const db = () => new DatabaseSync(path.join(gw.dir, 'world.db'));
  const d = db();
  try {
    const n = d.prepare("UPDATE app_settings SET llm_url = ?, llm_api_key = 'k', llm_model = ?").run(studio.url, studio.model).changes;
    if (!n) d.prepare("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?, 'k', ?)").run(studio.url, studio.model);
  } finally { d.close(); }
  return Object.assign(gw, { db });
}

// A browser context in one of the LOOKS, signed in as the GM; errors are collected on `page.__problems`.
async function openLook(browser, gw, look, opts) {
  opts = opts || {};
  const context = await browser.newContext({
    baseURL: gw.base, viewport: { width: look.width, height: look.height }, colorScheme: look.scheme, deviceScaleFactor: opts.scale || SCALE,
    hasTouch: look.width < 600, isMobile: false,
  });
  await context.addInitScript((theme) => { try { localStorage.setItem('nd_theme', theme); } catch (e) { /* private window */ } }, look.scheme);
  // phones start on the Menu layout; the other tests are written against Classic (a choice the page makes later is kept). `opts.freshLayout`: a new device
  if (!opts.freshLayout) await context.addInitScript(() => { try { if (!localStorage.getItem('nd-wb-layout-phone')) localStorage.setItem('nd-wb-layout-phone', 'classic'); } catch (e) { /* private window */ } });
  // desktop Classic starts with the answer settings folded (workbench-layout.js defaultFold); the tests work with them open, as a GM who unfolded them
  // once. `opts.freshLayout` keeps the real first visit, which wb_layouts.test.js checks.
  if (!opts.freshLayout) await context.addInitScript(() => { try { if (!localStorage.getItem('nd-wb-fold-answer-desktop-classic')) localStorage.setItem('nd-wb-fold-answer-desktop-classic', '0'); } catch (e) { /* private window */ } });
  const page = await context.newPage();
  page.__problems = [];
  page.on('pageerror', (e) => page.__problems.push('pageerror: ' + e));
  page.on('console', (m) => { if (m.type() === 'error') page.__problems.push('console.error: ' + m.text()); });
  await H.login(page, gw.base);
  return page;
}

// The page does not scroll sideways, and nothing is wider than the viewport. Returns the widest offender for the message.
async function overflow(page) {
  return page.evaluate(() => {
    const vw = document.documentElement.clientWidth;
    const wide = [];
    // a strip that scrolls by itself (overflow auto/scroll/hidden) and fits the screen may hold wider children: that is by design
    const clipped = (el) => { for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) { const o = getComputedStyle(p).overflowX; if (o !== 'visible' && p.getBoundingClientRect().right <= vw + 1) return true; } return false; };
    for (const el of document.querySelectorAll('body *')) {
      const r = el.getBoundingClientRect();
      if (r.width && r.right > vw + 1 && getComputedStyle(el).position !== 'fixed' && !el.closest('[hidden],dialog:not([open])') && !clipped(el)) wide.push(el.tagName.toLowerCase() + '#' + el.id + '.' + String(el.className).slice(0, 40) + ' right=' + Math.round(r.right));
    }
    return { scrollWidth: document.documentElement.scrollWidth, clientWidth: vw, wide: wide.slice(0, 5) };
  });
}

async function shot(page, name) {
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, name.replace(/[^\w.-]+/g, '_') + '.png');
  await page.screenshot({ path: file });
  return file;
}

// Shots of one dialog or element, so a long page does not hide it.
async function shotOf(page, selector, name) {
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, name.replace(/[^\w.-]+/g, '_') + '.png');
  await page.locator(selector).first().screenshot({ path: file });
  return file;
}

// A Workbench panel chosen as the GM does it: Chat, Create & edit and Review drafts are tabs, the others are behind "More".
async function openPanel(page, name) {
  const tab = page.locator('[data-wb-panel="' + name + '"]').first();
  if (!(await tab.isVisible())) await page.click('#wb-more-panels');
  await tab.click();
}

// A Workbench project made through the app's own route; returns its id.
async function makeProject(page, base, name) {
  const r = await page.request.post(base + '/api/ai/projects', { data: { name: name || 'E2E project' } });
  if (!r.ok()) throw new Error('project create failed ' + r.status() + ' ' + (await r.text()));
  const j = await r.json();
  return j.id || (j.project && j.project.id);
}

// A fresh chat: same project, the page reloaded on it.
async function openWorkbench(page, projectId, hash) {
  await page.goto('/workbench?project=' + projectId + (hash || '#chat'));
  await page.waitForSelector('#wb-chat-input');
}

// What a test file needs, or why to skip it.
function prerequisites() {
  const pre = H.prerequisites();
  if (pre.skip) return pre;
  if (process.env.ND_BROWSER_TESTS === '0') return { skip: 'ND_BROWSER_TESTS=0' };
  if (fs.existsSync('/opt/pw-browsers') && !process.env.PLAYWRIGHT_BROWSERS_PATH) process.env.PLAYWRIGHT_BROWSERS_PATH = '/opt/pw-browsers';
  try { if (!fs.existsSync(pre.pw.chromium.executablePath())) return { skip: 'Playwright has no Chromium here (PLAYWRIGHT_BROWSERS_PATH)' }; } catch (e) { return { skip: 'Chromium is not available: ' + e.message }; }
  return pre;
}

async function launch(pw) {
  if (fs.existsSync('/opt/pw-browsers') && !process.env.PLAYWRIGHT_BROWSERS_PATH) process.env.PLAYWRIGHT_BROWSERS_PATH = '/opt/pw-browsers';
  return pw.chromium.launch();
}

module.exports = { SHOTS, LOOKS, MODEL, startChatStudio, startWorld, openLook, openPanel, overflow, shot, shotOf, makeProject, openWorkbench, prerequisites, launch, GM: H.GM };
