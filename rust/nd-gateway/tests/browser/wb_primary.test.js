// Tagging entries as primary sources in the Workbench chat: by typing @ and by the button, in all eight layouts; the chips stay with the chat and the answer
// names what was read.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const DESK = { name: 'desktop', width: 1440, height: 900, scheme: 'dark' };
const PHONE = { name: 'phone', width: 390, height: 844, scheme: 'light' };

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  const d = gw.db();
  try {
    const add = d.prepare("INSERT INTO entities (id, world_id, kind, name, aliases, summary, body, visible_to_players, created_at, updated_at) VALUES (?, 1, 'character', ?, ?, ?, ?, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')");
    add.run(901, 'Zorblat Quill', 'Ferryman', 'A ferryman', 'Zorblat wears a red coat.');
    add.run(902, 'Марфа', '', 'Травница', 'Марфа держит лавку у ворот.');
  } finally { d.close(); }
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function open(look, layout, name) {
  studio.reset();
  studio.setFallback('He wears red [S1].');
  const page = await W.openLook(browser, gw, look);
  const mode = look.width <= 760 ? 'phone' : 'desktop';
  await page.addInitScript(([key, v]) => { localStorage.setItem(key, v); }, ['nd-wb-layout-' + mode, layout]);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.waitForFunction((v) => document.documentElement.getAttribute('data-wb-layout') === v && window.wbTags && window.wbTags.ids() !== undefined, layout);
  return { page, pid };
}

const LAYOUTS = [[DESK, ['classic', 'focus', 'studio', 'compact']], [PHONE, ['classic', 'menu', 'bottom', 'reader']]];
for (const [look, layouts] of LAYOUTS) {
  for (const layout of layouts) {
    test('tag by @ and by the button, send, reload and remove, ' + look.name + ' ' + layout, { skip: pre.skip }, async () => {
      const { page } = await open(look, layout, 'Tags ' + look.name + ' ' + layout);
      await page.click('#wb-chat-input');
      await page.keyboard.type('what does @ferry');
      await page.waitForSelector('#wb-tag-list [data-i]');
      await page.keyboard.press('Enter');
      assert.equal(await page.inputValue('#wb-chat-input'), 'what does ');
      assert.match(await page.textContent('#wb-tags'), /Zorblat Quill/);
      assert.equal(studio.requests.length, 0, 'Enter picked the entry and sent nothing');
      // the button (in the reader layout it shows while the box is in use)
      await page.click('#wb-tag-btn');
      await page.fill('#wb-tag-search', 'марф');
      await page.click('#wb-tag-list [data-i="0"]');
      assert.equal(await page.locator('.wb-tag').count(), 2);
      const o = await W.overflow(page);
      assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
      assert.deepEqual(o.wide, []);
      await page.keyboard.type('he wear?');
      await page.click('#wb-chat-send');
      await page.waitForSelector('.wb-msg-primary', { timeout: 20000 });
      assert.match(await page.textContent('.wb-msg-primary'), /Read: Zorblat Quill \(tagged\), Марфа \(tagged\)/);
      assert.ok(JSON.stringify(studio.requests.at(-1)).includes('PRIMARY SOURCES: [S1], [S2]'));
      await page.waitForSelector('#wb-chat-send:not([disabled])');
      await W.shot(page, 'primary-' + look.name + '-' + layout);
      // removed one stays removed, the other stays with the chat
      await page.locator('.wb-tag-x').nth(1).click();
      await page.waitForFunction(() => document.querySelectorAll('.wb-tag').length === 1);
      await page.waitForTimeout(400);
      await page.reload();
      await page.waitForFunction(() => document.querySelectorAll('.wb-tag').length === 1);
      assert.match(await page.textContent('#wb-tags'), /Zorblat Quill/);
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
}

test('a new chat starts untagged, and a name with no entry is just text', { skip: pre.skip }, async () => {
  const { page } = await open(DESK, 'classic', 'Tags new chat');
  await page.click('#wb-tag-btn');
  await page.click('#wb-tag-list [data-i="0"]');
  await page.fill('#wb-chat-input', 'hello');
  await page.click('#wb-chat-send');
  await page.waitForSelector('.wb-msg-primary', { timeout: 20000 });
  await page.waitForSelector('#wb-chat-send:not([disabled])');
  await page.click('#wb-chat-new');
  await page.waitForFunction(() => document.querySelectorAll('.wb-tag').length === 0);
  await page.click('#wb-chat-input');
  await page.keyboard.type('@nobodyatall');
  await page.waitForTimeout(600);
  assert.equal(await page.locator('#wb-tag-pop').isVisible(), false);
  await page.keyboard.press('Enter');
  await page.waitForSelector('.wb-msg', { timeout: 20000 });
  assert.match(await page.textContent('#wb-chat-log'), /@nobodyatall/);
  assert.deepEqual(page.__problems, []);
});
