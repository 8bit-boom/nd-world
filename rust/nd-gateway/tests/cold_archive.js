// "Archive for cold storage" (static/js/cold-archive.js). Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const core = require('../../../static/js/cold-archive.js');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../..', p), 'utf8');

test('the size of the parts', () => {
  assert.equal(core.partSize('0', ''), 0);
  assert.equal(core.partSize('4096', ''), 4096);
  assert.equal(core.partSize('custom', '700'), 700);
  for (const bad of ['', '0', '-5', '1.5', 'x', '2000000']) assert.equal(core.partSize('custom', bad), null, bad);
});

test('the password is asked twice', () => {
  assert.ok(core.passwordsMatch('', '') && core.passwordsMatch('a b', 'a b'));
  assert.ok(!core.passwordsMatch('secret', 'secrte') && !core.passwordsMatch('secret', ''));
});

test('every text of the card has a translation', () => {
  const js = read('static/js/cold-archive.js');
  const html = read('assets/templates/export_hub.html');
  const card = html.slice(html.indexOf('id="cold-card"'), html.indexOf('<style>', html.indexOf('id="cold-card"')));
  const labels = [
    ...[...js.matchAll(/say\("([A-Z][^"]{2,})"/g)].map((m) => m[1]),
    ...[...card.matchAll(/>([A-Z🧊0-9][^<>{}]{2,})</g)].map((m) => m[1].replace(/^🧊 /, '').trim()),
  ];
  assert.ok(labels.length > 20, labels.length);
  for (const lang of ['ru', 'zh', 'ja', 'es', 'de', 'fr']) {
    const dict = JSON.parse(read(`static/i18n/${lang}.json`));
    assert.deepEqual([...new Set(labels.filter((l) => !dict[l]))], [], lang);
  }
});
