// The world style guide on the Workbench: it is reachable in all eight layouts, a scan shows its new version beside the current one, the GM takes it,
// edits it and deletes it, and an answer says that it was applied.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const DESK = { name: 'desktop', width: 1440, height: 900, scheme: 'dark' };
const PHONE = { name: 'phone', width: 390, height: 844, scheme: 'light' };
const WRITING = 'Tone: grim\nNaming: compound names';
const IMAGE = 'Palette: teal and rust\nLight: fog';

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

function script() {
  studio.reset();
  studio.setFallback('Fine.');
  studio.push({ match: 'describe its STYLE', reply: 'Tone: grim\nPalette: teal', repeat: true });
  studio.push({ match: 'You write the WRITING STYLE GUIDE', reply: WRITING, repeat: true });
  studio.push({ match: 'You write the PICTURE STYLE GUIDE', reply: IMAGE, repeat: true });
}

// behind the layout's buttons or folds, as a person would find it
async function reach(page, selector) {
  const el = page.locator(selector).first();
  if (await el.isVisible()) return;
  for (const button of ['#wb-menu-btn', '#wb-set-btn']) {
    if (!(await page.locator(button).isVisible())) continue;
    await page.click(button);
    if (await el.isVisible()) return;
    await page.keyboard.press('Escape');
  }
  if (await page.locator('#wb-answer-toggle').isVisible()) await page.click('#wb-answer-toggle');
  assert.ok(await el.isVisible(), 'cannot reach ' + selector);
}

async function open(look, layout, name) {
  script();
  const page = await W.openLook(browser, gw, look);
  const mode = look.width <= 760 ? 'phone' : 'desktop';
  await page.addInitScript(([key, v]) => { localStorage.setItem(key, v); }, ['nd-wb-layout-' + mode, layout]);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.waitForFunction((v) => document.documentElement.getAttribute('data-wb-layout') === v, layout);
  return { page, pid };
}

async function fits(page, what) {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': wider than the screen');
}

const LAYOUTS = [[DESK, ['classic', 'focus', 'studio', 'compact']], [PHONE, ['classic', 'menu', 'bottom', 'reader']]];
for (const [look, layouts] of LAYOUTS) {
  for (const layout of layouts) {
    test(`${look.name} ${layout}: scan, take the new version, edit, delete`, { skip: pre.skip }, async () => {
      const { page } = await open(look, layout, 'style ' + look.name + ' ' + layout);
      await reach(page, '#wb-sg > summary');
      await page.click('#wb-sg > summary');
      await page.locator('#wb-sg-scan').click();
      // the new version waits beside the (empty) current one
      await page.waitForFunction((v) => document.getElementById('wb-sg-writing-new').value === v, WRITING);
      assert.equal(await page.inputValue('#wb-sg-writing'), '');
      await fits(page, 'new version');
      await page.click('#wb-sg-accept');
      await page.waitForFunction((v) => document.getElementById('wb-sg-writing').value === v, WRITING);
      assert.equal(await page.isChecked('#wb-sg-writing-on'), true);
      assert.equal(await page.isVisible('#wb-sg-writing-new'), false);

      // a hand edit is kept through a re-scan, and asked about before it is replaced
      await page.fill('#wb-sg-writing', 'Tone: mine');
      await page.click('#wb-sg-save');
      await page.waitForFunction(() => document.getElementById('wb-sg-made').textContent.includes('edited by hand'));
      await page.click('#wb-sg-scan');
      await page.waitForSelector('#wb-sg-accept', { state: 'visible' }).catch(async (e) => {
        throw new Error(e.message + ' | progress: ' + await page.textContent('#wb-sg-progress') + ' | msg: ' + await page.textContent('#wb-sg-msg'));
      });
      assert.equal(await page.inputValue('#wb-sg-writing'), 'Tone: mine');
      page.once('dialog', (d) => d.dismiss());
      await page.click('#wb-sg-accept');
      assert.equal(await page.inputValue('#wb-sg-writing'), 'Tone: mine');
      await page.click('#wb-sg-discard');
      await page.waitForSelector('#wb-sg-accept', { state: 'hidden' });
      await fits(page, 'the guide');

      // an answer says it was applied
      await page.fill('#wb-chat-input', 'Who rules the north gate?');
      await page.press('#wb-chat-input', 'Enter');
      const note = page.locator('.wb-msg-style').last();
      await note.waitFor({ state: 'attached' });
      assert.match(await note.textContent(), /World style guide applied: writing/);

      await reach(page, '#wb-sg-delete');
      page.once('dialog', (d) => d.accept());
      await page.click('#wb-sg-delete');
      await page.waitForSelector('#wb-sg-current', { state: 'hidden' });
      await page.context().close();
    });
  }
}
