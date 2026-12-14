// Browser test harness for the microphone features: real Chromium with fake microphones, a mock Studio, and the real nd-gateway binary.
//
// HOW TO RUN (from the repository root; none of this runs in CI, whose glob is tests/*.js):
//   cd rust && cargo build -p nd-gateway --bin nd-gateway && cd ..          # the debug binary, rebuilt only by cargo build
//   NODE_PATH=/opt/node-tools/node_modules PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers \
//     node --test rust/nd-gateway/tests/browser/*.test.js
// Environment: ND_GATEWAY_BIN overrides the binary (default rust/target/debug/nd-gateway, then release). When Playwright, Chromium or the
// binary is missing the tests skip. The gateway ALWAYS runs on a temporary database (DB_PATH in a fresh temp dir): never point it at real data.
// The fake microphone plays a WAV file (--use-file-for-fake-audio-capture); a `%noloop` suffix makes it silent after the end.
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const net = require('node:net');
const { spawn } = require('node:child_process');

const REPO = path.resolve(__dirname, '../../../..');
const GM = { email: 'gm@e2e.local', password: 'gm-e2e-12345' };

// Playwright is not a dependency of the repository: it is found where a machine usually keeps it. The plain `require('playwright')`
// only looks upwards from this file (and in NODE_PATH), which is empty on a machine that installed Playwright globally, so the
// other places are tried too: every NODE_PATH entry, the global `npm root -g`, the common global folders, and the working directory.
function findPlaywright() {
  const dirs = [];
  for (const d of String(process.env.NODE_PATH || '').split(path.delimiter)) if (d) dirs.push(d);
  dirs.push('/opt/node-tools/node_modules', '/usr/local/lib/node_modules_global', '/usr/local/lib/node_modules', '/usr/lib/node_modules', path.join(process.cwd(), 'node_modules'), path.join(REPO, 'node_modules'));
  try {
    const root = require('node:child_process').execFileSync('npm', ['root', '-g'], { encoding: 'utf8', timeout: 5000, stdio: ['ignore', 'pipe', 'ignore'] }).trim();
    if (root) dirs.push(root);
  } catch (e) { /* no npm */ }
  const specs = ['playwright'].concat(dirs.map((d) => path.join(d, 'playwright')));
  for (const spec of specs) {
    try { return require(spec); } catch (e) { /* next */ }
  }
  return null;
}

function findGateway() {
  const cands = [process.env.ND_GATEWAY_BIN, path.join(REPO, 'rust/target/debug/nd-gateway'), path.join(REPO, 'rust/target/release/nd-gateway')];
  for (const c of cands) if (c && fs.existsSync(c)) return c;
  return null;
}

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => resolve(p)); });
    s.on('error', reject);
  });
}

// A mock Studio. POST /v1/audio/transcriptions records {model, bytes, fields, filename} and answers script(call) or {"text": "segment N"}.
// A script answer may carry delayMs (a slow Studio) and status/body.
async function startMockStudio(script) {
  const calls = [];
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      const send = (status, obj) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(obj)); };
      if (req.url.startsWith('/v1/models')) return send(200, { data: [{ id: 'm' }] });
      if (req.url.startsWith('/v1/audio/transcriptions')) {
        const text = body.toString('latin1');
        const fields = {};
        for (const m of text.matchAll(/name="([^"]+)"(?:; filename="([^"]*)")?\r\n(?:Content-Type: [^\r\n]*\r\n)?\r\n([^\r]*)/g)) {
          if (m[2] == null) fields[m[1]] = m[3]; else fields.__filename = m[2];
        }
        const call = { model: fields.model, bytes: body.length, fields, filename: fields.__filename };
        calls.push(call);
        const out = script ? script(call, calls) : { text: 'segment ' + calls.length };
        const answer = () => send(out && out.status ? out.status : 200, out && out.body ? out.body : out);
        if (out && out.delayMs) { setTimeout(answer, out.delayMs); return; }   // a slow Studio
        return answer();
      }
      send(404, { detail: 'no' });
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const url = 'http://127.0.0.1:' + server.address().port;
  return { url, calls, stop: () => new Promise((r) => server.close(r)) };
}

async function startGateway({ studioUrl }) {
  const bin = findGateway();
  if (!bin) throw new Error('no gateway binary');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nd-mic-e2e-'));
  const port = await freePort();
  const env = Object.assign({}, process.env, {
    ND_PYTHON_FREE: '1', DB_PATH: path.join(dir, 'world.db'), ND_ACCEL_ROOT: dir,
    ND_STATIC_DIR: path.join(REPO, 'static'), ND_TEMPLATES_DIR: path.join(REPO, 'assets/templates'), ND_BUNDLED_MAPS_DIR: path.join(REPO, 'assets/maps'),
    ND_GATEWAY_LISTEN: '127.0.0.1:' + port, ND_RUST_ROUTES: 'login,dice_roll,live,pages,writes,ai,mcp,fans,auth',
    SECRET_KEY: 'test-secret-key-for-the-mic-e2e-tests-0123456789', GM_EMAIL: GM.email, GM_PASSWORD: GM.password, ND_PBKDF2_ITERATIONS: '1000',
    UNSLOTH_URL: studioUrl, UNSLOTH_API_KEY: 'k', ND_WORKBENCH_SCHEDULES: '0',
  });
  delete env.ND_BACKUP_DIR;
  const child = spawn(bin, [], { env, stdio: ['ignore', 'pipe', 'pipe'], cwd: dir });
  let log = '';
  child.stdout.on('data', (d) => { log += d; });
  child.stderr.on('data', (d) => { log += d; });
  const base = 'http://127.0.0.1:' + port;
  const deadline = Date.now() + 20000;
  let up = false;
  while (Date.now() < deadline && child.exitCode == null) {
    try {
      const ok = await new Promise((resolve) => { http.get(base + '/health', (r) => { r.resume(); resolve(r.statusCode === 200); }).on('error', () => resolve(false)); });
      if (ok) { up = true; break; }
    } catch (e) { /* retry */ }
    await new Promise((r) => setTimeout(r, 250));
  }
  if (!up) { child.kill(); throw new Error('the gateway did not start: ' + log.slice(-2000)); }
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(path.join(dir, 'world.db'));
  db.exec("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (701, 1, 1, 'Mic test')");
  try { db.exec("UPDATE app_settings SET llm_url = '" + studioUrl + "', llm_api_key = 'k'"); } catch (e) { /* the env covers it */ }
  db.close();
  return {
    base, dir, log: () => log,
    stop: async () => { child.kill('SIGTERM'); await new Promise((r) => { child.on('exit', r); setTimeout(r, 3000); }); fs.rmSync(dir, { recursive: true, force: true }); },
  };
}

function launch(pw, wavPath, opts) {
  opts = opts || {};
  if (fs.existsSync('/opt/pw-browsers') && !process.env.PLAYWRIGHT_BROWSERS_PATH) process.env.PLAYWRIGHT_BROWSERS_PATH = '/opt/pw-browsers';
  return pw.chromium.launch({
    args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream',
      '--use-file-for-fake-audio-capture=' + wavPath + (opts.noloop ? '%noloop' : ''), '--autoplay-policy=no-user-gesture-required'],
  });
}

async function login(page, base) {
  const r = await page.request.post(base + '/api/login', { data: GM });
  if (!r.ok()) throw new Error('login failed ' + r.status());
}

// Test-only thresholds the page reads from window.__ndMicTuning.
function tune(page, obj) { return page.addInitScript((o) => { window.__ndMicTuning = o; }, obj); }

// Wraps getUserMedia so every opened track is reachable as window.__ndTracks (for simulateUnplug).
function trackStreams(page) {
  return page.addInitScript(() => {
    window.__ndTracks = [];
    const md = navigator.mediaDevices;
    if (!md || !md.getUserMedia) return;
    const orig = md.getUserMedia.bind(md);
    md.getUserMedia = async (c) => { const s = await orig(c); s.getAudioTracks().forEach((t) => window.__ndTracks.push(t)); return s; };
  });
}

// A device that "ends": stop every recorded track and fire `ended`, as a Bluetooth drop does.
function simulateUnplug(page) {
  return page.evaluate(() => { for (const t of window.__ndTracks || []) { if (t.readyState === 'live') { t.stop(); t.dispatchEvent(new Event('ended')); } } });
}

// A fresh context with the microphone allowed, the wrappers installed and the GM signed in.
async function openPage(browser, base, opts) {
  opts = opts || {};
  const context = await browser.newContext({ permissions: ['microphone'], baseURL: base });
  const page = await context.newPage();
  if (opts.tuning) await tune(page, opts.tuning);
  await trackStreams(page);
  if (opts.init) await page.addInitScript(opts.init);
  page.on('pageerror', (e) => { (page.__errors = page.__errors || []).push(String(e)); });
  await login(page, base);
  return page;
}

// Chooses a microphone by its label in Settings > Microphone (what a person does once), so recorders remember it.
async function chooseMic(page, labelPart) {
  await page.goto('/settings#mic-settings');
  await page.waitForSelector('#nd-mic-device');
  const allow = page.getByRole('button', { name: /Allow microphone/ });
  if (await allow.isVisible().catch(() => false)) await allow.click();
  await page.waitForFunction((l) => [...document.querySelectorAll('#nd-mic-device option')].some((o) => o.textContent.includes(l)), labelPart);
  const label = await page.$$eval('#nd-mic-device option', (os, l) => os.map((o) => o.textContent).find((t) => t.includes(l)), labelPart);
  await page.selectOption('#nd-mic-device', { label });
  return label;
}

// An init script that lets a test hide devices from enumerateDevices: window.__ndHide = /regex/ (null shows everything).
const HIDE_DEVICES_INIT = () => {
  window.__ndHide = null;
  const md = navigator.mediaDevices;
  if (!md || !md.enumerateDevices) return;
  const orig = md.enumerateDevices.bind(md);
  md.enumerateDevices = async () => (await orig()).filter((d) => !(window.__ndHide && window.__ndHide.test(d.label)));
};

// A temp WAV file for the fake microphone.
function writeWav(buf, name) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nd-mic-wav-'));
  const p = path.join(dir, name || 'mic.wav');
  fs.writeFileSync(p, buf);
  return p;
}

// Everything a test file needs, or why to skip.
function prerequisites() {
  const pw = findPlaywright();
  if (!pw) return { skip: 'Playwright is not installed (set NODE_PATH=/opt/node-tools/node_modules)' };
  if (!findGateway()) return { skip: 'no nd-gateway binary (cd rust && cargo build -p nd-gateway --bin nd-gateway)' };
  try { require('node:sqlite'); } catch (e) { return { skip: 'node:sqlite is not available' }; }
  return { pw };
}

module.exports = { REPO, GM, findPlaywright, findGateway, startMockStudio, startGateway, launch, login, tune, trackStreams, simulateUnplug, openPage, writeWav, prerequisites, chooseMic, HIDE_DEVICES_INIT };
