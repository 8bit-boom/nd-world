// The Workbench's interface layouts in a real browser: every layout at a computer and at a phone width - switching without a reload,
// the choice remembered, every setting reachable, the drawers by mouse and keyboard, no sideways scroll, no console errors.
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
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

async function open(look, name, opts) {
  studio.reset();
  studio.setFallback('The gate holds. See [R1] for the wall.');
  const page = await W.openLook(browser, gw, look, opts);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.waitForSelector('#wb-think-seg [data-think="low"]', { state: 'attached' });
  return { page, pid };
}

const modeOf = (look) => (look.width <= 760 ? 'phone' : 'desktop');
// a drawer or sheet has finished sliding in
const settled = (page) => page.waitForFunction(() => document.getAnimations().filter((a) => a.effect && a.effect.target && a.effect.target.classList.contains('wb-drawer')).every((a) => a.playState === 'finished'));

// choose through the picker, wherever the current layout keeps it
async function choose(page, mode, value) {
  const select = page.locator('#wb-look-' + mode);
  if (!(await select.isVisible())) {
    if (await page.locator('#wb-look-btn').isVisible()) await page.click('#wb-look-btn');
    else for (const id of ['#wb-set-btn', '#wb-menu-btn']) {
      if (!(await page.locator(id).isVisible())) continue;
      await page.click(id);
      if (await select.isVisible()) break;
      await page.keyboard.press('Escape');
    }
  }
  await select.selectOption(value);
  // the choice for the other kind of screen is only kept, this one does not change
  if (mode === modeOf(page.viewportSize())) await page.waitForFunction((v) => document.documentElement.getAttribute('data-wb-layout') === v, value);
  await page.keyboard.press('Escape');
}

// make `selector` visible the way a person would: it is on the screen, or behind one of the layout's buttons
async function reach(page, selector) {
  const el = page.locator(selector).first();
  if (await el.isVisible()) return null;
  if (await page.locator('#wb-more-panels').isVisible()) {
    await page.click('#wb-more-panels');
    if (await el.isVisible()) return '#wb-secondary-panels';
    await page.keyboard.press('Escape');
  }
  for (const [button, drawer] of [['#wb-menu-btn', '#wb-nav'], ['#wb-set-btn', '#wb-set']]) {
    if (!(await page.locator(button).isVisible())) continue;
    await page.click(button);
    if (await el.isVisible()) return drawer;
    // only the More button that is in this drawer: one elsewhere is under the drawer's backdrop
    if (await page.locator(drawer + ' #wb-more-panels').isVisible()) {
      await page.click('#wb-more-panels');
      if (await el.isVisible()) return drawer + ' #wb-secondary-panels';
    }
    await page.keyboard.press('Escape');
  }
  for (const fold of ['#wb-answer-toggle', '#wb-chat-toggle', '#wb-look-btn']) {
    if (!(await page.locator(fold).isVisible())) continue;
    await page.click(fold);
    if (await el.isVisible()) return fold;
  }
  assert.fail('cannot reach ' + selector);
}

const SETTINGS = ['#wb-think-seg [data-think="low"]', '#wb-deep', '#wb-light', '#wb-add-files', '#wb-paste-ready', '#wb-create', '#wb-ask-first', '#wb-variants-pick',
  '#wb-opts > summary', '#wb-sampling > summary', '#wb-chat-list', '#wb-chat-new', '#wb-chat-compact', '#wb-chat-delete', '#wb-project-list .wb-proj', '#wb-chat-link',
  '[data-wb-panel="entities"]', '[data-wb-panel="changes"]', '[data-wb-panel="project"]'];
const TABS = ['chat', 'entities', 'sources', 'agent', 'plan', 'changes', 'media', 'audit', 'reports', 'project'];

async function fits(page, what) {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

// one of each control, however often the layout is changed
async function single(page) {
  assert.deepEqual(await page.evaluate(() => {
    const ids = [...document.querySelectorAll('[id]')].map((e) => e.id);
    return ids.filter((id, i) => ids.indexOf(id) !== i);
  }), []);
}

for (const [look, names] of [[DESK, ['classic', 'focus', 'studio', 'compact']], [PHONE, ['classic', 'menu', 'bottom', 'reader']]]) {
  for (const name of names) {
    const mode = modeOf(look);
    test(mode + ' ' + name + ': settings reachable, every panel opens, chat works, nothing overflows', { skip: pre.skip, timeout: 120000 }, async () => {
      const { page } = await open(look, 'Layout ' + mode + ' ' + name);
      if (name !== 'classic') await choose(page, mode, name);
      await fits(page, name);
      // the composer is on the screen without scrolling in the app-like layouts
      await page.evaluate(() => window.scrollTo(0, 0));
      if (name !== 'classic') {
        const box = await page.locator('#wb-chat-input').boundingBox();
        assert.ok(box.y > 0 && box.y + box.height <= look.height, name + ': the composer is off the screen ' + JSON.stringify(box));
      }
      // chat, with a setting chosen in this layout taking effect
      const where = await reach(page, '#wb-think-seg [data-think="low"]');
      await page.click('#wb-think-seg [data-think="low"]');
      if (where === '#wb-nav' || where === '#wb-set') await page.keyboard.press('Escape');
      await page.fill('#wb-chat-input', 'How does the gate hold?');
      await page.click('#wb-chat-send');
      await page.waitForSelector('.wb-msg-actions button', { timeout: 20000 });
      assert.equal(await page.locator('#wb-think-seg [data-think="low"]').getAttribute('aria-pressed'), 'true');
      await fits(page, name + ' with an answer');
      for (const s of SETTINGS) {
        const d = await reach(page, s);
        if (mode === 'phone') {
          const h = (await page.locator(s).first().boundingBox()).height;
          // a tick box is pressed by its label; everything that is a button or a list is a thumb wide
          if (!/wb-deep|wb-add-files|summary|wb-chat-link/.test(s)) assert.ok(h >= 39.5, name + ': ' + s + ' is ' + h + ' px high');
        }
        if (d === '#wb-nav' || d === '#wb-set') await page.keyboard.press('Escape');
        else if (d === '#wb-secondary-panels') await page.click('#wb-more-panels');
        else if (d && d.endsWith('#wb-secondary-panels')) await page.keyboard.press('Escape');
        else if (d) await page.click(d);
      }
      for (const tab of TABS) {
        await reach(page, '[data-wb-panel="' + tab + '"]');
        await page.click('[data-wb-panel="' + tab + '"]');
        await page.waitForFunction((t) => [...document.querySelectorAll('[data-wb-section="' + t + '"]')].some((e) => e.offsetParent), tab);
        assert.equal(await page.locator('#wb-nav').isVisible(), false, 'choosing a panel closes the menu');
        assert.equal(await page.evaluate(() => {
          const active = document.activeElement;
          return !!active && (!active.closest('[hidden]') || active === document.body);
        }), true, 'choosing a More panel leaves focus on a visible control');
        await fits(page, name + ' panel ' + tab);
      }
      // the Entities tab makes an entity, and its Create bar is not covered by anything of the layout
      await reach(page, '[data-wb-panel="entities"]');
      await page.click('[data-wb-panel="entities"]');
      await page.click('#wb-ent-new');
      await page.click('#wb-ent-by-hand');
      await page.selectOption('#wb-ent-kind', 'character');
      await page.fill('#wb-ent-name', 'Gate of ' + mode + ' ' + name);
      await page.click('#wb-ent-create');
      await page.waitForSelector('#wb-ent-done:not([hidden])');
      await fits(page, name + ' entity made');
      await single(page);
      assert.deepEqual(page.__problems, [], name + ': console errors');
      await page.context().close();
    });
  }
}

test('switching needs no reload, is remembered, and computer and phone are chosen apart', { skip: pre.skip }, async () => {
  const { page } = await open(DESK, 'Layout memory');
  assert.equal(await page.getAttribute('html', 'data-wb-layout'), 'classic', 'the default');
  await page.evaluate(() => { window.__same = true; });
  await page.fill('#wb-chat-input', 'half typed');
  for (const name of ['focus', 'studio', 'compact', 'classic', 'studio']) await choose(page, 'desktop', name);
  assert.equal(await page.evaluate(() => window.__same), true, 'no reload');
  assert.equal(await page.inputValue('#wb-chat-input'), 'half typed', 'what was typed stays');
  await choose(page, 'phone', 'menu');
  assert.equal(await page.getAttribute('html', 'data-wb-layout'), 'studio', 'the phone choice does not change the computer screen');
  await page.reload();
  await page.waitForSelector('#wb-chat-input');
  assert.equal(await page.getAttribute('html', 'data-wb-layout'), 'studio');
  // the same browser made narrow takes the phone choice, and wide again the computer one
  await page.setViewportSize({ width: 390, height: 844 });
  await page.waitForFunction(() => document.documentElement.getAttribute('data-wb-layout') === 'menu');
  await fits(page, 'narrowed');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.waitForFunction(() => document.documentElement.getAttribute('data-wb-layout') === 'studio');
  assert.ok(await page.locator('#wb-slot-inspector #wb-think-seg').isVisible(), 'Studio: the settings are in the third column');
  assert.ok(await page.locator('#wb-slot-side #project-workbench-tabs').isVisible(), 'Studio: the panels are in the first');
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

test('phone Menu: the screen is the conversation and composer; the hamburger opens and closes by tap, Escape and backdrop', { skip: pre.skip }, async () => {
  const { page } = await open(PHONE, 'Layout hamburger');
  await choose(page, 'phone', 'menu');
  assert.equal(await page.locator('#wb-modes').isVisible(), false, 'nothing switched on: nothing said');
  for (const s of ['#wb-think-seg', '#wb-create', '#project-workbench-tabs', '#wb-chat-list', '#wb-project-list', '#wb-look-phone', '#wb-look-btn']) assert.equal(await page.locator(s).isVisible(), false, s + ' is hidden');
  const button = page.locator('#wb-menu-btn');
  assert.match(await button.innerText(), /☰\s*Menu/);
  assert.equal(await button.getAttribute('aria-expanded'), 'false');
  assert.ok((await button.boundingBox()).height >= 44);
  assert.equal(await page.getAttribute('#nav-toggle', 'aria-label'), 'Toggle navigation', 'the site menu is another button');
  await button.tap();
  assert.equal(await button.getAttribute('aria-expanded'), 'true');
  assert.ok(await page.locator('#wb-nav #wb-think-seg').isVisible());
  assert.ok(await page.locator('#wb-nav #wb-look-phone').isVisible(), 'the picker is in the menu');
  assert.equal(await page.evaluate(() => document.activeElement.closest('#wb-nav') !== null), true, 'the keyboard is in the menu');
  // Tab stays inside
  for (let i = 0; i < 60; i++) await page.keyboard.press('Tab');
  assert.equal(await page.evaluate(() => document.activeElement.closest('#wb-nav') !== null), true, 'the keyboard stays in the menu');
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#wb-nav').isVisible(), false);
  assert.equal(await button.getAttribute('aria-expanded'), 'false');
  assert.equal(await page.evaluate(() => document.activeElement.id), 'wb-menu-btn', 'focus returns to the button');
  await page.keyboard.press('Enter');
  assert.ok(await page.locator('#wb-nav').isVisible(), 'the keyboard opens it too');
  await page.mouse.click(385, 500);
  assert.equal(await page.locator('#wb-nav').isVisible(), false, 'a tap outside closes it');
  // what is switched on inside stays said on the screen, and leads back to it
  await button.tap();
  await page.click('#wb-ask-first');
  assert.ok(await page.locator('#wb-nav').isVisible(), 'a setting keeps the menu open');
  await page.click('#wb-nav [data-wb-close]');
  assert.match(await page.locator('#wb-modes').innerText(), /Ask me first/);
  await page.click('#wb-modes');
  assert.ok(await page.locator('#wb-nav #wb-ask-first').isVisible());
  // another dialog opened from the menu takes over
  await page.click('#wb-projects .new-chat-btn');
  assert.equal(await page.locator('#wb-nav').isVisible(), false);
  assert.ok(await page.locator('.wb-dialog').isVisible());
  await page.keyboard.press('Escape');
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

test('phone Bottom bar: the panels sit at the bottom, settings come up as a sheet, the bar stands aside for the keyboard', { skip: pre.skip }, async () => {
  const { page } = await open(PHONE, 'Layout bottom');
  await choose(page, 'phone', 'bottom');
  const bar = await page.locator('#wb-slot-botbar').boundingBox();
  assert.ok(Math.abs(bar.y + bar.height - 844) <= 1, 'at the bottom edge ' + JSON.stringify(bar));
  assert.ok(await page.locator('#wb-slot-botbar #project-workbench-tabs').isVisible());
  const send = await page.locator('#wb-chat-send').boundingBox();
  assert.ok(send.y + send.height <= bar.y + 1, 'the composer is above the bar');
  await page.click('#wb-set-btn');
  await settled(page);
  const sheet = await page.locator('#wb-set').boundingBox();
  assert.ok(sheet.y > 100 && Math.abs(sheet.y + sheet.height - 844) <= 1, 'a sheet from below ' + JSON.stringify(sheet));
  await page.keyboard.press('Escape');
  assert.equal(await page.evaluate(() => document.activeElement.id), 'wb-set-btn');
  await page.click('#wb-slot-botbar [data-wb-panel="changes"]');
  assert.ok(await page.locator('#project-change-editor').isVisible());
  // the floating buttons never lie on the bar, on any panel
  const covered = await page.evaluate(() => {
    const bar = document.getElementById('wb-slot-botbar').getBoundingClientRect();
    return ['nd-stage-fab', 'nd-logger-toggle'].filter((id) => { const e = document.getElementById(id); return e && e.getBoundingClientRect().bottom > bar.top + 1; });
  });
  assert.deepEqual(covered, []);
  await page.click('#wb-slot-botbar [data-wb-panel="chat"]');
  // the keyboard: the visual viewport shrinks, the layout one does not
  await page.evaluate(() => {
    Object.defineProperty(window.visualViewport, 'height', { configurable: true, get: () => 480 });
    window.visualViewport.dispatchEvent(new Event('resize'));
  });
  assert.equal(await page.locator('#wb-slot-botbar').isVisible(), false);
  const input = await page.locator('#wb-chat-input').boundingBox();
  const btn = await page.locator('#wb-chat-send').boundingBox();
  assert.ok(input.y > 0 && btn.y + btn.height <= 480, 'the composer is above the keyboard ' + JSON.stringify([input, btn]));
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

test('phone Reader: large text, and the composer opens up when written in', { skip: pre.skip }, async () => {
  const { page } = await open(PHONE, 'Layout reader');
  const size = () => page.evaluate(() => parseFloat(getComputedStyle(document.getElementById('wb-chat-log')).fontSize));
  const before = await size();
  await choose(page, 'phone', 'reader');
  assert.ok((await size()) > before * 1.1, 'the text is larger');
  assert.equal(await page.locator('#wb-chat-attach').isVisible(), false);
  const small = (await page.locator('#wb-chat-input').boundingBox()).height;
  await page.click('#wb-chat-input');
  assert.ok((await page.locator('#wb-chat-input').boundingBox()).height > small + 40, 'the composer expands');
  assert.ok(await page.locator('#wb-chat-attach').isVisible() && await page.locator('#wb-chat-mic').isVisible());
  await page.locator('#wb-chat-log').click({ position: { x: 5, y: 5 } });
  assert.equal(await page.locator('#wb-chat-attach').isVisible(), false);
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

test('desktop Focus: two drawers, a way back to the chat from another panel, and the Layout button always there', { skip: pre.skip }, async () => {
  const { page } = await open(DESK, 'Layout focus');
  await choose(page, 'desktop', 'focus');
  assert.equal(await page.locator('#wb-think-seg').isVisible(), false);
  await page.click('#wb-set-btn');
  await settled(page);
  assert.ok((await page.locator('#wb-set').boundingBox()).x > 700, 'settings from the right');
  await page.keyboard.press('Escape');
  await page.click('#wb-menu-btn');
  await settled(page);
  assert.equal((await page.locator('#wb-nav').boundingBox()).x, 0, 'panels from the left');
  await page.click('#wb-nav #wb-more-panels');
  await page.click('#wb-nav [data-wb-panel="audit"]');
  assert.equal(await page.locator('#wb-panel-name').innerText(), 'Audit');
  await page.click('#wb-back-chat');
  assert.ok(await page.locator('#wb-chat-input').isVisible());
  // the picker: keyboard open, Escape closes and gives the focus back
  await page.focus('#wb-look-btn');
  await page.keyboard.press('Enter');
  assert.equal(await page.getAttribute('#wb-look-btn', 'aria-expanded'), 'true');
  assert.equal(await page.evaluate(() => document.activeElement.id), 'wb-look-desktop');
  await page.keyboard.press('Escape');
  assert.equal(await page.getAttribute('#wb-look-btn', 'aria-expanded'), 'false');
  assert.equal(await page.evaluate(() => document.activeElement.id), 'wb-look-btn');
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

test('Classic and Compact fold the settings and remember it', { skip: pre.skip }, async () => {
  const { page } = await open(DESK, 'Layout folds', { freshLayout: true });
  // a computer's first visit: the answer settings are folded, with the button that opens them in sight, and what is opened stays open
  assert.equal(await page.locator('#wb-think-seg').isVisible(), false, 'Classic on a computer starts folded');
  assert.equal(await page.getAttribute('#wb-answer-toggle', 'aria-expanded'), 'false');
  await page.click('#wb-answer-toggle');
  assert.ok(await page.locator('#wb-think-seg').isVisible(), 'and the button opens them');
  await page.reload();
  await page.waitForSelector('#wb-chat-input');
  assert.ok(await page.locator('#wb-think-seg').isVisible(), 'opened stays open');
  await page.click('#wb-answer-toggle');
  assert.equal(await page.locator('#wb-think-seg').isVisible(), false);
  assert.match(await page.locator('#wb-modes').innerText(), /Effort: Off/);
  await page.reload();
  await page.waitForSelector('#wb-chat-input');
  assert.equal(await page.getAttribute('#wb-answer-toggle', 'aria-expanded'), 'false');
  await page.click('#wb-modes');
  assert.ok(await page.locator('#wb-think-seg').isVisible());
  await choose(page, 'desktop', 'compact');
  assert.equal(await page.locator('#wb-think-seg').isVisible(), false, 'Compact starts folded');
  assert.equal(await page.locator('#wb-chat-list').isVisible(), false);
  await page.click('#wb-chat-toggle');
  assert.ok(await page.locator('#wb-chat-list').isVisible());
  await page.context().close();
});

test('a themed world in light and dark: every layout stays on the screen', { skip: pre.skip, timeout: 120000 }, async () => {
  const d = gw.db();
  d.prepare('UPDATE worlds SET theme_json = ? WHERE id = 1').run(JSON.stringify({ v: 2, name: 'Tide', bg: '#04161a', bg2: '#0a242a', text: '#d6ecec', accent: '#5ee0c0' }));
  d.close();
  try {
    for (const [look, names] of [[Object.assign({}, DESK, { scheme: 'light' }), ['focus', 'studio', 'compact']], [Object.assign({}, PHONE, { scheme: 'dark' }), ['menu', 'bottom', 'reader']]]) {
      const { page } = await open(look, 'Layout themed ' + look.name);
      for (const name of names) {
        await choose(page, modeOf(look), name);
        await fits(page, 'themed ' + name);
        await W.shot(page, 'layouts-themed-' + look.name + '-' + name);
      }
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    }
  } finally {
    const e = gw.db();
    e.prepare('UPDATE worlds SET theme_json = NULL WHERE id = 1').run();
    e.close();
  }
});

test('phone: the floating buttons do not follow the screen over the content', { skip: pre.skip }, async () => {
  const { page } = await open(W.LOOKS.find((l) => modeOf(l) === 'phone'), 'fabs');
  const tops = () => page.evaluate(() => ['nd-stage-fab', 'nd-logger-toggle'].map((id) => Math.round(document.getElementById(id).getBoundingClientRect().top + scrollY)));
  // on a page that scrolls they stand at its end
  const before = await tops();
  await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
  assert.deepEqual(await tops(), before, 'they scroll with the page');
  const gap = await page.evaluate(() => document.documentElement.scrollHeight - document.getElementById('nd-logger-toggle').getBoundingClientRect().bottom - scrollY);
  assert.ok(gap >= 0 && gap <= 30, 'at the end of the page ' + gap);
  // where the conversation fills the window they are on the top line, clear of it
  for (const name of ['menu', 'bottom', 'reader']) {
    await page.evaluate((n) => localStorage.setItem('nd-wb-layout-phone', n), name);
    await page.reload();
    await page.waitForSelector('html[data-wb-layout="' + name + '"][data-wb-fill]');
    await settled(page);
    const clear = await page.evaluate(() => {
      const log = document.getElementById('wb-chat-log').getBoundingClientRect();
      return ['nd-stage-fab', 'nd-logger-toggle'].every((id) => document.getElementById(id).getBoundingClientRect().bottom <= log.top + 1);
    });
    assert.ok(clear, name + ': the buttons lie on the conversation');
  }
});

test('a new phone starts on Menu, a new computer on Classic', { skip: pre.skip }, async () => {
  for (const [width, height, want] of [[390, 844, 'menu'], [1440, 900, 'classic']]) {
    const page = await W.openLook(browser, gw, { width, height, scheme: 'dark' }, { freshLayout: true });
    const pid = await W.makeProject(page, gw.base, 'default ' + want);
    await W.openWorkbench(page, pid);
    await page.waitForSelector('html[data-wb-layout="' + want + '"]');
    await page.context().close();
  }
});
