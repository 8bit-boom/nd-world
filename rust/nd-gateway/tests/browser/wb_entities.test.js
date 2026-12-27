// The Entities tab in a real browser (docs/ENTITIES_TAB_PLAN.md, passes 1 and 2), at desktop and phone width, light and dark, with a scripted model.
// How to run: see wb_harness.js. Screenshots go to ND_SHOTS_DIR.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();

test('the Entities tab makes an entity by hand', { skip: pre.skip, timeout: 600000 }, async (t) => {
  const studio = await W.startChatStudio([]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  t.after(async () => { await browser.close(); await gw.stop(); await studio.stop(); });

  const sql = (query, ...args) => { const d = gw.db(); try { return d.prepare(query).all(...args); } finally { d.close(); } };
  {
    const d = gw.db();
    try {
      const world = d.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
      d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, created_at, updated_at) VALUES (9901, ?, 'location', 'The Harbour', 'A wet quay', 'Ropes and tar.', datetime('now'), datetime('now'))").run(world);
    } finally { d.close(); }
  }

  const fits = async (page, where) => {
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, where + ': the page scrolls sideways ' + JSON.stringify(o));
    assert.deepEqual(o.wide, [], where);
  };
  const targets = async (page, where) => {
    const small = await page.evaluate(() => Array.from(document.querySelectorAll('#wb-ent button, #wb-ent a.new-chat-btn, #wb-ent a.save-chat-btn, #wb-ent input:not([type=checkbox]), #wb-ent select, #wb-ent textarea, #wb-ent .wb-ent-check'))
      .filter((e) => e.offsetParent !== null && !e.closest('[hidden]'))
      .map((e) => ({ what: e.id || e.className + ' ' + e.textContent.trim().slice(0, 30), h: e.getBoundingClientRect().height }))
      .filter((x) => x.h < 43.5));
    assert.deepEqual(small, [], where + ': targets under 44px');
  };
  const saved = (page) => page.waitForFunction(() => document.getElementById('wb-ent-saved').textContent === 'Saved', null, { timeout: 15000 });

  for (const look of W.LOOKS) {
    await t.test(look.name, async () => {
      const phone = look.width < 600;
      const page = await W.openLook(browser, gw, look);
      const pid = await W.makeProject(page, gw.base, 'Entities ' + look.name);
      const name = 'Mara Voss ' + look.name;
      await page.goto('/workbench?project=' + pid + '#entities');
      await page.waitForSelector('#wb-ent-new');
      const tabs = await page.locator('#project-workbench-tabs [data-wb-panel]').allTextContents();
      assert.equal(tabs[1], 'Entities');
      await fits(page, 'start');

      await page.click('#wb-ent-new');
      await page.waitForSelector('#wb-ent-idea-box');
      await page.fill('#wb-ent-idea-box', 'a smuggler who keeps bees');
      await page.selectOption('#wb-ent-idea-kind', 'character');
      await fits(page, 'idea');
      if (phone) await targets(page, 'idea');
      await W.shot(page, look.name + '-1-idea');
      await page.click('#wb-ent-by-hand');

      await page.waitForSelector('#wb-ent-name');
      assert.equal(await page.inputValue('#wb-ent-kind'), 'character');
      assert.match(await page.textContent('#wb-ent-line'), /a name/);
      await page.click('#wb-ent-create');
      assert.equal(await page.evaluate(() => document.activeElement.id), 'wb-ent-name', 'Create jumps to what is missing');

      await page.fill('#wb-ent-name', name);
      await page.fill('#wb-ent-aliases', 'The Beekeeper ' + look.name);
      await page.fill('#wb-ent-summary', 'Runs honey past the customs house.');
      await page.fill('#wb-ent-body', '## Looks\n\nA **wax-stained** coat.');
      await page.fill('#wb-ent-tags', 'smuggler, bees');
      await page.waitForSelector('#wb-ent-fields [data-template-field]');
      const firstText = page.locator('#wb-ent-fields input[data-template-field]').first();
      await firstText.fill('Quartermaster');
      await page.fill('#wb-ent-search', 'Harb');
      await page.click('#wb-ent-found button:has-text("The Harbour")');
      await page.fill('#wb-ent-relations input', 'works at');
      await page.fill('#wb-ent-gm-note', 'Secretly the harbour master.');
      await page.fill('#wb-ent-folder', 'People/Docks');
      await saved(page);
      assert.match(await page.textContent('#wb-ent-line'), /Hidden from players.*Connections: 1.*GM note/);
      await fits(page, 'form');
      if (phone) await targets(page, 'form');
      await W.shot(page, look.name + '-2-form-top');
      await page.locator('#wb-ent-relations').scrollIntoViewIfNeeded();
      await W.shot(page, look.name + '-3-form-connections');
      await W.shotOf(page, '#wb-ent-form', look.name + '-3b-form-whole');

      // a reload keeps everything
      await page.reload();
      await page.waitForFunction((n) => document.getElementById('wb-ent-name').value === n, name);
      assert.equal(await page.inputValue('#wb-ent-gm-note'), 'Secretly the harbour master.');
      assert.equal(await page.inputValue('#wb-ent-relations input'), 'works at');
      assert.equal(await firstText.inputValue(), 'Quartermaster');

      // the preview: beside the form on a wide screen, its own step on a phone
      if (phone) {
        assert.equal(await page.isVisible('#wb-ent-preview'), false);
        await page.click('[data-ent-step="preview"]');
      }
      await page.waitForSelector('#wb-ent-pv .wb-ent-pv-gm');
      assert.ok((await page.textContent('#wb-ent-pv')).includes('Secretly the harbour master.'));
      await fits(page, 'preview');
      await W.shot(page, look.name + '-4-preview');
      await page.check('#wb-ent-as-player');
      await page.waitForFunction(() => !document.querySelector('#wb-ent-pv .wb-ent-pv-gm'));
      await page.uncheck('#wb-ent-as-player');

      await page.click('#wb-ent-create');
      await page.waitForSelector('#wb-ent-done:not([hidden])');
      assert.ok((await page.textContent('#wb-ent-done-text')).includes(name));
      assert.match(await page.textContent('#wb-ent-done-text'), /Hidden from players/);
      await fits(page, 'created');
      if (phone) await targets(page, 'created');
      await W.shot(page, look.name + '-5-created');
      const [made] = sql('SELECT * FROM entities WHERE name = ?', name);
      assert.equal(made.kind, 'character');
      assert.equal(made.visible_to_players, 0);
      assert.equal(made.summary, 'Runs honey past the customs house.');
      assert.equal(await page.getAttribute('#wb-ent-open', 'href'), '/entity/' + made.id);

      await page.click('#wb-ent-undo');
      await page.waitForSelector('#wb-ent-name', { state: 'visible' });
      assert.equal(await page.inputValue('#wb-ent-name'), name, 'the draft is open again with its text');
      assert.equal(sql('SELECT id FROM entities WHERE name = ?', name).length, 0);

      // create again, and Open shows the entity page
      await page.click('#wb-ent-create');
      await page.waitForSelector('#wb-ent-done:not([hidden])');
      await page.click('#wb-ent-open');
      await page.waitForURL(/\/entity\/\d+/);
      assert.ok((await page.textContent('body')).includes('Runs honey past the customs house.'));

      // a second entity of the same name asks first
      await page.goto('/workbench?project=' + pid + '#entities');
      await page.waitForSelector('#wb-ent-done:not([hidden])');
      await page.click('#wb-ent-another');
      await page.click('#wb-ent-by-hand');
      await page.fill('#wb-ent-name', name);
      await page.selectOption('#wb-ent-kind', 'character');
      await page.click('#wb-ent-create');
      await page.waitForSelector('#wb-ent-ask:not([hidden])');
      assert.match(await page.textContent('#wb-ent-ask'), /There is already a .*Open it.*Create anyway/s);
      await fits(page, 'duplicate');
      await W.shot(page, look.name + '-6-duplicate');
      await page.click('#wb-ent-ask button:has-text("Cancel")');

      // text the server never got is offered back
      // (the page's own fetch is broken rather than the route: a request sent while a page closes slips past Playwright's routes)
      await page.evaluate(() => {
        const real = window.fetch;
        window.fetch = (url, o) => (o && o.method === 'POST' && String(url).includes('/entity-drafts/') ? Promise.reject(new TypeError('offline')) : real(url, o));
      });
      await page.fill('#wb-ent-summary', 'typed while offline');
      await page.waitForFunction(() => document.getElementById('wb-ent-saved').textContent === 'Not saved, trying again');
      await page.reload();
      await page.waitForSelector('#wb-ent-restore:not([hidden])');
      await W.shot(page, look.name + '-7-restore');
      await page.click('#wb-ent-restore-yes');
      await saved(page);
      assert.equal(await page.inputValue('#wb-ent-summary'), 'typed while offline');

      // the list, and deleting a draft with its warning
      await page.click('#wb-ent-back');
      await page.waitForSelector('#wb-ent-list .wb-ent-del');
      assert.match(await page.textContent('#wb-ent-list'), /cannot be undone/);
      await page.waitForSelector('#wb-ent-made a');
      await fits(page, 'list');
      if (phone) await targets(page, 'list');
      await W.shot(page, look.name + '-8-list');
      let asked = '';
      page.once('dialog', (d) => { asked = d.message(); d.accept(); });
      await page.click('#wb-ent-list .wb-ent-del');
      await page.waitForFunction(() => !document.querySelector('#wb-ent-list .wb-ent-del'));
      assert.ok(asked.includes(name), asked);

      // the problems a dropped save logs on purpose aside, the console stays clean
      assert.deepEqual(page.__problems.filter((p) => !/ERR_FAILED|409/.test(p)), []);
      await page.context().close();
    });
  }

  const WRITTEN = '# Sefa Orm ~\nSummary: A net mender who owes the harbour.\n\n## Looks\nSalt-white braids and a tarred apron.\n\nSecrets:\nShe drowned a tax man.';
  const FACTS = JSON.stringify({ entities: [{ name: 'Sefa', kind: 'character', tags: ['harbour', 'debt'], relations: [{ to: 'The Harbour', type: 'mends nets at' }] }] });
  const CUT = '# Old Bell ~\nSummary: A bell under the quay.\n\n## Overview\nIt rings before a wreck. Nobody has seen the rope that';
  const state = (page) => page.evaluate(() => document.getElementById('wb-ent-run').dataset.kind || '');
  const value = (page, id, part) => page.waitForFunction(([i, p]) => document.getElementById(i).value.includes(p), [id, part], { timeout: 20000 });

  for (const look of W.LOOKS) {
    await t.test('AI writes and helps: ' + look.name, async () => {
      const phone = look.width < 600;
      const page = await W.openLook(browser, gw, look);
      const pid = await W.makeProject(page, gw.base, 'Writing ' + look.name);
      studio.reset();
      await page.goto('/workbench?project=' + pid + '#entities');
      await page.click('#wb-ent-new');
      await page.fill('#wb-ent-idea-box', 'a net mender with a secret');
      await page.selectOption('#wb-ent-idea-kind', 'character');

      // settings stay: after a change, a reload
      await page.click('#wb-ent-settings-line');
      await page.selectOption('#wb-ent-set-words', '120');
      await page.waitForFunction(() => document.getElementById('wb-ent-settings-line').textContent.includes('120'));
      if (phone) await targets(page, 'idea with settings');
      await fits(page, 'idea with settings');
      await W.shot(page, look.name + '-ai1-idea-settings');
      await saved(page);
      await page.reload();
      await page.waitForSelector('#wb-ent-write:not([disabled])');
      assert.equal(await page.inputValue('#wb-ent-set-words'), '120');

      // Write it now, slowly: typed meanwhile, reloaded meanwhile
      studio.push({ reply: WRITTEN.replace('~', look.name), delayMs: 4000 }, { reply: FACTS });
      await page.click('#wb-ent-write');
      await page.waitForSelector('#wb-ent-run[data-kind="running"]');
      await page.fill('#wb-ent-summary', 'My own summary.');
      await saved(page);
      await fits(page, 'running');
      if (phone) await targets(page, 'running');
      await W.shot(page, look.name + '-ai2-running');
      await page.reload();
      await page.waitForSelector('#wb-ent-run[data-kind="running"]');
      await value(page, 'wb-ent-name', 'Sefa Orm');
      await value(page, 'wb-ent-tags', 'harbour');
      await page.waitForFunction(() => document.getElementById('wb-ent-run').hidden);
      assert.match(studio.requests[0].messages.map((m) => m.content).join('\n'), /about 120 words/);
      assert.equal(await page.inputValue('#wb-ent-summary'), 'My own summary.');
      assert.equal(await page.inputValue('#wb-ent-gm-note'), 'She drowned a tax man.');
      assert.ok(!(await page.inputValue('#wb-ent-body')).includes('drowned'));
      assert.equal(await page.inputValue('#wb-ent-relations input'), 'mends nets at');
      assert.equal(await page.isVisible('.wb-ent-field[data-field="name"] .wb-ent-aimark'), true);
      assert.equal(await page.isVisible('.wb-ent-field[data-field="summary"] .wb-ent-aimark'), false);
      const offer = page.locator('.wb-ent-field[data-field="summary"] .wb-ent-offer');
      assert.match(await offer.textContent(), /A net mender who owes the harbour/);
      await offer.scrollIntoViewIfNeeded();
      await fits(page, 'offer');
      if (phone) await targets(page, 'offer');
      await W.shot(page, look.name + '-ai3-suggestion');
      await offer.locator('button:has-text("Use instead")').click();
      await value(page, 'wb-ent-summary', 'owes the harbour');
      await offer.locator('button:has-text("Undo")').click();
      await value(page, 'wb-ent-summary', 'My own summary.');
      // editing takes the mark off
      await page.fill('#wb-ent-name', 'Sefa the Mender ' + look.name);
      assert.equal(await page.isVisible('.wb-ent-field[data-field="name"] .wb-ent-aimark'), false);

      // ✨ on the description: stopped, tried again, added below
      const star = page.locator('.wb-ent-field[data-field="body"] .wb-ent-star');
      await star.click();
      const sheet = page.locator('.wb-ent-field[data-field="body"] .wb-ent-sheet');
      await sheet.locator('input').fill('mention the tide');
      await sheet.scrollIntoViewIfNeeded();
      await fits(page, 'sheet');
      if (phone) await targets(page, 'sheet');
      await W.shot(page, look.name + '-ai4-field-help');
      studio.push({ reply: 'too late', delayMs: 6000 });
      await sheet.locator('button[data-how="longer"]').click();
      await page.waitForSelector('#wb-ent-run[data-kind="running"]');
      await page.click('#wb-ent-run button:has-text("Stop")');
      await page.waitForSelector('#wb-ent-run[data-kind="stopped"]');
      studio.reset();
      studio.push({ reply: 'Salt-white braids, a tarred apron, and she reads the tide by smell.' });
      await page.click('#wb-ent-run button:has-text("Try again")');
      const bodyOffer = page.locator('.wb-ent-field[data-field="body"] .wb-ent-offer');
      await bodyOffer.locator('button:has-text("Add below")').click();
      await value(page, 'wb-ent-body', 'by smell');
      assert.ok((await page.inputValue('#wb-ent-body')).includes('## Looks'));

      // Name gives several to pick from
      await page.locator('.wb-ent-field[data-field="name"] .wb-ent-star').click();
      studio.push({ reply: JSON.stringify({ items: ['Brannoch Tide', 'Ysolde Netter'] }) });
      await page.locator('.wb-ent-field[data-field="name"] button[data-how="suggest"]').click();
      await page.waitForSelector('.wb-ent-field[data-field="name"] .wb-ent-option >> nth=1');
      await page.locator('.wb-ent-field[data-field="name"] .wb-ent-offer').scrollIntoViewIfNeeded();
      await W.shot(page, look.name + '-ai5-names');
      await page.locator('.wb-ent-field[data-field="name"] .wb-ent-option:has-text("Ysolde Netter") button').click();
      await value(page, 'wb-ent-name', 'Ysolde Netter');

      // a failure: said plainly, the page still works, Try again
      studio.push({ reply: { status: 500 } });
      await page.locator('.wb-ent-field[data-field="tags"] .wb-ent-star').click();
      await page.locator('.wb-ent-field[data-field="tags"] button[data-how="suggest"]').click();
      await page.waitForSelector('#wb-ent-run[data-kind="failed"]');
      assert.match(await page.textContent('#wb-ent-run'), /model server failed.*Try again.*Continue without AI/s);
      await page.locator('#wb-ent-run').scrollIntoViewIfNeeded();
      await fits(page, 'failed');
      if (phone) await targets(page, 'failed');
      await W.shot(page, look.name + '-ai6-failed');
      await page.fill('#wb-ent-folder', 'Still usable');
      await page.click('#wb-ent-run button:has-text("Continue without AI")');
      assert.equal(await state(page), '');

      // a cut answer, on an empty draft, and Continue writing
      await saved(page);
      await page.click('#wb-ent-back');
      await page.click('#wb-ent-new');
      await page.fill('#wb-ent-idea-box', 'a bell under the quay');
      studio.reset();
      studio.push({ choice: { message: { content: CUT.replace('~', look.name) }, finish_reason: 'length' } }, { reply: '{}' });
      await page.click('#wb-ent-write');
      await page.waitForSelector('#wb-ent-run[data-kind="done"] button:has-text("Continue writing")');
      assert.ok((await page.inputValue('#wb-ent-body')).endsWith('before a wreck.'));
      await page.locator('#wb-ent-run').scrollIntoViewIfNeeded();
      await W.shot(page, look.name + '-ai7-cut');
      studio.push({ reply: 'Nobody has seen its rope.' });
      await page.click('#wb-ent-run button:has-text("Continue writing")');
      await value(page, 'wb-ent-body', 'seen its rope');
      await fits(page, 'continued');

      // the settings are still the ones chosen
      await page.reload();
      await page.waitForSelector('#wb-ent-name', { state: 'visible' });
      assert.equal(await page.inputValue('#wb-ent-set-words'), '120');

      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }

  await t.test('with no model server the form still works and says why the AI is off', async () => {
    const set = (url) => { const d = gw.db(); try { d.prepare('UPDATE app_settings SET llm_url = ?').run(url); } finally { d.close(); } };
    set('http://127.0.0.1:1');
    for (const look of W.LOOKS) {
      const page = await W.openLook(browser, gw, look);
      const pid = await W.makeProject(page, gw.base, 'Off ' + look.name);
      await page.goto('/workbench?project=' + pid + '#entities');
      await page.click('#wb-ent-new');
      await page.waitForSelector('#wb-ent-off:not([hidden])');
      assert.equal(await page.isDisabled('#wb-ent-write'), true);
      assert.match(await page.getAttribute('#wb-ent-by-hand', 'class'), /wb-ent-primary/);
      await fits(page, 'ai off');
      await page.locator('#wb-ent-off').scrollIntoViewIfNeeded();
      await W.shot(page, look.name + '-ai8-off');
      await page.click('#wb-ent-by-hand');
      assert.equal(await page.isVisible('#wb-ent-off-form'), true);
      assert.equal(await page.locator('.wb-ent-star:visible').count(), 0);
      await page.fill('#wb-ent-name', 'By Hand ' + look.name);
      await page.selectOption('#wb-ent-kind', 'character');
      await page.click('#wb-ent-create');
      await page.waitForSelector('#wb-ent-done:not([hidden])');
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    }
    set(studio.url);
  });

  await t.test('links from other pages: ?source=, ?new=1, and the entity list button', async () => {
    const page = await W.openLook(browser, gw, W.LOOKS[0]);
    const pid = await W.makeProject(page, gw.base, 'Links');
    await page.goto('/workbench?project=' + pid + '&source=entity:9901');
    await page.waitForFunction(() => location.hash === '#sources' && !location.search.includes('source='));
    assert.equal(sql("SELECT pinned FROM ai_project_sources WHERE project_id = ? AND kind = 'entity' AND ref = '9901'", pid).length, 1);
    await page.goto('/kind/location');
    await page.click('a:has-text("New in Workbench")');
    await page.waitForSelector('#wb-ent-idea-box', { state: 'visible' });
    assert.ok(!page.url().includes('new=1'));
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });

  await t.test('with a phone keyboard up, the create bar covers nothing being typed in', async () => {
    const page = await W.openLook(browser, gw, { name: 'phone-short', width: 390, height: 420, scheme: 'dark' });
    const pid = await W.makeProject(page, gw.base, 'Short');
    await page.goto('/workbench?project=' + pid + '#entities');
    await page.click('#wb-ent-new');
    await page.click('#wb-ent-by-hand');
    for (const id of ['wb-ent-name', 'wb-ent-summary', 'wb-ent-body', 'wb-ent-gm-note', 'wb-ent-folder']) {
      await page.focus('#' + id);
      // as the browser does when the keyboard opens: the field being typed in is brought to the middle
      const hit = await page.evaluate((i) => {
        const e = document.getElementById(i);
        e.scrollIntoView({ block: 'center', behavior: 'instant' });
        const r = e.getBoundingClientRect();
        const bar = document.getElementById('wb-ent-bar').getBoundingClientRect();
        return { inView: r.top < innerHeight - 20 && r.bottom > 20, rect: [r.top, r.bottom, r.height, innerHeight, e.offsetParent && e.offsetParent.id].join(),underBar: bar.top < Math.min(r.bottom, innerHeight) && bar.bottom > Math.max(r.top, 0), pinned: getComputedStyle(document.getElementById('wb-ent-bar')).position };
      }, id);
      const { rect, ...got } = hit;
      assert.deepEqual(got, { inView: true, underBar: false, pinned: 'static' }, id + ' ' + rect);
    }
    await W.shot(page, 'phone-short-keyboard');
    await page.context().close();
  });
});
