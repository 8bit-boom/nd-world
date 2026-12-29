// The Workbench Markdown renderer: GFM tables of every shape, lists, links, rules, charts, injection and streaming input.
const test = require('node:test');
const assert = require('node:assert');
require('../../../static/js/workbench-chart.js');
const M = require('../../../static/js/workbench-markdown.js');
const md = M.render;
const count = (h, re) => (h.match(re) || []).length;

test('a table with leading and trailing pipes', () => {
  const h = md('| Name | Value |\n|---|---|\n| Health | 5 |\n| Stamina | 7 |');
  assert.ok(h.includes('<table>') && h.includes('<th scope="col">Name</th>') && h.includes('<td>Stamina</td>'), h);
  assert.equal(count(h, /<tr>/g), 3);
  assert.ok(h.includes('class="wb-tbl-scroll"') && h.includes('data-wb-act="copy-md"') && h.includes('data-wb-act="csv"') && h.includes('data-wb-act="chart"') && h.includes('data-wb-act="expand"'));
});

test('screenshot-like input: no blank line before the table, empty first header cell, citations in cells', () => {
  const h = md('Here are the numbers:\n| | Value | Source |\n|---|---|---|\n| Health / Stamina | 5 Health, 6 Stamina | [S5] |\n| Speed | 30 ft | [S2, S3] |\nAnd then text.');
  assert.ok(h.startsWith('<p>Here are the numbers:</p><div class="wb-tbl"'), h);
  assert.ok(h.includes('data-cite="S5"') && h.includes('data-cite="S3"'), h);
  assert.ok(h.endsWith('<p>And then text.</p>'), 'a line without a pipe ends the table: ' + h.slice(-60));
  assert.equal(count(h, /<th /g), 3);
});

test('no leading or trailing pipes, alignment row, short and long rows', () => {
  const h = md('a | b | c\n:--|:-:|--:\n1 | 2\n4 | 5 | 6 | 7');
  assert.ok(h.includes('<th scope="col" class="wb-al-l">a</th>') && h.includes('class="wb-al-c">b</th>') && h.includes('class="wb-al-r">c</th>'), h);
  assert.equal(count(h, /<td/g), 6, 'short rows are padded and long rows cut to the header width');
});

test('escaped pipes, code, bold, italic and strikethrough inside cells', () => {
  const h = md('| x | y |\n|---|---|\n| a \\| b | `c` **d** *e* ~~f~~ |');
  assert.ok(h.includes('<td>a | b</td>'), h);
  assert.ok(h.includes('<code>c</code> <strong>d</strong> <em>e</em> <del>f</del>'), h);
});

test('not a table: no delimiter row, or a count mismatch', () => {
  assert.ok(!md('a | b\nplain text').includes('<table'));
  assert.ok(!md('a | b | c\n---|---\n1|2|3').includes('<table'));
  assert.ok(!md('Title\n---').includes('<table'));
  assert.ok(md('Title\n---').includes('<hr>'));
});

test('a table inside a list item and in a quote', () => {
  assert.ok(md('- item\n  | a | b |\n  |---|---|\n  | 1 | 2 |').includes('<table>'));
  assert.ok(md('> | a | b |\n> |---|---|\n> | 1 | 2 |').includes('<blockquote><div class="wb-tbl"'));
});

test('table data for the toolbar: CSV, TSV, Markdown, injection-safe', () => {
  const rows = [['Name', 'Note'], ['a, "b"', '=SUM(A1)'], ['**bold** [S1]', 'x\ty'], ['5', '-3']];
  assert.equal(M.tableCsv(rows), 'Name,Note\r\n"a, ""b""",\'=SUM(A1)\r\nbold [S1],x\ty\r\n5,-3\r\n');
  assert.equal(M.tableTsv(rows), 'Name\tNote\na, "b"\t=SUM(A1)\nbold [S1]\tx y\n5\t-3\n');
  assert.equal(M.tableMd([['a', 'b'], ['x|y', '1']], ['', 'r']), '| a | b |\n| --- | ---: |\n| x\\|y | 1 |\n');
  const h = md('| a | b |\n|---|---|\n| 1 | 2 |');
  const data = JSON.parse(/data-table="([^"]*)"/.exec(h)[1].replace(/&quot;/g, '"').replace(/&amp;/g, '&'));
  assert.deepEqual(data.rows, [['a', 'b'], ['1', '2']]);
});

test('streaming: a half-written table, a half delimiter row, a half chart', () => {
  assert.ok(md('| a | b |\n|---|---|\n| 1 | 2 |\n| 3 |').includes('<table>'));
  assert.ok(md('| a | b | c |\n|---|').includes('<table>'), 'a delimiter row cut off at the end of the text is a table already');
  assert.ok(!md('| a | b | c |\n|---|\nmore').includes('<table>'));
  assert.ok(md('```chart\n{"type":"bar","labels":["a","b"],"ser').includes('wb-chart-pending'));
  assert.doesNotThrow(() => { const t = '| a | b |\n|---|---|\n| **x | `y\n```chart\n{"type":"pie","labels":["a"],"series":[{"values":[1]}]}\n```\n- [ ] t'; for (let i = 0; i <= t.length; i++) md(t.slice(0, i), []); });
});

test('lists: nested, mixed, ordered start, tasks, loose items', () => {
  const h = md('- a\n  - b\n    1. c\n    2. d\n  - e\n- f\n\n3. x\n4. y\n\n- [x] done\n- [ ] todo\n\n1. one\n\n2. two');
  assert.ok(h.includes('<ul><li>a<ul><li>b<ol><li>c</li><li>d</li></ol></li><li>e</li></ul></li><li>f</li></ul>'), h);
  assert.ok(h.includes('<ol start="3"><li>x</li><li>y</li></ol>'), h);
  assert.ok(h.includes('<li class="wb-task"><input type="checkbox" disabled checked aria-label="done"> done</li>') && h.includes('<input type="checkbox" disabled aria-label="not done"> todo'), h);
  assert.ok(h.includes('<ol><li>one</li><li>two</li></ol>'), h);
  assert.ok(md('1. a\n  - b').includes('<li>a<ul><li>b</li></ul></li>'), 'two-space child under a numbered item');
});

test('horizontal rules and headings', () => {
  assert.ok(md('a\n\n---\n\nb').includes('<hr>') && md('***').includes('<hr>') && md('- - -').includes('<hr>'));
  assert.ok(md('# T\n## U').includes('<h3>T</h3><h4>U</h4>'));
});

test('links: http, https, mailto and this site only; no javascript or data', () => {
  assert.ok(md('[a](https://x.org/p?q=1&r=2)').includes('href="https://x.org/p?q=1&amp;r=2" target="_blank" rel="noopener noreferrer"'));
  assert.ok(md('[m](mailto:a@b.co)').includes('href="mailto:a@b.co"'));
  for (const bad of ['javascript:alert(1)', 'JaVaScRiPt:alert(1)', 'data:text/html,x', '//evil.com', 'vbscript:x', ' javascript:alert(1)']) {
    assert.ok(!md('[x](' + bad + ')').includes('href='), bad);
  }
  assert.ok(md('see https://example.com/a.').includes('<a href="https://example.com/a" '));
  assert.ok(!md('![pic](https://x.org/i.png)').includes('<img'), 'images are dropped to their alt text');
});

test('injection: raw HTML, attributes, fences and cells stay inert', () => {
  const evil = ['<script>alert(1)</script>', '<img src=x onerror=alert(1)>', '"><svg onload=alert(1)>', '[x](https://a.b" onmouseover="alert(1))'];
  for (const e of evil) {
    for (const t of [e, '| a | b |\n|---|---|\n| ' + e + ' | ' + e + ' |', '- ' + e, '> ' + e, '# ' + e, '**' + e + '**', '```chart\n' + e + '\n```', '| ' + e + ' | b |\n|---|---|\n| 1 | 2 |']) {
      const h = md(t, [{ id: 'S1', title: e, excerpt: e }]);
      assert.ok(!/<script|<img|<iframe|<[a-z][^>]*\son\w+\s*=/i.test(h.replace(/="[^"]*"/g, '=""')), t + ' => ' + h);
    }
  }
  const h = md('[S1]', [{ id: 'S1', title: '"><b>x', excerpt: 'y', url: 'javascript:alert(1)' }]);
  assert.ok(!h.includes('<b>x'), h);
});

test('code fences: language class, tildes, folded script blocks, an unclosed fence', () => {
  assert.ok(md('```js\nlet a = "<b>";\n```').includes('<pre><code class="language-js">let a = &quot;&lt;b&gt;&quot;;'));
  assert.ok(md('~~~\nx\n~~~').includes('<pre><code>x</code></pre>'));
  assert.ok(md('```\nopen <i>').includes('<pre><code>open &lt;i&gt;</code></pre>'));
});

test('chart blocks render a figure with a toolbar; bad specs give an error box', () => {
  const good = md('```chart\n{"type":"bar","title":"HP","labels":["a","b"],"series":[{"name":"s","values":[1,2]}]}\n```', [], { pid: 7 });
  assert.ok(good.includes('<figure class="wb-chart"') && good.includes('<svg ') && good.includes('data-pid="7"') && good.includes('data-wb-act="png"') && good.includes('data-wb-act="save"'), good);
  assert.ok(!md('```chart\n{"type":"bar","labels":["a"],"series":[{"values":[1]}]}\n```').includes('data-wb-act="save"'), 'no project, no save button');
  const bad = md('```chart\n{"type":"wat","series":[]}\n```');
  assert.ok(bad.includes('wb-chart-err') && bad.includes('Unknown chart type'), bad);
  assert.ok(md('```chart\nnot json\n```').includes('wb-chart-err'));
});

test('everything from the old renderer still works: file chips and script folds', () => {
  globalThis.wbFiles = require('../../../static/js/workbench-files.js');
  const h = md('Done.\n[[file:3|a.pdf|pdf|2048]]\n```nd-script\nprint(1)\n```\n```nd-output\n1\n```', [], { pid: 5 });
  assert.ok(h.includes('class="wb-file"') && h.includes('/files/3/download') && h.includes('<summary>Script</summary>') && h.includes('<summary>Script output</summary>'), h);
});

test('a script that prints a chart spec gets the chart drawn below its folded output', () => {
  globalThis.wbFiles = require('../../../static/js/workbench-files.js');
  const spec = '{"type":"bar","labels":["a","b"],"series":[{"name":"s","values":[1,2]}]}';
  const h = md('```nd-script\nprint(1)\n```\n```nd-output\n' + spec + '\n```', [], { pid: 3 });
  assert.ok(h.includes('<summary>Script output</summary>') && h.includes('<figure class="wb-chart"'), h);
  assert.ok(!md('```nd-output\n{"a": 1}\n```').includes('<figure'), 'other JSON output is just output');
});

test('an nd-ask fence never shows its JSON', () => {
  const closed = md('I need a choice.\n```nd-ask\n{"questions": [{"question": "Which?", "options": ["a", "b"]}]}\n```\n');
  assert.ok(closed.includes('I need a choice.') && !closed.includes('questions') && !closed.includes('<pre'), closed);
  const open = md('I need a choice.\n```nd-ask\n{"questions": [{"quest');
  assert.ok(open.includes('wb-ask-pending') && open.includes('The AI is preparing questions') && !open.includes('quest"'), open);
});

test('a stats draft chip opens the entity page at that draft', () => {
  const html = M.render('Done.\n\n[[stats:7|Cistern Widow|601]]', [], {});
  assert.match(html, /class="wb-stats-chip"/);
  assert.match(html, /href="\/entity\/601#ai-stats=7"/);
  assert.match(html, /Statistics drafted for Cistern Widow/);
  // hostile text stays text
  const bad = M.render('[[stats:7|<img src=x onerror=alert(1)>|601]]', [], {});
  assert.ok(!bad.includes('<img'), bad);
});

test('an nd-text fence is a paste block with Copy and Put into; notes have no buttons; a streaming one has none yet', () => {
  global.wbPaste = require('../../../static/js/workbench-paste.js');
  const M = require('../../../static/js/workbench-markdown.js');
  const h = M.render('```nd-text field: summary\nA pit **[Proposed]** under Lattis [S1] <b>x</b>.\nSecond line.\n```\n\n```nd-text field: notes\nWho owns it?\n```\n\n```nd-text field: description\nstill writ', []);
  assert.match(h, /<div class="wb-paste" data-field="summary">/);
  assert.match(h, /A pit under Lattis &lt;b&gt;x&lt;\/b&gt;\.\nSecond line\./, 'cleaned, escaped, line breaks kept');
  assert.match(h, /data-paste="copy"[^]*data-paste="put"/);
  assert.match(h, /wb-paste-notes[^]*Notes for you \(not part of the text\)/);
  assert.equal((h.match(/data-paste="put"/g) || []).length, 1, 'only the closed non-notes block has buttons');
  assert.match(h, /wb-paste-live/);
  delete global.wbPaste;
});

test('a staged-draft chip has Review, Create and Discard; the flag shows a badge; hostile text stays text', () => {
  const html = M.render('Made it.\n\n[[draft:12|Brokk Anvilhand|character|dup]]', [], {});
  assert.match(html, /class="wb-draft-chip" data-cid="12"/);
  assert.match(html, /Brokk Anvilhand/);
  assert.match(html, /possible duplicate/);
  for (const act of ['review', 'apply', 'discard']) assert.ok(html.includes('data-act="' + act + '"'), act);
  const upd = M.render('[[draft:3|Iron Guild|organization|upd]]', [], {});
  assert.match(upd, /changes an existing entity/);
  assert.match(upd, /Apply change/);
  const plain = M.render('[[draft:4|Ana|character|]]', [], {});
  assert.ok(!plain.includes('wb-draft-badge'), plain);
  const bad = M.render('[[draft:7|<img src=x onerror=alert(1)>|<b>x</b>|]]', [], {});
  assert.ok(!bad.includes('<img') && !bad.includes('<b>'), bad);
  // not a draft chip: the id must be digits
  assert.ok(!M.render('[[draft:abc|X|character|]]', [], {}).includes('wb-draft-chip'));
  // a draft that was not staged is plain text with its reason
  assert.match(M.render('[draft not staged: an entity needs a name]', [], {}), /an entity needs a name/);
});

test('a code or text block can be copied; a block still being written has no button yet', () => {
  const h = md('```text\na very long image prompt <x>\n```');
  assert.ok(h.startsWith('<div class="wb-code"><button type="button" class="wb-code-copy" data-code="copy">Copy</button><pre><code class="language-text">a very long image prompt &lt;x&gt;</code></pre></div>'), h);
  assert.ok(!md('```\nopen').includes('wb-code-copy'));
  const css = require('node:fs').readFileSync(require('node:path').join(__dirname, '../../../static/css/md-viz.css'), 'utf8');
  assert.match(css, /\.wb-code pre \{[^}]*white-space: pre-wrap/);
});

test('a quoted block (an image prompt) has a button that copies it; a quote inside it has none of its own', () => {
  const h = md('> a long prompt <x>\n> > inner');
  assert.ok(h.startsWith('<div class="wb-quote"><button type="button" class="wb-quote-copy" data-code="copy" title="Copy text" aria-label="Copy text"><svg '), h);
  assert.ok(h.includes('</svg></button><blockquote>'), h);
  assert.equal(h.split('wb-quote-copy').length, 2, h);
});
