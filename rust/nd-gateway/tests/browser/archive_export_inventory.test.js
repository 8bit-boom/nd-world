// The inventory of an nd-world export in a real browser (docs/IMPORT_PLAN.md EX-09): the banner is there before Start, every entity file is read exactly
// (no AI choice), the description files are skipped, and the Merge mode select is offered. Phone and desktop, dark and light; no console errors, no sideways scroll.
// Skips itself without Playwright, Chromium or the gateway binary (CI).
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

const MANIFEST = JSON.stringify({ app: 'nd-world', format: 'nd-export', format_version: 1, export_id: 'abcd1234', world: { name: 'Gullhaven' }, created_at: '2026-12-20T10:00:00Z', audience: 'gm', counts: { entities: 2 } });
const ZIP = zipStore({
  'manifest.json': MANIFEST,
  'README.md': '# Export\nThis is an nd-world export.\n',
  'Characters/Мира.md': '---\nnd_id: "nd:abcd1234:1"\ntitle: Мира\nkind: character\n---\nCaptain of the Gull.\n',
  'Locations/Pier 9.md': '---\nnd_id: "nd:abcd1234:2"\ntitle: Pier 9\nkind: location\n---\nWhere the ferry ends.\n',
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

for (const look of W.LOOKS) {
  test('an nd-world export is recognised in the inventory: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/kind/character');
    await page.click('#nd-ai-open');
    await page.waitForSelector('#nd-ai-dialog[open] #nd-ai-file');
    await page.setInputFiles('#nd-ai-file', { name: 'gull-vault.zip', mimeType: 'application/zip', buffer: ZIP });
    await page.waitForSelector('#nd-ai-tree');
    assert.match(await page.locator('#nd-ai-ndbanner').innerText(), /nd-world export from Gullhaven .*\(GM copy\)/);
    // both notes are read exactly even though the AI is set up in this world; the README and the manifest are left alone
    assert.match(await page.locator('.nd-ai-sel[aria-label*="Мира.md"]').innerText(), /Make entities \(no AI\)/);
    assert.doesNotMatch(await page.locator('.nd-ai-sel[aria-label*="Мира.md"]').innerText(), /Read with the AI/, 'no AI choice for an export entry');
    assert.match(await page.locator('#nd-ai-summary').innerText(), /2 notes and tables as entities \(no AI\)/);
    await page.click('.nd-ai-opts > summary');
    assert.equal(await page.locator('#nd-ai-merge').inputValue(), 'update');
    assert.equal(await page.locator('#nd-ai-merge option').count(), 2);
    await W.shot(page, 'ex09-' + look.name + '-inventory');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'the page scrolls sideways ' + JSON.stringify(o));
    assert.deepEqual(page.__problems, []);
    // leave nothing open for the next look
    const list = await (await page.request.get(gw.base + '/api/archive-import/batches')).json();
    for (const b of list.batches || []) await page.request.post(gw.base + '/api/archive-import/batches/' + b.id + '/discard');
  });
}
