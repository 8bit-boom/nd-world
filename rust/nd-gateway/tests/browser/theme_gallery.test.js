// TH-13, TH-14 and TH-16 in a real browser: each ready-made look on the home page at phone and desktop width (contained, every text readable, no request
// leaves the server) and on the theme page; "Describe the theme" with a mock model, from the box to a discarded draft; the "Copy the prompt" button.
// The gateway runs on a temporary database. ND_GALLERY_THUMBS=1 also writes the small pictures of the cards into static/theme/gallery/.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const T = require('./theme_common.js');

const LOOKS = ['ash-and-steel', 'chronicles-of-the-worm', 'illuminated-parchment', 'neon-rain', 'gaslight', 'the-quiet-deep', 'clear-table', 'neon-and-dragons', 'game-of-gods', 'hunt-in-the-moonlight'];
const file = (id) => JSON.parse(fs.readFileSync(path.join(T.H.REPO, 'assets/themes', id + '.json'), 'utf8'));
const pre = T.H.prerequisites();
let gw, browser, studio;
const said = [];   // what the mock model is asked
let answers = [];  // what it answers next

const CHOICES = { name: 'The Gold Worm', base: 'dark', seed: '#d9a441', feel: 'warm', shape: 'soft', font_mood: 'book', title_style: 'engraved', emblem: 'ouroboros', emblem_motion: 'turn', background: 'stone', ambience: 'embers', frame: 'gilded' };
const DRAWING = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 400'><circle cx='200' cy='200' r='150' fill='none' stroke='#e8b84a' stroke-width='30'/><path d='M200 40L240 120H160Z' fill='#e8b84a'/></svg>";

function mockModel() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      let body = '';
      req.on('data', (c) => { body += c; });
      req.on('end', () => {
        const send = (o) => { res.writeHead(200, { 'content-type': 'application/json' }); res.end(JSON.stringify(o)); };
        if (!req.url.endsWith('/chat/completions')) return send({ data: [{ id: 'm' }] });
        said.push(JSON.parse(body));
        const content = answers.length ? answers.shift() : JSON.stringify(CHOICES);
        setTimeout(() => send({ choices: [{ message: { content }, finish_reason: 'stop' }] }), 150);
      });
    });
    server.listen(0, '127.0.0.1', () => resolve({ url: 'http://127.0.0.1:' + server.address().port, stop: () => new Promise((r) => server.close(r)) }));
  });
}

before(async () => {
  if (pre.skip) return;
  studio = await mockModel();
  gw = await T.H.startGateway({ studioUrl: studio.url });
  browser = await T.launch(pre.pw);
  for (const [i, kind] of ['character', 'location', 'creature', 'item', 'event', 'note'].entries()) {
    T.sql(gw, "INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (?, 1, ?, ?, ?, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
      [700 + i, kind, ['The Lamplighter', 'The Old Cistern', 'Cistern Widow', 'A brass key', 'The long night', 'Rumours'][i], 'A short description of this entry.']);
  }
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

const contained = async (page, label) => {
  const o = await T.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, label + ' sideways ' + JSON.stringify(o));
  assert.deepEqual(T.outside(page, gw), [], label + ': a request left the server');
  assert.deepEqual(page.__problems, [], label + ': console errors');
};

// a picture of the page, shrunk to the size of a gallery card
async function thumbnail(page, id) {
  const png = (await page.screenshot()).toString('base64');
  const data = await page.evaluate(async (src) => {
    const img = new Image();
    img.src = 'data:image/png;base64,' + src;
    await img.decode();
    const c = document.createElement('canvas');
    c.width = 480; c.height = 300;
    c.getContext('2d').drawImage(img, 0, 0, 480, 300);
    return c.toDataURL('image/webp', 0.8).split(',')[1];
  }, png);
  fs.writeFileSync(path.join(T.H.REPO, 'static/theme/gallery', id + '.webp'), Buffer.from(data, 'base64'));
}

for (const id of LOOKS) {
  test('the look ' + id + ' is contained and reads on a phone and a desktop', { skip: pre.skip }, async () => {
    const failures = [];
    T.sql(gw, "UPDATE worlds SET home_title = ? WHERE id = 1", [file(id).name]);
    for (const [w, h, theme] of [[1280, 800, ''], [360, 740, ''], [1280, 800, 'light'], [1280, 800, 'contrast']]) {
      const page = await T.openLook(browser, gw, { name: 'x', w, h, theme });
      await T.importTheme(page, gw, file(id));
      for (const mood of [''].concat(Object.keys(file(id).moods || {}))) {
        await page.request.post(gw.base + '/worlds/1/mood', { form: { mood }, headers: { accept: 'application/json' } });
        await page.goto('/');
        await page.waitForSelector('.hero h1');
        await page.waitForTimeout(400);
        await contained(page, `${id} ${w} ${theme} ${mood}`);
        if (theme !== 'contrast') failures.push(...(await page.evaluate(T.walk)).bad.map((b) => `${w} ${theme} ${mood}: ${b}`));
        if (theme !== 'contrast') await T.shot(page, `th13-${id}-${w}${theme ? '-' + theme : ''}${mood ? '-' + mood : ''}`);
      }
      await page.context().close();
    }
    assert.deepEqual([...new Set(failures)], []);
    if (process.env.ND_GALLERY_THUMBS) {
      const page = await T.openLook(browser, gw, { name: 't', w: 1024, h: 640, theme: '' });
      await T.importTheme(page, gw, file(id));
      await page.goto('/');
      await page.waitForSelector('.hero h1');
      await page.waitForTimeout(1500);
      await thumbnail(page, id);
      await page.context().close();
    }
  });
}

test('the theme page shows the looks; Preview makes a draft and the editor takes one too', { skip: pre.skip }, async () => {
  T.sql(gw, 'UPDATE worlds SET home_title = NULL, theme_json = NULL WHERE id = 1');
  for (const [w, theme] of [[1280, ''], [360, ''], [360, 'light']]) {
    const page = await T.openLook(browser, gw, { name: 'g', w, h: 800, theme });
    await page.goto('/worlds/1/theme');
    await page.waitForSelector('#theme-editor[data-ready]');
    assert.equal(await page.locator('.theme-look img').count(), 10);
    await page.locator('#theme-gallery').scrollIntoViewIfNeeded();
    await page.waitForFunction(() => [...document.querySelectorAll('.theme-look img')].every((i) => i.complete && i.naturalWidth === 480));
    await contained(page, `theme page ${w}`);
    await T.shot(page, `th13-page-${w}${theme ? '-' + theme : ''}`);
    await page.click('#theme-gallery button[data-look="neon-rain"]');
    await page.waitForSelector('#theme-draft .td-name');
    await page.waitForSelector('#theme-editor[data-ready]');
    assert.equal((await page.textContent('#theme-draft .td-name')).trim(), 'Neon Rain');
    assert.equal(T.sql(gw, 'SELECT theme_json FROM worlds WHERE id = 1')[0].theme_json, null, 'nothing is live');
    await page.click('#theme-editor [data-k="look=gaslight"]');
    await page.waitForFunction(() => document.querySelector('#theme-draft .td-name').textContent === 'Gaslight');
    await contained(page, `theme page ${w} after`);
    await page.click('#theme-draft .btn-cancel');
    await page.waitForLoadState('load');
    await page.context().close();
  }
});

test('describe the theme: a draft, another take, a drawn emblem, discarded', { skip: pre.skip }, async () => {
  for (const [w, theme] of [[360, ''], [1280, 'light']]) {
    T.sql(gw, 'UPDATE worlds SET theme_json = NULL WHERE id = 1');
    const page = await T.openLook(browser, gw, { name: 'd', w, h: 800, theme });
    await page.goto('/worlds/1/theme');
    await page.waitForSelector('#theme-editor[data-ready]');
    assert.ok(await page.locator('#theme-describe-more').isHidden());
    answers = [];
    await page.fill('#theme-describe-text', 'a gold worm turning in the dark');
    await page.click('#theme-describe button[type=submit]');
    await page.waitForSelector('#theme-draft .td-name >> text=The Gold Worm', { timeout: 30000 });
    await page.waitForSelector('#theme-describe-more', { state: 'visible' });
    assert.equal(T.sql(gw, 'SELECT theme_json FROM worlds WHERE id = 1')[0].theme_json, null, 'nothing is live');
    assert.equal(await page.inputValue('#theme-describe-text'), 'a gold worm turning in the dark');
    const frame = page.frameLocator('#theme-frame');
    await frame.locator('.hero-emblem').waitFor();
    await frame.locator('.hero h1').waitFor();
    await page.locator('#theme-describe').scrollIntoViewIfNeeded();
    await page.waitForTimeout(600);
    await T.shot(page, `th14-draft-${w}`);
    await contained(page, `described ${w}`);
    said.length = 0;
    answers = [JSON.stringify(Object.assign({}, CHOICES, { name: 'Deeper', base: 'light' }))];
    await page.click('#theme-describe [data-change=darker]');
    await page.waitForSelector('#theme-draft .td-name >> text=Deeper', { timeout: 30000 });
    const prompt = JSON.stringify(said[0]);
    assert.ok(prompt.includes('darker') && prompt.includes('emblem: ouroboros'), prompt.slice(0, 400));
    answers = [DRAWING];
    await page.click('#theme-describe [data-draw]');
    await page.waitForSelector('#theme-describe-status >> text=The emblem was drawn.', { timeout: 30000 });
    await page.waitForSelector('#theme-editor[data-ready]');
    await page.frameLocator('#theme-frame').locator('.hero-emblem-layer--0').waitFor();
    await page.evaluate(() => (document.querySelector('.theme-preview').offsetParent ? document.querySelector('.theme-preview') : document.getElementById('theme-describe')).scrollIntoView());
    await page.waitForTimeout(600);
    await T.shot(page, `th14-drawn-${w}`);
    await contained(page, `drawn ${w}`);
    // a model that draws a script twice: the emblem stays and the page says so
    answers = ["<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><script>1</script></svg>", "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><script>1</script></svg>"];
    await page.click('#theme-describe [data-draw]');
    await page.waitForSelector('#theme-describe-status >> text=stays as it was', { timeout: 30000 });
    await page.click('#theme-draft .btn-cancel');
    await page.waitForLoadState('load');
    assert.equal(T.sql(gw, 'SELECT COUNT(*) AS n FROM world_theme_drafts')[0].n, 0);
    // the prompt for a chat AI
    await page.click('.theme-chat summary');
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await page.click('#theme-prompt-copy');
    await page.waitForSelector('#theme-prompt-said >> text=Copied.');
    assert.match(await page.evaluate(() => navigator.clipboard.readText()), /nd-theme/);
    await contained(page, `prompt ${w}`);
    await T.shot(page, `th16-prompt-${w}`);
    await page.context().close();
  }
});

// the leftover of pass 8: the "Get started" card of an empty world is painted a fixed dark grey, and the accent as text must read on it
test('a red accent reads on the fixed grey cards of an empty world', { skip: pre.skip }, async () => {
  T.sql(gw, 'DELETE FROM entities');
  T.sql(gw, "UPDATE worlds SET theme_json = NULL, accent = '#d03030' WHERE id = 1");
  for (const w of [1280, 360]) {
    const page = await T.openLook(browser, gw, { name: 'r', w, h: 800, theme: '' });
    await page.goto('/');
    await page.waitForSelector('.getting-started h2');
    const bad = (await page.evaluate(T.walk)).bad.filter((b) => /getting-started|quick-link|home-welcome/.test(b));
    assert.deepEqual(bad, []);
    const c = await page.$eval('.getting-started h2', (e) => [getComputedStyle(e).color, getComputedStyle(e.closest('.getting-started')).backgroundColor]);
    assert.ok(T.ratio(c[0], c[1]) >= 4.5, c.join(' on '));
    await T.shot(page, `left-getstarted-${w}`);
    await contained(page, `get started ${w}`);
    await page.context().close();
  }
});
