// WB-26: the lore hints on a draft (new names, shown with no model) and the "Check against the world" button (a quoted conflict, or "no conflicts"),
// in a real browser at 390 and 1280 px, light and dark. Screenshots are opened by the author.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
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

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('hints show at once, the check button quotes a real passage and can be run again, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Lore ' + look.name);
    const d = gw.db();
    d.prepare("INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at) VALUES (1, ?, 'project_file', 'guild.md', 'The Iron Guild', '', '{}', 1, 1, 'live', 1, 1, 'The Iron Guild is led by Marshal Odo Brandt, who took the gate in the year 412.', '', 1)").run(pid);
    d.close();
    const r = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/changes', { data: { operation_id: 'm', kind: 'entity', action: 'create', title: 'Mara Voss', payload: { kind: 'character', name: 'Mara Voss', summary: 'Leader of the Iron Guild.', body: 'Mara Voss leads the Iron Guild from the Salt Door.' } } });
    assert.ok(r.ok(), await r.text());
    await page.goto('/workbench?project=' + pid + '#changes');
    await page.waitForSelector('.wb-dr-card');
    const card = page.locator('.wb-dr-card').first();
    assert.match(await card.innerText(), /New names \(1\)/i);
    assert.match(await card.locator('.wb-lore').innerText(), /Names not in your world: Salt Door/);
    assert.equal(studio.requests.length, 0, 'the hints never call the model');
    // no conflicts first
    studio.push({ reply: JSON.stringify({ conflicts: [] }) });
    await card.getByRole('button', { name: 'Check against the world' }).click();
    await page.waitForFunction(() => /Checked: no conflicts/i.test(document.querySelector('.wb-dr-card').innerText), null, { timeout: 15000 });
    assert.match(await page.locator('.wb-dr-result').innerText(), /found no conflicts/);
    // then a conflict whose quote is real (and one made up, which is not shown)
    studio.push({ reply: JSON.stringify({ conflicts: [{ claim: 'The draft says Mara leads the Guild.', passage: 'S1', quote: 'is led by Marshal Odo Brandt' }, { claim: 'Invented.', passage: 'S1', quote: 'is led by nine merchants of the sea' }] }) });
    await card.getByRole('button', { name: 'Check again' }).click();
    await page.locator('.wb-lore-conflict').waitFor({ timeout: 15000 });
    assert.equal(await page.locator('.wb-lore-conflict').count(), 1);
    assert.match(await page.locator('.wb-lore-quote').innerText(), /is led by Marshal Odo Brandt/);
    assert.match(await page.locator('.wb-lore-src').innerText(), /The Iron Guild \[S1\]/);
    assert.match(await card.innerText(), /1 conflict\b/i);
    assert.doesNotMatch(await card.innerText(), /nine merchants/);
    assert.match(await page.locator('.wb-dr-result').innerText(), /found 1 conflict/);
    assert.equal(await page.locator('.wb-dr-result').getAttribute('aria-live'), 'polite');
    if (look.width < 600) {
      const small = await page.evaluate(() => [...document.querySelectorAll('.wb-lore button')].filter((e) => e.getBoundingClientRect().height < 43).length);
      assert.equal(small, 0, 'the check button is at least 44px high');
    }
    await clean(page, look.name + ' lore');
    await W.shotOf(page, '.wb-dr-card', 'wb26-lore-' + look.name);
    // a refusal is said, not swallowed
    for (let i = 0; i < 5; i++) studio.push({ reply: { status: 500, body: { error: { message: 'down' } } } });
    await card.getByRole('button', { name: 'Check again' }).click();
    await page.waitForFunction(() => /Could not check/.test(document.querySelector('.wb-dr-result').innerText), null, { timeout: 20000 });
    page.__problems.length = 0; // the failed request the browser logs on purpose
    await page.context().close();
  });
}
