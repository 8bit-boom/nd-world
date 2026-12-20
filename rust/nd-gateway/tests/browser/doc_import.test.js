// "Import from a document" in a real browser, against the real gateway and a fake chat model: open the dialog from the Entities list page, add a
// Markdown file and a Word file, choose options, watch the progress, review the proposals (a duplicate hint, a tick removed, an edit), import, see the new
// entity on its page, reopen the dialog later and undo. Phone (390 px) and desktop (1280 px), dark and light, no console errors, no sideways page scroll.
// Skips itself where Playwright, Chromium or the gateway binary is missing (CI). Screenshots go to ND_SHOTS_DIR (scale 1).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const zlib = require('node:zlib');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const MD = '# Harbor\nHARBORDOC The harbor town of Gullhaven.\n\n## Crew\nCaptain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.\n\n## Docks\nPier 9 is where the ferry ends and the gulls begin.\n\n## Loot\nThe Rusty Blade hangs over the bar.\n';
const MIRA = { name: 'Captain Mira', kind: 'character', subtype: 'NPC', aliases: ['Cap'], summary: 'Commands the Gull.', body: 'Captain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.', tags: ['ship'], relations: [{ to: 'Pier 9', type: 'docks at' }], quote: 'Captain Mira commands the ship Gull', confidence: 'high' };
const PIER = { name: 'Pier 9', kind: 'location', summary: 'Where the ferry ends.', body: 'Pier 9 is where the ferry ends and the gulls begin.', confidence: 'medium' };
const BLADE = { name: 'Rusty Blade', kind: 'item', summary: 'A sword over the bar.', body: 'The Rusty Blade hangs over the bar.', confidence: 'low' };
const KETCH = { name: 'Old Ketch', kind: 'creature', summary: 'A sea monster.', body: 'The Old Ketch is a sea monster that haunts the bay.', confidence: 'high' };

// A zip with stored (uncompressed) entries: enough for a .docx the server can read.
function zipStore(files) {
  const parts = [], central = [];
  let offset = 0;
  for (const [name, text] of Object.entries(files)) {
    const data = Buffer.from(text), nm = Buffer.from(name), crc = zlib.crc32(data);
    const local = Buffer.alloc(30); local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt32LE(crc, 14); local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22); local.writeUInt16LE(nm.length, 26);
    parts.push(local, nm, data);
    const c = Buffer.alloc(46); c.writeUInt32LE(0x02014b50, 0); c.writeUInt16LE(20, 4); c.writeUInt16LE(20, 6); c.writeUInt32LE(crc, 16); c.writeUInt32LE(data.length, 20); c.writeUInt32LE(data.length, 24); c.writeUInt16LE(nm.length, 28); c.writeUInt32LE(offset, 42);
    central.push(c, nm);
    offset += 30 + nm.length + data.length;
  }
  const cd = Buffer.concat(central), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(Object.keys(files).length, 8); end.writeUInt16LE(Object.keys(files).length, 10); end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, cd, end]);
}
const DOCX = zipStore({ 'word/document.xml': '<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Bestiary</w:t></w:r></w:p><w:p><w:r><w:t>KETCHDOC The Old Ketch is a sea monster that haunts the bay.</w:t></w:r></w:p></w:body></w:document>' });

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  const db = gw.db();
  db.exec('PRAGMA busy_timeout = 5000');
  db.exec("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'Pier 9', 'The old ferry pier.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
  db.close();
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
  test('upload, progress, review, import, the entity page, undo: ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    // the first part is slow so the progress can be seen; the answers follow the marker in each file
    studio.push({ match: 'HARBORDOC', reply: { entities: [MIRA, PIER, BLADE] }, delayMs: 1500, repeat: true }, { match: 'KETCHDOC', reply: { entities: [KETCH] }, repeat: true });
    const page = await W.openLook(browser, gw, look);
    await page.goto('/kind/character');
    assert.ok(await page.locator('#nd-di-open').isVisible(), 'the GM sees the Import from document button');
    await page.click('#nd-di-open');
    await page.waitForSelector('#nd-di-dialog[open] #nd-di-file');
    // the AI model picker: the default says where it comes from; the models of the Models tab follow
    await page.waitForFunction(() => document.querySelectorAll('#nd-di-model option').length >= 1);
    assert.match(await page.locator('#nd-di-model option').first().innerText(), /^Use the (system|Assist|Import) default \(.+\)$/);
    await W.shot(page, 'docimport-' + look.name + '-1-setup');
    await clean(page, look.name + ' setup');

    // two documents: each is read as it is added, with its size and characters
    await page.setInputFiles('#nd-di-file', [
      { name: 'harbor-notes.md', mimeType: 'text/markdown', buffer: Buffer.from(MD) },
      { name: 'bestiary.docx', mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', buffer: DOCX },
    ]);
    await page.waitForFunction(() => document.querySelectorAll('#nd-di-files li').length === 2 && !/Reading…/.test(document.getElementById('nd-di-files').innerText));
    const files = await page.locator('#nd-di-files').innerText();
    assert.match(files, /harbor-notes\.md/);
    assert.match(files, /MD · .* characters/);
    assert.match(files, /DOCX · .* characters/);
    // a refused file says why, in plain words
    await page.setInputFiles('#nd-di-file', [{ name: 'old.doc', mimeType: 'application/msword', buffer: Buffer.concat([Buffer.from([0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]), Buffer.alloc(900)]) }]);
    await page.waitForFunction(() => /save it as \.docx or PDF/.test(document.getElementById('nd-di-files').innerText));
    await W.shot(page, 'docimport-' + look.name + '-2-files');
    // the browser logs the refusal (422) it was meant to get; any other error still fails the test
    page.__problems = page.__problems.filter((x) => !/status of 422/.test(x));
    await page.locator('#nd-di-files .nd-di-rm').last().click();
    await page.fill('#nd-di-tags', 'Harbor Campaign');
    await page.fill('#nd-di-instr', 'These are my session notes, mostly NPCs.');
    await page.fill('#nd-di-folder', 'Imports/Harbor');
    await clean(page, look.name + ' files');

    // progress
    await page.click('#nd-di-go');
    await page.waitForSelector('.nd-di-bar');
    assert.match(await page.locator('#nd-di-body').innerText(), /Part \d of 2/);
    await W.shot(page, 'docimport-' + look.name + '-3-progress');
    await clean(page, look.name + ' progress');

    // review: one row per proposal, the duplicate hint, the warning
    await page.waitForSelector('.nd-di-row', { timeout: 20000 });
    assert.match(await page.locator('#nd-di-body').innerText(), /Read with the model qwen-test/, 'the review says which model read the documents');
    const names = await page.locator('.nd-di-name').evaluateAll((els) => els.map((e) => e.value));
    assert.deepEqual(names.sort(), ['Captain Mira', 'Old Ketch', 'Pier 9', 'Rusty Blade']);
    const pier = page.locator('.nd-di-row', { has: page.locator('.nd-di-name[value="Pier 9"]') });
    assert.match(await pier.locator('.nd-di-choice').evaluate((s) => s.options[s.selectedIndex].text), /Merge into “Pier 9” \(#801/, 'the existing Pier 9 is offered as a merge');
    const blade = page.locator('.nd-di-row', { has: page.locator('.nd-di-name[value="Rusty Blade"]') });
    assert.equal(await blade.locator('.nd-di-pick').isChecked(), false, 'a low-confidence entry starts unticked');
    assert.match(await blade.innerText(), /not sure/);
    await page.locator('.nd-di-more summary').first().click();
    await W.shot(page, 'docimport-' + look.name + '-4-review');
    await clean(page, look.name + ' review');
    // filter by kind, then back
    await page.selectOption('#nd-di-fkind', 'item');
    assert.equal(await page.locator('.nd-di-row').count(), 1);
    await page.selectOption('#nd-di-fkind', '');
    // the GM edits Mira's tags, ticks nothing else new
    const mira = page.locator('.nd-di-row', { has: page.locator('.nd-di-name[value="Captain Mira"]') });
    await mira.locator('.nd-di-tags').fill('ship, crew');
    assert.match(await page.locator('#nd-di-count').innerText(), /3 ticked of 4/);
    assert.equal(row('SELECT COUNT(*) AS n FROM entities').n, 1, 'nothing is written before Import');

    // import
    await page.click('#nd-di-apply');
    await page.waitForSelector('#nd-di-undo');
    const done = await page.locator('#nd-di-body').innerText();
    assert.match(done, /2 created · 1 merged/);
    await W.shot(page, 'docimport-' + look.name + '-5-result');
    await clean(page, look.name + ' result');
    const m = row("SELECT id, tags, visible_to_players AS v, folder FROM entities WHERE name='Captain Mira'");
    assert.ok(m && m.tags.includes('imported') && m.tags.includes('crew') && m.tags.includes('harbor campaign'), JSON.stringify(m));
    assert.equal(m.v, 0, 'GM only by default');
    assert.equal(m.folder, 'Imports/Harbor');
    assert.equal(row("SELECT source FROM entity_revisions WHERE entity_id = ?", m.id).source, 'Import (harbor-notes.md +1)');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name='Rusty Blade'").n, 0, 'the unticked entry was not imported');

    // the new entity is on its page
    await page.click('#nd-di-body a[href="/entity/' + m.id + '"]');
    await page.waitForURL('**/entity/' + m.id);
    assert.match(await page.locator('body').innerText(), /Captain Mira/);
    await W.shot(page, 'docimport-' + look.name + '-6-entity');

    // later: the dialog offers the last import, and Undo takes it back
    await page.goto('/kind/character');
    await page.click('#nd-di-open');
    await page.waitForSelector('#nd-di-open-last');
    await page.click('#nd-di-open-last');
    await page.waitForSelector('#nd-di-undo');
    page.once('dialog', (d) => d.accept());
    await page.click('#nd-di-undo');
    await page.waitForFunction(() => /Undone\./.test(document.getElementById('nd-di-body').innerText));
    await W.shot(page, 'docimport-' + look.name + '-7-undone');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('Captain Mira','Old Ketch')").n, 0, 'what the import created is gone');
    assert.equal(row('SELECT COUNT(*) AS n FROM entities WHERE id = 801').n, 1, 'the existing Pier 9 stays');
    assert.equal(row('SELECT summary FROM entities WHERE id = 801').summary, 'The old ferry pier.');
    await clean(page, look.name + ' undone');
    await page.context().close();
  });
}
