// The Entities tab on an entity that exists (docs/ENTITIES_TAB_PLAN.md, pass 5) in a real browser, at desktop and phone width, light and dark, with a scripted
// model: pick it, rewrite the description, review what would be lost, save the ticked fields, Undo, and a change made elsewhere.
// How to run: see wb_harness.js. Screenshots go to ND_SHOTS_DIR.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
const BODY = '## Looks\n\nA wax-stained coat and a [map](/entity/9901).\n\nShe runs honey past the customs house every night of the long winter.\n\n[gmonly]\nShe informs for the city watch.\n[/gmonly]';

test('the Entities tab edits an entity that exists', { skip: pre.skip, timeout: 900000 }, async (t) => {
  const studio = await W.startChatStudio([]);
  const gw = await W.startWorld(studio);
  const browser = await W.launch(pre.pw);
  t.after(async () => { await browser.close(); await gw.stop(); await studio.stop(); });

  const withDb = (fn) => { const d = gw.db(); try { return fn(d); } finally { d.close(); } };
  const row = (id) => withDb((d) => d.prepare('SELECT * FROM entities WHERE id = ?').get(id));
  const count = () => withDb((d) => d.prepare('SELECT COUNT(*) AS n FROM entities').get().n);
  const world = withDb((d) => d.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id);
  const add = (id, kind, name, body) => withDb((d) => d.prepare("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, created_at, updated_at) VALUES (?, ?, ?, ?, 'A smuggler.', ?, 'honey, smuggler', datetime('now'), datetime('now'))").run(id, world, kind, name, body));
  add(9901, 'location', 'The Harbour', 'Ropes and tar.');

  const fits = async (page, where) => {
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, where + ': the page scrolls sideways ' + JSON.stringify(o));
    assert.deepEqual(o.wide, [], where);
  };
  const targets = async (page, where) => {
    const small = await page.evaluate(() => Array.from(document.querySelectorAll('#wb-ent button, #wb-ent a.new-chat-btn, #wb-ent input:not([type=checkbox]), #wb-ent select, #wb-ent textarea, #wb-ent .wb-ent-check'))
      .filter((e) => e.offsetParent !== null && !e.closest('[hidden]'))
      .map((e) => ({ what: e.id || e.className + ' ' + e.textContent.trim().slice(0, 30), h: e.getBoundingClientRect().height }))
      .filter((x) => x.h < 43.5));
    assert.deepEqual(small, [], where + ': targets under 44px');
  };
  const card = (key) => '#wb-ent-review .wb-ent-change[data-key="' + key + '"]';

  let next = 9910;
  for (const look of W.LOOKS) {
    await t.test(look.name, async () => {
      const phone = look.width < 600;
      const id = next++;
      const name = 'Mara Voss ' + look.name;
      add(id, 'character', name, BODY);
      const entities = count();
      const page = await W.openLook(browser, gw, look);
      const pid = await W.makeProject(page, gw.base, 'Edit ' + look.name);
      await page.goto('/workbench?project=' + pid + '#entities');
      await page.click('#wb-ent-edit');
      await page.fill('#wb-ent-pick-search', name);
      await page.waitForSelector('#wb-ent-pick-found button[data-entity="' + id + '"]');
      await fits(page, 'picker');
      if (phone) await targets(page, 'picker');
      await W.shot(page, look.name + '-edit-1-pick');
      await page.click('#wb-ent-pick-found button[data-entity="' + id + '"]');

      await page.waitForSelector('#wb-ent-editing:not([hidden])');
      assert.ok((await page.textContent('#wb-ent-editing-text')).includes(name));
      assert.equal(await page.textContent('#wb-ent-write'), 'Rewrite the description');
      await page.fill('#wb-ent-idea-box', 'make her tired');
      await fits(page, 'idea');
      await W.shot(page, look.name + '-edit-2-idea');

      // the model sees no hidden text; its answer is only a suggestion
      studio.reset();
      studio.push({ reply: 'A tired woman sells honey.\n\n<<HIDDEN-1>>' });
      await page.click('#wb-ent-write');
      await page.waitForSelector('#wb-ent-form .wb-ent-offer blockquote');
      assert.ok(!JSON.stringify(studio.requests[0]).includes('informs for the city watch'));
      assert.equal(row(id).body, BODY);
      assert.equal(await page.inputValue('#wb-ent-name'), name);
      assert.equal(await page.isDisabled('#wb-ent-kind'), true);
      await page.click('#wb-ent-form .wb-ent-offer button:has-text("Use instead")');
      await page.waitForFunction(() => document.getElementById('wb-ent-body').value.startsWith('A tired woman'));
      await page.fill('#wb-ent-summary', 'A tired smuggler.');
      await page.waitForFunction(() => /: 2\./.test(document.getElementById('wb-ent-line').textContent));
      await fits(page, 'form');
      if (phone) await targets(page, 'form');
      await W.shot(page, look.name + '-edit-3-form');

      // the review names what the new text would drop and leaves that field unticked
      await page.click('#wb-ent-create');
      await page.waitForSelector(card('body'));
      assert.equal(await page.isChecked(card('body') + ' .wb-ent-tick'), false);
      assert.equal(await page.isChecked(card('summary') + ' .wb-ent-tick'), true);
      assert.match(await page.textContent(card('body')), /drop links.*drop headings/s);
      assert.ok((await page.textContent(card('body') + ' .wb-ent-now')).includes('wax-stained'));
      await fits(page, 'review');
      if (phone) await targets(page, 'review');
      await W.shotOf(page, '#wb-ent-review', look.name + '-edit-4-review');
      // adding instead drops nothing
      await page.selectOption(card('body') + ' .wb-ent-mode', 'after');
      await page.waitForFunction((s) => document.querySelector(s + ' .wb-ent-tick').checked, card('body'));
      await page.click('#wb-ent-apply');
      await page.waitForSelector('#wb-ent-savedbox:not([hidden])');
      let now = row(id);
      assert.equal(now.summary, 'A tired smuggler.');
      assert.ok(now.body.startsWith(BODY) && now.body.includes('A tired woman sells honey.'), now.body);
      assert.equal(count(), entities, 'saving makes no entity');
      await fits(page, 'saved');
      if (phone) await targets(page, 'saved');
      await page.locator('#wb-ent-savedbox').scrollIntoViewIfNeeded();
      await W.shot(page, look.name + '-edit-5-saved');

      await page.click('#wb-ent-unsave');
      await page.waitForSelector('#wb-ent-savedbox', { state: 'hidden' });
      assert.equal(row(id).body, BODY);
      assert.equal(row(id).summary, 'A smuggler.');

      // the same screen in Russian
      await page.context().addCookies([{ name: 'nd_lang', value: 'ru', url: gw.base }]);
      await page.reload();
      await page.waitForSelector('#wb-ent-editing:not([hidden])');
      await page.waitForFunction(() => document.getElementById('wb-ent-editing-text').textContent.startsWith('Изменение'));
      await page.click('[data-ent-step="form"]');
      await page.click('#wb-ent-create');
      await page.waitForSelector(card('body'));
      await page.waitForFunction((s) => /Пропадут ссылки/.test(document.querySelector(s).textContent), card('body'));
      await page.waitForFunction(() => /^Сохранить в/.test(document.getElementById('wb-ent-apply').textContent));
      await fits(page, 'review in Russian');
      if (phone) await targets(page, 'review in Russian');
      await W.shotOf(page, '#wb-ent-review', look.name + '-edit-5b-review-ru');
      await page.click('#wb-ent-review button:has-text("Вернуться к форме")');
      await page.context().addCookies([{ name: 'nd_lang', value: 'en', url: gw.base }]);

      // changed elsewhere: said under the field, never overwritten unasked
      withDb((d) => d.prepare("UPDATE entities SET summary = 'Changed outside.' WHERE id = ?").run(id));
      await page.reload();
      await page.waitForSelector('#wb-ent-editing:not([hidden])');
      await page.click('[data-ent-step="form"]');
      await page.waitForSelector('#wb-ent-form .wb-ent-elsewhere');
      await fits(page, 'elsewhere');
      if (phone) await targets(page, 'elsewhere');
      await W.shotOf(page, '.wb-ent-field[data-field="summary"]', look.name + '-edit-6-elsewhere');
      await page.click('#wb-ent-form .wb-ent-elsewhere button:has-text("Take theirs")');
      await page.waitForFunction(() => document.getElementById('wb-ent-summary').value === 'Changed outside.');

      // the list says it is an edit, and that deleting the draft leaves the entity
      await page.click('#wb-ent-back');
      await page.waitForSelector('#wb-ent-list .wb-ent-row');
      const list = await page.textContent('#wb-ent-list');
      assert.ok(list.includes('Editing') && list.includes('The entity itself is not touched'), list);
      await W.shot(page, look.name + '-edit-7-list');
      page.on('dialog', (d) => d.accept());
      await page.click('#wb-ent-list .wb-ent-del');
      await page.waitForFunction(() => !document.querySelector('#wb-ent-list .wb-ent-del'));
      assert.ok(row(id), 'the entity stays');
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
});
