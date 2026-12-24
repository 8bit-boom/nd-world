// Settings > System > Studio > chat model memory: the profile's load presets in a real browser. A preset fills the fields (saved settings winning),
// nothing is loaded until Load is pressed and confirmed, and the load body is what the fields say. Run as in harness.js.
'use strict';
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const H = require('./harness.js');

const MODEL = 'unsloth/Qwen4-35B-A3B-GGUF';
const pre = H.prerequisites();
const loads = [];
let saved = null, studio, gw, browser;

before(async () => {
  if (pre.skip) return;
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const send = (status, obj) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(obj)); };
      if (req.url.startsWith('/v1/models')) return send(200, { data: [{ id: 'm' }] });
      if (req.url.startsWith('/api/inference/status')) return send(200, { active_model: MODEL, context_length: 32768, gpu_memory_mode: 'auto', parallel_slots: 1 });
      if (req.url.startsWith('/api/settings/openai-auto-switch/overrides')) return send(200, { overrides: {}, resolved: saved });
      if (req.url.startsWith('/api/inference/load')) { loads.push(JSON.parse(Buffer.concat(chunks).toString())); return send(200, { status: 'loaded', context_length: 32768 }); }
      send(404, { detail: 'no' });
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  studio = { url: 'http://127.0.0.1:' + server.address().port, stop: () => new Promise((r) => server.close(r)) };
  gw = await H.startGateway({ studioUrl: studio.url });
  browser = await H.launch(pre.pw, '/dev/null');
});
after(async () => {
  if (browser) await browser.close();
  if (gw) await gw.stop();
  if (studio) await studio.stop();
});

test('a preset fills the fields, saved settings win, and only Load loads', { skip: pre.skip }, async () => {
  const page = await H.openPage(browser, gw.base);
  await page.goto('/settings?tab=system');
  await page.evaluate(() => { document.getElementById('cl-card').open = true; });
  await page.locator('.cl-preset-auto').first().waitFor();
  assert.equal(await page.locator('.cl-preset-auto').count(), 3);
  assert.equal(await page.locator('.cl-preset-manual').count(), 0, 'no hand placement is known for this model');

  await page.getByRole('button', { name: /long/ }).click();
  await page.waitForFunction(() => !document.getElementById('cl-go').disabled && document.getElementById('cl-profile-est').textContent);
  const field = (id) => page.inputValue('#' + id);
  assert.deepEqual([await field('cl-mode'), await field('cl-ctx'), await field('cl-kv'), await field('cl-spec'), await field('cl-variant'), await page.isChecked('#cl-novis'), await page.isChecked('#cl-saved')],
    ['auto', '131072', 'q8_0', 'auto', 'UD-Q3_K_XL', true, true]);
  assert.match(await page.innerText('#cl-profile-est'), /Rough estimate/);
  assert.equal(loads.length, 0, 'filling a preset loads nothing');

  // the user saved a context and a manual placement for this model: they replace the preset's
  saved = { max_seq_length: 24576, gpu_memory_mode: 'manual', gpu_layers: 30, kv_cache_dtype: 'f16', disable_vision: false };
  await page.getByRole('button', { name: /balanced/ }).click();
  await page.waitForFunction(() => /Kept your own settings/.test(document.getElementById('cl-profile-saved').textContent) && !document.getElementById('cl-go').disabled);
  assert.deepEqual([await field('cl-mode'), await field('cl-layers'), await field('cl-ctx'), await field('cl-kv'), await page.isChecked('#cl-novis')], ['manual', '30', '24576', 'f16', false]);
  assert.equal(loads.length, 0);

  page.on('dialog', (d) => d.accept());
  await page.click('#cl-go');
  await page.waitForFunction(() => /lowered|✓/.test(document.getElementById('cl-status').textContent));
  assert.equal(loads.length, 1);
  assert.deepEqual([loads[0].model_path, loads[0].max_seq_length, loads[0].gpu_memory_mode, loads[0].gpu_layers, loads[0].use_saved_settings, loads[0].force_reload],
    [MODEL, 24576, 'manual', 30, true, undefined]);
  assert.deepEqual(page.__errors || [], []);
});
