// Notes, tables and pictures from an archive in a real browser (docs/IMPORT_PLAN.md IM-10 to IM-17): the inventory offers "Make entities (no AI)" and
// "Attach to the entity it matches"; the review lists the entries read without the AI (badge, source path, folder) with the picture that matched; Import writes
// them; the report says what became of every file; one file is undone and the rest stays; then everything. No model is called. Phone (390 px) and
// desktop (1280 px), dark and light, no console errors, no sideways scroll. Skips itself without Playwright, Chromium or the gateway binary (CI).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const zlib = require('node:zlib');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

function zipStore(files) {
  const parts = [], central = [];
  let offset = 0;
  for (const [name, content] of Object.entries(files)) {
    const data = Buffer.isBuffer(content) ? content : Buffer.from(content), nm = Buffer.from(name), crc = zlib.crc32(data);
    const local = Buffer.alloc(30); local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt32LE(crc, 14); local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22); local.writeUInt16LE(nm.length, 26);
    parts.push(local, nm, data);
    const c = Buffer.alloc(46); c.writeUInt32LE(0x02014b50, 0); c.writeUInt16LE(20, 4); c.writeUInt16LE(20, 6); c.writeUInt32LE(crc, 16); c.writeUInt32LE(data.length, 20); c.writeUInt32LE(data.length, 24); c.writeUInt16LE(nm.length, 28); c.writeUInt32LE(offset, 42);
    central.push(c, nm);
    offset += 30 + nm.length + data.length;
  }
  const cd = Buffer.concat(central), end = Buffer.alloc(22), n = Object.keys(files).length;
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(n, 8); end.writeUInt16LE(n, 10); end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, cd, end]);
}

// A real little PNG (a flat colour), so the thumbnail in the review is a picture and not a broken image.
function png(w, h, rgb) {
  const crcOf = (b) => { const n = Buffer.alloc(4); n.writeUInt32BE(zlib.crc32(b) >>> 0); return n; };
  const chunk = (type, data) => { const len = Buffer.alloc(4); len.writeUInt32BE(data.length); const t = Buffer.concat([Buffer.from(type), data]); return Buffer.concat([len, t, crcOf(t)]); };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) { const o = y * (w * 3 + 1) + 1 + x * 3; raw[o] = rgb[0]; raw[o + 1] = rgb[1]; raw[o + 2] = rgb[2]; }
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

// A Universal VTT map with a real 320 x 320 picture (10 x 10 squares).
const UVTT = Buffer.from(JSON.stringify({ format: 0.3, resolution: { map_origin: { x: 0, y: 0 }, map_size: { x: 10, y: 10 }, pixels_per_grid: 32 }, line_of_sight: [[{ x: 1, y: 1 }, { x: 5, y: 1 }]], portals: [], lights: [], environment: { baked_lighting: true, ambient_light: 'ffffffff' }, image: png(320, 320, [30, 60, 120]).toString('base64') }));

const ZIP = zipStore({
  'maps/Арена.dd2vtt': UVTT,
  'clips/Мира.mp4': Buffer.concat([Buffer.from([0, 0, 0, 0x18]), Buffer.from('ftypmp42'), Buffer.alloc(64)]),
  'Cast/Мира.md': '---\ntype: npc\naliases: [Кэп]\ntags: [crew]\nlocation: "[[Pier 9]]"\n---\nКапитан «Чайки». Friend of [[Bob]].\n',
  'Places/Pier 9.md': '---\ntype: location\n---\nWhere the ferry ends. [[Мира]] docks here.\n',
  'Bestiary/wolves.csv': 'Название;Тип;Описание;HP\nВолк;существо;Серый хищник;37\nМедведь;;Большой;60\n',
  'art/Мира.png': png(48, 48, [200, 60, 60]),
  'art/stray.png': png(48, 48, [60, 60, 200]),
  'old/sheet.doc': Buffer.concat([Buffer.from([0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]), Buffer.alloc(300)]),
  '.obsidian/app.json': '{}',
});

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

function row(sql, ...args) { const db = gw.db(); try { return db.prepare(sql).get(...args); } finally { db.close(); } }

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('archive pass 2: notes, a table and pictures without the AI, the report, undo per file: ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const page = await W.openLook(browser, gw, look);
    await page.goto('/kind/character');
    await page.click('#nd-ai-open');
    await page.waitForSelector('#nd-ai-dialog[open] #nd-ai-file');
    await page.setInputFiles('#nd-ai-file', { name: 'harbor-vault.zip', mimeType: 'application/zip', buffer: ZIP });
    await page.waitForSelector('#nd-ai-tree');
    // notes are read by the AI by default now (the AI is set up in this world); tables stay exact
    let sum0 = await page.locator('#nd-ai-summary').innerText();
    assert.match(sum0, /2 files for the AI/, sum0);
    assert.match(sum0, /1 note or table as entities \(no AI\)/, sum0);
    assert.match(await page.locator('.nd-ai-sel[aria-label*="Мира.md"]').innerText(), /Read with the AI \(default\)/);
    assert.match((await page.locator('#nd-ai-opts-label').innerText()).trim(), /^Options for the AI$/, 'a file goes to the AI');
    // the model picker lists the models and defaults to the server's choice
    await page.click('.nd-ai-opts > summary');
    assert.match(await page.locator('#nd-ai-model option').first().innerText(), /^Use the (system|Assist|Import) default/);
    assert.ok(await page.locator('#nd-ai-model option').count() >= 1);
    await W.shot(page, 'pass2-' + look.name + '-0-options-model');
    // "Set all files to…": the notes go without the AI; pictures cannot use that method and are counted
    assert.equal(await page.locator('#nd-ai-bgroup option[value="audio"]').count(), 0, 'only the kinds that are in the archive are offered');
    await page.selectOption('#nd-ai-bgroup', 'all');
    await page.selectOption('#nd-ai-bmethod', 'structured');
    await page.click('#nd-ai-bapply');
    assert.match(await page.locator('#nd-ai-bmsg').innerText(), /^Changed 3, \d+ could not use it$/);
    await W.shot(page, 'pass2-' + look.name + '-0-bulk');
    await clean(page, look.name + ' bulk');
    const sum = await page.locator('#nd-ai-summary').innerText();
    assert.match((await page.locator('#nd-ai-opts-label').innerText()).trim(), /^Import options$/, 'no file goes to the AI now');
    assert.match(sum, /3 notes and tables as entities \(no AI\)/, sum);
    assert.match(sum, /3 pictures and clips to attach where they match/, sum);
    assert.match(sum, /1 map to import \(GM-only\)/, sum);
    assert.equal((await page.locator('#nd-ai-opts-label').innerText()).trim(), 'Import options', 'no file goes to the AI, so the options are not "for the AI"');
    const choices = await page.locator('.nd-ai-sel[aria-label*="wolves.csv"]').innerText();
    assert.match(choices, /Make entities \(no AI\)/);
    assert.match(await page.locator('.nd-ai-sel[aria-label*="stray.png"]').innerText(), /Attach to the entity it matches/);
    await W.shot(page, 'pass2-' + look.name + '-1-inventory');
    await clean(page, look.name + ' inventory');

    await page.click('#nd-ai-go');
    await page.waitForSelector('#nd-di-dialog[open] .nd-di-row', { timeout: 25000 });
    const names = await page.locator('.nd-di-name').evaluateAll((els) => els.map((e) => e.value));
    assert.deepEqual(names.sort(), ['Pier 9', 'Волк', 'Медведь', 'Мира']);
    assert.equal(await page.locator('.nd-di-badge').count(), 4, 'every row says it was read without the AI');
    assert.equal(studio.requests.length, 0, 'no model was asked');
    await page.waitForSelector('.nd-di-media img');
    assert.equal(await page.locator('.nd-di-media img').count(), 1, 'one picture matched (the stray one matched nothing)');
    assert.ok(await page.locator('.nd-di-media img').first().evaluate((i) => i.complete && i.naturalWidth === 48), 'the thumbnail loaded');
    assert.match(await page.locator('#nd-di-body').innerText(), /Read from Cast\/Мира\.md/);
    await W.shot(page, 'pass2-' + look.name + '-2-review');
    await clean(page, look.name + ' review');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('Мира','Pier 9','Волк','Медведь')").n, 0, 'nothing is written before Import');

    await page.click('#nd-di-apply');
    await page.waitForSelector('#nd-di-undo');
    await page.waitForSelector('#nd-di-report .nd-di-rep li');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('Мира','Pier 9','Волк','Медведь')").n, 4);
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE visible_to_players=1 AND name IN ('Мира','Pier 9','Волк','Медведь')").n, 0, 'GM only');
    assert.match(row("SELECT image_url AS u FROM entities WHERE name='Мира'").u || '', /^\/uploads\/gallery\//, 'the portrait named like the entity');
    const rep = await page.locator('#nd-di-report').innerText();
    assert.match(rep, /art\/stray\.png — skipped/);
    assert.match(rep, /old\/sheet\.doc — skipped: .*save it as \.docx/);
    assert.match(rep, /Cast\/Мира\.md — imported/);
    assert.match(rep, /maps\/Арена\.dd2vtt — imported.*map Арена \(GM-only\)/);
    assert.match(rep, /1 map imported \(GM-only\)/);
    assert.match(rep, /clips\/Мира\.mp4 — attached/);
    assert.equal(row("SELECT COUNT(*) AS n FROM schematics WHERE image_url LIKE '/uploads/schematics/%'").n, 1, 'the map became a schematic');
    assert.equal(row("SELECT COUNT(*) AS n FROM video_clips WHERE entity_id IS NOT NULL AND visible_to_players=0").n, 1, 'the clip is attached hidden');
    // the Created list keeps its bullets inside the screen
    const bullets = await page.locator('ul.nd-di-res').first().evaluate((u) => { const cs = getComputedStyle(u), r = u.getBoundingClientRect(); return { type: cs.listStyleType, pad: parseFloat(cs.paddingLeft), left: r.left, width: innerWidth }; });
    assert.equal(bullets.type, 'disc'); assert.ok(bullets.pad >= 16 && bullets.left + bullets.pad > 8 && bullets.left < bullets.width, 'bullets: ' + JSON.stringify(bullets));
    await W.shot(page, 'pass2-' + look.name + '-3-report');
    await clean(page, look.name + ' report');

    // undo the map file: the map goes, the entries stay
    page.once('dialog', (d) => d.accept());
    await page.locator('.nd-di-fundo[aria-label$="maps/Арена.dd2vtt"]').click();
    await page.waitForFunction(() => /maps\/Арена\.dd2vtt — undone/.test(document.getElementById('nd-di-report') ? document.getElementById('nd-di-report').innerText : ''));
    assert.equal(row("SELECT COUNT(*) AS n FROM schematics WHERE image_url LIKE '/uploads/schematics/%'").n, 0, 'the map is taken back');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name='Pier 9'").n, 1);

    // undo one file: the other entries stay
    page.once('dialog', (d) => d.accept());
    await page.locator('.nd-di-fundo[aria-label$="Cast/Мира.md"]').click();
    await page.waitForFunction(() => /Cast\/Мира\.md — undone/.test(document.getElementById('nd-di-report') ? document.getElementById('nd-di-report').innerText : ''));
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name='Мира'").n, 0);
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name='Pier 9'").n, 1, 'the other file stays');
    await W.shot(page, 'pass2-' + look.name + '-4-undo-file');
    await clean(page, look.name + ' undo file');

    page.once('dialog', (d) => d.accept());
    await page.click('#nd-di-undo');
    await page.waitForFunction(() => /Undone\./.test(document.getElementById('nd-di-body').innerText));
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('Мира','Pier 9','Волк','Медведь')").n, 0);
    await page.context().close();
  });
}
