// "What takes space" (static/js/space.js). Run: node --test rust/nd-gateway/tests/*.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const core = require('../../../static/js/space.js');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../..', p), 'utf8');

test('only what is there is listed as a possible saving', () => {
  assert.deepEqual(core.savings({ jpeg: 0, png: 0, preview: 0, wav_files: 0 }), []);
  const rows = core.savings({ jpeg: 2048, png: 0, preview: 1048576, wav_files: 0 });
  assert.deepEqual(rows.map((r) => [r[0], r[1]]), [['Previews the app can make again', '1.0 MB'], ['JPEG pictures, packed byte for byte', '2 KB']]);
});

test('every label of the card has a text in each built-in language', () => {
  const js = read('static/js/space.js');
  const html = read('assets/templates/export_hub.html');
  const card = html.slice(html.indexOf('id="space-card"'), html.indexOf('<style>', html.indexOf('id="space-card"')));
  const labels = [
    ...Object.values(core.KINDS),
    ...[...js.matchAll(/(?:el\("\w+",|textContent =|item\(|out\.push\(\[)\s*"([A-Z][^"]{2,})"/g)].map((m) => m[1]),
    ...core.savings({ jpeg: 1, png: 1, preview: 1, wav_files: 1 }).flatMap((r) => [r[0], r[2]]),
    ...[...card.matchAll(/>([A-Z📊][^<>{}]{2,})</g)].map((m) => m[1].replace(/^📊 /, '').trim()),
  ];
  assert.ok(labels.length > 30, labels.length);
  for (const lang of ['ru', 'zh', 'ja', 'es', 'de', 'fr']) {
    const dict = JSON.parse(read(`static/i18n/${lang}.json`));
    assert.deepEqual([...new Set(labels.filter((l) => !dict[l]))], [], lang);
  }
});

test('the warnings at lossy and deleting controls are translated', () => {
  const texts = [
    'Lowers quality: new pictures are saved at 90% quality and the uploaded file is deleted. This cannot be undone. Pictures already here are not changed.',
    'Same quality: the uploaded file is kept exactly as it is.',
    'Same quality: a PNG is saved as lossless WebP with exactly the same pixels when that is smaller, and the PNG file is not kept. Other pictures are kept exactly as uploaded.',
    'New pictures are currently saved at 90% quality and the uploaded file is deleted. Switch to lossless?',
    'This setting is saved but not used: animated pictures are kept exactly as they are uploaded.',
    'Lowers quality: the pictures of this world\'s entries, characters, maps, boards, albums and schematics are saved again at the chosen quality. The originals are moved aside and take space until you remove them; until then Undo puts them back. An original that something else still shows stays where it is.',
    'Lowers quality: new videos are re-encoded and the uploaded file is deleted. This cannot be undone. Videos already here are not changed.',
    'Backups older than this are deleted from the destination. This cannot be undone.',
    'Deletes the sound recordings of this session. The text stays. This cannot be undone.',
  ];
  const used = ['settings.html', 'import.html', 'video_library.html', 'auto_backup.html'].map((f) => read('assets/templates/' + f)).join('') + read('static/js/session-detail.js');
  for (const lang of ['ru', 'zh', 'ja', 'es', 'de', 'fr']) {
    const dict = JSON.parse(read(`static/i18n/${lang}.json`));
    for (const t of texts) {
      assert.ok(used.includes(t), t);
      assert.ok(dict[t], `${lang}: ${t}`);
    }
  }
});
