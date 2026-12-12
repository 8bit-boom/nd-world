// The Workbench chat's Markdown: everything the model (or a source) says is escaped, citations become chips, lists and code work.
const test = require('node:test');
const assert = require('node:assert');
require('../../../static/js/workbench-markdown.js');
const md = globalThis.wbChatMarkdown;

test('HTML in an answer is shown, never run', () => {
  const h = md('<img src=x onerror=alert(1)> and <script>alert(2)</script>');
  assert.ok(!h.includes('<img') && !h.includes('<script'), h);
  assert.ok(h.includes('&lt;img') && h.includes('&lt;script&gt;'));
});

test('links are only http(s) or on this site', () => {
  assert.ok(md('[ok](https://example.com/a)').includes('href="https://example.com/a"'));
  assert.ok(md('[ok](/entity/4)').includes('href="/entity/4"'));
  assert.ok(!md('[bad](javascript:alert(1))').includes('href='), 'a javascript: address is not a link');
});

test('citations become chips that carry the passage', () => {
  const h = md('The Guild is funded by salt barons [S1, S2].', [{ id: 'S1', title: 'Iron Guild', excerpt: 'funded by salt', url: '/entity/9' }, { id: 'S2', title: 'Brindle', excerpt: 'a town' }]);
  assert.ok(h.includes('data-cite="S1"') && h.includes('href="/entity/9"') && h.includes('funded by salt'), h);
  assert.ok(h.includes('data-cite="S2"'));
  assert.ok(md('see [S3]', []).includes('data-cite="S3"'), 'an unknown citation is still a chip, just without a passage');
});

test('headings, lists, bold, code and quotes', () => {
  const h = md('## Title\n\n- one\n- **two**\n\n1. a\n2. b\n\n`x` and *y*\n\n> quote\n\n```\ncode <b>\n```');
  for (const needle of ['<h4>Title</h4>', '<ul><li>one</li><li><strong>two</strong></li></ul>', '<ol><li>a</li><li>b</li></ol>', '<code>x</code>', '<em>y</em>', '<blockquote>quote</blockquote>', '<pre><code>code &lt;b&gt;</code></pre>']) {
    assert.ok(h.includes(needle), needle + ' in ' + h);
  }
});
