const test = require("node:test");
const assert = require("node:assert/strict");
const f = require("../../../static/js/workbench-files.js");

test("sizes read in B, KB and MB", () => {
  assert.equal(f.sizeLabel(512), "512 B");
  assert.equal(f.sizeLabel(2048), "2 KB");
  assert.equal(f.sizeLabel(3 * 1048576), "3.0 MB");
  assert.equal(f.sizeLabel(undefined), "0 B");
});

test("a file chip links to the GM-only download, and to a preview only where a browser can show the file", () => {
  const pdf = f.chip(11, { id: 5, name: "Gate tax.pdf", format: "pdf", size: 3456 });
  assert.match(pdf, /href="\/api\/ai\/projects\/11\/files\/5\/download" download/);
  assert.match(pdf, /files\/5\/view" target="_blank" rel="noopener"/);
  assert.match(pdf, /PDF · 3 KB/);
  // a chart made as svg is previewable (the server shows it sandboxed, never as a script)
  const svg = f.chip(11, { id: 7, name: "Goblins.svg", format: "svg", size: 2000 });
  assert.match(svg, /files\/7\/view" target="_blank" rel="noopener"/);
  const xlsx = f.chip(11, { id: 6, name: "m.xlsx", format: "xlsx", size: 10 });
  assert.doesNotMatch(xlsx, /view/);
});

test("names are escaped, and ids are forced to numbers", () => {
  const h = f.chip("11/../x", { id: "5/../..", name: '<img src=x onerror=alert(1)>"', format: "pdf", size: 1 });
  assert.doesNotMatch(h, /<img/);
  assert.match(h, /&lt;img/);
  assert.doesNotMatch(h, /\.\.\//);
});

test("the server's file line becomes a chip; other lines are left alone", () => {
  assert.match(f.fileLine(3, "[[file:12|Loot table.csv|csv|420]]"), /Loot table\.csv/);
  assert.equal(f.fileLine(3, "see [[file:12|a|pdf|1]] here"), null);
  assert.equal(f.fileLine(3, "[[file:x|a|pdf|1]]"), null);
});

test("script blocks are collapsed, output blocks open, other fences are not taken", () => {
  assert.match(f.fence("nd-script", "print(1<2)"), /<details class="wb-script"><summary>Script<\/summary>.*1&lt;2/);
  assert.match(f.fence("nd-output", "42"), /<details class="wb-script" open>/);
  assert.equal(f.fence("js", "x"), null);
  assert.equal(f.fence("", "x"), null);
});

test("the agent log shows the file and the script with its output", () => {
  const h = f.logHtml(11, { step: 2, action: "create_file", summary: "Created a.pdf", file: { id: 9, name: "a.pdf", format: "pdf", size: 100 } });
  assert.match(h, /2\. create_file — Created a\.pdf/);
  assert.match(h, /files\/9\/download/);
  const s = f.logHtml(11, { step: 1, action: "run_script", summary: "ok", script: { code: "print(6*7)", output: "42", ok: true } });
  assert.match(s, /<summary>Script<\/summary>.*print\(6\*7\).*42/s);
  assert.match(f.logHtml(11, { step: 1, action: "run_script", script: { code: "x", error: "boom", ok: false } }), /Script \(failed\).*Error: boom/s);
});

test("a file report shows its chip; others show nothing", () => {
  assert.match(f.reportButtons(1, { file: { id: 2, name: "a.md", format: "md", size: 3 } }), /files\/2\/download/);
  assert.equal(f.reportButtons(1, { kind: "audit" }), "");
});

test("the chat's Markdown folds script blocks and keeps other code blocks", () => {
  require("../../../static/js/workbench-markdown.js");
  const md = globalThis.wbChatMarkdown;
  const h = md("Maths:\n```nd-script\nlet a = 1 < 2;\n```\n```nd-output\n42\n```\n```\nplain code\n```");
  assert.match(h, /<details class="wb-script"><summary>Script<\/summary><pre><code>let a = 1 &lt; 2;/);
  assert.match(h, /<details class="wb-script" open><summary>Script output<\/summary><pre><code>42/);
  assert.match(h, /<pre><code>plain code<\/code><\/pre>/);
});

test("the chip has an Add to project / In project toggle and the file line carries the state", () => {
  const off = f.chip(11, { id: 5, name: "a.md", format: "md", size: 3 });
  assert.match(off, /class="wb-file-btn wb-file-src" data-wb-src="0" data-pid="11" data-fid="5" aria-pressed="false">Add to project</);
  const on = f.fileLine(11, "[[file:5|a.md|md|3|1]]");
  assert.match(on, /data-wb-src="1"[^>]*aria-pressed="true">In project ✓</);
  assert.match(f.fileLine(11, "[[file:5|a.md|md|3]]"), /Add to project/);
  assert.doesNotMatch(f.chip(11, { id: 6, name: "z.zip", format: "zip", size: 3 }), /wb-file-src/);
  assert.match(f.chip(11, { id: 7, name: "a.md", format: "md", size: 1, source_error: "policy <x>" }), /Not added to the project: policy &lt;x&gt;/);
});

test("the toggle posts to source or unsource", async () => {
  const calls = [];
  const fake = (url, o) => { calls.push([url, o.method]); return Promise.resolve({ ok: true, json: () => Promise.resolve({}) }); };
  await f.toggleSource(11, 5, false, fake);
  await f.toggleSource(11, 5, true, fake);
  assert.deepEqual(calls, [["/api/ai/projects/11/files/5/source", "POST"], ["/api/ai/projects/11/files/5/unsource", "POST"]]);
});
