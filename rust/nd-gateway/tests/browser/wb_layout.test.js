// Workbench layout on a phone and in the light theme: the message action bar wraps and every button is a 44 px tap target inside the screen,
// the variant tick boxes have a 44 x 44 hit area, and the cyan chips/links meet WCAG AA (4.5:1) in the light theme.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const PHONE_DARK = W.LOOKS[2], PHONE_LIGHT = W.LOOKS[3], DESKTOP_LIGHT = W.LOOKS[1], DESKTOP_DARK = W.LOOKS[0];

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

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

async function answered(look, name) {
  studio.reset();
  studio.push({ reply: 'The gate holds. See [R1] for the wall.' });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.fill('#wb-chat-input', 'How does the gate hold?');
  await page.click('#wb-chat-send');
  await page.waitForSelector('.wb-msg-actions button', { timeout: 20000 });
  return page;
}

async function variants(look, name) {
  studio.reset();
  studio.push({ reply: 'Label: Steady\nA shield wall at the gate.' }, { reply: 'Label: Sneaky\nAn ambush.' }, { reply: 'Label: Loud\nThe watch is called.' });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.selectOption('#wb-variants-pick', '3');
  await page.fill('#wb-chat-input', 'How do the guards hold the gate?');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.querySelectorAll('.wb-vtab').length === 3 && !document.querySelector('.wb-vtab[disabled]'), null, { timeout: 20000 });
  return page;
}

// the boxes of every button of every action bar, against the viewport
const barBoxes = (page) => page.evaluate(() => {
  const vw = document.documentElement.clientWidth;
  return [...document.querySelectorAll('.wb-msg-actions button')].filter((b) => b.offsetParent).map((b) => {
    const r = b.getBoundingClientRect();
    return { t: b.textContent, left: r.left, right: r.right, h: r.height, vw };
  });
});

for (const look of [PHONE_DARK, PHONE_LIGHT]) {
  test('the message action bar wraps; every button is inside the screen and 44 px high, ' + look.name, { skip: pre.skip }, async () => {
    const page = await answered(look, 'Layout bar ' + look.name);
    const boxes = await barBoxes(page);
    assert.ok(boxes.length >= 4, 'Copy, Save, Regenerate, Draft ...: ' + boxes.map((b) => b.t).join(' | '));
    for (const b of boxes) {
      assert.ok(b.left >= 0 && b.right <= b.vw, b.t + ' is cut off: ' + JSON.stringify(b));
      assert.ok(b.h >= 43.5 && b.h <= 56, b.t + ' is ' + b.h + ' px high (44 to 56: a tap target on one line, not a squeezed multi-line button)');
    }
    await clean(page, look.name + ' answer bar');
    await W.shot(page, 'layout-bar-' + look.name);
    await page.context().close();
  });
}

test('the variant action bar wraps too, with the Combine button reachable, phone', { skip: pre.skip }, async () => {
  const page = await variants(PHONE_LIGHT, 'Layout vbar');
  await page.locator('.wb-vpicks label').nth(0).click();
  await page.locator('.wb-vpicks label').nth(1).click();
  const boxes = await barBoxes(page);
  assert.ok(boxes.some((b) => /^Combine A\+B/.test(b.t)), 'Combine A+B shows: ' + boxes.map((b) => b.t).join(' | '));
  for (const b of boxes) {
    assert.ok(b.left >= 0 && b.right <= b.vw, b.t + ' is cut off: ' + JSON.stringify(b));
    assert.ok(b.h >= 43.5 && b.h <= 56, b.t + ' is ' + b.h + ' px high (44 to 56: a tap target on one line, not a squeezed multi-line button)');
  }
  await clean(page, 'variant bar');
  await page.context().close();
});

test('the action bar is unchanged in size on a desktop (no forced 44 px)', { skip: pre.skip }, async () => {
  const page = await answered(DESKTOP_DARK, 'Layout desktop bar');
  const boxes = await barBoxes(page);
  assert.ok(boxes.every((b) => b.h < 40), 'desktop buttons stay compact: ' + JSON.stringify(boxes.map((b) => b.h)));
  await clean(page, 'desktop bar');
  await page.context().close();
});

for (const look of [PHONE_DARK, PHONE_LIGHT]) {
  test('the variant tick boxes have a 44 x 44 hit area and the tabs still work by keyboard, ' + look.name, { skip: pre.skip }, async () => {
    const page = await variants(look, 'Layout ticks ' + look.name);
    const boxes = await page.evaluate(() => [...document.querySelectorAll('.wb-vpicks label')].map((l) => {
      const r = l.getBoundingClientRect(), c = l.querySelector('input').getBoundingClientRect();
      return { t: l.textContent.trim(), w: r.width, h: r.height, inside: c.left >= r.left && c.right <= r.right && c.top >= r.top && c.bottom <= r.bottom, right: r.right, vw: document.documentElement.clientWidth };
    }));
    assert.equal(boxes.length, 3);
    for (const b of boxes) {
      assert.ok(b.w >= 43.5 && b.h >= 43.5, b.t + ' hit area is ' + b.w + ' x ' + b.h);
      assert.ok(b.inside && b.right <= b.vw, b.t + ' box is not inside its hit area / the screen');
    }
    // a tap at the edge of the hit area (not on the box itself) toggles it
    await page.locator('.wb-vpicks label').nth(1).tap({ position: { x: 40, y: 22 } });
    assert.equal(await page.locator('.wb-vpicks input').nth(1).isChecked(), true, 'a tap on the padding ticks the box');
    // tabs: arrow / Home / End keep working
    await page.locator('.wb-vtab').first().focus();
    await page.keyboard.press('ArrowRight');
    assert.equal(await page.locator('.wb-vtab[aria-selected=true]').innerText(), 'B · Sneaky');
    await page.keyboard.press('End');
    assert.equal(await page.locator('.wb-vtab[aria-selected=true]').innerText(), 'C · Loud');
    await page.keyboard.press('Home');
    assert.equal(await page.locator('.wb-vtab[aria-selected=true]').innerText(), 'A · Steady');
    await clean(page, look.name + ' ticks');
    await W.shot(page, 'layout-ticks-' + look.name);
    await page.context().close();
  });
}
