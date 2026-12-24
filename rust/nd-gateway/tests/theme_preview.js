'use strict';
// The pure parts of the theme preview (TH-12) and the service worker's rule for it. Run: node --test rust/nd-gateway/tests/theme_preview.js
const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const P = require(path.resolve(__dirname, '../../../static/js/theme-preview.js'));
const SW = require(path.resolve(__dirname, '../../../static/sw.js'));

const HERE = 'http://h/?as=player&theme_preview=1&pv_look=light&w=one';

test('links of a previewed page keep the preview parameters', () => {
  assert.equal(P.previewUrl('/entity/5', HERE), '/entity/5?theme_preview=1&pv_look=light&w=one');
  assert.equal(P.previewUrl('/search?q=a', HERE), '/search?q=a&theme_preview=1&pv_look=light&w=one');
  assert.equal(P.previewUrl('/kind/item?w=two', HERE), '/kind/item?w=two&theme_preview=1&pv_look=light');
  assert.equal(P.previewUrl('/#top', 'http://h/kind/item?theme_preview=1'), '/?theme_preview=1#top');
});

test('other sites, bare anchors and non-pages are left alone', () => {
  for (const href of ['https://elsewhere.test/x', '//elsewhere.test/x', 'javascript:alert(1)', 'mailto:a@b.c', '#main-content']) assert.equal(P.previewUrl(href, HERE), null, href);
});

test('the frame address and size', () => {
  assert.equal(P.frameUrl('/?as=player', 'dark', 'my world', 7), '/?as=player&w=my+world&theme_preview=1&pv_look=dark&pv_v=7');
  assert.deepEqual(P.frameSize('desktop', 640), { w: 1280, h: 800, scale: 0.5 });
  assert.deepEqual(P.frameSize('phone', 900), { w: 390, h: 740, scale: 1 });
});

test('the service worker keeps no preview', () => {
  assert.equal(SW.route('GET', '/characters/3', 'navigate', ''), 'page');
  assert.equal(SW.route('GET', '/characters/3', 'navigate', '?theme_preview=1'), null);
  assert.equal(SW.route('GET', '/static/style.css', 'no-cors', '?v=1&theme_preview=1'), null);
});
