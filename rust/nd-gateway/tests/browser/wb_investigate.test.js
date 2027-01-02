// The deep investigation shell: opened from the Agent tab with the typed goal, nothing starts by itself, a question is answered on its card, the report
// and the sources read appear, and a reload finds the run again. Desktop and phone, dark and light. Run as wb_harness.js says.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
const ask = { action: 'ask', args: { preface: 'One thing first.', questions: [{ id: 'era', header: 'Era', question: 'Which era of the Iron Guild?', type: 'single', options: [{ label: 'Founding', recommended: true }, { label: 'Now' }] }] } };
const done = { action: 'finish', args: { answer: 'The Iron Guild forges in Saltmere [E901]. ' + 'A_very_long_unbroken_word_'.repeat(8) } };

test('an investigation is started, answered, read and found again', { skip: pre.skip }, async (t) => {
  const studio = await W.startChatStudio([]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  t.after(async () => { await browser.close(); await gw.stop(); await studio.stop(); });
  const d = gw.db();
  try {
    d.exec("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Smiths of Saltmere.', 'The Iron Guild forges in Saltmere.', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')");
  } finally { d.close(); }

  let project = 0;
  for (const look of W.LOOKS) {
    studio.reset();
    const page = await W.openLook(browser, gw, look);
    if (!project) {
      project = await W.makeProject(page, gw.base, 'Research');
      await page.request.post(gw.base + '/api/ai/projects/' + project + '/sources', { data: { kind: 'entity', ref: '901', pinned: true } });
    }
    await W.openWorkbench(page, project);
    await W.openPanel(page, 'agent');
    await page.fill('#project-agent-goal', 'What does the Iron Guild forge?');
    await page.click('#wb-investigate-link');
    await page.waitForSelector('#wbi-start');
    await page.waitForFunction((p) => document.getElementById('wbi-project').value === String(p), project);
    assert.equal(await page.inputValue('#wbi-goal'), 'What does the Iron Guild forge?', look.name);
    assert.equal(studio.requests.length, 0, 'opening the shell asks nothing of the model');

    studio.push({ reply: ask }, { reply: { action: 'get_entity', args: { entity_id: 901 } } }, { reply: done });
    await page.click('#wbi-start');
    await page.waitForSelector('#wbi-ask form.wb-ask');
    await page.locator('#wbi-ask').getByText('Now', { exact: true }).click();
    await page.locator('#wbi-ask .wb-ask-send').click();
    await page.waitForFunction(() => document.getElementById('wbi-status').dataset.state === 'completed', null, { timeout: 20000 });
    await page.waitForSelector('#wbi-ledger li a[href="/entity/901"]');
    assert.match(await page.textContent('#wbi-report'), /forges in Saltmere \[E901\]/);
    const over = await W.overflow(page);
    assert.ok(over.scrollWidth <= over.clientWidth + 1 && !over.wide.length, look.name + ' ' + JSON.stringify(over));
    await W.shot(page, 'investigate-' + look.name);

    const calls = studio.requests.length;
    assert.match(page.url(), /job=\d+/);
    await page.reload();
    await page.waitForFunction(() => document.getElementById('wbi-status').dataset.state === 'completed');
    assert.equal(studio.requests.length, calls, 'a reload only reads');
    assert.deepEqual(page.__problems, [], look.name);
    await page.context().close();
  }
});
