// Unusual text in a real browser (docs/TEXT_STYLES.md): the Zalgo case before (containment files blocked) and after, phone and desktop.
// The gateway runs on a temporary database. Skips itself without Playwright, Chromium or the gateway binary.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;

// marks that stack on one another, so the flood climbs and falls far from the line as in a real page
const ABOVE = ['\u030d', '\u030e', '\u0301', '\u0300', '\u0304'], BELOW = ['\u0329', '\u0317', '\u0323'];
const zalgo = (s, n) => Array.from(s, (c, i) => (c === ' ' ? c : c + Array.from({ length: n - (i % 3) * 4 }, (_, k) => (k % 2 ? BELOW[(i + k) % 3] : ABOVE[(i + k) % 5])).join(''))).join('');
const NAME = zalgo('Moerte', 40);

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
  const db = gw.db();
  try {
    const wid = db.prepare('SELECT id FROM worlds ORDER BY id LIMIT 1').get().id;
    const ins = db.prepare("INSERT INTO entities (id, world_id, name, kind, folder, summary, body, visible_to_players, created_at, updated_at) VALUES (?, ?, ?, 'creature', 'Old Dark Gods', ?, ?, 1, '2026-12-28 14:10:00', '2026-12-28 14:10:00')");
    ins.run(900, wid, NAME, 'God of eternal death.', 'Its name is ' + NAME + '. Runes: ᛗᛟᛖᚱᛏᛖ. Signs: 🜂 🝳.');
    ins.run(901, wid, 'Acolyte of Moerte', 'Quiet servant of Moerte', 'Prays to Moerte.');
  } finally { db.close(); }
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

// the sandbox's monospace font piles marks in one place; a font that stacks them (as on the GM's machine) shows the real spill
const stacking = (page) => page.addStyleTag({ content: 'h1, h1 *, .breadcrumb *, .rendered-md * { font-family: "DejaVu Sans", "Noto Sans", sans-serif !important }' });

const heights = (page) => page.evaluate(() => Array.from(document.querySelectorAll('.nd-zalgo'), (e) => ({ h: e.getBoundingClientRect().height, line: parseFloat(getComputedStyle(e).fontSize), clip: getComputedStyle(e).overflowY })));

for (const look of W.LOOKS) {
  test('a flooded name is contained, kept as written and titled plainly: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.route('**/static/{js/nd-text.js,css/nd-text.css}*', (r) => r.abort());
    await page.goto('/entity/900');
    await stacking(page);
    await W.shot(page, 'zalgo-before-' + look.name);
    await page.unroute('**/static/{js/nd-text.js,css/nd-text.css}*');
    await page.goto('/entity/900');
    await page.waitForSelector('h1 .nd-zalgo');
    await stacking(page);
    await W.shot(page, 'zalgo-after-' + look.name);
    assert.equal(await page.locator('h1').textContent(), NAME, 'the text on the page is the text stored');
    assert.equal(await page.title().then((t) => t.startsWith('Moerte')), true);
    assert.equal(await page.locator('h1 .nd-zalgo').getAttribute('aria-label'), 'Moerte');
    for (const s of await heights(page)) {
      assert.ok(s.h < s.line * 3.5, 'the marks stay within about a line ' + JSON.stringify(s));
      assert.match(s.clip, /clip|hidden/);
    }
    const o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, 'no sideways scrolling ' + JSON.stringify(o));
    await page.goto('/kind/creature?folder=Old%20Dark%20Gods');
    await page.waitForSelector('.nd-zalgo', { state: 'attached' });
    await W.shot(page, 'zalgo-list-' + look.name);
    await page.close();
  });
}

test('the world setting lets marks spill, and a reader with effects off gets them contained', { skip: pre.skip }, async () => {
  const db = gw.db();
  try { db.prepare('UPDATE worlds SET text_spill = 1').run(); } finally { db.close(); }
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/entity/900');
  await page.waitForSelector('h1 .nd-zalgo');
  assert.equal(await page.locator('h1 .nd-zalgo').evaluate((e) => getComputedStyle(e).overflowY), 'visible');
  await page.evaluate(() => localStorage.setItem('ndTextFx', 'off'));
  await page.reload();
  await page.waitForSelector('h1 .nd-zalgo');
  assert.match(await page.locator('h1 .nd-zalgo').evaluate((e) => getComputedStyle(e).overflowY), /clip|hidden/);
  const again = gw.db();
  try { again.prepare('UPDATE worlds SET text_spill = 0').run(); } finally { again.close(); }
  await page.close();
});

const SAID = 'The old gate is lost forever';

for (const look of [W.LOOKS[0], W.LOOKS[2], W.LOOKS[3]]) {
  test('the text styles tool: select, preset, apply, undo, clean up: ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/entity/901/edit');
    const body = page.locator('textarea[name=body]');
    await body.fill('Before. ' + SAID + ' After.');
    await body.evaluate((e, said) => { const at = e.value.indexOf(said); e.focus(); e.setSelectionRange(at, at + said.length); }, SAID);
    const button = body.locator('xpath=ancestor::*[contains(@class,"form-group")][1]').locator('.nd-ts-button');
    await button.first().click();
    const tool = page.locator('.nd-ts');
    await tool.waitFor();
    assert.equal(await tool.locator('.nd-ts-in').inputValue(), SAID, 'works on the selection');
    await tool.getByRole('button', { name: 'Cyberpunk system glitch' }).click();
    const made = await tool.locator('.nd-ts-out').inputValue();
    assert.notEqual(made, SAID);
    await tool.getByRole('button', { name: '🎲 Re-roll' }).click();
    const again = await tool.locator('.nd-ts-out').inputValue();
    assert.notEqual(again, made);
    await W.shot(page, 'styles-dialog-' + look.name);
    const box = await tool.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= look.width + 1, 'fits the screen');
    await tool.getByRole('button', { name: 'Apply', exact: true }).click();
    assert.equal(await body.inputValue(), 'Before. [glitch]' + again + '[/glitch] After.');
    // undo puts the field back exactly, and applying again works
    await page.locator('.nd-ts-undo').click();
    assert.equal(await body.inputValue(), 'Before. ' + SAID + ' After.');
    assert.equal(await page.locator('.nd-ts-undo').count(), 0);
    await body.evaluate((e, said) => { const at = e.value.indexOf(said); e.focus(); e.setSelectionRange(at, at + said.length); }, SAID);
    await button.first().click();
    await tool.getByRole('button', { name: 'Cyberpunk system glitch' }).click();
    const second = await tool.locator('.nd-ts-out').inputValue();
    await tool.getByRole('button', { name: 'Apply', exact: true }).click();
    assert.equal(await body.inputValue(), 'Before. [glitch]' + second + '[/glitch] After.');
    // open again on what was made: clean up gives the original back exactly
    await body.evaluate((e) => { const a = e.value.indexOf('[glitch]'), b = e.value.indexOf('[/glitch]') + 9; e.focus(); e.setSelectionRange(a, b); });
    await button.first().click();
    await page.locator('.nd-ts').getByRole('button', { name: 'Clean up to plain text' }).click();
    assert.equal(await page.locator('.nd-ts-in').inputValue(), SAID);
    await page.locator('.nd-ts').getByRole('button', { name: 'Apply', exact: true }).waitFor();
    await page.locator('.nd-ts').getByRole('tab', { name: 'Zalgo' }).click();
    await page.locator('.nd-ts-in').fill('Moerte');
    assert.equal(await page.locator('input[aria-label="Zalgo strength"]').inputValue(), '15');
    const flood = await page.locator('.nd-ts-out').inputValue();
    assert.ok(flood.length > 20);
    // pasting marked text into the result reads it back
    await page.locator('.nd-ts-out').fill(flood);
    assert.equal(await page.locator('.nd-ts-in').inputValue(), 'Moerte');
    await W.shot(page, 'styles-zalgo-' + look.name);
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('.nd-ts').count(), 0);
    // the name takes letters and marks, no effect tags
    const name = page.locator('input[name=name]').first();
    await name.locator('xpath=ancestor::*[contains(@class,"form-group")][1]').locator('.nd-ts-button').click();
    assert.equal(await page.locator('.nd-ts').getByRole('tab', { name: 'Effects' }).count(), 0);
    await page.locator('.nd-ts').getByRole('button', { name: 'Gothic / fraktur' }).click();
    await page.locator('.nd-ts').getByRole('button', { name: 'Apply', exact: true }).click();
    assert.match(await name.inputValue(), /𝔠|𝔬|𝔩|𝕬|𝖈|𝖔/u);
    // (the phone's own "Text actions" label asks the interface translator about English, which answers 400: not this tool's)
    assert.deepEqual(page.__problems.filter((p) => !p.includes('status of 400')), []);
    await page.close();
  });
}

test('the stand-alone page, and the effects on a saved entry', { skip: pre.skip }, async () => {
  const db = gw.db();
  try {
    const body = ['glitch', 'whisper', 'flicker', 'bleed', 'runic', 'static', 'holo', 'fae', 'eldritch'].map((t) => '[' + t + ']' + t + ' words of the gate[/' + t + ']').join('\n\n') + '\n\n[redacted]the mayor did it[/redacted]';
    db.prepare('UPDATE entities SET body = ? WHERE id = 901').run(body);
  } finally { db.close(); }
  for (const look of [W.LOOKS[0], W.LOOKS[2]]) {
    const page = await W.openLook(browser, gw, look);
    await page.goto('/text-styles');
    await page.locator('.nd-ts-in').fill(SAID);
    for (const preset of ['Lovecraftian / eldritch', 'Signal interference / static', 'Ancient runic', 'Redacted military dossier', 'Holographic']) {
      await page.getByRole('button', { name: preset }).click();
      assert.notEqual(await page.locator('.nd-ts-out').inputValue(), SAID, preset);
    }
    await page.getByRole('button', { name: 'Lovecraftian / eldritch' }).click();
    await W.shot(page, 'styles-page-' + look.name);
    await page.getByRole('tab', { name: 'Symbols' }).click();
    await page.getByPlaceholder(/Search symbols/).fill('moon');
    await page.locator('.nd-ts-symbol').first().click();
    let o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, JSON.stringify(o));
    await page.goto('/entity/901');
    await page.waitForSelector('.nd-fx-glitch');
    await page.locator('.nd-redacted').first().click();
    assert.equal(await page.locator('.nd-redacted.is-open').count(), 1);
    await W.shot(page, 'styles-effects-' + look.name);
    await page.locator('#nd-textfx-toggle').click();
    assert.equal(await page.locator('html').getAttribute('data-textfx'), 'off');
    await page.locator('#nd-textfx-toggle').click();
    o = await W.overflow(page);
    assert.ok(o.scrollWidth <= o.clientWidth + 1, JSON.stringify(o));
    assert.deepEqual(page.__problems, []);
    await page.close();
  }
});

test('a GM adds a font on the world page and uses it by name', { skip: pre.skip }, async () => {
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  await page.goto('/worlds/1/edit');
  await page.locator('#nd-font-form input[type=file]').setInputFiles(require('node:path').join(__dirname, '../../../../static/fonts/noto/runic.woff2'));
  await page.locator('#nd-font-form input[name=name]').fill('Elder Hand');
  await page.locator('#nd-font-form button').click();
  await page.locator('#nd-font-list li').waitFor({ timeout: 60000 });
  const db = gw.db();
  try { db.prepare('UPDATE entities SET body = ? WHERE id = 901').run('[font=Elder Hand]ᚠᚢᚦᚨ[/font]'); } finally { db.close(); }
  await page.goto('/entity/901');
  await page.waitForFunction(async () => { await document.fonts.ready; return Array.from(document.fonts).some((f) => f.family.includes('ndf-Elder Hand') && f.status === 'loaded'); }, null, { timeout: 60000 });
  await page.close();
});
