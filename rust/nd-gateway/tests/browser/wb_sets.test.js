// A set of drafts that know each other: the fuller review card, connections marked and fixed there, Apply all holding back a duplicate, undo of the set,
// and the card's Apply and Discard staying on screen on a phone. 1280x800 and 390x844, light and dark.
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

async function stage(page, pid, op, payload) {
  const r = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/changes', { data: { operation_id: op, kind: 'entity', action: 'create', title: payload.name, payload } });
  assert.ok(r.ok(), await r.text());
}
async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}
const sql = (run) => { const d = gw.db(); try { return run(d); } finally { d.close(); } };

for (const look of W.LOOKS) {
  test('a set of drafts: card, connections, duplicate stop, undo, ' + look.name, { skip: pre.skip }, async () => {
    const n = (s) => s + ' ' + look.name;
    const old = 8000 + W.LOOKS.indexOf(look) * 10;
    sql((d) => d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'organization', ?, '', '', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(old, n('Old Guild')));
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Set ' + look.name);
    await stage(page, pid, 'a', { kind: 'character', name: n('Ada'), summary: 'A pilot.', body: 'Ada flies the **night** run.\n\n[gmonly]\nShe smuggles.\n[/gmonly]', gm_note: 'Meet in session two.', fields: { Motto: 'Never late' }, tags: ['pilot'], relations: [{ to: n('Bram'), type: 'knows' }, { to: n('Cyn'), type: 'fears' }] });
    await stage(page, pid, 'b', { kind: 'character', name: n('Bram'), relations: [{ to: n('Ada'), type: 'owes' }] });
    await stage(page, pid, 'dup', { kind: 'organization', name: n('Old Guild'), body: 'Text for the guild. '.repeat(3) });
    await page.goto('/workbench?project=' + pid + '#changes');
    await page.waitForSelector('.wb-dr-card');
    const ada = page.locator('.wb-dr-card', { hasText: n('Ada') }).filter({ has: page.locator('.wb-dr-name', { hasText: n('Ada') }) });
    assert.deepEqual(await ada.locator('.wb-dr-link').evaluateAll((r) => r.map((x) => x.dataset.state)), ['set', 'missing']);
    await ada.locator('.wb-dr-title').click();
    await ada.locator('.wb-dr-view .wb-dr-md strong').waitFor();
    const view = await ada.locator('.wb-dr-view').innerText();
    for (const part of ['She smuggles.', 'Meet in session two.', 'Never late', 'A pilot.']) assert.ok(view.includes(part), part + ' in ' + view);
    assert.ok(!(await ada.locator('.wb-dr-view .wb-dr-part').first().innerText()).includes('[gmonly]'));
    assert.ok((await ada.locator('select[data-field=kind] option').count()) >= 6, 'a kind list');
    // on a phone the card's Apply and Discard stay on screen while its top is read
    if (look.width < 600) {
      await ada.locator('.wb-dr-view').evaluate((e) => e.scrollIntoView({ block: 'start' }));
      const bar = await ada.locator('.wb-dr-sticky').boundingBox();
      assert.ok(bar && bar.y >= 0 && bar.y + bar.height <= look.height + 1, 'sticky bar on screen: ' + JSON.stringify(bar));
    }
    await W.shot(page, 'sets-card-' + look.name);
    // the missing one gets a draft of its own, then counts as part of the set
    await ada.locator('.wb-dr-make').click();
    await ada.locator('.wb-dr-linkhost').getByRole('button', { name: 'Create', exact: true }).click();
    await page.waitForFunction(() => /Draft made/.test(document.querySelector('.wb-dr-result').innerText));
    await page.waitForFunction(() => [...document.querySelectorAll('.wb-dr-link')].every((r) => r.dataset.state === 'set'));
    // Choose entry: the search finds the world's entries and saves the choice
    await ada.locator('.wb-dr-choose').nth(1).click();
    const host = ada.locator('.wb-dr-linkhost').nth(1);
    await host.locator('input[type=search]').fill('Old Guild ' + look.name);
    await host.locator('.wb-dr-choice', { hasText: 'organization' }).click();
    await page.waitForFunction(() => [...document.querySelectorAll('.wb-dr-link')].some((r) => r.dataset.state === 'exists'));
    // Apply all stops the duplicate and offers the choices
    page.once('dialog', (dlg) => dlg.accept());
    await page.getByRole('button', { name: 'Apply all' }).click();
    await page.waitForSelector('.wb-dr-held');
    assert.match(await page.locator('.wb-dr-result').innerText(), /Held back as likely duplicates: 1/);
    const dup = page.locator('.wb-dr-card[data-status=draft]').first();
    for (const b of ['.wb-dr-anyway', '.wb-dr-skip']) assert.equal(await dup.locator(b).count(), 1, b);
    assert.equal(await dup.getByRole('button', { name: /Merge into #/ }).count(), 1);
    assert.equal(sql((d) => d.prepare('SELECT COUNT(*) AS c FROM entities WHERE name = ?').get(n('Old Guild')).c), 1);
    await W.shot(page, 'sets-held-' + look.name);
    await dup.locator('.wb-dr-skip').click();
    assert.match(await dup.innerText(), /Skipped/);
    // the set is undone together; the one edited since stays and is named
    sql((d) => d.prepare("UPDATE entities SET summary='Mine', updated_at='2030-01-01 00:00:00.000000' WHERE name=?").run(n('Bram')));
    page.once('dialog', (dlg) => dlg.accept());
    await page.locator('.wb-dr-undoset').click();
    await page.waitForFunction(() => /Undone: /.test(document.querySelector('.wb-dr-result').innerText));
    assert.match(await page.locator('.wb-dr-result').innerText(), new RegExp('Kept: ' + n('Bram')));
    assert.equal(sql((d) => d.prepare('SELECT COUNT(*) AS c FROM entities WHERE name IN (?, ?)').get(n('Ada'), n('Bram')).c), 1);
    await clean(page, look.name);
    await W.shot(page, 'sets-undone-' + look.name);
  });
}
