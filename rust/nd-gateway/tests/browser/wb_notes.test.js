// Notes on entries in the browser: asked for in chat (chip, Review drafts) and added on the Entities tab (by hand, written by the model, Undo), on a
// computer and a phone. HOW TO RUN: see wb_harness.js.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

test.before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
test.after(async () => {
  if (pre.skip) return;
  await browser.close();
  await gw.stop();
  await studio.stop();
});

const notesOf = (id) => { const d = gw.db(); try { return d.prepare('SELECT content, visible_to_players AS shown FROM entity_notes WHERE entity_id = ? ORDER BY id').all(id).map((r) => [r.content, r.shown]); } finally { d.close(); } };
const entry = (name) => { const d = gw.db(); try { return Number(d.prepare("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'character', ?, 'A ferryman.', 'Rows at night.', 1, '2026-12-03 10:00:00', '2026-12-03 10:00:00')").run(name).lastInsertRowid); } finally { d.close(); } };

for (const look of W.LOOKS) {
  test('a note from the chat and from the Entities tab, ' + look.name, { skip: pre.skip, timeout: 90000 }, async () => {
    studio.reset();
    const name = 'Zorblat ' + look.name;
    const id = entry(name);
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Notes ' + look.name);
    await W.openWorkbench(page, pid);

    studio.setFallback('Here.\n```nd-note\n[{"to": "' + name + '", "text": "Owes the ferry five marks."}]\n```');
    await page.fill('#wb-chat-input', 'Add a note to ' + name + ' about the debt');
    await page.click('#wb-chat-send');
    const chip = page.locator('.wb-draft-chip[data-kind="note"]');
    await chip.waitFor({ timeout: 20000 });
    assert.match(await chip.innerText(), /GM only/);
    assert.deepEqual(notesOf(id), [], 'nothing before the GM approves');
    // Review drafts shows the whole note; applying it there redraws the list
    await chip.locator('[data-act="review"]').click();
    const card = page.locator('.wb-dr-card', { hasText: name });
    await card.waitFor();
    assert.match(await card.innerText(), /Owes the ferry five marks\./);
    await card.getByRole('button', { name: 'Apply', exact: true }).click();
    await card.getByRole('button', { name: 'Undo' }).waitFor();
    assert.deepEqual(notesOf(id), [['Owes the ferry five marks.', 0]]);

    await W.openPanel(page, 'entities');
    await page.click('#wb-ent-note');
    await page.fill('#wb-note-search', 'Zorblat ' + look.name);
    await page.click('#wb-note-found button[data-entity="' + id + '"]');
    studio.setFallback('Keeps a spare oar.');
    await page.fill('#wb-note-instruction', 'what is kept in the boat');
    await page.click('#wb-note-write');
    await page.waitForFunction(() => document.getElementById('wb-note-text').value === 'Keeps a spare oar.');
    assert.equal(notesOf(id).length, 1, 'writing adds nothing');
    await page.check('#wb-note-visible');
    await page.click('#wb-note-add');
    await page.locator('#wb-note-undo').waitFor();
    assert.deepEqual(notesOf(id)[1], ['Keeps a spare oar.', 1]);
    assert.equal(await page.inputValue('#wb-note-text'), '');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1 && !o.wide.length, JSON.stringify(o));
    await W.shot(page, 'notes-' + look.name);
    if (look.width < 600) {
      for (const s of ['#wb-note-search', '#wb-note-instruction', '#wb-note-write', '#wb-note-add', '#wb-note-undo']) assert.ok((await page.locator(s).boundingBox()).height >= 43.5, s);
    }
    await page.click('#wb-note-undo');
    await page.waitForFunction(() => document.getElementById('wb-note-msg').textContent === 'Undone.');
    assert.equal(notesOf(id).length, 1);
    // the same words again are said to be there already
    await page.fill('#wb-note-text', 'owes the ferry  five marks.');
    await page.click('#wb-note-add');
    await page.waitForFunction(() => /already has this note/.test(document.getElementById('wb-note-msg').textContent));
    assert.equal(notesOf(id).length, 1);
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
