// Answer variants: splitting the model's ::: variant sections, tab keys, the Combine and More-like-this texts and the history text.
const test = require('node:test');
const assert = require('node:assert');
const V = require('../../../static/js/workbench-variants.js');

test('two variants are split out with an intro and an outro', () => {
  const r = V.splitInline('Here are two takes.\n\n::: variant Glass cannon\nHits hard, dies fast.\n:::\n\n::: variant Tank:\nSoaks everything.\n:::\n\nTell me which.');
  assert.equal(r.intro, 'Here are two takes.');
  assert.equal(r.outro, 'Tell me which.');
  assert.deepEqual(r.variants.map((v) => [v.label, v.body, v.closed]), [['Glass cannon', 'Hits hard, dies fast.', true], ['Tank', 'Soaks everything.', true]]);
});

test('the last variant may still be open while the answer streams', () => {
  const r = V.splitInline('::: variant One\nfirst\n:::\n::: variant Two\nhalf writ');
  assert.equal(r.variants.length, 2);
  assert.equal(r.variants[1].closed, false);
  assert.equal(r.variants[1].body, 'half writ');
});

test('a variant without a label is numbered, and prose without sections has none', () => {
  assert.equal(V.splitInline('::: variant\nbody\n:::').variants[0].label, 'Variant 1');
  assert.deepEqual(V.splitInline('Just an answer.\n\nWith two paragraphs.'), { intro: 'Just an answer.\n\nWith two paragraphs.', variants: [], outro: '' });
});

test('::: inside a code fence is ignored', () => {
  const r = V.splitInline('Example:\n```\n::: variant Fake\nnot a variant\n:::\n```\n::: variant Real\nreal body\n:::');
  assert.equal(r.variants.length, 1);
  assert.equal(r.variants[0].label, 'Real');
  assert.ok(r.intro.includes('::: variant Fake'));
  // a fence inside a variant stays inside it
  const inner = V.splitInline('::: variant A\n```\n:::\n```\nafter\n:::');
  assert.equal(inner.variants.length, 1);
  assert.ok(inner.variants[0].body.includes('after'));
});

test('arrow keys move between tabs and wrap', () => {
  assert.equal(V.keyNav('ArrowRight', 2, 3), 0);
  assert.equal(V.keyNav('ArrowLeft', 0, 3), 2);
  assert.equal(V.keyNav('Home', 2, 3), 0);
  assert.equal(V.keyNav('End', 0, 3), 2);
  assert.equal(V.keyNav('x', 1, 3), 1);
  assert.equal(V.keyNav('ArrowRight', 0, 0), 0);
});

test('Combine and More like this write the next message', () => {
  const vs = [{ n: 1, label: 'Glass cannon', content: 'A' }, { n: 2, label: 'Tank', content: 'B' }, { n: 3, label: 'Control', content: 'C' }];
  const c = V.combineText(vs, [0, 2]);
  assert.ok(c.startsWith('Combine these variants') && c.includes('Variant A — Glass cannon:\nA') && c.includes('Variant C — Control:\nC') && !c.includes('Tank'), c);
  const m = V.moreLikeText(vs[1]);
  assert.ok(m.includes('“Tank”') && m.endsWith('B'));
  assert.ok(V.moreLikeText({ label: 'x', content: 'y'.repeat(3000) }).length < 1700);
});

test('in the history a chosen variant stands alone and unchosen ones are short', () => {
  const vs = [{ n: 1, label: 'One', content: 'x'.repeat(900) }, { n: 2, label: 'Two', content: 'second' }];
  assert.equal(V.historyText({ variants: vs, chosen: 2 }), 'second');
  const h = V.historyText({ variants: vs, chosen: null });
  assert.ok(h.includes('Variant A — One:') && h.includes('Variant B — Two:\nsecond') && h.length < 800);
  assert.equal(V.historyText({ content: 'plain' }), 'plain');
});

test('tabLabel names a take, ticks the chosen one and warns a failed one', () => {
  assert.equal(V.tabLabel({ n: 1, label: 'Steady' }, 0), 'A · Steady');
  assert.equal(V.tabLabel({ n: 2, label: 'Sneaky' }, 1, 2), 'B · Sneaky ✓');
  assert.equal(V.tabLabel({ n: 3, state: 'error' }, 2), 'C ⚠');
  // a label that only repeats the letter or a number is not shown twice ("A · A")
  assert.equal(V.tabLabel({ n: 1, label: 'A' }, 0), 'A');
  assert.equal(V.tabLabel({ n: 2, label: 'B' }, 1, 2), 'B ✓');
  assert.equal(V.tabLabel({ n: 1, label: 'Вариант 1' }, 0), 'A');
  assert.equal(V.tabLabel({ n: 1, label: 'Variant A' }, 0), 'A');
  assert.equal(V.tabLabel({ n: 1, label: 'Harbor feud' }, 0), 'A · Harbor feud');
});

test('metaText joins seconds, sampling and where the take came from', () => {
  assert.equal(V.metaText({ ms: 4200, sampling: 't0.85 p1.0 k0' }), '4.2 s · t0.85 p1.0 k0');
  assert.equal(V.metaText({ ms: 25400 }), '25 s');
  assert.equal(V.metaText({ source: 'inline' }), 'offered by the AI');
  assert.equal(V.metaText({}), '');
});

test('splitInline fills the tabs as sections close while the answer streams', () => {
  const t = 'Three takes:\n\n::: variant A\nOne.\n:::\n\n::: variant B\nTwo is being wri';
  const r = V.splitInline(t);
  assert.equal(r.intro, 'Three takes:');
  assert.deepEqual(r.variants.map((x) => x.closed), [true, false]);
  assert.equal(r.variants[1].body, 'Two is being wri');
  assert.equal(V.splitInline('plain text').variants.length, 0);
  assert.equal(V.generic('Вариант 2'), true);
  assert.equal(V.generic('Harbor feud'), false);
});

// ── WB-25: compare, diff and hint presets ──
test('diffWords marks only the words that differ, in Cyrillic too', () => {
  const d = V.diffWords('Мара держит гавань и не доверяет гильдии.', 'Мара держит порт и не доверяет страже гильдии.');
  const words = (l, t) => l.filter((p) => p.t === t).map((p) => p.text.trim()).filter(Boolean);
  assert.deepEqual(words(d.a, 'del'), ['гавань']);
  assert.deepEqual(words(d.b, 'add'), ['порт', 'страже']);
  assert.equal(d.cut, false);
});

test('diffWords ignores case and spacing, and equal texts have no marks', () => {
  const d = V.diffWords('The Gate  holds', 'the gate holds');
  assert.ok(d.a.every((p) => p.t === 'same') && d.b.every((p) => p.t === 'same'));
  assert.equal(V.compareHtml('same text', 'same   text').same, true);
  assert.equal(V.compareHtml('one', 'two').same, false);
});

test('compareHtml escapes the text, keeps line breaks and joins runs', () => {
  const h = V.compareHtml('One two <b>three</b> four\nfive', 'One two six seven four\nfive');
  assert.equal(h.a, 'One two <del>&lt;b&gt;three&lt;/b&gt;</del> four<br>five');
  assert.equal(h.b, 'One two <ins>six seven</ins> four<br>five');
  assert.ok(!/<b>/.test(h.a), 'no markup from the take survives');
});

test('diffWords stays bounded on a very long take', () => {
  const long = Array.from({ length: 4000 }, (_, i) => 'слово' + i).join(' ');
  const t0 = Date.now();
  const d = V.diffWords(long, long + ' extra');
  assert.equal(d.cut, true);
  assert.ok(Date.now() - t0 < 5000);
});

test('hint presets: the default sends nothing, the others send up to four short hints', () => {
  assert.deepEqual(V.hintsFor('', 3), []);
  assert.deepEqual(V.hintsFor('nope', 3), []);
  for (const id of ['sbs', 'sml', 'sf']) {
    const h = V.hintsFor(id, 4);
    assert.equal(h.length, 4, id);
    assert.ok(h.every((x) => x.length > 0 && x.length <= 60), id + ' hints fit the server limit of 60 characters');
  }
  assert.equal(V.hintsFor('sbs', 2).length, 2);
  assert.equal(V.HINT_PRESETS[''].label, 'Different approaches');
});
