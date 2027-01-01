// Unusual text in a real browser (docs/TEXT_STYLES.md): the Zalgo case before (containment files blocked) and after, phone and desktop.
// The gateway runs on a temporary database. Skips itself without Playwright, Chromium or the gateway binary.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

// marks that stack on one another, so the flood climbs and falls far from the line as in a real page
const ABOVE = ['\u030d', '\u030e', '\u0301', '\u0300', '\u0304'], BELOW = ['\u0329', '\u0317', '\u0323'];
const zalgo = (s, n) => Array.from(s, (c, i) => (c === ' ' ? c : c + Array.from({ length: n - (i % 3) * 4 }, (_, k) => (k % 2 ? BELOW[(i + k) % 3] : ABOVE[(i + k) % 5])).join(''))).join('');
const NAME = zalgo('Moerte', 40);

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
  const db = gw.db();
  try {
    const wid = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    const ins = db.prepare("INSERT INTO entities (id, world_id, name, kind, folder, summary, body, visible_to_players, created_at, updated_at) VALUES (?, ?, ?, 'creature', 'Old Dark Gods', ?, ?, 1, '2026-12-28 14:10:00', '2026-12-28 14:10:00')");
    ins.run(900, wid, NAME, 'God of eternal death.', 'Its name is ' + NAME + '. Runes: ᛗᛟᛖᚱᛏᛖ. Signs: 🜂 🝳.');
    ins.run(901, wid, 'Acolyte of Moerte', 'Quiet servant of Moerte', 'Prays to Moerte.');
  } finally { db.close(); }
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

// the sandbox's monospace font piles marks in one place; a font that stacks them (as on the GM's machine) shows the real spill
const stacking = (page) => page.addStyleTag({ content: 'h1, h1 *, .breadcrumb *, .rendered-md * { font-family: "DejaVu Sans", "Noto Sans", sans-serif !important }' });

const heights = (page) => page.evaluate(() => Array.from(document.querySelectorAll('.nd-zalgo'), (e) => ({ h: e.getBoundingClientRect().height, line: parseFloat(getComputedStyle(e).fontSize), clip: getComputedStyle(e).overflowY })));

for (const look of W.LOOKS) {
  test('a flooded name is contained, kept as written and titled plainly: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.route('**/static/{js/nd-text.js,css/nd-text.css}*', (r) => r.abort());
    await page.goto('/entity/900');
    await stacking(page);
    await W.shot(page, 'zalgo-before-' + look.name);
    await page.unroute('**/static/{js/nd-text.js,css/nd-text.css}*');
    await page.goto('/entity/900');
    await page.waitForSelector('h1 .nd-zalgo');
    await stacking(page);
    await W.shot(page, 'zalgo-after-' + look.name);
    assert.equal(await page.locator('h1').textContent(), NAME, 'the text on the page is the text stored');
    assert.equal(await page.title().then((t) => t.startsWith('Moerte')), true);
    assert.equal(await page.locator('h1 .nd-zalgo').getAttribute('aria-label'), 'Moerte');
    for (const s of await heights(page)) {
      assert.ok(s.h < s.line * 3.5, 'the marks stay within about a line ' + JSON.stringify(s));
      assert.match(s.clip, /clip|hidden/);
    }
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'no sideways scrolling ' + JSON.stringify(o));
    await page.goto('/kind/creature?folder=Old%20Dark%20Gods');
    await page.waitForSelector('.nd-zalgo', { state: 'attached' });
    await W.shot(page, 'zalgo-list-' + look.name);
    await page.close();
  });
}

test('the world setting lets marks spill, and a reader with effects off gets them contained', { skip: pre.skip }, async () => {
  const db = gw.db();
  try { db.prepare('UPDATE worlds SET text_spill = 1').run(); } finally { db.close(); }
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/entity/900');
  await page.waitForSelector('h1 .nd-zalgo');
  assert.equal(await page.locator('h1 .nd-zalgo').evaluate((e) => getComputedStyle(e).overflowY), 'visible');
  await page.evaluate(() => localStorage.setItem('ndTextFx', 'off'));
  await page.reload();
  await page.waitForSelector('h1 .nd-zalgo');
  assert.match(await page.locator('h1 .nd-zalgo').evaluate((e) => getComputedStyle(e).overflowY), /clip|hidden/);
  const again = gw.db();
  try { again.prepare('UPDATE worlds SET text_spill = 0').run(); } finally { again.close(); }
  await page.close();
});
