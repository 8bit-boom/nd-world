// "Import from an archive" in a real browser, against the real gateway (on a temp DB) and a fake chat model: open the dialog from the Entities list page, drop a
// zip, read the inventory (counts, folders, the reasons), choose for a folder, start, watch it hand over to the usual review, import, see the entity, and a
// refused archive (RAR) say why. Phone (390 px) and desktop (1280 px), dark and light, no console errors, no sideways page scroll.
// Skips itself where Playwright, Chromium or the gateway binary is missing (CI). Screenshots go to ND_SHOTS_DIR (scale 1).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const zlib = require('node:zlib');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const MD = '# Harbor\nHARBORDOC The harbor town of Gullhaven.\n\n## Crew\nCaptain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.\n';
const MIRA = { name: 'Captain Mira', kind: 'character', subtype: 'NPC', aliases: ['Cap'], summary: 'Commands the Gull.', body: 'Captain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.', tags: ['ship'], quote: 'Captain Mira commands the ship Gull', confidence: 'high' };
const PIER = { name: 'Pier 9', kind: 'location', summary: 'Where the ferry ends.', body: 'Pier 9 is where the ferry ends and the gulls begin.', quote: 'Pier 9 is where the ferry ends', confidence: 'high' };

// A zip with stored (uncompressed) entries; names are UTF-8 (valid UTF-8 without the flag is read as UTF-8).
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
const PNG = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(60)]);
const OLE = Buffer.concat([Buffer.from([0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]), Buffer.alloc(300)]);
const ZIP = zipStore({
  'Харбор/harbor-notes.md': MD,
  'Харбор/docks.txt': 'DOCKSDOC Pier 9 is where the ferry ends and the gulls begin to cry loudly at night.',
  'Харбор/NPC/Boris.md': '---\ntitle: Boris\ntags: [npc]\n---\nThe harbor master.',
  'Харбор/portrait.png': PNG,
  'bestiary.csv': 'name,hp\nGoblin,7\n',
  'old/sheet.doc': OLE,
  '.obsidian/app.json': '{}',
  '__MACOSX/._notes.md': 'junk',
});
const RAR = Buffer.concat([Buffer.from([0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00]), Buffer.alloc(400, 7)]);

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
  test('archive: upload, inventory, choices, unpack, review, import, a refused RAR: ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'HARBORDOC', reply: { entities: [MIRA] }, repeat: true }, { match: 'DOCKSDOC', reply: { entities: [PIER] }, repeat: true });
    const page = await W.openLook(browser, gw, look);
    await page.goto('/kind/character');
    assert.ok(await page.locator('#nd-ai-open').isVisible(), 'the GM sees the Import from archive button');
    await page.click('#nd-ai-open');
    await page.waitForSelector('#nd-ai-dialog[open] #nd-ai-file');
    await W.shot(page, 'archive-' + look.name + '-1-setup');
    await clean(page, look.name + ' setup');

    // a damaged RAR is refused with a plain message (415 in a build without the rar feature, 422 in the image, which has it; the browser logs the refusal it was meant to get)
    await page.setInputFiles('#nd-ai-file', { name: 'vault.rar', mimeType: 'application/octet-stream', buffer: RAR });
    await page.waitForFunction(() => /This is a RAR archive|not a RAR archive/.test(document.getElementById('nd-ai-msg').innerText));
    page.__problems = page.__problems.filter((x) => !/status of 4(15|22)/.test(x));
    await W.shot(page, 'archive-' + look.name + '-2-rar');

    // the real archive
    await page.setInputFiles('#nd-ai-file', { name: 'vault.zip', mimeType: 'application/zip', buffer: ZIP });
    await page.waitForSelector('#nd-ai-tree');
    // the note with frontmatter (Boris) is read by the AI by default now, the table stays without it
    const sum = await page.locator('#nd-ai-summary').innerText();
    assert.match(await page.locator('.nd-ai-sel[aria-label*="Boris.md"]').innerText(), /Read with the AI \(default\)/);
    assert.match(sum, /^8 files: 3 files for the AI/, sum);
    assert.match(sum, /1 note or table as entities \(no AI\)/, sum);
    assert.match(sum, /1 picture or clip to attach where they match/, sum);
    const text = await page.locator('#nd-ai-body').innerText();
    assert.match(text, /VAULT\.ZIP|vault\.zip/i);
    assert.match(text, /2 of them junk/);
    assert.ok(await page.locator('.nd-ai-folder').count() >= 3, 'folders are listed (Харбор, old, the junk ones)');
    await W.shot(page, 'archive-' + look.name + '-3-inventory');
    await clean(page, look.name + ' inventory');

    // a small archive opens its folders; junk folders (__MACOSX, .obsidian) stay closed until asked
    assert.equal(await page.locator('.nd-ai-tog[data-path="Харбор"]').getAttribute('aria-expanded'), 'true');
    assert.equal(await page.locator('.nd-ai-tog[data-path="__MACOSX"]').getAttribute('aria-expanded'), 'false');
    const list = await page.locator('#nd-ai-tree').innerText();
    assert.match(list, /harbor-notes\.md/);
    assert.match(list, /portrait\.png/);
    assert.match(await page.locator('.nd-ai-sel[aria-label*="portrait.png"]').innerText(), /Attach to the entity it matches/, 'a picture is attached to the entity it matches');
    assert.match(list, /save it as \.docx or PDF/, 'the old .doc says what to do');
    assert.doesNotMatch(list, /\._notes\.md/, 'the junk file is hidden inside its closed folder');
    await W.shot(page, 'archive-' + look.name + '-4-folder');
    await clean(page, look.name + ' folder');
    await page.locator('.nd-ai-tog[data-path="Харбор"]').click();
    assert.doesNotMatch(await page.locator('#nd-ai-tree').innerText(), /harbor-notes\.md/, 'a closed folder hides its files');
    await page.locator('.nd-ai-tog[data-path="Харбор"]').click();
    await page.locator('.nd-ai-tog[data-path="__MACOSX"]').click();
    assert.match(await page.locator('#nd-ai-tree').innerText(), /\._notes\.md/);

    // a folder choice: skip all of Харбор, then back to the defaults for just the documents
    await page.locator('.nd-ai-fsel[data-path="Харбор"]').selectOption('skip');
    assert.match(await page.locator('#nd-ai-summary').innerText(), /^8 files: 1 note or table as entities \(no AI\)/);
    assert.equal(await page.locator('#nd-ai-go').isDisabled(), false, 'the table at the top is still chosen');
    await page.locator('.nd-ai-fsel[data-path="Харбор"]').selectOption('default');
    assert.equal(await page.locator('#nd-ai-go').isDisabled(), false);
    await clean(page, look.name + ' choices');
    // the choices reached the server
    await page.waitForTimeout(400);
    assert.equal(row("SELECT COUNT(*) AS n FROM archive_import_items WHERE choice<>'' AND batch_id=(SELECT MAX(id) FROM archive_imports)").n, 0, 'skip-all then back to the defaults left no explicit choice on the server');
    // this scenario wants the note without the AI: "Set all files to…" does that for the notes, and says how many it changed
    await page.selectOption('#nd-ai-bgroup', 'notes');
    await page.selectOption('#nd-ai-bmethod', 'structured');
    await page.click('#nd-ai-bapply');
    assert.equal((await page.locator('#nd-ai-bmsg').innerText()).trim(), 'Changed 1');
    await page.waitForFunction(() => /^8 files: 2 files for the AI/.test(document.getElementById('nd-ai-summary').innerText) && /2 notes and tables as entities \(no AI\)/.test(document.getElementById('nd-ai-summary').innerText));
    await W.shot(page, 'archive-' + look.name + '-5-bulk');

    // start: unpacking, then the usual review dialog opens on the linked job
    await page.click('#nd-ai-go');
    await page.waitForSelector('#nd-di-dialog[open] .nd-di-row', { timeout: 25000 });
    assert.equal(await page.locator('#nd-ai-dialog[open]').count(), 0, 'the archive dialog handed over to the review');
    const names = await page.locator('.nd-di-name').evaluateAll((els) => els.map((e) => e.value));
    assert.deepEqual(names.sort(), ['Boris', 'Captain Mira', 'Goblin', 'Pier 9']);
    assert.equal(await page.locator('.nd-di-badge').count(), 2, 'the two read without the AI say so');
    assert.equal(row('SELECT COUNT(*) AS n FROM entities WHERE name IN (\'Captain Mira\',\'Pier 9\')').n, 0, 'nothing is written before Import');
    await W.shot(page, 'archive-' + look.name + '-5-review');
    await clean(page, look.name + ' review');
    await page.click('#nd-di-apply');
    await page.waitForSelector('#nd-di-undo');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name='Captain Mira'").n, 1);
    assert.equal(row("SELECT visible_to_players AS v FROM entities WHERE name='Captain Mira'").v, 0, 'GM only by default');
    assert.match(row("SELECT status FROM archive_imports ORDER BY id DESC LIMIT 1").status, /review|applied/);
    await W.shot(page, 'archive-' + look.name + '-6-result');
    await clean(page, look.name + ' result');
    // undo so the next look starts from a clean world
    page.once('dialog', (d) => d.accept());
    await page.click('#nd-di-undo');
    await page.waitForFunction(() => /Undone\./.test(document.getElementById('nd-di-body').innerText));
    await page.context().close();
  });
}

test('archive: the Import page has the card for the GM', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/import');
  assert.ok(await page.locator('#nd-ai-open').isVisible());
  await page.click('#nd-ai-open');
  await page.waitForSelector('#nd-ai-dialog[open] #nd-ai-file');
  assert.match(await page.locator('#nd-ai-body').innerText(), /RAR files cannot be opened|Password-protected archives cannot be opened/);
  await clean(page, 'import page');
  await page.context().close();
});
