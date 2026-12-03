// Pictures open at full resolution by default (opting out is remembered per browser), and a thumbnail carrying data-full opens the lightbox in every window.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');

test('the lightbox loads the original unless this browser opted out', () => {
  const src = fs.readFileSync('static/js/nd-base-lightbox.js', 'utf8');
  assert.match(src, /getItem\(PREF\) !== "0"/, 'unset means full size');
  assert.match(src, /catch \(e\) \{ return true; \}/, 'with no storage it is full size too');
  assert.match(src, /setItem\(PREF, box\.checked \? "1" : "0"\)/, 'unticking the box is remembered');
});

test('data-full thumbnails open the lightbox outside embedded windows too', () => {
  const src = fs.readFileSync('static/js/nd-lightbox-bridge.js', 'utf8');
  const click = src.indexOf("doc.addEventListener('click'");
  const embeddedBlock = src.indexOf('if (embedded) {');
  const embeddedEnd = src.indexOf('\n  }\n', embeddedBlock);
  assert.ok(click > embeddedEnd, 'the click handler sits outside the embedded-only block');
  assert.match(src, /\[data-nd-lightbox="off"\]/, 'a thumbnail can opt out');
});

test('the Workbench media list shows pictures that open full size', () => {
  const src = fs.readFileSync('static/js/workbench-panels.js', 'utf8');
  assert.match(src, /openLightbox\(item\.file_url/);
});

test('a failing display copy falls back to the original and loading is shown', () => {
  const src = fs.readFileSync('static/js/nd-base-lightbox.js', 'utf8');
  assert.match(src, /img\.onerror = /);
  assert.match(src, /lb-loading/);
});

test('pictures in written content open the lightbox on click', () => {
  const src = fs.readFileSync('static/js/nd-lightbox-bridge.js', 'utf8');
  assert.match(src, /\.rendered-md/);
  assert.match(src, /naturalWidth \|\| 0\) < 120/, 'icons and avatars are left alone');
});
