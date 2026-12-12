// Workbench charts: spec checking and the SVG for every type, with empty, huge, NaN and hostile data.
const test = require('node:test');
const assert = require('node:assert');
const C = require('../../../static/js/workbench-chart.js');
const base = { labels: ['Mon', 'Tue', 'Wed'], series: [{ name: 'A', values: [1, 2, 3.5] }, { name: 'B', values: [3, null, '4%'] }] };
const wellFormed = (svg) => { assert.ok(svg.startsWith('<svg ') && svg.endsWith('</svg>')); assert.ok(!/NaN|undefined|Infinity/.test(svg), svg.match(/.{30}(NaN|undefined|Infinity).{30}/)); assert.ok(!/<script|<foreignObject|<[^>]*\son\w+=/i.test(svg)); };

test('every type draws, with a title, description and tooltips', () => {
  for (const type of C.TYPES) {
    const spec = type === 'scatter' ? { type, title: 'T', x: { label: 'xs', values: [1, 2, 3] }, series: base.series } : Object.assign({ type, title: 'T', unit: '%' }, base);
    const r = C.render(spec);
    assert.ok(r.ok, type + ': ' + r.error);
    wellFormed(r.svg);
    assert.ok(r.svg.includes('role="img"') && r.svg.includes('<title id=') && r.svg.includes('<desc id=') && r.svg.includes('<title>'), type);
    assert.ok(r.svg.includes('viewBox="0 0 520 '), 'responsive: a viewBox, no fixed width on the page');
    assert.ok(!/ width="640"/.test(r.svg));
  }
});

test('bar: grouped, stacked, horizontal', () => {
  const g = C.render(Object.assign({ type: 'bar' }, base)).svg, s = C.render(Object.assign({ type: 'bar', stacked: true }, base)).svg, h = C.render(Object.assign({ type: 'bar', horizontal: true }, base)).svg;
  assert.equal((g.match(/<rect [^>]*><title>/g) || []).length, 5, 'null makes no bar');
  assert.notEqual(g, s); assert.notEqual(g, h);
  assert.ok(g.includes('A — Mon: 1') && g.includes('B — Wed: 4 %') === false || g.includes('Wed: 4'));
  assert.ok(C.render({ type: 'horizontal_bar', labels: ['a'], series: [{ values: [1] }] }).chart.horizontal);
  assert.ok(C.render({ type: 'stacked_bar', labels: ['a'], series: [{ values: [1] }] }).chart.stacked);
});

test('theme: classes for the page, concrete colours for a standalone file', () => {
  const page = C.render(Object.assign({ type: 'bar' }, base)).svg, file = C.render(Object.assign({ type: 'bar' }, base), { standalone: true }).svg, dark = C.render(Object.assign({ type: 'bar' }, base), { standalone: true, dark: true }).svg;
  assert.ok(page.includes('wb-ch-s0') && !page.includes('fill="#2563eb"') && !page.includes('<rect x="0" y="0" width="520"'));
  assert.ok(file.includes('fill="#2563eb"') && file.includes('<rect x="0" y="0" width="640"') && file.includes(' width="640"'));
  assert.ok(dark.includes('#12181f'));
});

test('missing data: NaN, text, null, strings with units, all empty', () => {
  const r = C.render({ type: 'line', labels: ['a', 'b', 'c', 'd'], series: [{ name: 'x', values: [NaN, 'n/a', '1,200', '$3.5'] }] });
  assert.ok(r.ok); wellFormed(r.svg);
  assert.deepEqual(r.chart.series[0].values, [null, null, 1200, 3.5]);
  for (const bad of [{ type: 'bar', series: [] }, { type: 'bar', labels: ['a'], series: [{ values: [] }] }, { type: 'bar', labels: ['a'], series: [{ values: ['x', null, NaN] }] }, { type: 'pie', labels: ['a'], series: [{ values: [0] }] }, {}, [], null, 'nope', '{"type":"bar"', { type: 'sunburst', series: [{ values: [1] }] }]) {
    const x = C.render(bad); assert.equal(x.ok, false, JSON.stringify(bad)); assert.ok(typeof x.error === 'string' && x.error.length > 5);
  }
  assert.ok(C.render('{"type":"bar","labels":["a"],"series":[{"values":[1,2,],}],}').ok, 'a trailing comma is forgiven');
  assert.ok(C.render({ type: 'line', labels: ['a', 'b'], series: [{ values: [5, 5] }] }).ok, 'a flat series');
  assert.ok(C.render({ type: 'bar', labels: ['a'], series: [{ values: [-3] }] }).ok, 'negative bars');
  assert.ok(C.render({ type: 'bar', labels: ['a'], series: [{ values: [0] }] }).ok, 'all zero');
});

test('huge data is capped', () => {
  const n = 50000, vals = Array.from({ length: n }, (_, i) => i);
  const r = C.render({ type: 'line', labels: vals, series: Array.from({ length: 30 }, (_, i) => ({ name: 's' + i, values: vals })) });
  assert.ok(r.ok && r.chart.labels.length === 83 && r.chart.series.length === 12 && r.notes.length >= 1, r.notes.join('|'));
  assert.ok(r.svg.length < 400000, 'size ' + r.svg.length);
  const s = C.render({ type: 'scatter', series: [{ values: vals.map((v) => [v, v * 2]) }] });
  assert.ok(s.ok && s.chart.series[0].pts.length === 1500); wellFormed(s.svg);
  const p = C.render({ type: 'pie', labels: vals.slice(0, 100), series: [{ values: vals.slice(0, 100).map((v) => v + 1) }] });
  assert.ok(p.ok); assert.ok(p.svg.includes('Other'));
  assert.ok(C.render({ type: 'bar', title: 'x'.repeat(5000), labels: ['y'.repeat(5000)], series: [{ name: 'z'.repeat(5000), values: [1] }] }).svg.length < 6000);
});

test('hostile text is escaped everywhere', () => {
  const e = '"><script>alert(1)</script><img src=x onerror=alert(1)>';
  const r = C.render({ type: 'bar', title: e, subtitle: e, unit: e, x: { label: e, values: [e] }, y: { label: e }, series: [{ name: e, values: [1] }, { name: e, values: [2] }] });
  assert.ok(r.ok); assert.ok(!/<script|<img/.test(r.svg)); wellFormed(r.svg);
  assert.ok(!/<script|<img/.test(C.render({ type: 'pie', labels: [e], series: [{ name: e, values: [1, 2] }] }).svg));
});

test('pie and donut: shares, a single slice, negative values', () => {
  const p = C.render({ type: 'pie', labels: ['a', 'b'], series: [{ values: [1, 3] }] }).svg;
  assert.ok(p.includes('75%') && p.includes('25%') && p.includes('b: 3 (75%)'));
  assert.ok(C.render({ type: 'donut', labels: ['a'], series: [{ values: [5] }], unit: '$' }).svg.includes('<circle'));
  const n = C.render({ type: 'pie', labels: ['a', 'b'], series: [{ values: [-1, 3] }] });
  assert.ok(n.ok && n.notes.length === 1);
});

test('aliases and shapes models write', () => {
  assert.ok(C.render({ type: 'pie', data: [{ label: 'a', value: 1 }, { label: 'b', value: 2 }] }).ok);
  assert.ok(C.render({ type: 'bar', x: ['a', 'b'], series: { Sales: [1, 2] } }).ok);
  assert.ok(C.render({ type: 'doughnut', slices: [{ label: 'a', value: 1 }] }).chart.type === 'donut');
  assert.ok(C.render({ type: 'column', labels: ['a'], values: [4] }).ok);
});

test('number formatting', () => {
  assert.equal(C.fmt(1234567, false), '1,234,567'); assert.equal(C.fmt(1234567, true), '1.2M'); assert.equal(C.fmt(12500, true), '12.5k');
  assert.equal(C.fmt(0.1234567, false), '0.123'); assert.equal(C.fmt(-1234.5, false), '-1,234'); assert.equal(C.fmt(NaN), '');
  assert.equal(C.unitize('5', '%'), '5%'); assert.equal(C.unitize('5', '$'), '$5'); assert.equal(C.unitize('5', 'gp'), '5 gp');
  const t = C.niceScale(0, 97, 5); assert.deepEqual([t.lo, t.hi], [0, 100]);
});

test('from a table, and the chart data as CSV', () => {
  const spec = C.fromRows([['Name', 'HP', 'Note', 'AC'], ['Orc', '15', 'x', '13'], ['Ogre', '59', 'y', '11']], 'bar');
  assert.deepEqual(spec.series.map((s) => s.name), ['HP', 'AC']);
  assert.deepEqual(spec.labels, ['Orc', 'Ogre']);
  assert.equal(C.fromRows([['a', 'b'], ['x', 'y']]), null, 'no numeric column');
  assert.equal(C.fromRows([['a']]), null);
  const r = C.render(spec);
  assert.equal(C.toCsv(r.chart), ',HP,AC\nOrc,15,13\nOgre,59,11\n');
  assert.equal(C.toCsv(C.render({ type: 'scatter', series: [{ name: '=x', values: [[1, 2]] }] }).chart), "series,x,y\n'=x,1,2\n");
});

// ── "Chart this": the type it starts with ──
const spec = (labels, ...cols) => ({ labels, series: cols.map((values, i) => ({ name: 'c' + i, values })) });
test('autoType: one column of up to 8 non-negative values with category labels is a pie', () => {
  assert.equal(C.autoType(spec(['Elves', 'Orcs', 'Humans'], [30, 25, 45])), 'pie');
  assert.equal(C.autoType(spec(['a', 'b'], [1, 0])), 'pie');
  assert.equal(C.autoType(spec(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'], [1, 2, 3, 4, 5, 6, 7, 8])), 'pie');
  // a table through fromRows, with percentages
  const s = C.fromRows([['Race', 'Share'], ['Elf', '30%'], ['Orc', '25%'], ['Human', '45%']], 'bar');
  assert.equal(C.autoType(s), 'pie');
});

test('autoType: too many values, negatives, gaps, a single value or all zeros stay a bar', () => {
  assert.equal(C.autoType(spec(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i'], [1, 2, 3, 4, 5, 6, 7, 8, 9])), 'bar');
  assert.equal(C.autoType(spec(['a', 'b', 'c'], [3, -1, 2])), 'bar');
  assert.equal(C.autoType(spec(['a', 'b', 'c'], [3, null, 2])), 'bar');
  assert.equal(C.autoType(spec(['a'], [3])), 'bar');
  assert.equal(C.autoType(spec(['a', 'b'], [0, 0])), 'bar');
});

test('autoType: several numeric columns are a grouped bar, or a line when the labels run in order', () => {
  assert.equal(C.autoType(spec(['North', 'East', 'South'], [1, 2, 3], [3, 2, 1])), 'bar');
  assert.equal(C.autoType(spec(['2021', '2022', '2023'], [1, 2, 3], [3, 2, 1])), 'line');
  assert.equal(C.autoType(spec(['2021-01', '2021-02', '2021-03'], [1, 2, 3], [3, 2, 1])), 'line');
  assert.equal(C.autoType(spec(['Jan', 'Feb', 'Mar', 'Apr'], [1, 2, 3, 4], [3, 2, 1, 5])), 'line');
  assert.equal(C.autoType(spec(['Q1 2024', 'Q2 2024', 'Q3 2024'], [1, 2, 3], [3, 2, 1])), 'line');
  assert.equal(C.autoType(spec(['Turn 1', 'Turn 2', 'Turn 3'], [1, 2, 3], [3, 2, 1])), 'line');
  assert.equal(C.autoType(spec(['1', '2', '5', '10'], [1, 2, 3, 4], [3, 2, 1, 5])), 'line');
  assert.equal(C.autoType(spec(['10', '2', '5'], [1, 2, 3], [3, 2, 1])), 'bar', 'numbers that do not rise are categories');
});

test('autoType: a single time-like column is a line, not a pie; odd input is a bar', () => {
  assert.equal(C.autoType(spec(['1990', '2000', '2010'], [10, 20, 30])), 'line');
  assert.equal(C.autoType(spec(['1990', '2000'], [10, 20])), 'pie', 'two labels are not a trend');
  assert.equal(C.autoType(null), 'bar');
  assert.equal(C.autoType({}), 'bar');
  assert.equal(C.timeLike(['2020', '', '2022']), false);
});

test('fromRows: a unit is guessed only when every numeric column has it', () => {
  assert.equal(C.fromRows([['r', 'Share', 'Count'], ['a', '30%', '300'], ['b', '70%', '700']]).unit, '');
  assert.equal(C.fromRows([['r', 'Share'], ['a', '30%'], ['b', '70%']]).unit, '%');
  assert.equal(C.fromRows([['r', 'Q1', 'Q2'], ['a', '$3', '$4'], ['b', '$5', '$6']]).unit, '$');
});
