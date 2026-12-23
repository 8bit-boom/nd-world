// TH-06: layered backgrounds: the layers are drawn bottom to top behind everything, text stays readable over a white photo without any overlay in the file,
// nothing of a background is requested on maps, cockpit or combat, and a parchment page with a gradient and a corner drawing reads on desktop and phone.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const zlib = require('node:zlib');
const T = require('./theme_common.js');

const pre = T.H.prerequisites();
let gw, browser;
before(async () => {
  if (pre.skip) return;
  gw = await T.H.startGateway({ studioUrl: 'http://127.0.0.1:9' });
  browser = await T.launch(pre.pw);
  T.sql(gw, "UPDATE worlds SET home_title = 'Chronicles of the Worm', home_subtitle = 'What the old city remembers' WHERE id = 1");
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
});

// a PNG of one colour
function png(w, h, rgb) {
  const crc = (b) => { let c, x = 0xffffffff; for (const v of b) { c = (x ^ v) & 255; for (let i = 0; i < 8; i++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; x = c ^ (x >>> 8); } return (x ^ 0xffffffff) >>> 0; };
  const chunk = (type, data) => { const len = Buffer.alloc(4); len.writeUInt32BE(data.length); const body = Buffer.concat([Buffer.from(type), data]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(body)); return Buffer.concat([len, body, c]); };
  const head = Buffer.alloc(13); head.writeUInt32BE(w, 0); head.writeUInt32BE(h, 4); head[8] = 8; head[9] = 2;
  const line = Buffer.alloc(1 + w * 3); for (let x = 0; x < w; x++) line.set(rgb, 1 + x * 3);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(Buffer.concat(Array(h).fill(line)))), chunk('IEND', Buffer.alloc(0))]);
}

const CORNER = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><path d='M0 0H90C60 8 40 14 30 30C14 40 8 60 0 90Z' fill='#7a4a1c'/></svg>";
const PARCHMENT = {
  v: 2, bg: '#f4e6c8', text: '#2a1c0c', accent: '#7a2a12', neon2: '#8a2f1a',
  hero: { min_height: 260, title: { style: 'engraved', colors: ['#5a2408'] }, divider: 'vine' },
  backgrounds: { page: 'parchment', hero: { layers: [{ gradient: { angle: 180, stops: ['#e9cf98', '#f6ead0'] } }, { asset: 'corner', fit: 'size', size: 150, x: 0, y: 0 }] } },
  assets: { corner: { type: 'svg', svg: CORNER } },
};

// pixels of an element's box as the page shows them, with `hide` made invisible
async function pixels(page, sel, hide) {
  const box = await page.$eval(sel, (e) => e.getBoundingClientRect().toJSON());
  await page.addStyleTag({ content: `${hide}{visibility:hidden !important}` });
  const shot = await page.screenshot({ clip: { x: box.x, y: box.y, width: box.width, height: box.height } });
  return page.evaluate(async (b64) => {
    const img = new Image();
    img.src = 'data:image/png;base64,' + b64;
    await img.decode();
    const c = document.createElement('canvas');
    c.width = img.width; c.height = img.height;
    const g = c.getContext('2d');
    g.drawImage(img, 0, 0);
    const d = g.getImageData(0, 0, c.width, c.height).data;
    const out = [];
    for (let i = 0; i < d.length; i += 4 * 7) out.push(`rgb(${d[i]}, ${d[i + 1]}, ${d[i + 2]})`);
    return out;
  }, shot.toString('base64'));
}

test('text reads over a white photo with white theme letters and no overlay in the file', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    const page = await T.openLook(browser, gw, { name: 'w', w, h: 760, theme: '' });
    await T.importTheme(page, gw, { v: 2, bg: '#101018', bg2: '#161620', text: '#ffffff', text_dim: '#d0d0e0', hero: { min_height: 240, title: { style: 'plain', colors: ['#ffffff'] } },
      backgrounds: { hero: { layers: [{ asset: 'photo' }] } }, assets: { photo: { type: 'image', data: png(64, 32, [255, 255, 255]).toString('base64') } } });
    await page.goto('/');
    await page.waitForSelector('.nd-bg--hero');
    for (const sel of ['.hero-sub', '.hero h1']) {
      await page.goto('/');
      await page.waitForSelector('.nd-bg--hero');
      const color = await page.$eval(sel, (e) => getComputedStyle(e).color);
      const under = await pixels(page, sel, '.hero h1, .hero-sub');
      const worst = Math.min(...under.map((p) => T.ratio(color, p)));
      assert.ok(worst >= 4.5, `${w} ${sel}: ${worst.toFixed(2)} (${color} on ${under[0]})`);
    }
    await T.shot(page, `th06-white-photo-${w}`);
    await page.context().close();
  }
});

test('layers are drawn bottom to top, behind the content and out of reach of clicks', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'o', w: 1280, h: 800, theme: '' });
  await T.importTheme(page, gw, PARCHMENT);
  await page.goto('/');
  await page.waitForSelector('.nd-bg--page');
  const info = await page.evaluate(() => {
    const of = (sel) => [...document.querySelectorAll(sel + ' > i')].map((e) => ({ cls: e.className, image: getComputedStyle(e).backgroundImage, mask: getComputedStyle(e).maskImage, opacity: getComputedStyle(e).opacity }));
    const box = (sel) => { const e = document.querySelector(sel); const c = getComputedStyle(e); return { z: c.zIndex, pe: c.pointerEvents, hidden: e.getAttribute('aria-hidden'), position: c.position }; };
    return { hero: of('.nd-bg--hero'), page: of('.nd-bg--page'), boxes: [box('.nd-bg--hero'), box('.nd-bg--page')] };
  });
  assert.deepEqual(info.hero.map((l) => l.cls.split(' ').pop()), ['nd-bg-l0', 'nd-bg-l1', 'nd-bg-o'], 'the overlay is on top');
  assert.match(info.hero[0].image, /linear-gradient/);
  assert.match(info.hero[1].image, /\/uploads\/themes\/1\//);
  assert.match(info.page[0].mask, /parchment\.webp/);
  assert.deepEqual(info.boxes.map((b) => [b.z, b.pe, b.hidden]), [['-1', 'none', 'true'], ['-1', 'none', 'true']]);
  assert.equal(info.boxes[1].position, 'fixed');
  // a click in the middle of the page hits content, never a background
  const hit = await page.evaluate(() => { const e = document.elementFromPoint(20, 400); return e && !e.closest('.nd-bg'); });
  assert.ok(hit);
  await page.context().close();
});

test('a parchment page, a gradient and a corner drawing read on desktop and phone', { skip: pre.skip }, async () => {
  for (const w of [360, 1280]) {
    for (const look of ['', 'light']) {
      const page = await T.openLook(browser, gw, { name: 'p', w, h: 760, theme: look });
      await T.importTheme(page, gw, PARCHMENT);
      await page.goto('/');
      await page.waitForSelector('.nd-bg--hero');
      await T.shot(page, `th06-parchment-${w}-${look || 'dark'}`);
      const o = await T.overflow(page);
      assert.ok(o.scrollWidth <= o.clientWidth + 1);
      assert.deepEqual(T.outside(page, gw), []);
      for (const sel of ['.hero h1', '.hero-sub']) {
        await page.goto('/');
        const color = await page.$eval(sel, (e) => getComputedStyle(e).color);
        const under = await pixels(page, sel, '.hero h1, .hero-sub');
        // the corner drawing may pass under the first letters of a long line: judge all but the worst few samples
        const ratios = under.map((p) => T.ratio(color, p)).sort((a, b) => a - b);
        const near = ratios[Math.floor(ratios.length * 0.02)];
        assert.ok(near >= 4.5, `${w} ${look} ${sel}: ${near.toFixed(2)} (${color})`);
      }
      await page.context().close();
    }
  }
});

test('nothing of a background is requested on maps, cockpit or combat, and High contrast and print drop it', { skip: pre.skip }, async () => {
  const page = await T.openLook(browser, gw, { name: 'n', w: 1280, h: 800, theme: '' });
  await T.importTheme(page, gw, PARCHMENT);
  for (const path of ['/maps', '/cockpit', '/combat', '/?embed=1']) {
    page.__requests.length = 0;
    await page.goto(path);
    await page.waitForLoadState('networkidle').catch(() => {});
    assert.equal(await page.$('.nd-bg'), null, path);
    assert.deepEqual(page.__requests.filter((u) => u.includes('/static/theme/patterns/') || u.includes('/uploads/themes/')), [], path);
  }
  await page.goto('/');
  await page.waitForSelector('.nd-bg--page');
  await page.emulateMedia({ media: 'print' });
  assert.equal(await page.$eval('.nd-bg--page', (e) => getComputedStyle(e).display), 'none');
  await page.context().close();
  const contrast = await T.openLook(browser, gw, { name: 'c', w: 900, h: 760, theme: 'contrast' });
  await contrast.goto('/');
  assert.equal(await contrast.$eval('.nd-bg--page', (e) => getComputedStyle(e).display), 'none');
  await contrast.context().close();
});
