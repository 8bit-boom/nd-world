// The owner: Qwen3.8 27B does not work with "Ask me first". The card comes from a request of its own, and there is one even when the model
// answers straight away, keeps its questions in its thoughts, or writes something unreadable. Desktop and phone, with the qwen3.8 27B model id.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const W = require('./wb_harness.js');

const pre = W.prerequisites();
let studio, gw, browser;
const MODEL = 'unsloth/Qwen3.8-27B-GGUF';
const GOOD = { questions: [{ question: 'Which side of the gate matters?', options: [{ label: 'Its tax', description: '' }, { label: 'Its guard', description: '' }] }] };
const DIRECT = 'The north gate belongs to the Iron Guild.';
const SCENARIOS = {
  asks: { reply: JSON.stringify(GOOD) },
  'answers straight away': { reply: DIRECT },
  'thinks only': { choice: { message: { content: '', reasoning_content: '```nd-ask\n{"questions":[]}\n```' }, finish_reason: 'stop' } },
  'broken json': { reply: '```nd-ask\n{"questions": [{"question": "Which' },
};

before(async () => {
  if (pre.skip) return;
  studio = await W.startChatStudio([], MODEL);
  gw = await W.startWorld(studio);
  browser = await W.launch(pre.pw);
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

for (const look of W.LOOKS) {
  test('"Ask me first" always gives a card, ' + look.name, { skip: pre.skip }, async () => {
    const page = await W.openLook(browser, gw, look);
    for (const [name, script] of Object.entries(SCENARIOS)) {
      studio.reset();
      studio.push(Object.assign({ match: 'Ask now', repeat: true }, script));
      studio.setFallback(DIRECT);
      // a project of its own, so each scenario starts with an empty chat
      await W.openWorkbench(page, await W.makeProject(page, gw.base, 'Ask ' + look.name + ' ' + name));
      if ((await page.getAttribute('#wb-ask-first', 'aria-pressed')) !== 'true') await page.click('#wb-ask-first');
      await page.fill('#wb-chat-input', 'Who rules the north gate? ' + name);
      await page.click('#wb-chat-send');
      const card = page.locator('.wb-ask').last();
      await card.locator('input[type=radio], input[type=checkbox]').first().waitFor({ state: 'attached', timeout: 20000 });
      const text = await page.locator('#wb-chat-log').innerText();
      assert.ok(!text.includes('belongs to the Iron Guild'), name + ': nothing is answered before the card: ' + text);
      assert.match(text, name === 'asks' ? /Which side of the gate matters/ : /general ones/, name);
      assert.ok(studio.requests.every((r) => r.model === MODEL && r.chat_template_kwargs && r.chat_template_kwargs.enable_thinking === false), name + ': no thinking for the questions');
      const o = await W.overflow(page);
      assert.ok(o.scrollWidth <= o.clientWidth + 1, name + ': sideways scroll ' + JSON.stringify(o));
      await W.shot(page, 'ask-first-' + look.name + '-' + name);
    }
    assert.deepEqual(page.__problems, []);
  });
}
