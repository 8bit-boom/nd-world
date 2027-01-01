// WB-24: "Make several…" in a real browser: the form under ✨ Create, a batch job that makes one GM-only draft per item, progress on the page, the drafts
// grouped under "Batch #N" in Drafts & Changes, and the job listed (with Continue when something is missing). 390x844 and 1280x800, light and dark.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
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

const one = (name, summary) => ({ entities: [{ name, kind: 'character', summary, body: name + ' sails with the harbour fleet and keeps a secret.' }] });

async function clean(page, what) {
  assert.deepEqual(page.__problems, [], what + ': console errors');
  const o = await W.overflow(page);
  assert.ok(o.scrollWidth <= o.clientWidth + 1, what + ': the page scrolls sideways ' + JSON.stringify(o));
  assert.deepEqual(o.wide, [], what + ': something is wider than the screen');
}

for (const look of W.LOOKS) {
  test('make several: the form, a two-item batch, progress, grouped drafts and the job line, ' + look.name, { skip: pre.skip }, async () => {
    studio.reset();
    const tag = look.name.replace(/[^a-z]/g, '');
    const [a, b] = ['Mara ' + tag, 'Tolliver ' + tag];
    // the third answer is for the first request of a batch that fails (nothing usable) so Continue shows up
    studio.push({ match: 'entry 1 of 2', reply: one(a, 'The harbour master.') }, { match: 'entry 2 of 2', reply: one(b, 'A net mender.') });
    const page = await W.openLook(browser, gw, look);
    const pid = await W.makeProject(page, gw.base, 'Batch ' + look.name);
    await W.openWorkbench(page, pid);
    // the button belongs to ✨ Create
    assert.equal(await page.locator('#wb-batch-open').isVisible(), false, 'hidden until ✨ Create is on');
    await page.click('#wb-create');
    await page.locator('#wb-batch-open').waitFor({ state: 'visible' });
    await page.fill('#wb-chat-input', 'two harbour NPCs, each with a secret');
    await page.click('#wb-batch-open');
    await page.locator('.wb-batch').waitFor();
    assert.equal(await page.locator('.wb-batch-brief').inputValue(), 'two harbour NPCs, each with a secret', 'the composer text is the brief');
    // validation is said inside the form
    await page.fill('.wb-batch-field input[type=number]', '13');
    await page.click('.wb-batch-go');
    assert.match(await page.locator('.wb-batch-status').innerText(), /1 to 12/);
    assert.equal(studio.requests.length, 0, 'nothing was sent');
    await page.fill('.wb-batch-field input[type=number]', '2');
    await page.locator('.wb-batch .wb-writer').waitFor({ state: 'visible' });
    assert.match(await page.locator('.wb-batch .wb-writer').innerText(), /Written by qwen-test\./);
    await W.shotOf(page, '.wb-batch', 'wb24-form-' + look.name);
    if (look.width < 600) {
      const small = await page.evaluate(() => [...document.querySelectorAll('.wb-batch button, .wb-batch input, .wb-batch select')].filter((e) => e.offsetParent && e.getBoundingClientRect().height < 43).map((e) => e.tagName + '.' + e.className));
      assert.deepEqual(small, [], 'every control of the form is at least 44px high on a phone');
    }
    await clean(page, look.name + ' form');
    await page.click('.wb-batch-go');
    await page.waitForFunction(() => /finished/.test((document.querySelector('.wb-batch-status') || {}).innerText || ''), null, { timeout: 30000 });
    assert.match(await page.locator('.wb-batch-status').innerText(), /2 of 2 made/);
    await W.shot(page, 'wb24-done-' + look.name);
    // the server made the drafts, GM-only, grouped by the batch
    const list = await (await page.request.get(gw.base + '/api/ai/projects/' + pid + '/changes')).json();
    assert.equal(list.changes.filter((c) => c.status === 'draft').length, 2);
    assert.ok(list.changes.every((c) => c.checks.batch), 'each draft remembers its batch');
    await page.goto('about:blank');
    await page.goto('/workbench?project=' + pid + '#changes');
    await page.locator('.wb-dr-card').first().waitFor({ state: 'visible' });
    assert.equal(await page.locator('.wb-dr-card').count(), 2);
    assert.match(await page.locator('.wb-dr-h').first().innerText(), /^batch #\d+ \(2\)/i);
    assert.match(await page.locator('.wb-dr-card').first().innerText(), /GM only/);
    await W.shotOf(page, '#project-change-list', 'wb24-drafts-' + look.name);
    await clean(page, look.name + ' drafts');
    // the job is on the list of jobs, finished
    await page.goto('about:blank');
    await page.goto('/workbench?project=' + pid + '#plan');
    await page.waitForFunction(() => /batch/.test((document.getElementById('project-job-list') || {}).innerText || ''));
    assert.match(await page.locator('#project-job-list').innerText(), /batch · .*2 of 2 made · finished/);
    assert.equal(await page.locator('#project-job-list button', { hasText: 'Continue' }).count(), 0, 'nothing is missing');
    await clean(page, look.name + ' jobs');
    await page.context().close();
  });
}

test('a batch with a missing item offers Continue, and Continue makes only that one', { skip: pre.skip }, async () => {
  studio.reset();
  studio.push({ match: 'entry 1 of 2', reply: one('Dara Quill', 'A clerk.') }, { match: 'entry 2 of 2', reply: { entities: [] }, repeat: true });
  const page = await W.openLook(browser, gw, W.LOOKS[0]);
  const pid = await W.makeProject(page, gw.base, 'Batch continue');
  const r = await page.request.post(gw.base + '/api/ai/projects/' + pid + '/batch', { data: { brief: 'two clerks', count: 2 } });
  assert.ok(r.ok(), await r.text());
  const jid = (await r.json()).job_id;
  await page.goto('/workbench?project=' + pid + '#plan');
  await page.waitForFunction(() => /1 of 2 made.*finished/.test((document.getElementById('project-job-list') || {}).innerText || ''), null, { timeout: 30000 });
  const cont = page.locator('#project-job-list button', { hasText: 'Continue' });
  await cont.waitFor();
  const before = studio.requests.length;
  studio.reset();
  studio.push({ match: 'entry 2 of 2', reply: one('Ewan Pike', 'A harbour clerk.') });
  await cont.click();
  await page.waitForFunction(() => /2 of 2 made.*finished/.test((document.getElementById('project-job-list') || {}).innerText || ''), null, { timeout: 30000 });
  assert.equal(studio.requests.length, 1, 'only the missing item was asked for again (before: ' + before + ')');
  assert.equal(await page.locator('#project-job-list button', { hasText: 'Continue' }).count(), 0);
  // the details list every item
  await page.locator('#project-job-list [data-job] span').first().click();
  assert.match(await page.locator('#project-job-list [data-details]').innerText(), /1\. Dara Quill[\s\S]*2\. Ewan Pike/);
  assert.equal(await page.locator('#project-job-list .wb-rerun').count(), 0, 'a batch has no Run again (it is not a playbook)');
  await W.shotOf(page, '#project-job-list', 'wb24-continue-desktop');
  assert.ok(jid > 0);
  await page.context().close();
});
