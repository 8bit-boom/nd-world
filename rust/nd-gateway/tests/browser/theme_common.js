// Shared helpers of the theme browser tests (theme_safety, theme_hero): a gateway on a temporary database, a signed-in GM page in a chosen
// look (width, Dark / Light / Contrast) and a request log. Never points at real data: harness.startGateway always uses a fresh DB_PATH.
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const H = require('./harness.js');

const SHOTS = process.env.ND_SHOTS_DIR || path.join(os.tmpdir(), 'nd-theme-shots');
const LOOKS = [
  { name: 'desktop-dark', w: 1280, h: 800, theme: '' },
  { name: 'desktop-light', w: 1280, h: 800, theme: 'light' },
  { name: 'phone-dark', w: 360, h: 740, theme: '' },
  { name: 'phone-light', w: 360, h: 740, theme: 'light' },
];

function launch(pw) {
  if (fs.existsSync('/opt/pw-browsers') && !process.env.PLAYWRIGHT_BROWSERS_PATH) process.env.PLAYWRIGHT_BROWSERS_PATH = '/opt/pw-browsers';
  return pw.chromium.launch();
}

function openDb(gw) {
  const { DatabaseSync } = require('node:sqlite');
  return new DatabaseSync(path.join(gw.dir, 'world.db'));
}

// SQL against the temporary database of a running gateway.
function sql(gw, text, params) {
  const db = openDb(gw);
  try { return db.prepare(text).all(...(params || [])); } finally { db.close(); }
}

// A page signed in as the GM; `theme` is the person's own look ('', 'light', 'dim', 'contrast'). Every request URL is kept in page.__requests.
async function openLook(browser, gw, look) {
  const context = await browser.newContext({ baseURL: gw.base, viewport: { width: look.w, height: look.h }, reducedMotion: look.reducedMotion ? 'reduce' : 'no-preference' });
  const page = await context.newPage();
  page.__requests = [];
  page.__problems = [];
  page.on('request', (r) => page.__requests.push(r.url()));
  page.on('pageerror', (e) => page.__problems.push(String(e)));
  page.on('console', (m) => { if (m.type() === 'error') page.__problems.push(m.text()); });
  await H.login(page, gw.base);
  const r = await page.request.post(gw.base + '/api/view-prefs/site', { data: { options: { theme: look.theme || '', nav: look.nav || 'top', width: 'centered', density: 'comfortable', scale: '', motion: look.motion || '', fx: look.fx || 'on' }, pins: [] } });
  if (!r.ok()) throw new Error('could not set the look: ' + r.status());
  return page;
}

// Requests that left the test server.
function outside(page, gw) {
  return page.__requests.filter((u) => !u.startsWith(gw.base) && !u.startsWith('data:') && !u.startsWith('about:') && !u.startsWith('blob:'));
}

async function overflow(page) {
  return page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth }));
}

async function shot(page, name) {
  fs.mkdirSync(SHOTS, { recursive: true });
  const p = path.join(SHOTS, name + '.png');
  await page.screenshot({ path: p, fullPage: false });
  return p;
}

// WCAG contrast of two "rgb(r, g, b)" strings.
function ratio(a, b) {
  const ch = (s) => (s.match(/[\d.]+/g) || [0, 0, 0]).slice(0, 3).map(Number);
  const lum = (c) => { const [r, g, b2] = c.map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }); return 0.2126 * r + 0.7152 * g + 0.0722 * b2; };
  const [x, y] = [lum(ch(a)), lum(ch(b))];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

// Imports a theme object into world 1 as the signed-in GM of `page`.
async function importTheme(page, gw, obj) {
  const r = await page.request.post(gw.base + '/worlds/1/theme/import', { multipart: { file: { name: 't.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(obj)) } }, maxRedirects: 0 });
  if (![200, 303].includes(r.status())) throw new Error('import answered ' + r.status() + ' ' + (await r.text()));
}

module.exports = { H, SHOTS, LOOKS, launch, sql, openLook, outside, overflow, shot, ratio, importTheme };
