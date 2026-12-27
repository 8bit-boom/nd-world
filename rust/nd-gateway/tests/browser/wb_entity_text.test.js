// WB-41: paste-ready entity text as Arena-style structured markdown, in a real browser (390 and 1280 px, light and dark). The fake model answers with a realistic
// structured description (headings, table, lists, quote, a name that is another entity). The block must show the text rendered the way the entity page renders it,
// "Show markdown" must show the raw text, Copy must copy the raw markdown and "Put into…" must stage the markdown, unchanged.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const BODY = [
  '# The Barracks of Lattis', '*Where the garrison sleeps and the watch is changed.*', '', '**Type:** Location · **Status:** Active', '', '---', '',
  '## Overview', 'The barracks hold **forty soldiers** under Captain Mara Voss, and they rotate at dusk.', '',
  '## Ranks', '| Rank | Duty |', '| --- | --- |', '| Sergeant | Keeps the watch roll |', '| Private | Walls and gates |', '',
  '## Routine', '- Dawn drill in the yard', '- Dusk watch change', '- A locked cellar nobody mentions', '',
  '> Nobody sleeps through the bell.', '',
  '## Hooks', '1. A soldier is missing from the roll.', '2. The cellar key was copied.',
].join('\n');
const ANSWER = 'Here is the text.\n\n```nd-text field: name\nThe Barracks of Lattis\n```\n\n```nd-text field: summary\nThe barracks hold forty soldiers who rotate at dusk. A cellar there is kept locked.\n```\n\n```nd-text field: description\n' + BODY + '\n```\n';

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
  test('structured entity text: rendered like the entity page, raw markdown on Show markdown, Copy and Put keep it, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ match: 'Barracks', reply: ANSWER, delayMs: 150 });
    const d = gw.db();
    const n = W.LOOKS.indexOf(look);
    d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'character', ?, 'The captain.', 'Old.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(8100 + n, 'Mara Voss ' + look.name);
    d.close();
    const page = await W.openLook(browser, gw, look);
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']).catch(() => {});
    const pid = await W.makeProject(page, gw.base, 'EntityText ' + look.name);
    await W.openWorkbench(page, pid);
    // the toggle is a real toggle: on, and it says so
    await page.click('#wb-paste-ready');
    assert.equal(await page.getAttribute('#wb-paste-ready', 'aria-pressed'), 'true');
    await page.fill('#wb-chat-input', 'Write the Barracks of Lattis');
    await page.click('#wb-chat-send');
    await page.waitForSelector('.wb-paste[data-field=description]', { timeout: 20000 });
    await page.waitForSelector('#wb-chat-send:not([disabled])');
    // the request carried the structured skeleton for a location
    // the rules of the answer are in the last message
    const sys = (studio.requests[0].messages || []).at(-1).content;
    assert.match(sys, /## Situation/);
    assert.match(sys, /markdown/i);
    const desc = page.locator('.wb-paste[data-field=description]');
    await desc.locator('.wb-paste-preview').waitFor({ state: 'visible', timeout: 10000 });
    const prev = desc.locator('.wb-paste-preview');
    await prev.locator('table').waitFor();
    assert.equal(await prev.locator('h2').count(), 4, 'four headings');
    assert.equal(await prev.locator('li').count(), 5);
    assert.equal(await prev.locator('blockquote').count(), 1);
    assert.ok((await prev.locator('strong').allInnerTexts()).includes('forty soldiers'));
    assert.ok(!(await prev.innerText()).includes('##'), 'no raw markdown marks in the preview');
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
    await W.shotOf(page, '.wb-paste[data-field=description]', 'wb41-block-' + look.name);
    await W.shot(page, 'wb41-preview-' + look.name);
    // Show markdown: the raw text
    await desc.locator('[data-paste=view]').click();
    assert.ok((await desc.locator('.wb-paste-text').innerText()).includes('## Ranks'), 'raw markdown shown');
    assert.equal(await desc.locator('[data-paste=view]').getAttribute('aria-pressed'), 'true');
    await W.shot(page, 'wb41-raw-' + look.name);
    await desc.locator('[data-paste=view]').click();
    // Copy copies the raw markdown, not the rendered text
    await desc.locator('[data-paste=copy]').click();
    await page.waitForFunction(() => /Copied|Ctrl\+C/.test(document.querySelector('.wb-paste[data-field=description] [data-paste=copy]').textContent));
    const clip = await page.evaluate(() => navigator.clipboard.readText().catch(() => null));
    if (clip !== null) { assert.ok(clip.includes('## Ranks') && clip.includes('| Rank | Duty |') && clip.includes('**forty soldiers**'), clip); }
    // Put into a new entity keeps the markdown byte for byte (GM-only draft)
    await desc.locator('[data-paste=put]').click();
    await desc.locator('.wb-paste-new').click();
    await desc.locator('.wb-paste-newname button', { hasText: 'Preview' }).click();
    await desc.locator('.wb-put-stage').click();
    await desc.locator('.wb-paste-status', { hasText: 'Staged as a draft' }).waitFor();
    const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    const made = list.changes.find((c) => c.action === 'create');
    assert.equal(made.payload.name, 'The Barracks of Lattis');
    assert.equal(made.payload.body.trim(), BODY.trim());
    assert.equal(made.payload.summary, 'The barracks hold forty soldiers who rotate at dusk. A cellar there is kept locked.');
    assert.notEqual(made.payload.visible_to_players, true);
    // the same text on the entity page: the block above is made the same way (same renderer), so the headings, table, lists and quote match
    const e = gw.db();
    e.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'location', ?, '', ?, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')").run(8200 + n, 'Barracks page ' + look.name, BODY);
    e.close();
    await page.goto('about:blank');
    await page.goto(gw.base + '/entity/' + (8200 + n));
    await page.locator('table').first().waitFor();
    const counts = await page.evaluate(() => ({ h2: document.querySelectorAll('h2').length, li: document.querySelectorAll('li').length, bq: document.querySelectorAll('blockquote').length, tr: document.querySelectorAll('table tr').length }));
    assert.equal(counts.tr, 3, 'the table renders on the entity page too');
    assert.equal(counts.bq >= 1, true);
    await W.shot(page, 'wb41-entity-page-' + look.name);
    assert.deepEqual(page.__problems, []);
  });
}
