// Image-prompt guides on the Workbench: the "Image model" list and the "Image prompt" switch are reachable in all eight layouts and are kept,
// the answer says which guide wrote it, and the GM reads, changes, adds and resets guides.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const DESK = { name: 'desktop', width: 1440, height: 900, scheme: 'dark' };
const PHONE = { name: 'phone', width: 390, height: 844, scheme: 'light' };
const ANSWER = 'Here.\n\n```text\nA stone gate at dusk, lantern light.\n```';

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
  studio.reset();
  studio.setFallback(ANSWER);
  const page = await W.openLook(browser, gw, look);
  const mode = look.width <= 760 ? 'phone' : 'desktop';
  await page.addInitScript(([key, v]) => { localStorage.setItem(key, v); }, ['nd-wb-layout-' + mode, layout]);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.waitForFunction((v) => document.documentElement.getAttribute('data-wb-layout') === v, layout);
  return { page, pid };
}

// the guides load when the answer settings are first on the screen
async function reachGuides(page, selector) {
  await reach(page, selector);
  await page.waitForSelector('#wb-image-model option[value="krea-2"]', { state: 'attached' });
}

async function fits(page, what) {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': wider than the screen');
}

const LAYOUTS = [[DESK, ['classic', 'focus', 'studio', 'compact']], [PHONE, ['classic', 'menu', 'bottom', 'reader']]];
for (const [look, layouts] of LAYOUTS) {
  for (const layout of layouts) {
    test('the model list and the switch work and the answer names the guide, ' + look.name + ' ' + layout, { skip: pre.skip }, async () => {
      const { page, pid } = await open(look, layout, 'Guides ' + look.name + ' ' + layout);
      await reachGuides(page, '#wb-image-model');
      await page.selectOption('#wb-image-model', 'chroma');
      await reach(page, '#wb-image-mode');
      await page.click('#wb-image-mode');
      assert.equal(await page.getAttribute('#wb-image-mode', 'aria-pressed'), 'true');
      await fits(page, 'settings open');
      await page.keyboard.press('Escape');
      await page.fill('#wb-chat-input', 'the old gate at dusk');
      await page.click('#wb-chat-send');
      await page.waitForSelector('.wb-msg-guide', { timeout: 20000 });
      assert.match(await page.textContent('.wb-msg-guide'), /Image guide: Chroma · picked in the list/);
      assert.ok(JSON.stringify(studio.requests[studio.requests.length - 1]).includes('IMAGE PROMPT for Chroma'));
      await page.waitForSelector('.wb-code-copy');
      await fits(page, 'answer');
      await W.shot(page, 'image-guide-' + look.name + '-' + layout);
      // kept after a reload, for this project
      await page.waitForFunction(async (p) => { const r = await fetch('/api/ai/projects/' + p + '/wb-settings'); const c = (await r.json()).settings.composer || {}; return c.image_mode === true && c.image_model === 'chroma'; }, pid);
      await page.reload();
      // what a message would be sent with, before the settings are opened; then the list, once they are
      await page.waitForFunction(() => window.wbImage && window.wbImage.choice() === 'chroma' && document.getElementById('wb-image-mode').getAttribute('aria-pressed') === 'true');
      await reachGuides(page, '#wb-image-model');
      await page.waitForFunction(() => document.getElementById('wb-image-model').value === 'chroma');
      await page.waitForSelector('.wb-msg-guide', { state: 'attached' });
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
}

for (const look of [DESK, PHONE]) {
  test('a GM reads, changes, resets, adds and deletes a guide, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await open(look, 'classic', 'Editor ' + look.name);
    page.on('dialog', (d) => d.accept());
    await reachGuides(page, '#wb-ig > summary');
    await page.click('#wb-ig > summary');
    await page.selectOption('#wb-ig-pick', 'krea-2');
    const builtin = await page.inputValue('#wb-ig-short');
    assert.match(await page.textContent('#wb-ig-sources'), /github\.com\/krea-ai/);
    assert.equal(await page.locator('#wb-ig-reset').isVisible(), false);
    await page.fill('#wb-ig-short', 'My own rules.');
    await page.click('#wb-ig-save');
    await page.waitForFunction(() => document.getElementById('wb-ig-msg').textContent === 'Guide saved.');
    assert.equal(await page.textContent('#wb-ig-state'), 'Changed by you.');
    await fits(page, 'editor');
    await W.shot(page, 'image-guide-editor-' + look.name);
    await page.click('#wb-ig-reset');
    await page.waitForFunction(() => document.getElementById('wb-ig-msg').textContent === 'Guide reset.');
    assert.equal(await page.inputValue('#wb-ig-short'), builtin);

    await page.click('#wb-ig-new');
    await page.fill('#wb-ig-name', 'Dreamweaver ' + look.name);
    await page.fill('#wb-ig-short', 'Short sentences.');
    await page.click('#wb-ig-save');
    await page.waitForFunction(() => document.getElementById('wb-ig-state').textContent === 'Added by you.');
    const id = await page.inputValue('#wb-ig-pick');
    assert.equal(await page.locator('#wb-image-model option[value="' + id + '"]').count(), 1);
    await page.click('#wb-ig-reset');
    await page.waitForFunction(() => document.getElementById('wb-ig-msg').textContent === 'Guide deleted.');
    assert.equal(await page.locator('#wb-image-model option[value="' + id + '"]').count(), 0);
    assert.deepEqual(page.__problems, []);
    await page.context().close();
  });
}
