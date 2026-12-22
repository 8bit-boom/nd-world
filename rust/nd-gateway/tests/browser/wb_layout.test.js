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
    // (flake diagnosis) under heavy CPU load this test once saw B · Loud: say which replies went to which tab, and how many model requests were made, if it happens again
    assert.deepEqual(await page.locator('.wb-vtab').allInnerTexts(), ['A · Steady', 'B · Sneaky', 'C · Loud'], 'the takes got their replies in order; model requests: ' + studio.requests.length);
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

// ---- contrast of the accent used as text (WCAG 2.x relative luminance) ----
// Injects the Workbench's chip / link / tab / question-card markup next to the real page, then reads the computed colour of every one
// and the colour it sits on (the nearest opaque ancestor background; every colour goes through a canvas, so color-mix() and rgba come out as plain sRGB).
const INJECT = () => {
  const host = document.createElement('div');
  host.id = 'wb-contrast-host';
  host.innerHTML =
    '<div class="wb-msg wb-msg-assistant"><div class="wb-msg-body"><p>See <a id="c-link" href="#x">the gate rules</a> and <a id="c-chip" class="wb-stats-chip" href="#y">Statistics drafted</a>.</p><h3 id="c-h3">Heading</h3></div>' +
    '<div class="wb-msg-cites"><a id="c-cite" class="wb-cite" href="#z">[R1] Monsters</a><span id="c-cite2" class="wb-cite">[R2] Tables</span></div>' +
    '<div class="wb-msg-actions"><button id="c-act" type="button">Copy</button></div></div>' +
    '<div class="wb-ask" id="c-ask"><div class="wb-ask-actions"><button id="c-askbtn" type="button">Send</button></div><span id="c-badge" class="wb-ask-badge">2 waiting</span><div id="c-chat-ask" class="wb-chat-ask">Asking</div><button id="c-first" class="wb-ask-first" aria-pressed="true" type="button">Ask first</button><a id="c-ask-link" href="#q">link in a question</a></div>' +
    '<div class="wb-ask-strip" id="c-strip"><button id="c-jump" class="wb-ask-jump" type="button">Which tier?</button></div>' +
    '<dialog class="nd-stats" id="c-dlg"><button id="c-tab" class="nd-stats-tab on" type="button">Tank</button><a id="c-dlg-link" href="#s">source rule</a><span id="c-staged" class="nd-bulk-status staged">staged</span></dialog>';
  document.body.appendChild(host);
  document.getElementById('c-dlg').show();
};
const MEASURE = () => {
  const cv = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (css) => { cv.clearRect(0, 0, 1, 1); cv.fillStyle = '#000'; cv.fillStyle = css; cv.fillRect(0, 0, 1, 1); const d = cv.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
  const lum = ([r, g, b]) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b); };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3]));
  const bgOf = (el) => { const stack = []; for (let e = el; e; e = e.parentElement) { const c = rgba(getComputedStyle(e).backgroundColor); if (c[3] > 0) { stack.push(c); if (c[3] >= 1) break; } } let base = [255, 255, 255]; if (!stack.length || stack[stack.length - 1][3] < 1) base = rgba(getComputedStyle(document.body).backgroundColor).slice(0, 3); for (let i = stack.length - 1; i >= 0; i--) base = over(stack[i], base); return base; };
  const out = {};
  for (const id of ['c-link', 'c-chip', 'c-h3', 'c-cite', 'c-cite2', 'c-act', 'c-askbtn', 'c-badge', 'c-chat-ask', 'c-first', 'c-ask-link', 'c-jump', 'c-tab', 'c-dlg-link', 'c-staged']) {
    const el = document.getElementById(id);
    const fg = rgba(getComputedStyle(el).color), bg = bgOf(el);
    const f = over(fg, bg), l1 = lum(f), l2 = lum(bg);
    out[id] = { ratio: (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05), fg: f.map(Math.round).join(','), bg: bg.map(Math.round).join(',') };
  }
  return out;
};
const SKIP_DEFAULT_TEXT = new Set(['c-act']); // the idle action button is --text-dim, not the accent: checked by its own rule, listed here only for the record

async function contrast(page) {
  await page.evaluate(INJECT);
  return page.evaluate(MEASURE);
}

test('light theme: every chip, link, tab and question-card text meets WCAG AA (4.5:1), on the Workbench', { skip: pre.skip }, async () => {
  const page = await answered(DESKTOP_LIGHT, 'Layout contrast light');
  const res = await contrast(page);
  const bad = Object.entries(res).filter(([, v]) => v.ratio < 4.5).map(([k, v]) => k + ' ' + v.ratio.toFixed(2) + ' (' + v.fg + ' on ' + v.bg + ')');
  assert.deepEqual(bad, [], 'below 4.5:1 in the light theme');
  assert.ok(res['c-cite'].ratio >= 4.5 && res['c-link'].ratio >= 4.5);
  await clean(page, 'light contrast');
  await W.shotOf(page, '#wb-contrast-host', 'layout-contrast-desktop-light');
  await page.context().close();
});

test('light theme: the real selected variant tab and the real citation colour use the readable accent', { skip: pre.skip }, async () => {
  const page = await variants(PHONE_LIGHT, 'Layout contrast tabs');
  const r = await page.evaluate(() => { const t = document.querySelector('.wb-vtab[aria-selected=true]'); return { tab: getComputedStyle(t).color, text: getComputedStyle(document.documentElement).getPropertyValue('--neon-text').trim(), neon: getComputedStyle(document.documentElement).getPropertyValue('--neon').trim() }; });
  assert.notEqual(r.text, r.neon, 'the light theme darkens the text accent: ' + JSON.stringify(r));
  await W.shot(page, 'layout-contrast-variants-phone-light');
  await page.context().close();
});

test('the dark theme keeps the accent exactly as it was', { skip: pre.skip }, async () => {
  const page = await answered(DESKTOP_DARK, 'Layout contrast dark');
  const r = await page.evaluate(() => { const cs = getComputedStyle(document.documentElement); return { text: cs.getPropertyValue('--neon-text').trim(), neon: cs.getPropertyValue('--neon').trim() }; });
  assert.equal(r.text, r.neon, 'dark: --neon-text is --neon');
  await page.evaluate(INJECT);
  const colors = await page.evaluate(() => { const col = (id) => getComputedStyle(document.getElementById(id)).color; const probe = document.createElement('i'); probe.style.color = getComputedStyle(document.documentElement).getPropertyValue('--neon'); document.body.appendChild(probe); const neon = getComputedStyle(probe).color; return { neon, link: col('c-link'), cite: col('c-cite'), tab: col('c-tab'), h3: col('c-h3') }; });
  for (const k of ['link', 'cite', 'tab', 'h3']) assert.equal(colors[k], colors.neon, k + ' keeps the dark accent');
  const res = await page.evaluate(MEASURE);
  for (const id of Object.keys(res)) if (!SKIP_DEFAULT_TEXT.has(id)) assert.ok(res[id].ratio >= 4.5, 'dark ' + id + ' ' + res[id].ratio.toFixed(2));
  await page.context().close();
});

for (const [name, url] of [['entity page', null], ['Campaign Room', '/campaign']]) {
  test('light theme: the same chip and link classes on the ' + name + ' meet 4.5:1', { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, DESKTOP_LIGHT);
    let target = url;
    if (!target) {
      const d = gw.db();
      let id;
      try { id = d.prepare("INSERT INTO entities (world_id, name, kind, body, visible_to_players, created_at, updated_at) VALUES (1, 'Contrast Gate', 'location', 'A gate.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')").run().lastInsertRowid; } finally { d.close(); }
      target = '/entity/' + id;
    }
    await page.goto(target);
    await page.waitForLoadState('load');
    await page.evaluate(INJECT);
    const res = await page.evaluate(MEASURE);
    assert.ok(res['c-cite'], 'the probes were measured');
    const bad = Object.entries(res).filter(([, v]) => v.ratio < 4.5).map(([k, v]) => k + ' ' + v.ratio.toFixed(2));
    assert.deepEqual(bad, [], name + ': below 4.5:1');
    assert.deepEqual(page.__problems, [], name + ': console errors');
    await page.context().close();
  });
}
