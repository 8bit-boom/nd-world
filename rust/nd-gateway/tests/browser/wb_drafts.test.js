// WB-09: Drafts & Changes review in a real browser: grouped cards, a dupes badge, merging into the existing entity with a diff, editing a draft, applying
// ticked drafts with a result per row (one fails), undo that is refused with the reason. 390x844 and 1280x800, light and dark; screenshots opened by the author.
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

async function stage(page, pid, op, kind, action, ref, payload) {
  const r = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/changes', { data: { operation_id: op, kind, action, ref, title: payload.name || payload.title || op, payload } });
  assert.ok(r.ok(), await r.text());
}
async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('review drafts: dupes, merge with a diff, edit, apply ticked with one failure, undo refused, ' + look.name, { skip: pre.skip }, async () => {
    const eid = 7000 + W.LOOKS.indexOf(look) * 10;
    const d = gw.db();
    d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'organization', ?, '', 'The old text.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(eid, 'Iron Guild ' + look.name);
    d.close();
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Review ' + look.name);
    const gname = 'Iron Guild ' + look.name;
    await stage(page, pid, 'a', 'entity', 'create', '', { kind: 'organization', name: gname, summary: 'Smiths and spies.', body: 'New text.' });
    await stage(page, pid, 'b', 'entity', 'create', '', { kind: 'character', name: 'Иван Петров', summary: 'A courier.', tags: ['courier'] });
    await stage(page, pid, 'c', 'quest', 'create', '', { title: 'Find the courier', summary: 'Where is he?' });
    await stage(page, pid, 'bad', 'entity', 'update', '99999', { summary: 'ghost' });
    await page.goto('/workbench?project=' + pid + '#changes');
    await page.waitForSelector('.wb-dr-card');
    const cards = await page.locator('.wb-dr-card').count();
    assert.equal(cards, 4);
    // the list is not a 150px scroll box
    const h = await page.evaluate(() => document.getElementById('project-change-list').getBoundingClientRect().height);
    assert.ok(h > 150, 'the list grows with its drafts: ' + h);
    assert.match(await page.locator('.wb-dr-card[data-status=draft]').first().innerText(), /./);
    const dupCard = page.locator('.wb-dr-card', { hasText: gname }).first();
    assert.match(await dupCard.innerText(), /Probably already exists/);
    assert.match(await dupCard.innerText(), new RegExp('#' + eid));
    await W.shot(page, 'wb09-review-' + look.name);
    // merge into the existing entity: the draft becomes an update with a diff
    await dupCard.locator('select').selectOption('append');
    await dupCard.getByRole('button', { name: /Merge into #/ }).click();
    await page.waitForSelector('.wb-dr-card:has-text("(merge into") .wb-dr-diff');
    const merged = page.locator('.wb-dr-card', { hasText: '(merge into' }).first();
    assert.match(await merged.locator('.wb-dr-diff').innerText(), /\+ New text\./);
    assert.match(await merged.locator('.wb-dr-diff').innerText(), /\+ Smiths and spies\./);
    await W.shot(page, 'wb09-merge-diff-' + look.name);
    // edit the courier: the form saves and the badge says edited
    const courier = page.locator('.wb-dr-card', { hasText: 'Иван Петров' }).first();
    await courier.getByRole('button', { name: 'Edit' }).click();
    await courier.locator('[data-field=summary]').fill('A courier who owes the Guild.');
    await courier.getByRole('button', { name: 'Save', exact: true }).click();
    await page.waitForSelector('.wb-dr-card:has-text("Edited")');
    assert.match(await page.locator('.wb-dr-result').innerText(), /Saved/);
    // tick everything, apply: the bad update reports its own reason, the others work
    await page.locator('.wb-dr-bar input[type=checkbox]').first().check();
    await page.getByRole('button', { name: /Apply ticked/ }).click();
    await page.waitForFunction(() => /did not/.test(document.querySelector('.wb-dr-result').innerText));
    const res = await page.locator('.wb-dr-result').innerText();
    assert.match(res, /3 applied, 1 did not: #\d+ No such entity/);
    assert.equal(await page.locator('.wb-dr-card[data-status=applied]').count(), 3);
    await clean(page, look.name);
    await W.shot(page, 'wb09-applied-' + look.name);
    // the created courier is edited by hand, so Undo is refused and says why
    const db = gw.db();
    db.prepare("UPDATE entities SET summary='Hand edited', updated_at='2030-01-01 00:00:00.000000' WHERE name='Иван Петров'").run();
    db.close();
    page.__problems.length = 0; // the refused undo below is a 409 the browser logs on purpose
    page.once('dialog', (dlg) => dlg.dismiss());
    const applied = page.locator('.wb-dr-card[data-status=applied]', { hasText: 'Иван Петров' });
    await applied.getByRole('button', { name: 'Undo' }).click();
    await page.waitForFunction(() => /Not undone|Could not undo/.test(document.querySelector('.wb-dr-result').innerText));
    assert.match(await page.locator('.wb-dr-result').innerText(), /Not undone/);
    assert.equal(await page.locator('.wb-dr-card[data-status=applied]', { hasText: 'Иван Петров' }).count(), 1, 'still applied');
    // targets are at least 44px high on a phone
    if (look.width < 600) {
      const small = await page.evaluate(() => [...document.querySelectorAll('#project-change-list button, #project-change-list select')].filter((b) => b.getBoundingClientRect().height < 43).length);
      assert.equal(small, 0, 'every button is at least 44px high on a phone');
    }
    page.__problems.length = 0; // the 409 of the refused undo
    await clean(page, look.name + ' end');
  });
}
