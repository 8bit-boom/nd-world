// WB-43: put generated text into existing entities and create entities, in a real browser (390 and 1280 px, light and dark): modes with a diff preview before
// anything is written, the entity picker (kind, summary, "put into lately"), Undo, bulk put/create with one report and Undo all, the composer shortcut in
// English and Russian behind a confirm card, the stale-preview refusal, and the project's "Workbench may write" policy.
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

const ANSWER = 'Here is the text.\n\n```nd-text field: summary\nA walled drill yard.\n```\n\n```nd-text field: description\nThe cellars hold the armoury.\n```';
let counter = 0;
function entity(name, body, kind) {
  const id = 9300 + (++counter);
  const d = gw.db();
  d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, ?, ?, 'The old summary', ?, 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(id, kind || 'location', name, body);
  d.close();
  return id;
}
function chatWith(pid, content) {
  const d = gw.db();
  const info = d.prepare("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, ?, 'Put chat', ?, 1, 1)").run(pid, JSON.stringify([{ role: 'user', content: 'Write it' }, { role: 'assistant', content }]));
  d.close();
  return Number(info.lastInsertRowid);
}
async function openChat(page, pid, cid) {
  await page.goto('/workbench?project=' + pid + '#chat');
  await page.waitForSelector('#wb-chat-input');
  await page.locator('#wb-chat-list').selectOption(String(cid));
  await page.locator('.wb-paste').first().waitFor();
}
const row = (id) => { const d = gw.db(); const r = d.prepare('SELECT summary, body, visible_to_players FROM entities WHERE id=?').get(id); d.close(); return r; };

for (const look of W.LOOKS) {
  test('modes, diff preview, picker, write and undo, then bulk and the composer shortcut, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    const name = 'Barracks ' + look.name;
    const eid = entity(name, 'The barracks house the guard.');
    const pid = await W.makeProject(page, gw.base, 'Put ' + look.name);
    const cid = chatWith(pid, ANSWER);
    await openChat(page, pid, cid);
    // the picker shows kind and summary
    const desc = page.locator('.wb-paste[data-field=description]');
    await desc.locator('[data-paste=put]').click();
    await desc.locator('.wb-paste-put input[type=search]').fill(name.toLowerCase());
    const opt = desc.locator('.wb-paste-opt[data-entity="' + eid + '"]');
    await opt.waitFor();
    assert.match(await opt.innerText(), /location/);
    assert.match(await opt.innerText(), /The old summary/);
    await opt.click();
    // pick "Add as new ## section": the diff shows only what is added, nothing is written yet
    await desc.locator('.wb-put-mode').selectOption('section');
    await desc.locator('.wb-put-add').first().waitFor();
    assert.match(await desc.locator('.wb-put-preview').innerText(), /## /);
    assert.equal(row(eid).body, 'The barracks house the guard.', 'a preview writes nothing');
    await W.shot(page, 'wb43-preview-' + look.name);
    await desc.locator('.wb-put-mode').selectOption('after');
    await desc.locator('.wb-put-preview', { hasText: 'The cellars hold the armoury.' }).waitFor();
    await desc.locator('.wb-put-write').click();
    await desc.locator('.wb-paste-status', { hasText: 'Written now' }).waitFor({ timeout: 20000 });
    assert.equal(row(eid).body, 'The barracks house the guard.\n\nThe cellars hold the armoury.');
    assert.equal(row(eid).visible_to_players, 0, 'never changes visibility');
    await W.shot(page, 'wb43-written-' + look.name);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await desc.locator('.wb-put-undo').click();
    await desc.locator('.wb-paste-status', { hasText: 'Undone' }).waitFor({ timeout: 20000 });
    assert.equal(row(eid).body, 'The barracks house the guard.');

    // bulk: tick both blocks, a summary and a description make one new entity, one report, Undo all
    await page.locator('.wb-put-pick').first().check();
    await page.locator('.wb-put-pick').nth(1).check();
    await page.locator('.wb-put-bulkbar', { hasText: '2 selected' }).waitFor();
    await page.locator('.wb-put-all').click();
    const names = page.locator('.wb-put-bulk input[type=text]');
    await names.nth(0).fill('Bulk one ' + look.name);
    assert.equal(await names.count(), 1);
    await W.shot(page, 'wb43-bulk-' + look.name);
    await page.locator('.wb-put-bulk .wb-put-main').click();
    await page.locator('.wb-put-report').waitFor({ timeout: 20000 });
    assert.match(await page.locator('.wb-put-reportline').first().innerText(), /Wrote 1/);
    const d = gw.db();
    const made = d.prepare("SELECT visible_to_players FROM entities WHERE name = ?").all('Bulk one ' + look.name);
    d.close();
    assert.equal(made.length, 1);
    assert.ok(made.every((m) => m.visible_to_players === 0), 'created entities are GM only');
    await W.shot(page, 'wb43-report-' + look.name);
    await page.locator('.wb-put-undoall').click();
    await page.locator('.wb-put-report', { hasText: /Undid 1 write/ }).waitFor({ timeout: 20000 });
    const d2 = gw.db();
    assert.equal(d2.prepare("SELECT COUNT(*) AS n FROM entities WHERE name LIKE ?").get('Bulk % ' + look.name).n, 0, 'Undo all removed them');
    d2.close();

    // both blocks into one existing entity: one search box over every entity, one choice for the two, a mode each
    await page.locator('.wb-put-each').click();
    const box = page.locator('.wb-put-bulk');
    await box.locator('.wb-put-search').fill(name);
    // the search chooses its best match
    await page.waitForFunction(() => { const s = document.querySelector('.wb-put-bulk select'); return s && s.value; }, null, { timeout: 20000 });
    assert.match(await box.locator('select').first().locator('option:checked').innerText(), /Barracks/);
    assert.equal(await box.locator('.wb-put-search').count(), 1);
    assert.equal(await box.locator('select').count(), 3);
    await box.locator('.wb-put-main').click();
    await page.locator('.wb-put-report').waitFor({ timeout: 20000 });
    assert.match(await page.locator('.wb-put-reportline').first().innerText(), /Wrote 2/);
    assert.equal(row(eid).body, 'The cellars hold the armoury.');
    await page.locator('.wb-put-undoall').click();
    await page.locator('.wb-put-report', { hasText: 'Undid 2 writes' }).waitFor({ timeout: 20000 });
    assert.equal(row(eid).body, 'The barracks house the guard.');

    // the composer shortcut: a confirm card, nothing written until the GM confirms
    await page.fill('#wb-chat-input', 'put this into ' + name);
    await page.click('#wb-chat-send');
    const card = page.locator('.wb-put-card');
    await card.locator('.wb-put-flow').waitFor({ timeout: 20000 });
    assert.equal(row(eid).body, 'The barracks house the guard.', 'the shortcut never writes by itself');
    assert.equal(studio.requests.length, 0, 'the shortcut is not sent to the model');
    await W.shot(page, 'wb43-shortcut-' + look.name);
    await card.locator('.wb-put-write').click();
    await card.locator('.wb-paste-status', { hasText: 'Written now' }).waitFor({ timeout: 20000 });
    assert.match(row(eid).body, /The barracks house the guard\./);
    await card.locator('.wb-put-undo').click();
    await card.locator('.wb-paste-status', { hasText: 'Undone' }).waitFor({ timeout: 20000 });
    // Russian: create it as a location
    await page.fill('#wb-chat-input', 'создай это как локацию');
    await page.click('#wb-chat-send');
    const card2 = page.locator('.wb-put-card').last();
    await card2.locator('input[type=text]').fill('Кузница ' + look.name);
    await card2.locator('.wb-put-main').click();
    await card2.locator('.wb-put-flow').waitFor();
    assert.equal(await card2.locator('.wb-put-title').innerText(), 'Create “Кузница ' + look.name + '” (location)');
    await card2.locator('.wb-put-stage').click();
    await card2.locator('.wb-paste-status', { hasText: 'Staged as a draft' }).waitFor({ timeout: 20000 });
    const d3 = gw.db();
    assert.equal(d3.prepare("SELECT COUNT(*) AS n FROM entities WHERE name=?").get('Кузница ' + look.name).n, 0, 'staged, not created');
    d3.close();
    assert.deepEqual(page.__problems, []);
  });
}

test('a target that changed after the preview is refused and re-previewed; auto-apply policy writes with Undo', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  const eid = entity('Stale Keep', 'Old text.');
  const pid = await W.makeProject(page, gw.base, 'Put policy');
  const cid = chatWith(pid, ANSWER);
  await openChat(page, pid, cid);
  const desc = page.locator('.wb-paste[data-field=description]');
  await desc.locator('[data-paste=put]').click();
  await desc.locator('.wb-paste-put input[type=search]').fill('Stale Keep');
  await desc.locator('.wb-paste-opt[data-entity="' + eid + '"]').click();
  await desc.locator('.wb-put-preview', { hasText: 'armoury' }).waitFor();
  const d = gw.db(); d.prepare("UPDATE entities SET body='Edited by someone.' WHERE id=?").run(eid); d.close();
  await desc.locator('.wb-put-write').click();
  await desc.locator('.wb-paste-status', { hasText: /changed/i }).waitFor({ timeout: 20000 });
  assert.equal(row(eid).body, 'Edited by someone.', 'nothing written');
  await desc.locator('.wb-put-preview', { hasText: 'Edited by someone.' }).waitFor();
  await W.shot(page, 'wb43-stale');
  // auto-apply policy: choosing the entity writes it, Undo stays
  const e = gw.db();
  e.prepare("UPDATE ai_projects SET instructions_json=? WHERE id=?").run(JSON.stringify({ write_policy: 'auto_apply' }), pid);
  e.close();
  await page.goto('about:blank');
  await openChat(page, pid, cid);
  const sum = page.locator('.wb-paste[data-field=summary]');
  await sum.locator('[data-paste=put]').click();
  assert.match(await sum.locator('.wb-put-policy').innerText(), /Auto-apply drafts/);
  await sum.locator('.wb-paste-put input[type=search]').fill('Stale Keep');
  await sum.locator('.wb-paste-opt[data-entity="' + eid + '"]').click();
  await sum.locator('.wb-paste-status', { hasText: 'Written now' }).waitFor({ timeout: 20000 });
  assert.equal(row(eid).summary, 'A walled drill yard.');
  await sum.locator('.wb-put-undo').click();
  await sum.locator('.wb-paste-status', { hasText: 'Undone' }).waitFor({ timeout: 20000 });
  assert.equal(row(eid).summary, 'The old summary');
  assert.deepEqual(page.__problems.filter((x) => !/409/.test(x)), [], 'only the expected 409 of the stale write');
});
