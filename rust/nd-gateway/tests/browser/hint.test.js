// The "?" Hint button in a real browser against the real gateway: opening, closing, focus, the player's view, Russian, a phone screen and
// the cockpit. Set ND_HINT_SHOTS to a folder to keep screenshots. Run as described in harness.js.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const path = require('node:path');
const H = require('./harness.js');

const pre = H.prerequisites();
const skip = pre.skip || false;
const PLAYER = { email: 'player@e2e.local', password: 'player-e2e-12345' };
let gw, browser;

before(async () => {
  if (skip) return;
  gw = await H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(path.join(gw.dir, 'world.db'));
  const salt = Buffer.alloc(16, 7);
  const hash = salt.toString('hex') + '$' + crypto.pbkdf2Sync(PLAYER.password, salt, 1000, 32, 'sha256').toString('hex');
  db.prepare("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, ?, ?, 'Player', 0, 0, 0)").run(PLAYER.email, hash);
  db.exec("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')");
  db.close();
  browser = await pre.pw.chromium.launch();
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

async function open(viewport, who, cookies) {
  const context = await browser.newContext({ baseURL: gw.base, viewport });
  if (cookies) await context.addCookies(cookies.map((c) => Object.assign({ url: gw.base }, c)));
  const page = await context.newPage();
  page.__errors = [];
  page.on('pageerror', (e) => page.__errors.push(String(e)));
  if (who) {
    const r = await page.request.post(gw.base + '/api/login', { data: who });
    assert.ok(r.ok(), 'signed in');
  }
  return page;
}

async function shot(page, name) {
  if (process.env.ND_HINT_SHOTS) await page.screenshot({ path: path.join(process.env.ND_HINT_SHOTS, name + '.png') });
}

const dialog = (page) => page.locator('dialog.nd-hint-dialog');
const hintButton = (page) => page.getByRole('button', { name: 'Hint', exact: true }).first();

test('the panel opens from the keyboard, closes by Esc and by its button, and gives focus back', { skip }, async () => {
  const page = await open({ width: 1280, height: 800 }, H.GM);
  await page.goto('/');
  await hintButton(page).focus();
  await page.keyboard.press('Enter');
  await dialog(page).waitFor();
  assert.equal(await dialog(page).locator('h2').innerText(), 'Home');
  assert.ok(await dialog(page).locator('li', { hasText: 'Quick Links' }).count(), 'the GM sees GM items');
  await shot(page, 'desktop-home');
  await page.keyboard.press('Tab');
  assert.ok(await page.evaluate(() => !!document.activeElement.closest('dialog.nd-hint-dialog')), 'Tab stays in the panel');
  await page.keyboard.press('Escape');
  await dialog(page).waitFor({ state: 'detached' });
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Hint');
  await hintButton(page).click();
  await dialog(page).getByRole('button', { name: 'Close' }).click();
  await dialog(page).waitFor({ state: 'detached' });
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Hint');
  await page.goto('/settings?tab=system');
  await hintButton(page).click();
  assert.match(await dialog(page).locator('h3').first().innerText(), /System/);
  await shot(page, 'desktop-settings');
  assert.deepEqual(page.__errors, []);
  await page.context().close();
});

test('a player is not shown what only the GM can do', { skip }, async () => {
  const page = await open({ width: 1280, height: 800 }, PLAYER);
  await page.goto('/');
  await hintButton(page).click();
  await dialog(page).waitFor();
  const text = await dialog(page).innerText();
  assert.match(text, /Start here/);
  assert.doesNotMatch(text, /Quick Links|World Summary|GM only/);
  await shot(page, 'desktop-player');
  await page.context().close();
});

test('on a phone the button is on screen, the panel fits, and Russian is shown', { skip }, async () => {
  const page = await open({ width: 360, height: 700 }, H.GM, [{ name: 'nd_lang', value: 'ru' }]);
  for (const url of ['/', '/export/auto-backup', '/maps']) {
    await page.goto(url);
    const button = page.locator('.nav-hint');
    const box = await button.boundingBox();
    assert.ok(box && box.x >= 0 && box.x + box.width <= 360 && box.y >= 0 && box.y < 120, url + ' button at ' + JSON.stringify(box));
    const burger = await page.locator('#nav-toggle').boundingBox();
    if (burger) assert.ok(Math.abs(burger.y - box.y) < 30, url + ': the button shares the top row with the menu');
  }
  await page.goto('/export/auto-backup');
  await shot(page, 'phone-bar');
  await page.locator('.nav-hint').click();
  await dialog(page).waitFor();
  assert.equal(await dialog(page).locator('h2').innerText(), 'Автоматические копии');
  const d = await dialog(page).boundingBox();
  assert.ok(d.x >= 0 && d.x + d.width <= 360 && d.y >= 0 && d.y + d.height <= 700, JSON.stringify(d));
  await shot(page, 'phone-panel');
  assert.deepEqual(page.__errors, []);
  await page.context().close();
});

test('the signed out sign in page, the cockpit and the embedded view', { skip }, async () => {
  const out = await open({ width: 390, height: 800 });
  await out.goto('/login');
  await hintButton(out).click();
  await dialog(out).waitFor();
  assert.equal(await dialog(out).locator('h2').innerText(), 'Sign in');
  await shot(out, 'phone-login');
  await out.context().close();
  for (const viewport of [{ width: 1366, height: 700 }, { width: 390, height: 800 }]) {
    const page = await open(viewport, H.GM);
    await page.goto('/cockpit');
    await page.locator('[data-nd-hint-open]:visible').first().click();
    await dialog(page).waitFor();
    assert.equal(await dialog(page).locator('h2').innerText(), 'Cockpit');
    await shot(page, 'cockpit-' + viewport.width);
    await page.goto('/cockpit?embed=1');
    assert.equal(await page.locator('[data-nd-hint-open]:visible').count(), 0, 'no button inside an embedded view');
    await page.context().close();
  }
});
