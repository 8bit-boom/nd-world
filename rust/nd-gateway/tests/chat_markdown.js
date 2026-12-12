// The AI Chat page draws answers with the Workbench Markdown (static/js/ai-chat-md.js): tables, lists, rules, links, charts, and a streaming answer block by block.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const C = require("../../../static/js/ai-chat-md.js");

const root = path.join(__dirname, "../../..");
const core = fs.readFileSync(path.join(root, "static/js/ai-chat-core.js"), "utf8");
const page = fs.readFileSync(path.join(root, "assets/templates/ai_chat.html"), "utf8");

const TABLE = "| Race | Share | Note |\n| --- | ---: | :---: |\n| Elf | 30% | tall |\n| Orc | 25% | **strong** |\n| Human | 45% | `many` |";
const MIXED = [
  "# The harbor", "", "The *guild* is **loud**.", "Second line of the same paragraph.", "",
  "## Who lives there", "", TABLE, "",
  "- [x] scout the docks", "- [ ] bribe the guard", "  - nested clue", "", "---", "",
  "> A quiet quote", "", "See [the map](https://example.com/map?a=1&b=2) or [bad](javascript:alert(1)).", "",
  "```js", "const a = '<b>';", "```", "",
  '```chart\n{"type":"pie","title":"Shares","labels":["Elf","Orc","Human"],"series":[{"name":"Share","values":[30,25,45]}]}\n```',
].join("\n");

test("a mixed answer: table with its toolbar, lists, task list, rule, quote, code, safe links and a chart", () => {
  const h = C.html(MIXED);
  assert.match(h, /<h1>The harbor<\/h1>/);
  assert.match(h, /<h2>Who lives there<\/h2>/);
  assert.match(h, /<div class="wb-tbl" data-table=/);
  assert.match(h, /<th scope="col">Race<\/th>/);
  assert.match(h, /<td class="wb-al-r">30%<\/td>/);
  assert.match(h, /<td class="wb-al-c"><strong>strong<\/strong><\/td>/);
  for (const act of ["copy-md", "copy-tsv", "csv", "chart", "expand"]) assert.ok(h.includes('data-wb-act="' + act + '"'), act);
  assert.match(h, /class="wb-task"><input type="checkbox" disabled checked/);
  assert.match(h, /<ul><li>nested clue/);
  assert.match(h, /<hr>/);
  assert.match(h, /<blockquote>A quiet quote<\/blockquote>/);
  assert.match(h, /<pre><code class="language-js">const a = &#39;|<pre><code class="language-js">const a = '&lt;b&gt;';/);
  assert.match(h, /<a href="https:\/\/example.com\/map\?a=1&amp;b=2" target="_blank" rel="noopener noreferrer">the map<\/a>/);
  assert.doesNotMatch(h, /javascript:/);
  assert.match(h, /<figure class="wb-chart"/);
  assert.match(h, /<svg /);
  // no citations, no project: no file chips and no "Save to files"
  assert.doesNotMatch(h, /wb-cite|data-wb-act="save"|data-pid/);
});

test("a screenshot-like table (Markdown with a header, alignment row, several columns) becomes one table", () => {
  const t = "Here is the breakdown:\n\n| Class | HP | AC | Speed |\n|:--|--:|--:|--:|\n| Fighter | 12 | 16 | 30 ft |\n| Wizard | 6 | 12 | 30 ft |\n| Rogue | 8 | 14 | 35 ft |\n\nPick one.";
  const h = C.html(t);
  assert.equal((h.match(/<table>/g) || []).length, 1);
  assert.equal((h.match(/<tr>/g) || []).length, 4);
  assert.match(h, /Table · 3 rows/);
  assert.match(h, /<p>Here is the breakdown:<\/p>/);
  assert.match(h, /<p>Pick one\.<\/p>/);
});

test("what the old converter did still holds: bold, italics, inline code, headings 1-3, bullets, code blocks, escaping, line breaks", () => {
  const h = C.html("# One\n## Two\n### Three\n\n***both*** **bold** *it* `code <b>`\n\n- a\n- b\n* c\n\n```\nlet x = 1 < 2;\n```\n\nline one\nline two\n\n<script>alert(1)</script> & <img src=x onerror=alert(1)>");
  assert.match(h, /<h1>One<\/h1><h2>Two<\/h2><h3>Three<\/h3>/);
  assert.match(h, /<strong><em>both<\/em><\/strong>/);
  assert.match(h, /<strong>bold<\/strong>/);
  assert.match(h, /<em>it<\/em>/);
  assert.match(h, /<code>code &lt;b&gt;<\/code>/);
  assert.match(h, /<ul><li>a<\/li><li>b<\/li><li>c<\/li><\/ul>|<ul><li>a<\/li><li>b<\/li><\/ul><ul><li>c<\/li><\/ul>/);
  assert.match(h, /<pre><code>let x = 1 &lt; 2;<\/code><\/pre>/);
  assert.match(h, /line one<br>line two/, "a single line break stays a line break (stories, poems, speaker lines)");
  assert.doesNotMatch(h, /<script|<img/);
  assert.match(h, /&lt;script&gt;alert\(1\)&lt;\/script&gt; &amp; &lt;img/);
});

test("speaker lines and narration keep their line breaks and emphasis", () => {
  const h = C.html("**Guard:** Halt! Who goes there?\n*(He raises his spear.)*\n**You:** A friend.");
  assert.equal(h, "<p><strong>Guard:</strong> Halt! Who goes there?<br><em>(He raises his spear.)</em><br><strong>You:</strong> A friend.</p>");
});

test("empty and odd input never throws", () => {
  assert.equal(C.html(""), "");
  assert.equal(C.html(null), "");
  assert.doesNotThrow(() => C.html("|||\n|-|\n```chart\n{"));
});

test("every prefix of a streaming answer renders: no raw HTML, a half table is plain text, a half chart waits", () => {
  for (let i = 0; i <= MIXED.length; i += 3) {
    const part = MIXED.slice(0, i);
    const bs = C.blocks(part);
    assert.ok(Array.isArray(bs), "prefix " + i);
    assert.doesNotMatch(bs.join(""), /<script|<img|href="javascript/i);
  }
  // a header row and a short delimiter row at the very end: already a table (the delimiter may still be growing); a header alone is text
  assert.match(C.blocks("Intro\n\n| a | b |\n| --- |").join(""), /<table>/);
  const header = C.blocks("| a | b |").join("");
  assert.doesNotMatch(header, /<table>/);
  const open = C.blocks('```chart\n{"type":"bar","labels":["a"').join("");
  assert.match(open, /Drawing the chart/);
  assert.doesNotMatch(open, /wb-chart-err/);
  const bad = C.blocks('```chart\nnot json\n```').join("");
  assert.match(bad, /wb-chart-err/);
});

test("plan: keep what did not change, replace the changed block, add new ones, drop the rest", () => {
  assert.deepEqual(C.plan([], ["a"]), { ops: ["add"], drop: 0 });
  assert.deepEqual(C.plan(["a", "b"], ["a", "b2", "c"]), { ops: ["keep", "replace", "add"], drop: 0 });
  assert.deepEqual(C.plan(["a", "b", "c"], ["a"]), { ops: ["keep"], drop: 2 });
});

// a tiny stand-in for the DOM parts the streaming painter uses
function fakeDom() {
  const mk = (html) => {
    const n = { nodeType: 1, html, parent: null, contains() { return false; }, querySelector() { return null; }, querySelectorAll() { return []; },
      get nextSibling() { const k = this.parent.kids; return k[k.indexOf(this) + 1] || null; },
      remove() { if (this.parent) { this.parent.kids.splice(this.parent.kids.indexOf(this), 1); this.parent = null; } },
      before(...ns) { const k = this.parent.kids, at = k.indexOf(this); ns.forEach((x, j) => { x.parent = this.parent; k.splice(at + j, 0, x); }); } };
    return n;
  };
  const doc = { createElement() { const t = { content: { childNodes: [] } }; Object.defineProperty(t, "innerHTML", { set(h) { t.content.childNodes = h ? [mk(h)] : []; } }); return t; } };
  const sel = { isCollapsed: true, rangeCount: 1, anchorNode: null, focusNode: null };
  const win = { getSelection: () => sel };
  const el = { kids: [], ownerDocument: Object.assign(doc, { defaultView: win }),
    get firstChild() { return this.kids[0] || null; },
    insertBefore(n, ref) { n.parent = this; const at = ref ? this.kids.indexOf(ref) : this.kids.length; this.kids.splice(at, 0, n); } };
  const frames = [];
  return { el, sel, frames, raf: (f) => { frames.push(f); return frames.length; }, caf: () => {}, run() { const f = frames.splice(0); f.forEach((x) => x()); } };
}

test("streaming: one paint per frame, finished blocks keep their node, only the growing block is replaced", () => {
  const d = fakeDom();
  const s = C.stream(d.el, { raf: d.raf, caf: d.caf });
  const text = "First paragraph.\n\nSecond";
  s.set(text.slice(0, 5)); s.set(text.slice(0, 12)); s.set(text);
  assert.equal(d.frames.length, 1, "many tokens, one frame");
  d.run();
  assert.equal(d.el.kids.length, 2);
  const [first, second] = d.el.kids;
  s.set(text + " paragraph grows"); d.run();
  assert.equal(d.el.kids[0], first, "the finished paragraph is the same node (open menus, selection, charts stay)");
  assert.notEqual(d.el.kids[1], second);
  assert.match(d.el.kids[1].html, /Second paragraph grows/);
  s.set(text + " paragraph grows\n\nThird"); d.run();
  assert.equal(d.el.kids.length, 3);
  assert.equal(d.el.kids[0], first);
  const same = d.el.kids[1];
  s.set(text + " paragraph grows\n\nThird!"); d.run();
  assert.equal(d.el.kids[1], same);
});

test("streaming: a model note sits above the answer; flush paints at once; a shorter text drops blocks", () => {
  const d = fakeDom();
  const s = C.stream(d.el, { raf: d.raf, caf: d.caf });
  s.note("<div>note</div>");
  s.set("A\n\nB"); s.flush();
  assert.deepEqual(d.el.kids.map((k) => k.html.slice(0, 8)), ["<div>not", "<p>A</p>", "<p>B</p>"]);
  s.note("<div>note 2</div>"); s.set("A\n\nB\n\nC"); s.flush();
  assert.deepEqual(d.el.kids.map((k) => k.html), ["<div>note 2</div>", "<p>A</p>", "<p>B</p>", "<p>C</p>"]);
  s.set("A"); s.flush();
  assert.equal(d.el.kids.length, 2);
});

test("streaming: a selection inside the growing block is left alone until the reply ends", () => {
  const d = fakeDom();
  const s = C.stream(d.el, { raf: d.raf, caf: d.caf });
  s.set("Hello"); d.run();
  const p = d.el.kids[0];
  p.contains = () => true; d.sel.isCollapsed = false; d.sel.anchorNode = {};
  s.set("Hello world"); d.run();
  assert.equal(d.el.kids[0], p, "not replaced under the reader's selection");
  s.flush();
  assert.match(d.el.kids[0].html, /Hello world/, "the end of the reply draws the whole text");
});

test("the chat page loads the renderer, its table/chart script and styles, and streams through it", () => {
  for (const f of ["workbench-chart.js", "workbench-markdown.js", "workbench-viz.js", "ai-chat-md.js"]) assert.ok(page.includes("/static/js/" + f), f);
  assert.ok(page.includes("/static/css/md-viz.css"));
  assert.ok(page.indexOf("workbench-markdown.js") < page.indexOf("ai-chat-core.js") && page.indexOf("ai-chat-md.js") < page.indexOf("ai-chat-core.js"));
  assert.ok(page.indexOf("workbench-chart.js") < page.indexOf("workbench-markdown.js"));
  assert.match(core, /NdChatMd\.stream\(thinking/);
  assert.match(core, /function legacyMdToHtml/, "the old converter stays as the fallback");
  assert.match(core, /streamCtl\.flush\(\)/);
});
