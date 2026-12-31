// WB-28: paste-ready entity text in a real browser. The fake model answers with the owner's exact leaks (**[Proposed]**, [S1], [Open]); the page must show clean
// blocks per field with Copy and "Put into…", put one field into an existing entity and all fields into a new one (staged GM-only drafts), 390 and 1280 px.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const LEAKY = 'Here is the text.\n\n```nd-text field: name\nThe Arena of Lattis\n```\n\n```nd-text field: summary\nThe Arena under Lattis **[Proposed]** hosts duels at dusk [S1].\n```\n\n```nd-text field: description\nHow it is **[Proposed]** to operate:**\nThe evidence [S1] states that the pit lies under Lattis. [[S1|Iron Guild]]\n```\n\n```nd-text field: notes\n**[Open]** Who owns the Arena?\n```';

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
  test('paste-ready text: clean blocks, copy, put into an entity and into a new one, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Arena', reply: LEAKY, delayMs: 200 });
    const d = gw.db();
    const eid = 8000 + W.LOOKS.indexOf(look);
    d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'organization', ?, '', 'Old.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(eid, 'Lattis ' + look.name);
    d.close();
    const page = await W.openLook(browser, gw, look);
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']).catch(() => {});
    const pid = await W.makeProject(page, gw.base, 'Paste ' + look.name);
    await W.openWorkbench(page, pid);
    await page.fill('#wb-chat-input', 'Write the description of the Arena under Lattis');
    await page.click('#wb-chat-send');
    await page.waitForSelector('.wb-paste[data-field=notes]', { timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    const text = await page.locator('#wb-chat-log').innerText();
    for (const leak of ['[Proposed]', '[S1]', '[Open]', '**', '[[']) assert.ok(!text.includes(leak), leak + ' leaked: ' + text);
    assert.ok(text.includes('How it is to operate:') && text.includes('The evidence states that the pit lies under Lattis.'), text);
    assert.equal(await page.locator('.wb-paste').count(), 4);
    assert.equal(await page.locator('.wb-paste [data-paste=put]').count(), 3, 'notes have no buttons');
    assert.match(await page.locator('.wb-paste-notes').innerText(), /notes for you \(not part of the text\)/i);
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await W.shot(page, 'wb28-blocks-' + look.name);
    // Copy
    const summary = page.locator('.wb-paste[data-field=summary]');
    await summary.locator('[data-paste=copy]').click();
    await page.waitForFunction(() => /Copied|Ctrl\+C/.test(document.querySelector('.wb-paste[data-field=summary] [data-paste=copy]').textContent));
    // Put the summary into an existing entity: a staged update, nothing applied
    await summary.locator('[data-paste=put]').click();
    await summary.locator('.wb-paste-put input[type=search]').fill('Lattis ' + look.name);
    await summary.locator('.wb-paste-opt', { hasText: 'Lattis ' + look.name }).click();
    await summary.locator('.wb-put-stage').click();
    await summary.locator('.wb-paste-status', { hasText: 'Staged as a draft' }).waitFor();
    await W.shot(page, 'wb28-put-' + look.name);
    const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    const upd = list.changes.find((c) => c.action === 'update');
    assert.equal(String(upd.ref), String(eid));
    assert.equal(upd.status, 'draft');
    assert.equal(upd.payload.summary, 'The Arena under Lattis hosts duels at dusk.');
    assert.equal(upd.payload.name, undefined);
    const s = gw.db(); const row = s.prepare('SELECT summary FROM entities WHERE id=?').get(eid); s.close();
    assert.equal(row.summary, '', 'nothing was written to the entity itself');
    // Put everything into a new entity: GM-only draft with name, summary and body; the notes go to its GM note
    const desc = page.locator('.wb-paste[data-field=description]');
    await desc.locator('[data-paste=put]').click();
    await desc.locator('.wb-paste-new').click();
    await desc.locator('.wb-paste-newname button', { hasText: 'Preview' }).click();
    await desc.locator('.wb-put-stage').click();
    await desc.locator('.wb-paste-status', { hasText: 'Staged as a draft' }).waitFor();
    const list2 = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    const made = list2.changes.find((c) => c.action === 'create');
    assert.equal(made.payload.name, 'The Arena of Lattis');
    assert.equal(made.payload.summary, 'The Arena under Lattis hosts duels at dusk.');
    assert.ok(made.payload.body.startsWith('How it is to operate:'));
    assert.match(made.payload.gm_note, /Who owns the Arena/, 'the notes become a GM note');
    const { gm_note: _note, ...shown } = made.payload;
    assert.ok(!JSON.stringify(shown).includes('Who owns the Arena'), 'the notes are not part of the text');
    assert.notEqual(made.payload.visible_to_players, true, 'GM only');
    assert.deepEqual(page.__problems, []);
  });
}

test('the composer switch is a real toggle that stays on until it is turned off (WB-42)', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ match: 'anything', reply: 'Fine.' });
  const page = await W.openLook(browser, gw, W.LOOKS[2]);
  const pid = await W.makeProject(page, gw.base, 'Paste switch');
  await W.openWorkbench(page, pid);
  const b = page.locator('#wb-paste-ready');
  assert.equal(await b.getAttribute('aria-pressed'), 'false');
  await b.click();
  assert.equal(await b.getAttribute('aria-pressed'), 'true');
  await page.fill('#wb-chat-input', 'anything');
  await page.click('#wb-chat-send');
  await page.locator('#wb-chat-log', { hasText: 'Fine.' }).waitFor();
  assert.equal(await b.getAttribute('aria-pressed'), 'true', 'the GM turned it on: it stays on after sending');
  assert.ok(studio.requests.some((r) => JSON.stringify(r).includes('PASTE-READY ENTITY TEXT')), 'the model got the paste-ready instructions');
  assert.ok((await b.boundingBox()).height >= 40);
  await b.click();
  assert.equal(await b.getAttribute('aria-pressed'), 'false', 'turned off by the GM');
});
