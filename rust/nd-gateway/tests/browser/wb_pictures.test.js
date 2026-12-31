// The pictures of a tagged entry: the line under the answer (what was looked at, or why not) and the composer's "Look at pictures", desktop and phone.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
// a 1x1 PNG
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio([]);
  gw = await W.startWorld(studio);
  fs.mkdirSync(path.join(gw.dir, 'uploads'), { recursive: true });
  fs.writeFileSync(path.join(gw.dir, 'uploads', 'mara.png'), PNG);
  const d = gw.db();
  try {
    d.prepare("INSERT INTO entities (id, world_id, kind, name, aliases, summary, body, image_url, visible_to_players, created_at, updated_at) VALUES (901, 1, 'character', 'Mara Voss', '', 's', '', '/uploads/mara.png', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run();
  } finally { d.close(); }
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

for (const look of W.LOOKS) {
  test('pictures are reported under the answer, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    studio.reset();
    studio.setFallback('Mara stands by the gate.');
    await W.openWorkbench(page, await W.makeProject(page, gw.base, 'Pictures ' + look.name));
    await page.fill('#wb-chat-input', 'What does Mara Voss look like?');
    await page.click('#wb-chat-send');
    // the harness's model says it cannot see: the line says so, and nothing is sent
    const line = page.locator('#wb-chat-log .wb-pics').last();
    await line.waitFor({ timeout: 20000 });
    const text = await line.innerText();
    assert.match(text, /Mara Voss/);
    assert.match(text, /without its vision part/);
    assert.ok(!JSON.stringify(studio.requests).includes('data:image'), 'no picture went to a blind model');
    assert.equal(await page.locator('#wb-skip-look').isHidden(), true);
    assert.equal(await page.locator('#wb-pics-look').count(), 1);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await line.scrollIntoViewIfNeeded();
    await W.shot(page, 'pictures-' + look.name);
    assert.deepEqual(page.__problems, []);
  });
}
