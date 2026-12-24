// WB-25: compare two takes (what differs is marked), edit a take before using it, hint presets, in a real browser at 390 and 1280 px, light and dark.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

const V1 = 'Label: Steady\nThe guards hold the gate with a shield wall and a captain who never sleeps.';
const V2 = 'Label: Sneaky\nThe guards hold the gate with an ambush in the alley and a captain who never sleeps.';
const V3 = 'Label: Хитрый\nСтража держит ворота хитростью.';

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

async function threeTakes(look, name, preset) {
  studio.reset();
  studio.push({ reply: V1 }, { reply: V2 }, { reply: V3 });
  const page = await W.openLook(browser, gw, look);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  assert.equal(await page.locator('#wb-hints-wrap').isVisible(), false, 'the presets show only for 2 or more takes');
  await page.selectOption('#wb-variants-pick', '3');
  assert.equal(await page.locator('#wb-hints-wrap').isVisible(), true);
  if (preset) await page.selectOption('#wb-hints-pick', preset);
  await page.fill('#wb-chat-input', 'How do the guards hold the gate?');
  await page.click('#wb-chat-send');
  await page.waitForFunction(() => document.querySelectorAll('.wb-vtab').length === 3 && !document.querySelector('.wb-vtab[disabled]'), null, { timeout: 20000 });
  return { page, pid };
}

for (const look of W.LOOKS) {
  test('compare two takes: the differing words are marked, columns or swipe panels, ' + look.name, { skip: pre.skip }, async () => {
    const { page } = await threeTakes(look, 'Compare ' + look.name, 'sbs');
    // the preset reached every take
    // what differs between the takes is at the end of the last message
    const sys = studio.requests.map((r) => ((r.messages || []).at(-1) || {}).content || '');
    assert.match(sys[0], /variant 1 of 3: a safe, conventional choice/);
    assert.match(sys[1], /a bold choice/);
    assert.match(sys[2], /a strange, unexpected choice/);
    await page.getByRole('button', { name: 'Compare', exact: true }).click();
    await page.locator('.wb-vcmp-col').first().waitFor();
    assert.equal(await page.locator('.wb-vcmp-col').count(), 2);
    const cols = await page.evaluate(() => [...document.querySelectorAll('.wb-vcmp-col')].map((c) => { const r = c.getBoundingClientRect(); return { l: r.left, t: r.top, w: r.width, r: r.right }; }));
    const vw = await page.evaluate(() => document.documentElement.clientWidth);
    // take A against take B: "a shield wall" is only in A, "an ambush in the alley" only in B
    assert.match(await page.locator('.wb-vcmp-col').nth(0).locator('del').allInnerTexts().then((t) => t.join(' ')), /shield wall/);
    assert.match(await page.locator('.wb-vcmp-col').nth(1).locator('ins').allInnerTexts().then((t) => t.join(' ')), /ambush/);
    assert.ok(!(await page.locator('.wb-vcmp-col').nth(0).locator('ins').count()), 'the left take marks only what it alone has');
    assert.match(await page.locator('.wb-vcmp-body').nth(0).innerText(), /captain who never sleeps/, 'the shared words are plain text');
    if (look.width >= 900) {
      assert.ok(Math.abs(cols[0].t - cols[1].t) < 2 && cols[1].l > cols[0].l + 100, 'two columns side by side: ' + JSON.stringify(cols));
      assert.equal(await page.locator('.wb-vcmp-swipe').isVisible(), false);
    } else {
      const strip = await page.evaluate(() => { const s = document.querySelector('.wb-vcmp'); return { sw: s.scrollWidth, cw: s.clientWidth, snap: getComputedStyle(s).scrollSnapType }; });
      assert.ok(strip.sw > strip.cw + 20 && /x/.test(strip.snap), 'swipeable panels: ' + JSON.stringify(strip));
      assert.ok(cols[0].w >= strip.cw * 0.8 && cols[0].w <= strip.cw, 'each panel is nearly the strip wide (the next one peeks in): ' + JSON.stringify(cols[0]) + ' in ' + strip.cw);
      assert.ok(cols[0].r <= vw && strip.cw <= vw, 'the strip fits the screen (' + vw + ')');
      assert.equal(await page.locator('.wb-vcmp-swipe').isVisible(), true);
      const small = await page.evaluate(() => [...document.querySelectorAll('.wb-vcmp-pick select, .wb-vactions button')].filter((e) => e.offsetParent && e.getBoundingClientRect().height < 43).map((e) => e.tagName + ' ' + e.textContent.slice(0, 20) + ' ' + e.getBoundingClientRect().height));
      assert.deepEqual(small, [], 'every control is at least 44px high on a phone');
    }
    await clean(page, look.name + ' compare');
    await W.shotOf(page, '.wb-vcmp-wrap', 'wb25-compare-' + look.name);
    // the other pair, with Cyrillic
    await page.locator('.wb-vcmp-pick select').nth(1).selectOption({ label: 'C · Хитрый' });
    await page.locator('.wb-vcmp-col').nth(1).locator('ins').first().waitFor();
    assert.match(await page.locator('.wb-vcmp-head').nth(1).innerText(), /Хитрый/);
    assert.match(await page.locator('.wb-vcmp-col').nth(1).locator('ins').allInnerTexts().then((t) => t.join(' ')), /Страж|страж|ворота/);
    await page.getByRole('button', { name: 'Close compare' }).click();
    assert.equal(await page.locator('.wb-vcmp-col').count(), 0);
    assert.equal(await page.locator('.wb-vpanel').count(), 1);
    await page.context().close();
  });
}

for (const look of [W.LOOKS[0], W.LOOKS[2], W.LOOKS[3]]) {
  test('edit a take, then use it: the edit is the answer and survives a reload, ' + look.name, { skip: pre.skip }, async () => {
    const { page, pid } = await threeTakes(look, 'Edit take ' + look.name);
    await page.locator('.wb-vtab').nth(1).click();
    await page.getByRole('button', { name: 'Edit…' }).click();
    const ta = page.locator('.wb-vedit-text');
    await ta.waitFor();
    assert.match(await ta.inputValue(), /ambush in the alley/);
    await ta.fill('The guards hold the gate with a polished ambush in the alley.');
    assert.match(await page.locator('.wb-vedit-count').innerText(), /\d+ characters/);
    await W.shotOf(page, '.wb-vedit-wrap', 'wb25-edit-' + look.name);
    if (look.width < 600) {
      const small = await page.evaluate(() => [...document.querySelectorAll('.wb-vedit-actions button')].filter((e) => e.getBoundingClientRect().height < 43).length);
      assert.equal(small, 0, 'Use edited and Cancel are at least 44px high');
    }
    await clean(page, look.name + ' edit');
    await page.getByRole('button', { name: 'Use edited' }).click();
    await page.getByText('✓ Used').waitFor();
    assert.match(await page.locator('.wb-vpanel').innerText(), /polished ambush/);
    // saved on the server as that take's text
    await page.goto('about:blank');
    await page.goto('/workbench?project=' + pid + '#chat');
    await page.waitForSelector('.wb-vtab');
    const r = await page.evaluate(async (p) => { const l = await (await fetch('/api/ai/projects/' + p + '/chats')).json(); const c = await (await fetch('/api/ai/projects/' + p + '/chats/' + l.chats[0].id)).json(); return c.messages.filter((m) => m.role === 'assistant').pop(); }, pid);
    assert.equal(r.chosen, 2);
    assert.match(r.content, /polished ambush/);
    assert.equal(r.variants[1].edited, true);
    await page.locator('.wb-vtab').nth(1).click();
    assert.match(await page.locator('.wb-vpanel').innerText(), /polished ambush/);
    // a take that is used cannot be edited again (its blocks already ran)
    assert.equal(await page.getByRole('button', { name: 'Edit…' }).count(), 0);
    await page.context().close();
  });
}

test('a refused edit is said on the page and the take is not used', { skip: pre.skip }, async () => {
  const { page } = await threeTakes(W.LOOKS[0], 'Edit too long');
  await page.getByRole('button', { name: 'Edit…' }).click();
  await page.locator('.wb-vedit-text').fill('x'.repeat(60001));
  page.__problems.length = 0;
  await page.getByRole('button', { name: 'Use edited' }).click();
  await page.waitForFunction(() => /too long/.test((document.getElementById('wb-chat-note') || {}).innerText || ''), null, { timeout: 10000 });
  assert.equal(await page.getByText('✓ Used').count(), 0);
  page.__problems.length = 0; // the 400 the browser logs on purpose
  await page.context().close();
});
