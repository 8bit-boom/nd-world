// The Web feature in a browser: the settings panel under Answer settings, the Web switch and what is shown under an answer, in all eight layouts.
// The "internet" is a local server; `.test` names reach it through ND_WEB_TEST_DNS, which only debug builds have.
'use strict';
const http = require('node:http');
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser, net;
const asked = [];
const DESK = { name: 'desktop', width: 1440, height: 900, scheme: 'dark' };
const PHONE = { name: 'phone', width: 390, height: 844, scheme: 'light' };

function internet() {
  const server = http.createServer((req, res) => {
    asked.push(req.headers.host + req.url);
    const send = (type, body) => { res.writeHead(200, { 'content-type': type }); res.end(body); };
    if (req.url.startsWith('/api.php')) return send('application/json', JSON.stringify({ query: { search: [{ title: 'Guild charter', snippet: 'charters' }] } }));
    return send('text/html', '<html><head><title>A guild charter with a rather long title that has to wrap on a small phone screen</title></head><body><p>Guild charters were sealed with green wax.</p></body></html>');
  });
  return new Promise((r) => server.listen(0, '127.0.0.1', () => r(server)));
}

before(async () => {
  if (pre.skip) return;
  net = await internet();
  process.env.ND_WEB_TEST_DNS = 'library.test=127.0.0.1:' + net.address().port;
  studio = await W.startChatStudio();
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
  if (net) { net.closeAllConnections(); net.close(); }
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

async function open(look, layout, name, lang) {
  studio.reset();
  studio.push({ match: 'You write web search queries', reply: 'guild charter seals', repeat: true });
  studio.setFallback('Sealed with green wax [W1].');
  const page = await W.openLook(browser, gw, look);
  const mode = look.width <= 760 ? 'phone' : 'desktop';
  await page.addInitScript(([key, v, l]) => { localStorage.setItem(key, v); if (l) document.cookie = 'nd_lang=' + l + '; path=/'; }, ['nd-wb-layout-' + mode, layout, lang || '']);
  const pid = await W.makeProject(page, gw.base, name);
  await W.openWorkbench(page, pid);
  await page.waitForFunction((v) => document.documentElement.getAttribute('data-wb-layout') === v, layout);
  return { page, pid };
}

async function noSidewaysScroll(page) {
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, 'sideways scroll ' + JSON.stringify(o));
  assert.deepEqual(o.wide, []);
}

test('off at first; the GM turns it on, adds a site and searches it', { skip: pre.skip }, async () => {
  const { page } = await open(PHONE, 'classic', 'Web setup');
  assert.equal(await page.locator('#wb-web-mode').isVisible(), false);
  await reach(page, '#wb-web > summary');
  await page.click('#wb-web > summary');
  assert.equal(await page.isChecked('#wb-web-enabled'), false);
  await page.click('#wb-web-enabled');
  await page.waitForFunction(() => !document.getElementById('wb-web-mode').hidden);
  await page.click('.wb-web-group[data-group="ai"] > summary');
  assert.match(await page.textContent('[data-domain="github.com"]'), /api\.github\.com.*GitHub API/s);
  assert.match(await page.textContent('[data-domain="unsloth.ai"]'), /only direct links are read/);
  await page.fill('#wb-web-add-domain', 'https://library.test/some/page');
  await page.click('#wb-web-add');
  await page.waitForSelector('[data-domain="library.test"]');
  await noSidewaysScroll(page);
  await W.shot(page, 'web-panel-phone');
  // a default that is removed can be brought back
  await page.click('.wb-web-group[data-group="info"] > summary');
  await page.click('[data-domain="britannica.com"] .wb-web-head button');
  await page.waitForSelector('[data-domain="britannica.com"]', { state: 'detached' });
  await page.click('#wb-web-restore');
  await page.waitForSelector('[data-domain="britannica.com"]', { state: 'attached' });
  await page.fill('#wb-web-try', 'http://library.test/page');
  await page.click('#wb-web-try-run');
  await page.waitForFunction(() => /green wax/.test(document.getElementById('wb-web-try-out').textContent));
  assert.deepEqual(page.__problems, []);
  await page.context().close();
});

const LAYOUTS = [[DESK, ['classic', 'focus', 'studio', 'compact']], [PHONE, ['classic', 'menu', 'bottom', 'reader']]];
for (const [look, layouts] of LAYOUTS) {
  for (const layout of layouts) {
    test('the Web switch, a cited answer and what was read, ' + look.name + ' ' + layout, { skip: pre.skip }, async () => {
      const { page } = await open(look, layout, 'Web ' + look.name + ' ' + layout);
      const api = (url, data) => page.request.post(gw.base + '/api/ai/web' + url, { data });
      await api('', { enabled: true });
      await api('/sites', { domain: 'library.test', search: 'mediawiki' });
      // only the local site, so that nothing outside this machine is asked
      for (const s of (await (await page.request.get(gw.base + '/api/ai/web')).json()).sites) await api('/sites/' + s.id, s.domain === 'library.test' ? { enabled: true, search: 'mediawiki' } : { enabled: false });
      await page.reload();
      await page.waitForFunction(() => window.wbWeb && window.wbWeb.enabled() && !document.getElementById('wb-web-mode').hidden);
      await reach(page, '#wb-web-mode');
      if ((await page.getAttribute('#wb-web-mode', 'aria-pressed')) !== 'true') await page.click('#wb-web-mode');
      await noSidewaysScroll(page);
      await page.keyboard.press('Escape');
      await page.fill('#wb-chat-input', 'How were guild charters sealed?');
      await page.click('#wb-chat-send');
      await page.waitForSelector('.wb-web-used', { timeout: 20000 });
      await page.waitForSelector('#wb-chat-send:not([disabled])');
      assert.match(await page.textContent('.wb-web-used > summary'), /From the web\. Pages read: 1/);
      await page.click('.wb-web-used > summary');
      assert.match(await page.textContent('.wb-web-used'), /guild charter seals[\s\S]*\[W1\][\s\S]*rather long title/);
      assert.equal(await page.getAttribute('.wb-msg-body a.wb-cite[data-cite="W1"]', 'href'), 'http://library.test/index.php?title=Guild_charter');
      await noSidewaysScroll(page);
      await W.shot(page, 'web-answer-' + look.name + '-' + layout);
      assert.ok(asked.every((a) => a.startsWith('library.test')), asked.join('\n'));
      assert.deepEqual(page.__problems, []);
      await page.context().close();
    });
  }
}

test('the panel speaks Russian', { skip: pre.skip }, async () => {
  const { page } = await open(DESK, 'classic', 'Web ru', 'ru');
  await reach(page, '#wb-web > summary');
  await page.click('#wb-web > summary');
  await page.waitForFunction(() => /Разрешённые сайты/.test(document.getElementById('wb-web').textContent));
  assert.match(await page.textContent('#wb-web'), /Поисковики/);
  await page.context().close();
});
