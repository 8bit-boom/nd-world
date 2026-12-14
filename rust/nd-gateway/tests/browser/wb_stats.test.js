// AQ-24: the AI stats dialog on the entity page in a real browser, against the real gateway and a fake chat model:
// a single run (cite chips, flags, the diff), three builds as tabs, a question from the model, Stage, Apply (in the Workbench's
// Drafts & Changes), undo through the entry's History, the Campaign Room hook and the bulk review list.
// Phone (390 px) and desktop (1280 px), dark and light, no console errors, no sideways page scroll.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser, nextId = 600;

const TANK = JSON.stringify({ label: 'Tank', fields: { health: '24', armor: '3' }, lines: [{ key: 'Health', value: '24', cite: 'R1' }, { key: 'Speed', value: '6 m', invented: true }], sections: [{ title: 'Tactics', markdown: 'Holds the door.' }], assumptions: ['four players at tier 2'] });
const SNIPER = JSON.stringify({ label: 'Sniper', fields: { health: '12', armor: '1' }, lines: [{ key: 'Health', value: '12', cite: 'R1' }], sections: [{ title: 'Tactics', markdown: 'Shoots from the rafters.' }], assumptions: [] });
const SWARM = JSON.stringify({ label: 'Swarm', fields: { health: '30', armor: '0' }, lines: [{ key: 'Health', value: '30', cite: 'R1' }], sections: [{ title: 'Tactics', markdown: 'Never alone.' }], assumptions: [] });
const ASKING = JSON.stringify({ label: '', ask: { questions: [{ id: 'tier', header: 'Tier', question: 'Which tier is this for?', options: [{ label: '1', description: 'Street level' }, { label: '2', description: 'Veterans' }] }], reason: 'The rules have tiers.' } });

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  const db = gw.db();
  db.exec('PRAGMA busy_timeout = 5000');
  db.exec("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Stat Block W', 'sb-w', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"},{\"id\":\"armor\",\"label\":\"Armor\",\"type\":\"number\",\"section\":\"Stat Block\"}]')");
  db.exec("UPDATE worlds SET rules_md='## Monsters\nHealth = 5 per tier. Armor 2 for a large beast.\n' WHERE id=1");
  db.exec("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (599, 1, 'creature', 'Pier Lurker', 'Waits.\n\n## Stats\n* **Health**: 9\n', 1, (SELECT id FROM entity_templates WHERE slug='sb-w'), '{\"health\":\"9\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')");
  db.close();
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

// A creature with a GM note, a connection and the world's Stat Block template (what a stats run reads), made fresh per test.
function creature(name) {
  const id = ++nextId;
  const db = gw.db();
  db.exec('PRAGMA busy_timeout = 5000');
  db.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (?, 1, 'creature', ?, 'A big spider', 'It waits under the pier.\n\n## Stats\n* **Health**: 18\n', 'spider', 1, (SELECT id FROM entity_templates WHERE slug='sb-w'), '{\"health\":\"18\",\"armor\":\"2\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')").run(id, name);
  db.prepare("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (?, 'Its nest is under the third pier.', 0, 0, '2026-12-01 10:00:00')").run(id);
  db.prepare("INSERT INTO entity_links (source_id, target_id) VALUES (?, 599)").run(id);
  db.close();
  return id;
}
function row(sql, ...args) { const db = gw.db(); try { return db.prepare(sql).get(...args); } finally { db.close(); } }

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

// The dialog open on an entity.
async function openDialog(look, eid) {
  const page = await W.openLook(browser, gw, look);
  await page.goto('/entity/' + eid);
  await page.click('[data-ai-stats="' + eid + '"]');
  await page.waitForSelector('#nd-stats-dialog[open] #nd-stats-run');
  return page;
}
async function runAndWait(page, builds) {
  if (builds) await page.selectOption('#nd-stats-builds', String(builds));
  await page.fill('#nd-stats-tier', '2');
  await page.fill('#nd-stats-party', '4');
  await page.click('#nd-stats-run');
  await page.waitForSelector('#nd-stats-body .nd-stats-table, #nd-stats-body .nd-stats-ask', { timeout: 20000 });
}

for (const look of W.LOOKS) {
  test('a single run: the draft with cite chips, a flag and the diff, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    studio.push({ reply: TANK });
    const eid = creature('Cistern Widow ' + look.name);
    const page = await openDialog(look, eid);
    // before the run: what the entity has now, the options, one tap target per control
    assert.match(await page.locator('#nd-stats-body').innerText(), /Health \/ HP: 18/, 'it shows the stats the entry has now');
    await clean(page, look.name + ' options');
    await W.shot(page, 'stats-options-' + look.name);
    await runAndWait(page);
    const body = await page.locator('#nd-stats-body').innerText();
    assert.match(body, /Health \/ HP/); assert.match(body, /24/);
    assert.ok(await page.locator('.nd-stats-inv').count() >= 1, 'the invented value is marked');
    assert.ok(await page.locator('.nd-stats-flags li').count() >= 1, 'a flag is listed');
    assert.match(await page.locator('.nd-stats-flags').innerText(), /invent|reason/i);
    assert.ok(await page.locator('.nd-stats-diff').isVisible(), 'the text it would write is shown');
    assert.match(await page.locator('.nd-stats-diff').innerText(), /Holds the door/);
    assert.match(body, /four players at tier 2/, 'assumptions are listed');
    // the model was asked for a structured answer, with the GM's choices last
    const sent = JSON.stringify(studio.requests[0]);
    assert.ok(sent.includes('Its nest is under the third pier') && sent.includes('Health = 5 per tier') && sent.includes('Tier: 2') && sent.includes('Party size: 4') && sent.includes('Pier Lurker'), sent.slice(0, 400));
    assert.equal(studio.requests[0].response_format.type, 'json_schema');
    await clean(page, look.name + ' draft');
    await W.shot(page, 'stats-draft-' + look.name);
    // the entry is not touched by a draft
    assert.match(row('SELECT body FROM entities WHERE id=?', eid).body, /\*\*Health\*\*: 18/);
    // the cite chip: a rule the model cited is a link to its source
    assert.ok(await page.locator('.nd-stats-cite, .nd-stats-table td').count() > 0);
    await page.context().close();
  });
}

test('three builds are tabs; each shows its own values', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ reply: TANK }, { reply: SNIPER }, { reply: SWARM });
  const eid = creature('Cistern Widow builds');
  const page = await openDialog(W.LOOKS[2], eid);
  await runAndWait(page, 3);
  await page.waitForFunction(() => document.querySelectorAll('.nd-stats-tab').length === 3, null, { timeout: 20000 });
  assert.deepEqual(await page.locator('.nd-stats-tab').allInnerTexts(), ['Tank', 'Sniper', 'Swarm']);
  assert.match(await page.locator('.nd-stats-table').innerText(), /24/);
  await page.click('.nd-stats-tab[data-n="2"]');
  assert.match(await page.locator('.nd-stats-table').innerText(), /12/);
  await page.click('.nd-stats-tab[data-n="3"]');
  assert.match(await page.locator('.nd-stats-diff').innerText(), /Never alone/);
  await clean(page, 'builds phone');
  await W.shot(page, 'stats-builds-phone-dark');
  await page.context().close();
});

// The first real try on Unsloth Studio ended in "The model did not answer with a usable draft". Now the dialog says what happened, shows what the model
// said (GM only, collapsed, with a Copy button) and "Try again" recovers from plain mode.
test('a build that fails says why, shows what the model said, and Try again recovers', { skip: pre.skip }, async () => {
  studio.reset();
  // try 1: all thinking, no answer, out of room; try 2: prose; try 3: prose again
  studio.push(
    { choice: { message: { content: '', reasoning_content: 'Let me think about the spider and its pier. '.repeat(40) }, finish_reason: 'length' } },
    { reply: 'I would make the widow tough, maybe armor 3.' },
    { reply: 'Sorry, I cannot format this.' },
  );
  const eid = creature('Cistern Widow failing');
  const page = await openDialog(W.LOOKS[2], eid);
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']).catch(() => {});
  await page.fill('#nd-stats-tier', '2');
  await page.click('#nd-stats-run');
  await page.waitForSelector('#nd-stats-body .nd-stats-err', { timeout: 20000 });
  const err = await page.locator('#nd-stats-body .nd-stats-err').first().innerText();
  assert.match(err, /ran out of room/, 'a specific reason, not the generic one: ' + err);
  assert.doesNotMatch(await page.locator('#nd-stats-body').innerText(), /even when asked again/);
  assert.equal(await page.locator('#nd-stats-body .nd-stats-err').count(), 1, 'the reason is said once');
  assert.match(await page.locator('.nd-stats-hint').innerText(), /Thinking to Off/, 'a hint in plain words');
  // "What the model said" is there, collapsed
  assert.equal(await page.locator('#nd-stats-said').getAttribute('open'), null, 'collapsed by default');
  await page.click('#nd-stats-said summary');
  const said = await page.locator('#nd-stats-said').innerText();
  assert.match(said, /Try 1 \(structured JSON\) ran out of room/);
  assert.match(said, /finish: length/);
  assert.match(said, /Try 2 \(plain JSON\)/);
  assert.match(said, /I would make the widow tough/, 'what it wrote is shown');
  assert.match(said, /Let me think about the spider/, 'and how its thinking began when it wrote nothing');
  assert.match(said, /Try 3 \(plain list\)/);
  await clean(page, 'failure phone dark');
  await W.shot(page, 'stats-said-phone-dark');
  // Copy
  await page.click('#nd-stats-copy');
  await page.waitForFunction(() => /Copied|Could not copy/.test(document.getElementById('nd-stats-copied').textContent), null, { timeout: 5000 });
  assert.match(await page.locator('#nd-stats-copied').innerText(), /Copied/);
  const clip = await page.evaluate(() => navigator.clipboard.readText()).catch(() => null);
  if (clip !== null) {
    assert.match(clip, /Problem: The model ran out of room/);
    assert.match(clip, /I would make the widow tough/);
  }
  // nothing was drafted, nothing was touched
  assert.match(row('SELECT body FROM entities WHERE id=?', eid).body, /\*\*Health\*\*: 18/);
  // the three requests: the schema first, then no schema with a bigger budget, then the plain list
  const sent = studio.requests.slice(-3);
  assert.ok(sent[0].response_format && !sent[1].response_format && !sent[2].response_format, 'the order of the ladder');
  assert.ok(sent[1].max_tokens > sent[0].max_tokens && sent[0].max_tokens >= 4000, 'the budget: ' + sent.map((r) => r.max_tokens));
  // Try again: the model now answers
  studio.push({ reply: TANK });
  await page.click('#nd-stats-retry');
  await page.waitForSelector('#nd-stats-body .nd-stats-table', { timeout: 20000 });
  assert.match(await page.locator('.nd-stats-table').innerText(), /24/);
  const again = studio.requests[studio.requests.length - 1];
  assert.equal(again.response_format, undefined, 'Try again starts in plain mode');
  assert.ok(again.max_tokens > sent[0].max_tokens, 'with a bigger budget');
  assert.match(await page.locator('.nd-stats-flags').innerText(), /plain-JSON mode \(try 2\)/, 'the draft says how it was made');
  assert.equal(row('SELECT status FROM ai_stat_runs ORDER BY id DESC LIMIT 1').status, 'done');
  await clean(page, 'recovered phone dark');
  await W.shot(page, 'stats-recovered-phone-dark');
  await page.context().close();
});

test('the model can ask a question; the answer continues the run', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ reply: ASKING }, { match: 'My answers to your questions', reply: TANK });
  const eid = creature('Cistern Widow ask');
  const page = await openDialog(W.LOOKS[3], eid);
  await page.fill('#nd-stats-tier', '');
  await page.click('#nd-stats-run');
  await page.waitForSelector('#nd-stats-body .wb-ask');
  assert.match(await page.locator('#nd-stats-body .wb-ask').innerText(), /Which tier is this for\?/);
  await clean(page, 'question phone light');
  await W.shot(page, 'stats-question-phone-light');
  // a reload while it waits: the dialog comes back on its own (the run is in the address)
  await page.reload();
  await page.waitForSelector('#nd-stats-dialog[open] .wb-ask', { timeout: 15000 });
  await page.locator('.wb-ask input[type=radio][value="2"]').check();
  await page.click('.wb-ask-send');
  await page.waitForSelector('#nd-stats-body .nd-stats-table', { timeout: 20000 });
  assert.match(await page.locator('.nd-stats-table').innerText(), /24/);
  assert.ok(JSON.stringify(studio.requests.slice(-1)).includes('Which tier is this for? → 2'), 'the answer went back to the model');
  await page.context().close();
});

test('Stage, Apply in Drafts & Changes, then undo through the entry History', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ reply: TANK });
  const eid = creature('Cistern Widow apply');
  const original = row('SELECT body, custom_fields_json AS cf FROM entities WHERE id=?', eid);
  const page = await openDialog(W.LOOKS[0], eid);
  await runAndWait(page);
  await page.click('#nd-stats-stage');
  await page.waitForSelector('#nd-stats-open');
  assert.match(await page.locator('#nd-stats-body').innerText(), /Staged as change #\d+/);
  assert.match(await page.locator('#nd-stats-body').innerText(), /nothing is written until you apply it/i, 'the dialog says staging writes nothing');
  assert.match(row('SELECT body FROM entities WHERE id=?', eid).body, /\*\*Health\*\*: 18/, 'staging writes nothing');
  await W.shot(page, 'stats-staged-desktop-dark');
  // open it in the Workbench and apply there
  await page.click('#nd-stats-open');
  await page.waitForURL(/\/workbench\?project=\d+#changes/);
  await page.locator('#project-change-list').getByRole('button', { name: 'Apply', exact: true }).waitFor();
  const listed = await page.locator('#project-change-list').innerText();
  assert.match(listed, /draft/);
  await W.shot(page, 'stats-changes-desktop-dark');
  await page.locator('#project-change-list').getByRole('button', { name: 'Apply', exact: true }).click();
  await page.waitForSelector('#project-change-list button:has-text("Undo")');
  const applied = row('SELECT body, custom_fields_json AS cf FROM entities WHERE id=?', eid);
  assert.match(applied.body, /Holds the door/, 'the tactics are in the page now');
  assert.match(applied.cf, /"health":"24"/);
  assert.match(applied.body, /It waits under the pier\./, 'the prose around it survives');
  // the entry's History lists the change and restoring puts the old text back
  await page.goto('/entity/' + eid);
  await page.click('[data-eh-open="' + eid + '"]');
  await page.waitForSelector('.eh-row');
  const rows = await page.locator('.eh-row').allInnerTexts();
  assert.ok(rows.some((r) => /AI stats/i.test(r)), 'History lists "AI stats": ' + rows.join(' | '));
  await page.locator('.eh-row', { hasText: /AI stats/i }).first().click();
  await page.waitForSelector('.eh-line, .eh-l, .eh-change');
  await W.shot(page, 'stats-history-desktop-dark');
  await page.getByRole('button', { name: 'Restore this version' }).click();
  await page.locator('.eh-confirm .eh-go').click();
  await page.waitForFunction(() => /restored|Restored|back/i.test(document.body.innerText) && document.querySelector('.eh-msg'));
  const back = row('SELECT body, custom_fields_json AS cf FROM entities WHERE id=?', eid);
  assert.equal(back.body, original.body, 'the body is as it was before the AI stats change');
  await clean(page, 'apply/undo');
  await page.context().close();
});

test('Campaign Room: AI stats for pinned entries, then the review list', { skip: pre.skip }, async () => {
  studio.reset();
  studio.setFallback('{"label":"Default","fields":{"health":"10","armor":"1"},"lines":[{"key":"Health","value":"10","cite":"R1"}]}');
  const ids = [creature('Beast One'), creature('Beast Two'), creature('Beast Three')];
  // pin them in the room the way the page does (the world's first campaign is made on the spot)
  const gm = await W.openLook(browser, gw, W.LOOKS[0]);
  for (const id of ids) {
    const r = await gm.request.post(gw.base + '/api/campaign-room/0/items', { data: { kind: 'entity', ref: String(id), section: 'cast' } });
    assert.ok(r.ok(), 'pin ' + id + ': ' + r.status());
  }
  await gm.context().close();
  for (const look of [W.LOOKS[0], W.LOOKS[2], W.LOOKS[3]]) {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/campaign');
    await page.waitForSelector('#sr-more');
    await page.click('#sr-more');
    await page.getByRole('menuitem', { name: /AI stats for pinned/ }).click();
    await page.waitForSelector('#nd-bulkstart-dialog[open] #nd-bulk-go');
    await W.shot(page, 'stats-bulk-start-' + look.name);
    if (look === W.LOOKS[0]) {
      await page.fill('#nd-bulk-limit', '3');
      await page.uncheck('#nd-bulk-only');   // these three already have a stat block: draft them anyway
      await page.click('#nd-bulk-go');
      await page.waitForFunction(() => /Review the drafts/.test(document.getElementById('nd-bulk-go').textContent), null, { timeout: 30000 });
      await page.click('#nd-bulk-go');
      await page.waitForSelector('#nd-bulk-dialog[open] .nd-bulk-row');
      assert.equal(await page.locator('.nd-bulk-row').count(), 3);
      assert.equal(await page.locator('.nd-bulk-pick:checked').count(), 3, 'every staged draft is ticked');
      assert.match(await page.locator('#nd-bulk-body').innerText(), /3 staged/);
      await clean(page, 'bulk review desktop');
      await W.shot(page, 'stats-bulk-review-' + look.name);
      // untick one, apply the rest: that one stays a draft
      await page.locator('.nd-bulk-pick').nth(1).uncheck();
      await page.click('.nd-bulk-apply');
      await page.waitForFunction(() => document.querySelectorAll('.nd-bulk-row.done').length === 2, null, { timeout: 20000 })
        .catch(async (e) => { throw new Error(e.message + '\n' + await page.locator('#nd-bulk-body').innerText()); });
      // the list is drawn again after an apply: the rows say what happened and no longer offer the applied drafts
      await page.waitForFunction(() => [...document.querySelectorAll('.nd-bulk-status')].map((e) => e.textContent).join() === 'applied,staged,applied', null, { timeout: 10000 });   // the list is fetched again after the applies
      assert.deepEqual(await page.locator('.nd-bulk-status').allInnerTexts(), ['applied', 'staged', 'applied']);
      assert.equal(await page.locator('.nd-bulk-pick').count(), 1, 'only the draft that is still staged can be ticked');
      assert.match(await page.locator('.nd-bulk-row').first().locator('.nd-bulk-rowmsg').innerText(), /Applied/);
      assert.match(row('SELECT custom_fields_json AS cf FROM entities WHERE id=?', ids[0]).cf, /"health":"10"/, 'a ticked draft is applied');
      assert.match(row('SELECT custom_fields_json AS cf FROM entities WHERE id=?', ids[1]).cf, /"health":"18"/, 'the unticked one is not applied');
      await W.shot(page, 'stats-bulk-applied-' + look.name);
    } else {
      // the second and third visits only look at the dialog (the last run is one click away)
      await clean(page, 'bulk start ' + look.name);
    }
    await page.context().close();
  }
  // the review list on a phone, in both themes, for the run just made
  for (const look of [W.LOOKS[2], W.LOOKS[3]]) {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/campaign');
    await page.waitForSelector('#sr-more');
    await page.evaluate(() => window.ndAiStatsReview.open());
    await page.waitForSelector('#nd-bulk-dialog[open] .nd-bulk-row');
    await clean(page, 'bulk review ' + look.name);
    await W.shot(page, 'stats-bulk-review-' + look.name);
    await page.context().close();
  }
});
