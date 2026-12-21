// The Workbench page's phone layout rules that a browser test found missing (rust/nd-gateway/tests/browser/wb_questions.test.js):
// CI has no browser, so the rules themselves are checked here.
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const css = fs.readFileSync(path.join(__dirname, '../../../static/css/workbench.css'), 'utf8');

test('the one-column phone layout uses minmax(0,1fr) so a long project strip cannot widen the page', () => {
  const m = /@media \(max-width:760px\)\{([^}]*\}[^}]*)\}/.exec(css);
  assert.ok(m, 'the 760px block exists');
  assert.match(m[1], /\.wb-page\{grid-template-columns:minmax\(0,1fr\)/);
  assert.match(m[1], /\.wb-side\{[^}]*min-width:0/);
});

test('the text boxes on a question card follow the theme instead of the browser white', () => {
  assert.match(css, /\.wb-ask input\[type="text"\]\{[^}]*background:var\(--bg\)[^}]*color:var\(--text\)/);
});

test('the AI stats dialogs keep their centring margin and padding (the global reset zeroes both) and style their own text boxes', () => {
  const main = fs.readFileSync(path.join(__dirname, '../../../static/style.css'), 'utf8');
  assert.match(main, /\.nd-stats\{[^}]*margin:auto;padding:/);
  assert.match(main, /\.nd-stats input:not\(\[type="checkbox"\]\)[^{]*\{[^}]*background:var\(--bg\)/);
});

test('the pages that open the stats dialog also load the stylesheet of the question card inside it', () => {
  for (const f of ['assets/templates/entities/detail.html', 'assets/templates/campaign_room.html']) {
    const html = fs.readFileSync(path.join(__dirname, '../../..', f), 'utf8');
    assert.match(html, /\/static\/css\/workbench\.css/, f);
  }
});

test('the Drafts & Changes list is not a small scroll box: no cap beats the 65vh rule for every "-list" box, and phone buttons are 44px', () => {
  assert.match(css, /\[data-wb-section\] #project-change-list\{max-height:none!important/);
  const html = fs.readFileSync(path.join(__dirname, '../../../assets/templates/workbench/_panels.html'), 'utf8');
  assert.ok(!/id="project-change-list"[^>]*max-height/.test(html), 'no inline max-height on the change list');
  assert.match(css, /@media \(max-width:600px\)\{\n\.wb-dr-btn,\.wb-dr-select\{min-height:44px/);
});

test('paste-ready blocks keep their line breaks, wrap long words and have 44px buttons on a phone', () => {
  assert.match(css, /\.wb-paste-text\{[^}]*white-space:pre-wrap[^}]*overflow-wrap:anywhere/);
  assert.match(css, /@media \(max-width:760px\)\{\.wb-paste-btn,\.wb-paste-opt\{min-height:44px/);
});
