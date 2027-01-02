// The GM's table settings (docs/TABLE_VIEWS.md): the dialog with its live preview, what is saved, sorting by a header, and the player's
// table, at desktop and phone width.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

// a small square picture, one colour
function png(size, rgb) {
  const crc = (buf) => { let c = ~0; for (const b of buf) { c ^= b; for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1)); } return ~c >>> 0; };
  const chunk = (type, data) => { const len = Buffer.alloc(4); len.writeUInt32BE(data.length); const body = Buffer.concat([Buffer.from(type), data]); const sum = Buffer.alloc(4); sum.writeUInt32BE(crc(body)); return Buffer.concat([len, body, sum]); };
  const head = Buffer.alloc(13); head.writeUInt32BE(size, 0); head.writeUInt32BE(size, 4); head[8] = 8; head[9] = 2;
  const row = Buffer.concat([Buffer.from([0]), Buffer.from(Array(size).fill(rgb).flat())]);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(Buffer.concat(Array(size).fill(row)))), chunk('IEND', Buffer.alloc(0))]);
}

const ZALGO = 'Vex̶̨͎͔̙̦͚̼̲̘̭͂̈́̾̌̓̅̚ the Loud';

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  fs.mkdirSync(path.join(gw.dir, 'uploads'), { recursive: true });
  fs.writeFileSync(path.join(gw.dir, 'uploads/face.png'), png(96, [200, 60, 140]));
  const db = gw.db();
  try {
    const world = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    const add = db.prepare("INSERT INTO entities (id, world_id, kind, name, subtype, summary, body, tags, image_url, visible_to_players, updated_at) VALUES (?, ?, 'character', ?, ?, ?, ?, ?, '/uploads/face.png', ?, '2026-05-06 07:08:09')");
    add.run(11, world, 'Ash Marlow', 'Runner', 'A **quick** courier who knows every rooftop between the docks and the old exchange, and charges for each of them twice over. [gmonly]SECRET one[/gmonly]', '## Attributes\nBody: 4\nStrength: 3', 'docks, courier', 1);
    add.run(12, world, ZALGO, 'Fixer', 'Talks.', '## Attributes\nBody: 12\nStrength: 1', 'docks', 1);
    add.run(13, world, '𝕭𝖗𝖎𝖒', 'Runner', 'Styled name.', '## Attributes\nBody: 7', 'reef', 1);
    add.run(14, world, 'Hidden Hand', 'Fixer', 'SECRET two', '', 'plot', 0);
    db.prepare('INSERT INTO entity_links (source_id, target_id) VALUES (11, 12), (11, 14), (13, 11)').run();
    db.prepare("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) SELECT 60, 'pia@e2e.local', password_hash, 'Pia', 0, 0, 0 FROM users WHERE is_gm = 1 LIMIT 1").run();
    db.prepare("INSERT INTO world_memberships (world_id, user_id, role) VALUES (?, 60, 'player')").run(world);
  } finally { db.close(); }
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

const TABLE = '/kind/character?view=table';
const heads = (page, root) => page.locator((root || '#tv-area') + ' thead .tv-sort').allTextContents();
const names = (page) => page.$$eval('#tv-area .row-cb', (a) => a.map((c) => Number(c.dataset.id)));
const fits = async (page, what) => {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ' scrolls sideways: ' + JSON.stringify(o));
};
// a column's row in the dialog
const col = (page, key) => page.locator('#tv-columns li[data-key="' + key + '"]');

for (const look of W.LOOKS) {
  test('table settings, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.goto(TABLE);
    assert.deepEqual(await heads(page), ['Name', 'Strength', 'Body']);
    assert.equal(await page.getAttribute('#tv-area table', 'class'), 'stat-table');
    await fits(page, 'the default table');
    await W.shot(page, look.name + '-tv-1-default');

    await page.click('#tv-open');
    await page.waitForSelector('#tv-preview table');
    assert.equal(await page.isChecked('#tv-auto'), true);
    await W.shot(page, look.name + '-tv-2-dialog');

    // columns: add, rename, reorder, set a width, keep one from players
    await col(page, 'summary').locator('[data-f="on"]').check();
    await col(page, 'summary').locator('[data-f="label"]').fill('Who they are');
    await col(page, 'connections').locator('[data-f="on"]').check();
    await col(page, 'tags').locator('[data-f="on"]').check();
    await col(page, 'visibility').locator('[data-f="on"]').check();
    await col(page, 'updated').locator('[data-f="on"]').check();
    await col(page, 'stats').locator('[data-f="players"]').uncheck();
    assert.equal(await page.isChecked('#tv-auto'), false);
    for (let i = 0; i < 4; i++) {
      if (await col(page, 'summary').locator('[data-move="-1"]').isDisabled()) break;
      const at = Number(await col(page, 'summary').getAttribute('data-i'));
      if (at <= 1) break;
      await col(page, 'summary').locator('[data-move="-1"]').click();
    }
    await col(page, 'summary').locator('[data-f="width"]').fill('220');
    await page.selectOption('#tv-form [name="spacing"]', 'roomy');
    await page.selectOption('#tv-form [name="thumb_size"]', 'large');
    await page.selectOption('#tv-form [name="thumb_shape"]', 'circle');
    await page.selectOption('#tv-form [name="wrap"]', 'clamp2');
    await page.selectOption('#tv-form [name="borders"]', 'grid');
    await page.check('#tv-form [name="stripes"]');
    await page.waitForFunction(() => {
      const t = document.querySelector('#tv-preview table');
      return t && t.classList.contains('tv-stripes') && t.classList.contains('tv-borders-grid') && t.querySelector('thead').textContent.includes('Who they are');
    });
    assert.deepEqual((await heads(page, '#tv-preview')).slice(0, 2), ['Name', 'Who they are']);
    // the preview takes no part in the page's selection
    assert.equal(await page.locator('#tv-preview .row-cb').count(), 0);
    await W.shot(page, look.name + '-tv-3-preview');
    await page.check('#tv-as-players');
    await page.waitForFunction(() => { const t = document.querySelector('#tv-preview table thead'); return t && !t.textContent.includes('Visibility') && !t.textContent.includes('Body'); });
    assert.equal((await page.textContent('#tv-preview')).includes('SECRET'), false);
    assert.equal((await page.textContent('#tv-preview')).includes('Hidden Hand'), false);
    await page.uncheck('#tv-as-players');
    // the dialog fits the screen
    const box = await page.locator('#tv-dialog').boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= look.width + 1 && box.height <= look.height + 1, JSON.stringify(box));
    const save = await page.locator('#tv-save').boundingBox();
    assert.ok(save.y + save.height <= look.height + 1, 'Save is on the screen');

    await Promise.all([page.waitForNavigation(), page.click('#tv-save')]);
    await page.waitForSelector('#tv-area table.tv-stripes');
    assert.deepEqual((await heads(page)).slice(0, 3), ['Name', 'Who they are', 'Strength']);
    const img = await page.locator('#tv-area .tbl-thumb').first().boundingBox();
    assert.ok(Math.abs(img.width - 64) < 2, 'large pictures: ' + img.width);
    const clamp = await page.$eval('#tv-area .tv-box', (b) => ({ h: b.getBoundingClientRect().height, line: parseFloat(getComputedStyle(b).lineHeight) || parseFloat(getComputedStyle(b).fontSize) * 1.4, w: b.getBoundingClientRect().width }));
    assert.ok(clamp.h <= clamp.line * 2 + 3, 'two lines: ' + JSON.stringify(clamp));
    await fits(page, 'the chosen table');
    await W.shot(page, look.name + '-tv-4-saved');

    // click a heading: sorted by value, again: the other way; a flooded name stays inside its cell
    await Promise.all([page.waitForNavigation(), page.click('#tv-area thead .tv-sort:text-is("Body")')]);
    assert.deepEqual(await names(page), [11, 13, 12, 14]);
    await Promise.all([page.waitForNavigation(), page.click('#tv-area thead .tv-sort:text-is("Body")')]);
    assert.deepEqual(await names(page), [12, 13, 11, 14]);
    assert.equal(await page.getAttribute('#tv-area th[aria-sort]', 'aria-sort'), 'descending');
    await Promise.all([page.waitForNavigation(), page.click('#tv-area thead .tv-sort:text-is("Name")')]);
    assert.deepEqual(await names(page), [11, 13, 14, 12], 'plain forms: Ash, Brim, Hidden, Vex');
    const flood = page.locator('#tv-area .nd-zalgo').first();
    if (await flood.count()) {
      const f = await flood.boundingBox();
      const cell = await flood.locator('xpath=ancestor::td').boundingBox();
      assert.ok(f.y >= cell.y - 12 && f.y + f.height <= cell.y + cell.height + 12, 'the flood stays in its cell');
    }
    assert.deepEqual(page.__problems, []);

    // every theme keeps the table readable
    for (const theme of ['dim', 'contrast']) {
      await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
      await W.shot(page, look.name + '-tv-5-' + theme);
    }

    // a player: what is kept from them is not there
    const context = await browser.newContext({ baseURL: gw.base, viewport: { width: look.width, height: look.height }, colorScheme: look.scheme });
    const player = await context.newPage();
    const r = await player.request.post(gw.base + '/api/login', { data: { email: 'pia@e2e.local', password: W.GM.password } });
    assert.ok(r.ok(), 'player sign-in ' + r.status());
    await player.goto(TABLE);
    const seen = await player.content();
    assert.equal(seen.includes('SECRET') || seen.includes('Hidden Hand') || seen.includes('tv-open'), false);
    const theirs = await heads(player);
    assert.equal(theirs.includes('Body') || theirs.includes('Visibility') || theirs.includes('Updated'), false, theirs.join());
    await W.shot(player, look.name + '-tv-6-player');
    await context.close();

    // grouping, then reset
    await page.goto(TABLE);
    await page.click('#tv-open');
    await page.waitForSelector('#tv-preview table');
    await page.selectOption('#tv-form [name="group"]', 'subtype');
    await Promise.all([page.waitForNavigation(), page.click('#tv-save')]);
    assert.deepEqual(await page.locator('#tv-area .group-label').allTextContents(), ['Fixer', 'Runner']);
    await fits(page, 'the grouped table');
    await W.shot(page, look.name + '-tv-7-grouped');
    await page.click('#tv-open');
    page.once('dialog', (d) => d.accept());
    await Promise.all([page.waitForNavigation(), page.click('#tv-reset')]);
    assert.equal(await page.getAttribute('#tv-area table', 'class'), 'stat-table');
    assert.deepEqual(await heads(page), ['Name', 'Strength', 'Body']);
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
