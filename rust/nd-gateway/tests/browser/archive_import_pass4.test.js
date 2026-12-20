// Pass 4 of the archive import in a real browser (docs/IMPORT_PLAN.md IM-26): the Obsidian preset, the folder mapping the world remembers (IM-24), the
// portrait that attaches to an entity that exists (IM-14), the merge strategies with their diff, the bulk bar and the long grouped review list (IM-20, IM-22).
// The gateway runs on a temporary database with a fake chat model. Phone (390 px) and desktop (1280 px), dark and light, no console errors, no sideways scroll.
// Skips itself without Playwright, Chromium or the gateway binary (CI). Screenshots go to ND_SHOTS_DIR (scale 1).
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');
const { zipStore } = require('./zip.js');

const pre = W.prerequisites();
let studio, gw, browser;

const DOCK = { name: 'Old Dock', kind: 'location', summary: 'Where the ferry ends.', body: 'The Old Dock is where the ferry ends and the gulls begin.', quote: 'The Old Dock is where the ferry ends', confidence: 'high' };
const PNG = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(60)]);

function vault() {
  return zipStore({
    'Персонажи/Мира.md': '---\ntags: [crew]\n---\nКапитан Мира командует «Чайкой».\n',
    'Персонажи/Мира.png': PNG,
    'Места/Pier 9.md': '---\ntype: location\n---\nWhere the ferry ends.\n',
    'Notes/loose.md': '---\nstatus: draft\n---\nA loose thought about the harbor.\n',
    'Харбор/docks.txt': 'DOCKSDOC The Old Dock is where the ferry ends and the gulls begin to cry loudly at night.',
    'bestiary.csv': 'name,hp,summary\nGoblin,7,A small green raider\n',
    '.obsidian/app.json': '{}',
  });
}

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
  const db = gw.db();
  try {
    const wid = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    db.prepare("INSERT INTO entities (world_id, name, kind, summary, body, visible_to_players) VALUES (?, 'Мира', 'character', 'Old summary', 'Old body of Mira.', 1)").run(wid);
  } finally { db.close(); }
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

// the mapping row of a folder (its name, not the kinds that happen to be called the same)
function mapRow(page, folder) { return page.locator('.nd-ai-maprow', { has: page.locator('.nd-ai-name', { hasText: '📁 ' + folder }) }); }

async function openDialog(page) {
  await page.goto('/kind/character');
  await page.click('#nd-ai-open');
  await page.waitForSelector('#nd-ai-dialog[open] #nd-ai-file');
}

for (const look of W.LOOKS) {
  test('pass 4: preset, folder mapping that is remembered, portrait on an existing entity, merge diff, undo: ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'DOCKSDOC', reply: { entities: [DOCK] }, repeat: true });
    const page = await W.openLook(browser, gw, look);
    await openDialog(page);
    await page.setInputFiles('#nd-ai-file', { name: 'vault.zip', mimeType: 'application/zip', buffer: vault() });
    await page.waitForSelector('#nd-ai-tree');
    await page.waitForSelector('#nd-ai-preset');

    // the preset sets choices (notes and tables without the AI, pictures attach); the document stays with the AI
    await page.selectOption('#nd-ai-preset', 'obsidian');
    assert.match(await page.locator('#nd-ai-pmsg').innerText(), /^Obsidian vault: \d+ files? set\./);
    await page.waitForFunction(() => /1 file for the AI/.test(document.getElementById('nd-ai-summary').innerText) && /4 notes and tables as entities \(no AI\)/.test(document.getElementById('nd-ai-summary').innerText), null, { timeout: 8000 }).catch(async (e) => { throw new Error(e.message + ' | summary: ' + (await page.locator('#nd-ai-summary').innerText())); });
    await W.shot(page, 'pass4-' + look.name + '-1-preset');
    await clean(page, look.name + ' preset');

    // the folder mapping: one row per folder of notes; the first time nothing is remembered
    await page.locator('details.nd-ai-opts > summary').click();
    const rows = page.locator('.nd-ai-maprow');
    assert.equal(await rows.count(), 3, 'Notes, Места, Персонажи');
    if (look === W.LOOKS[0]) { assert.doesNotMatch(await page.locator('.nd-ai-map').innerText(), /Filled in from your earlier imports/); }
    const notes = mapRow(page, 'Notes');
    await notes.locator('.nd-ai-mkind').selectOption('creature');
    await notes.locator('.nd-ai-mtags').fill('loose, odd');
    await notes.locator('.nd-ai-mto').fill('Odds');
    await page.locator('.nd-ai-map').scrollIntoViewIfNeeded();
    await W.shot(page, 'pass4-' + look.name + '-2-mapping');
    await clean(page, look.name + ' mapping');

    // heading split without the AI shows its level box
    await page.selectOption('#nd-ai-split', 'heading_noai');
    assert.ok(await page.locator('#nd-ai-hlevel').isVisible(), 'the heading level box is there');
    await page.selectOption('#nd-ai-split', 'ai');

    // start: review dialog; the rows read without the AI say so, the mapping is in them
    await page.click('#nd-ai-go');
    await page.waitForSelector('#nd-di-dialog[open] .nd-di-row', { timeout: 25000 });
    const loose = page.locator('.nd-di-row', { has: page.locator('input.nd-di-name[value="loose"]') });
    assert.equal(await loose.locator('select.nd-di-kind').inputValue(), 'creature');
    assert.match(await loose.locator('input.nd-di-tags').inputValue(), /loose.*odd|odd.*loose/);
    assert.equal(await page.locator('.nd-di-row').count(), 5, 'Мира, Pier 9, loose, Goblin and the AI\'s Old Dock');
    assert.equal(await page.locator('.nd-di-row .nd-di-badge').count(), 4, 'every row but the AI one says it was read without the AI');

    // Мира exists already: the row offers a merge with a strategy and shows the changes before anything is written
    const mira = page.locator('.nd-di-row', { has: page.locator('input.nd-di-name[value="Мира"]') });
    assert.equal(await mira.locator('select.nd-di-strategy').inputValue(), 'fill');
    await mira.locator('.nd-di-showdiff').click();
    await page.waitForFunction(() => document.querySelector('.nd-di-diff') && document.querySelector('.nd-di-diff').innerText.length > 20);
    assert.match(await mira.locator('.nd-di-diff').innerText(), /What this does to .Мира.[\s\S]*body \+\d+/);
    await mira.scrollIntoViewIfNeeded();
    await W.shot(page, 'pass4-' + look.name + '-3-review-merge');
    await clean(page, look.name + ' review');
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('loose','Old Dock','Goblin','Pier 9')").n, 0, 'nothing is written before Import');

    // import: the new entities have the mapped kind and folder, the existing one got its portrait
    await page.click('#nd-di-apply');
    await page.waitForSelector('#nd-di-undo');
    const l = row("SELECT kind, folder, tags FROM entities WHERE name='loose'");
    assert.equal(l.kind, 'creature');
    assert.equal(l.folder, 'Odds');
    assert.match(l.tags, /loose/);
    assert.equal(row("SELECT GROUP_CONCAT(name) AS n FROM entities WHERE name IN ('Old Dock','Goblin','Pier 9')").n.split(',').sort().join(','), 'Goblin,Old Dock,Pier 9');
    assert.match(row("SELECT image_url AS u FROM entities WHERE name='Мира'").u || '', /^\/uploads\/gallery\//, 'the picture named like the entity became its portrait');
    await W.shot(page, 'pass4-' + look.name + '-4-result');
    await clean(page, look.name + ' result');
    page.once('dialog', (d) => d.accept());
    await page.click('#nd-di-undo');
    await page.waitForFunction(() => /Undone\./.test(document.getElementById('nd-di-body').innerText));
    assert.equal(row("SELECT COUNT(*) AS n FROM entities WHERE name IN ('loose','Old Dock','Goblin','Pier 9')").n, 0, 'undone');
    assert.equal(row("SELECT COALESCE(image_url,'') AS u FROM entities WHERE name='Мира'").u, '', 'the portrait is taken back');
    await page.context().close();

    // the next archive finds the mapping filled in
    const page2 = await W.openLook(browser, gw, look);
    await openDialog(page2);
    await page2.setInputFiles('#nd-ai-file', { name: 'again.zip', mimeType: 'application/zip', buffer: zipStore({ 'Notes/other.md': '---\nstatus: draft\n---\nAnother loose thought.\n' }) });
    await page2.waitForSelector('#nd-ai-tree');
    await page2.locator('details.nd-ai-opts > summary').click();
    const again = mapRow(page2, 'Notes');
    assert.equal(await again.locator('.nd-ai-mkind').inputValue(), 'creature');
    assert.equal(await again.locator('.nd-ai-mtags').inputValue(), 'loose, odd');
    assert.equal(await again.locator('.nd-ai-mto').inputValue(), 'Odds');
    assert.match(await page2.locator('.nd-ai-map').innerText(), /Filled in from your earlier imports/);
    await page2.locator('.nd-ai-map').scrollIntoViewIfNeeded();
    await W.shot(page2, 'pass4-' + look.name + '-5-remembered');
    await clean(page2, look.name + ' remembered');
    // leave nothing open for the next look
    page2.once('dialog', (d) => d.accept());
    await page2.click('#nd-ai-discard');
    await page2.waitForFunction(() => /Discarded/.test(document.getElementById('nd-ai-msg').innerText));
    await page2.context().close();
  });
}

// A long review list (more than 150 entries) opens grouped, shows 100 at a time, and the bulk bar changes the ticked ones (IM-22).
for (const look of W.LOOKS) {
  test('pass 4: a long review list is grouped, paged and bulk-editable: ' + look.name, { skip: pre.skip }, async () => {
    const files = { 'Персонажи/Мира.md': '---\ntags: [crew]\n---\nКапитан Мира.\n' };
    for (let i = 1; i <= 160; i++) files['Notes/n' + String(i).padStart(3, '0') + '.md'] = '---\nstatus: draft\n---\nNote number ' + i + ' about the harbor.\n';
    const page = await W.openLook(browser, gw, look);
    await openDialog(page);
    await page.setInputFiles('#nd-ai-file', { name: 'big.zip', mimeType: 'application/zip', buffer: zipStore(files) });
    await page.waitForSelector('#nd-ai-tree');
    await page.selectOption('#nd-ai-preset', 'obsidian');
    await page.waitForFunction(() => /161 notes and tables as entities \(no AI\)/.test(document.getElementById('nd-ai-summary').innerText), null, { timeout: 10000 });
    await page.click('#nd-ai-go');
    await page.waitForSelector('#nd-di-dialog[open] .nd-di-row', { timeout: 30000 });
    assert.ok(await page.locator('.nd-di-grp').count() >= 1, 'a list this long opens grouped');
    const shown = await page.locator('.nd-di-row').count();
    assert.ok(shown <= 101, 'at most a page of 100 per group is drawn: ' + shown);
    const more = page.locator('.nd-di-showmore');
    assert.ok(await more.count() >= 1, 'a "Show more" button for the rest');
    await W.shot(page, 'pass4-' + look.name + '-6-long-list');
    await clean(page, look.name + ' long list');
    await more.first().click();
    assert.ok((await page.locator('.nd-di-row').count()) > shown, 'more rows after Show more');
    // the bulk bar: every ticked row gets the kind
    await page.selectOption('#nd-di-bwhat', 'kind');
    await page.selectOption('#nd-di-bkind', 'creature');
    await page.click('#nd-di-bapply');
    assert.match(await page.locator('#nd-di-bmsg').innerText(), /\d+/);
    await W.shot(page, 'pass4-' + look.name + '-7-bulk');
    await clean(page, look.name + ' bulk');
    // a filter shows only what matches
    await page.fill('#nd-di-ftext', 'number 7');
    await page.waitForFunction(() => document.querySelectorAll('.nd-di-row').length < 20);
    await page.fill('#nd-di-ftext', '');
    // leave nothing open: discard the job and the batch
    page.once('dialog', (d) => d.accept());
    await page.click('#nd-di-disc');
    await page.waitForTimeout(500);
    const open = row("SELECT id FROM archive_imports WHERE status IN ('review','listed','extracting') ORDER BY id DESC LIMIT 1");
    if (open) {
      const r = await page.request.post(gw.base + '/api/archive-import/batches/' + open.id + '/discard', { data: {} });
      assert.ok(r.ok(), 'batch discard ' + r.status());
    }
    await page.context().close();
  });
}
