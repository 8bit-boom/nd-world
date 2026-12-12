"use strict";
// Workbench charts: a chart spec (JSON) in, dependency-free inline SVG out. Pure string functions (everything escaped, no DOM): the chat, the table's
// "Chart this" button and the node tests share them. The Rust twin (world_workbench/chart.rs) reads the same spec for `create_file` svg.
//
// Spec: {"type":"bar|line|area|pie|donut|scatter", "title":"", "x":{"label":"","values":[...]} | "labels":[...], "y":{"label":""},
//        "series":[{"name":"","values":[...]}], "stacked":false, "horizontal":false, "unit":""}
// scatter: x.values are numbers and each series' values are the y numbers (or series[].points [[x,y],...]). pie/donut: labels + the first series.
(function (root) {
  const LIMITS = { labels: 200, series: 12, points: 1500, marks: 1000, slices: 12, text: 120, label: 40 };
  const TYPES = ["bar", "line", "area", "pie", "donut", "scatter"];
  const THEME = { text: "#1f2933", dim: "#52606d", grid: "#dde2e7", axis: "#8896a5", bg: "#ffffff", pal: ["#2563eb", "#e8590c", "#2f9e44", "#9c36b5", "#d6336c", "#0c8599", "#d98e04", "#5c7cfa", "#74b816", "#c92a2a", "#495057", "#087f5b"] };

  const esc = (s) => String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  const r1 = (x) => String(Math.round(x * 10) / 10);
  const clip = (s, n) => { s = String(s == null ? "" : s).replace(/[\u0000-\u001f\u007f]/g, " ").trim(); return s.length > n ? s.slice(0, n - 1) + "…" : s; };

  // a number from a number or a string like "1,200", "45%", "$3.5"; anything else is missing (null)
  function num(v) {
    if (typeof v === "number") return isFinite(v) ? v : null;
    if (typeof v === "string") {
      const t = v.replace(/[,\s$€£¥%]/g, "");
      if (/^[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?$/i.test(t)) { const n = Number(t); return isFinite(n) ? n : null; }
    }
    return null;
  }

  function group(s) { return s.replace(/\B(?=(\d{3})+(?!\d))/g, ","); }
  function trim1(x) { return String(Number(x.toFixed(1))); }
  // compact: axis ticks and bar labels (1.2k, 3M); not compact: tooltips and legends (1,234.5)
  function fmt(v, compact) {
    if (v == null || !isFinite(v)) return "";
    const a = Math.abs(v);
    if (compact) {
      if (a >= 1e9) return trim1(v / 1e9) + "B";
      if (a >= 1e6) return trim1(v / 1e6) + "M";
      if (a >= 1e4) return trim1(v / 1e3) + "k";
    }
    let s;
    if (a >= 1000) s = String(Math.round(v)); else if (a >= 100) s = trim1(v); else if (a >= 1) s = String(Number(v.toFixed(2))); else s = String(Number(v.toPrecision(3)));
    if (/e/i.test(s)) s = v.toFixed(4).replace(/0+$/, "").replace(/\.$/, "");
    const neg = s[0] === "-", body = neg ? s.slice(1) : s, parts = body.split(".");
    return (neg ? "-" : "") + group(parts[0]) + (parts[1] ? "." + parts[1] : "");
  }
  function unitize(s, unit) {
    if (!unit || s === "") return s;
    if (/^[$€£¥]$/.test(unit)) return (s[0] === "-" ? "-" + unit + s.slice(1) : unit + s);
    return s + (/^[%°]/.test(unit) ? "" : " ") + unit;
  }

  // ── reading and checking a spec ──
  function parseJson(text) {
    let t = String(text).trim();
    try { return { ok: true, value: JSON.parse(t) }; } catch (e) { /* try the usual small slips */ }
    const fixed = t.replace(/[“”]/g, '"').replace(/[‘’]/g, "'").replace(/,\s*([}\]])/g, "$1");
    try { return { ok: true, value: JSON.parse(fixed) }; } catch (e) { return { ok: false, error: "The chart is not valid JSON (" + String((e && e.message) || e).slice(0, 120) + ")" }; }
  }

  function seriesValues(s) {
    if (Array.isArray(s)) return s;
    if (s && typeof s === "object") return s.values || s.data || s.y || s.points || [];
    return [];
  }

  function normalize(input) {
    let spec = input;
    if (typeof spec === "string") { const p = parseJson(spec); if (!p.ok) return p; spec = p.value; }
    if (!spec || typeof spec !== "object" || Array.isArray(spec)) return { ok: false, error: 'A chart is a JSON object: {"type":"bar","labels":[...],"series":[{"name":"...","values":[...]}]}' };
    const notes = [];
    let type = String(spec.type || spec.kind || spec.chart || "bar").toLowerCase().replace(/[\s_-]*chart$/, "").replace(/\s+/g, "_");
    let stacked = !!spec.stacked, horizontal = !!(spec.horizontal || /^h(oriz(ontal)?)?_?bar$/.test(type) || spec.orientation === "horizontal" || spec.indexAxis === "y");
    if (/^(hbar|horizontal_bar|bar_horizontal|barh)$/.test(type)) type = "bar";
    if (/^stacked_(bar|area|column)$/.test(type)) { stacked = true; type = type.replace("stacked_", ""); }
    if (type === "column") type = "bar";
    if (type === "doughnut") type = "donut";
    if (/^(xy|scatterplot|scatter_plot)$/.test(type)) type = "scatter";
    if (TYPES.indexOf(type) < 0) return { ok: false, error: 'Unknown chart type "' + clip(type, 24) + '": use ' + TYPES.join(", ") };
    const xo = spec.x && typeof spec.x === "object" && !Array.isArray(spec.x) ? spec.x : null;
    const yo = spec.y && typeof spec.y === "object" && !Array.isArray(spec.y) ? spec.y : null;
    let labels = spec.labels || spec.categories || (xo && (xo.values || xo.labels || xo.categories)) || (Array.isArray(spec.x) ? spec.x : null) || null;
    if (type === "scatter" && xo && Array.isArray(xo.values)) labels = xo.values;
    let rawSeries = spec.series;
    if (rawSeries && !Array.isArray(rawSeries) && typeof rawSeries === "object") rawSeries = Object.keys(rawSeries).map((k) => ({ name: k, values: rawSeries[k] }));
    if (!rawSeries && Array.isArray(spec.data) && spec.data.length && typeof spec.data[0] === "object" && !Array.isArray(spec.data[0])) {
      // [{label, value}] (pie style)
      labels = spec.data.map((d) => d.label != null ? d.label : d.name);
      rawSeries = [{ name: spec.name || "", values: spec.data.map((d) => d.value != null ? d.value : d.y) }];
    }
    if (!rawSeries && Array.isArray(spec.slices)) { labels = spec.slices.map((d) => d.label != null ? d.label : d.name); rawSeries = [{ name: "", values: spec.slices.map((d) => d.value) }]; }
    if (!rawSeries && Array.isArray(spec.values)) rawSeries = [{ name: spec.name || "", values: spec.values }];
    if (!rawSeries && Array.isArray(spec.data)) rawSeries = [{ name: spec.name || "", values: spec.data }];
    if (!Array.isArray(rawSeries) || !rawSeries.length) return { ok: false, error: 'The chart has no series: add "series": [{"name": "...", "values": [1, 2, 3]}]' };
    if (rawSeries.length > LIMITS.series && type !== "pie" && type !== "donut") { notes.push("Showing the first " + LIMITS.series + " of " + rawSeries.length + " series"); }
    rawSeries = rawSeries.slice(0, type === "pie" || type === "donut" ? 1 : LIMITS.series);

    const series = [];
    const scatter = type === "scatter";
    for (let si = 0; si < rawSeries.length; si++) {
      const rs = rawSeries[si];
      const name = clip((rs && typeof rs === "object" && !Array.isArray(rs) ? rs.name || rs.label || rs.title : "") || (rawSeries.length > 1 ? "Series " + (si + 1) : ""), LIMITS.label);
      const vals = seriesValues(rs);
      if (!Array.isArray(vals)) return { ok: false, error: 'Series "' + name + '" needs "values": an array of numbers' };
      if (scatter) {
        const pts = [], room = LIMITS.points - series.reduce((a, q) => a + q.pts.length, 0);
        for (let i = 0; i < vals.length && pts.length < room; i++) {
          const v = vals[i];
          let x = null, y = null;
          if (Array.isArray(v)) { x = num(v[0]); y = num(v[1]); }
          else if (v && typeof v === "object") { x = num(v.x); y = num(v.y); }
          else if (labels && Array.isArray(labels)) { x = num(labels[i]); y = num(v); }
          else { x = i + 1; y = num(v); }
          if (x != null && y != null) pts.push({ x, y });
        }
        if (vals.length > pts.length) notes.push("Showing the first " + LIMITS.points + " points");
        series.push({ name, pts });
      } else {
        const values = vals.slice(0, LIMITS.labels).map((v) => (v && typeof v === "object" && !Array.isArray(v) && "value" in v) ? num(v.value) : num(v));
        if (vals.length > LIMITS.labels) notes.push("Showing the first " + LIMITS.labels + " of " + vals.length + " values");
        series.push({ name, values });
      }
    }
    let labs = [];
    if (!scatter) {
      const n = Math.max.apply(null, series.map((s) => s.values.length).concat([Array.isArray(labels) ? Math.min(labels.length, LIMITS.labels) : 0]));
      labs = Array.from({ length: n }, (_, i) => (Array.isArray(labels) && labels[i] != null && typeof labels[i] !== "object") ? clip(labels[i], LIMITS.label) : String(i + 1));
      series.forEach((s) => { while (s.values.length < n) s.values.push(null); });
      const keep = Math.max(1, Math.floor(LIMITS.marks / series.length));
      if (n > keep) { labs.length = keep; series.forEach((s) => { s.values.length = keep; }); notes.push("Showing the first " + keep + " of " + n + " values"); }
      if (!n) return { ok: false, error: "The chart has no values to draw" };
    }
    if (scatter ? !series.some((s) => s.pts.length) : !series.some((s) => s.values.some((v) => v != null))) return { ok: false, error: "The chart has no numeric values to draw (text and empty cells are skipped)" };
    if (type === "pie" || type === "donut") {
      let neg = false;
      series[0].values = series[0].values.map((v) => { if (v != null && v < 0) { neg = true; return 0; } return v; });
      if (neg) notes.push("Negative values cannot be pie slices and were set to 0");
      if (!(series[0].values.reduce((a, v) => a + (v || 0), 0) > 0)) return { ok: false, error: "A pie needs values that add up to more than 0" };
    }
    const unit = clip(spec.unit || (yo && yo.unit) || "", 8);
    return { ok: true, notes, chart: {
      type, title: clip(spec.title, LIMITS.text), subtitle: clip(spec.subtitle, LIMITS.text), unit, stacked: stacked && (type === "bar" || type === "area"),
      horizontal: horizontal && type === "bar", labels: labs, series,
      xlabel: clip((xo && (xo.label || xo.title)) || spec.xlabel || spec.xLabel || "", 60), ylabel: clip((yo && (yo.label || yo.title)) || spec.ylabel || spec.yLabel || "", 60),
    } };
  }

  // ── scales ──
  function niceStep(raw) {
    const p = Math.pow(10, Math.floor(Math.log10(raw))), f = raw / p;
    return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10) * p;
  }
  function niceScale(lo, hi, want) {
    if (!(isFinite(lo) && isFinite(hi))) { lo = 0; hi = 1; }
    if (lo === hi) { if (lo === 0) hi = 1; else { const d = Math.abs(lo) * 0.1; lo -= d; hi += d; } }
    const step = niceStep((hi - lo) / Math.max(1, want || 5));
    const a = Math.floor(lo / step + 1e-9) * step, b = Math.ceil(hi / step - 1e-9) * step;
    const ticks = [];
    for (let v = a, k = 0; v <= b + step * 1e-6 && k < 40; v += step, k++) ticks.push(Math.abs(v) < step * 1e-9 ? 0 : Number(v.toPrecision(12)));
    return { lo: a, hi: b, ticks };
  }

  let counter = 0;
  // ── drawing ──
  function render(input, opts) {
    opts = opts || {};
    const nz = normalize(input);
    if (!nz.ok) return { ok: false, error: nz.error };
    const c = nz.chart, standalone = !!opts.standalone, dark = !!opts.dark;
    const T = dark ? { text: "#e4e7eb", dim: "#9aa5b1", grid: "#323f4b", axis: "#616e7c", bg: "#12181f", pal: THEME.pal } : THEME;
    const uid = "wbc" + (++counter);
    const W = opts.width || (standalone ? 640 : 520);
    // attribute helpers: a class always (the page's CSS themes it), concrete colours too when the SVG must stand alone
    const K = {
      text: (cls) => ' class="' + cls + '"' + (standalone ? ' fill="' + T.text + '"' : ""),
      dim: (cls) => ' class="' + cls + '"' + (standalone ? ' fill="' + T.dim + '"' : ""),
      grid: () => ' class="wb-ch-grid"' + (standalone ? ' stroke="' + T.grid + '" stroke-width="1"' : ""),
      axis: () => ' class="wb-ch-axis"' + (standalone ? ' stroke="' + T.axis + '" stroke-width="1"' : ""),
      fill: (i, extra) => ' class="wb-ch-f wb-ch-s' + (i % 12) + '"' + (standalone ? ' fill="' + T.pal[i % 12] + '"' : "") + (extra || ""),
      stroke: (i) => ' class="wb-ch-k wb-ch-s' + (i % 12) + '"' + (standalone ? ' fill="none" stroke="' + T.pal[i % 12] + '" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"' : ""),
      ring: () => ' class="wb-ch-ring"' + (standalone ? ' stroke="' + T.bg + '" stroke-width="1.5"' : ""),
    };
    const unit = c.unit;
    const tipVal = (v) => unitize(fmt(v, false), unit);
    const out = [];
    const font = 'font-family="system-ui,-apple-system,Segoe UI,Roboto,sans-serif"';
    const tw = (s) => String(s).length * 6.3;
    const pie = c.type === "pie" || c.type === "donut";
    const multi = c.series.length > 1 && !pie;
    // legend (series names) under the plot
    const legendItems = multi ? c.series.map((s, i) => ({ name: s.name || "Series " + (i + 1), i })) : [];
    const legRows = [];
    if (legendItems.length) {
      let row = [], x = 0;
      legendItems.forEach((it) => { const w = 22 + tw(it.name) + 16; if (x + w > W - 48 && row.length) { legRows.push(row); row = []; x = 0; } row.push({ it, x, w }); x += w; });
      if (row.length) legRows.push(row);
    }
    const legH = legRows.length ? legRows.length * 18 + 6 : 0;
    const top = c.title ? (c.subtitle ? 52 : 38) : 14;
    let H = 360, body = "";

    function titleBlock() {
      let s = "";
      if (c.title) s += '<text x="' + W / 2 + '" y="24" text-anchor="middle" font-size="15" font-weight="600"' + K.text("wb-ch-title") + ">" + esc(c.title) + "</text>";
      if (c.subtitle) s += '<text x="' + W / 2 + '" y="42" text-anchor="middle" font-size="11"' + K.dim("wb-ch-t") + ">" + esc(c.subtitle) + "</text>";
      return s;
    }
    function legendBlock(yTop) {
      let s = "";
      legRows.forEach((row, ri) => {
        const total = row.reduce((a, r) => a + r.w, 0), x0 = (W - total) / 2;
        row.forEach((r) => {
          s += '<g transform="translate(' + r1(x0 + r.x) + "," + (yTop + ri * 18) + ')"><rect x="0" y="-9" width="12" height="12" rx="2"' + K.fill(r.it.i) + '/><text x="17" y="1" font-size="11"' + K.text("wb-ch-t") + ">" + esc(clip(r.it.name, LIMITS.label)) + "</text></g>";
        });
      });
      return s;
    }

    if (pie) {
      const vals = c.series[0].values.map((v, i) => ({ label: c.labels[i], v: v || 0 })).filter((d) => d.v > 0);
      vals.sort((a, b) => b.v - a.v);
      let slices = vals;
      if (vals.length > LIMITS.slices) { const rest = vals.slice(LIMITS.slices - 1).reduce((a, d) => a + d.v, 0); slices = vals.slice(0, LIMITS.slices - 1).concat([{ label: "Other", v: rest }]); }
      const total = slices.reduce((a, d) => a + d.v, 0);
      H = Math.max(300, top + 26 * slices.length + 30);
      const R = Math.min(140, (H - top - 20) / 2, W * 0.24), cx = R + 24, cy = top + (H - top) / 2;
      let ang = -Math.PI / 2;
      slices.forEach((d, i) => {
        const frac = d.v / total, a1 = ang + frac * Math.PI * 2;
        const tip = d.label + ": " + tipVal(d.v) + " (" + (frac * 100).toFixed(frac < 0.1 ? 1 : 0) + "%)";
        if (slices.length === 1) body += '<circle cx="' + cx + '" cy="' + cy + '" r="' + R + '"' + K.fill(i) + "><title>" + esc(tip) + "</title></circle>";
        else {
          const x0 = cx + R * Math.cos(ang), y0 = cy + R * Math.sin(ang), x1 = cx + R * Math.cos(a1), y1 = cy + R * Math.sin(a1);
          body += '<path d="M' + r1(cx) + " " + r1(cy) + " L" + r1(x0) + " " + r1(y0) + " A" + R + " " + R + " 0 " + (frac > 0.5 ? 1 : 0) + " 1 " + r1(x1) + " " + r1(y1) + ' Z"' + K.fill(i) + K.ring() + "><title>" + esc(tip) + "</title></path>";
        }
        if (frac >= 0.06) { const am = (ang + a1) / 2, rr = c.type === "donut" ? R * 0.775 : R * 0.62; body += '<text x="' + r1(cx + rr * Math.cos(am)) + '" y="' + r1(cy + rr * Math.sin(am) + 4) + '" text-anchor="middle" font-size="11" font-weight="600"' + (standalone ? ' fill="#ffffff"' : "") + ' class="wb-ch-pct">' + Math.round(frac * 100) + "%</text>"; }
        ang = a1;
      });
      if (c.type === "donut") {
        const hole = R * 0.55;
        body += '<circle cx="' + cx + '" cy="' + cy + '" r="' + r1(hole) + '" class="wb-ch-hole"' + (standalone ? ' fill="' + T.bg + '"' : "") + "/>";
        body += '<text x="' + cx + '" y="' + (cy + 2) + '" text-anchor="middle" font-size="16" font-weight="600"' + K.text("wb-ch-title") + ">" + esc(unitize(fmt(total, true), unit)) + '</text><text x="' + cx + '" y="' + (cy + 18) + '" text-anchor="middle" font-size="10"' + K.dim("wb-ch-t") + ">total</text>";
      }
      // legend on the right: swatch, label, value and share
      const lx = cx + R + 36, lw = W < 600 ? 14 : 22;
      slices.forEach((d, i) => {
        const y = cy - (slices.length * 24) / 2 + i * 24 + 12;
        body += '<g><rect x="' + lx + '" y="' + (y - 10) + '" width="12" height="12" rx="2"' + K.fill(i) + '/><text x="' + (lx + 18) + '" y="' + y + '" font-size="12"' + K.text("wb-ch-t") + ">" + esc(clip(d.label, lw)) + '<tspan' + K.dim("wb-ch-t") + ' dx="6">' + esc(unitize(fmt(d.v, true), unit)) + " · " + (d.v / total * 100).toFixed(d.v / total < 0.1 ? 1 : 0) + "%</tspan></text></g>";
      });
    } else {
      const scatter = c.type === "scatter", horiz = c.horizontal, n = c.labels.length;
      // y domain
      let lo = Infinity, hi = -Infinity;
      const upd = (v) => { if (v == null) return; if (v < lo) lo = v; if (v > hi) hi = v; };
      let xlo = Infinity, xhi = -Infinity;
      if (scatter) { c.series.forEach((s) => s.pts.forEach((p) => { upd(p.y); if (p.x < xlo) xlo = p.x; if (p.x > xhi) xhi = p.x; })); }
      else if (c.stacked) {
        for (let i = 0; i < n; i++) { let pos = 0, neg = 0; c.series.forEach((s) => { const v = s.values[i]; if (v == null) return; if (v >= 0) pos += v; else neg += v; }); upd(pos); upd(neg); upd(0); }
      } else c.series.forEach((s) => s.values.forEach(upd));
      if (c.type === "bar" || c.type === "area") { upd(0); }
      else if (!scatter && lo > 0 && lo <= hi * 0.5) upd(0);
      const ys = niceScale(lo, hi, 5);
      const xs = scatter ? niceScale(xlo, xhi, 6) : null;
      const yticks = ys.ticks.map((v) => fmt(v, true));
      const yLabW = Math.max.apply(null, yticks.map((t) => tw(t))) + 8;
      const catLabW = horiz ? Math.min(150, Math.max.apply(null, c.labels.map((l) => tw(clip(l, 22)))) + 8) : 0;
      const left = (horiz ? catLabW : yLabW) + (c.ylabel && !horiz ? 20 : 0) + 14;
      const right = 20;
      const x0 = left, x1 = W - right, pw = x1 - x0;
      const bandH = horiz ? Math.max(14, Math.min(34, 20 * (c.stacked ? 1 : c.series.length) + 8)) : 0;
      const plotH = horiz ? Math.max(180, n * bandH + 8) : 230;
      // x labels of a vertical chart: rotate when they would collide
      const band = scatter ? 0 : pw / Math.max(1, n);
      const labMax = horiz || scatter ? 0 : Math.max.apply(null, c.labels.map((l) => tw(clip(l, 16))));
      const rotate = !horiz && !scatter && labMax > band * 0.92;
      const step = !horiz && !scatter ? Math.max(1, Math.ceil((rotate ? 14 : labMax + 6) / Math.max(band, 1))) : 1;
      const xAxisH = horiz || scatter ? 22 : (rotate ? Math.min(70, labMax * 0.6 + 14) : 22);
      const xTitleH = (horiz ? (c.ylabel ? 16 : 0) : (c.xlabel ? 16 : 0)) + (scatter && c.xlabel ? 0 : 0);
      const y0 = top, y1 = y0 + plotH;
      H = Math.round(y1 + xAxisH + xTitleH + legH + 12);
      const yPix = (v) => y1 - (v - ys.lo) / (ys.hi - ys.lo) * plotH;     // vertical value axis
      const xPixV = (v) => x0 + (v - ys.lo) / (ys.hi - ys.lo) * pw;       // horizontal value axis (horizontal bars)
      // grid and value axis
      if (horiz) {
        ys.ticks.forEach((v, i) => { const x = r1(xPixV(v)); body += '<line x1="' + x + '" y1="' + y0 + '" x2="' + x + '" y2="' + y1 + '"' + K.grid() + '/><text x="' + x + '" y="' + (y1 + 15) + '" text-anchor="middle" font-size="10"' + K.dim("wb-ch-t") + ">" + esc(yticks[i]) + "</text>"; });
      } else {
        ys.ticks.forEach((v, i) => { const y = Math.round(yPix(v) * 10) / 10; body += '<line x1="' + x0 + '" y1="' + y + '" x2="' + x1 + '" y2="' + y + '"' + (v === 0 ? K.axis() : K.grid()) + '/><text x="' + (x0 - 6) + '" y="' + r1(y + 3.5) + '" text-anchor="end" font-size="10"' + K.dim("wb-ch-t") + ">" + esc(yticks[i]) + "</text>"; });
      }
      if (scatter) {
        xs.ticks.forEach((v) => { const x = r1(x0 + (v - xs.lo) / (xs.hi - xs.lo) * pw); body += '<line x1="' + x + '" y1="' + y0 + '" x2="' + x + '" y2="' + y1 + '"' + K.grid() + '/><text x="' + x + '" y="' + (y1 + 15) + '" text-anchor="middle" font-size="10"' + K.dim("wb-ch-t") + ">" + esc(fmt(v, true)) + "</text>"; });
      }
      body += '<line x1="' + x0 + '" y1="' + y1 + '" x2="' + x1 + '" y2="' + y1 + '"' + K.axis() + '/>';
      body += horiz ? '<line x1="' + r1(xPixV(0)) + '" y1="' + y0 + '" x2="' + r1(xPixV(0)) + '" y2="' + y1 + '"' + K.axis() + "/>" : "";
      const k = c.series.length;
      const catName = (i) => c.labels[i];
      if (c.type === "bar") {
        for (let i = 0; i < n; i++) {
          let posAcc = 0, negAcc = 0;
          c.series.forEach((s, si) => {
            const v = s.values[i];
            if (v == null) return;
            const tip = (s.name ? s.name + " — " : "") + catName(i) + ": " + tipVal(v);
            let a, b;
            if (c.stacked) { if (v >= 0) { a = posAcc; b = posAcc + v; posAcc = b; } else { a = negAcc; b = negAcc + v; negAcc = b; } } else { a = 0; b = v; }
            if (horiz) {
              const bh = bandH * 0.7, slot = c.stacked ? bh : bh / k, yy = y0 + 4 + i * bandH + (bandH - bh) / 2 + (c.stacked ? 0 : si * slot);
              const xa = xPixV(Math.min(a, b)), xb = xPixV(Math.max(a, b));
              body += '<rect x="' + r1(xa) + '" y="' + r1(yy) + '" width="' + r1(Math.max(0.5, xb - xa)) + '" height="' + r1(Math.max(1, slot - (c.stacked ? 0 : 1))) + '" rx="2"' + K.fill(si) + "><title>" + esc(tip) + "</title></rect>";
              if (!c.stacked && n * k <= 30) body += '<text x="' + r1(v >= 0 ? xb + 4 : xa - 4) + '" y="' + r1(yy + slot / 2 + 3.5) + '" text-anchor="' + (v >= 0 ? "start" : "end") + '" font-size="10"' + K.dim("wb-ch-lbl") + ">" + esc(unitize(fmt(v, true), unit)) + "</text>";
            } else {
              const gw = band * 0.78, slot = c.stacked ? gw : gw / k, xx = x0 + i * band + (band - gw) / 2 + (c.stacked ? 0 : si * slot);
              const ya = yPix(Math.max(a, b)), yb = yPix(Math.min(a, b));
              body += '<rect x="' + r1(xx) + '" y="' + r1(ya) + '" width="' + r1(Math.max(1, slot - (c.stacked || k === 1 ? 0 : 1))) + '" height="' + r1(Math.max(0.5, yb - ya)) + '" rx="2"' + K.fill(si) + "><title>" + esc(tip) + "</title></rect>";
              if (!c.stacked && n * k <= 24) body += '<text x="' + r1(xx + slot / 2) + '" y="' + r1(v >= 0 ? ya - 4 : yb + 11) + '" text-anchor="middle" font-size="10"' + K.dim("wb-ch-lbl") + ">" + esc(unitize(fmt(v, true), unit)) + "</text>";
            }
          });
        }
      } else if (c.type === "line" || c.type === "area") {
        const cum = new Array(n).fill(0);
        c.series.forEach((s, si) => {
          const pts = [], base = [];
          for (let i = 0; i < n; i++) {
            const v = s.values[i];
            if (v == null) { pts.push(null); base.push(null); continue; }
            const lowV = c.stacked ? cum[i] : 0;
            if (c.stacked) cum[i] += v;
            const x = x0 + (i + 0.5) * band;
            pts.push([x, yPix(c.stacked ? cum[i] : v), v]);
            base.push([x, yPix(c.stacked ? lowV : Math.max(ys.lo, Math.min(ys.hi, 0)))]);
          }
          // runs without gaps
          const runs = []; let cur = [];
          pts.forEach((p, i) => { if (p) cur.push([p, base[i]]); else { if (cur.length) runs.push(cur); cur = []; } });
          if (cur.length) runs.push(cur);
          runs.forEach((run) => {
            if (c.type === "area") {
              const d = "M" + run.map((q) => r1(q[0][0]) + " " + r1(q[0][1])).join(" L") + " L" + run.slice().reverse().map((q) => r1(q[1][0]) + " " + r1(q[1][1])).join(" L") + " Z";
              body += '<path d="' + d + '"' + K.fill(si, ' fill-opacity="0.28"') + "/>";
            }
            if (run.length > 1) body += '<path d="M' + run.map((q) => r1(q[0][0]) + " " + r1(q[0][1])).join(" L") + '"' + K.stroke(si) + "/>";
          });
          if (n <= 60) pts.forEach((p, i) => { if (p) body += '<circle cx="' + r1(p[0]) + '" cy="' + r1(p[1]) + '" r="' + (n > 30 ? 2 : 3.2) + '"' + K.fill(si) + "><title>" + esc((s.name ? s.name + " — " : "") + catName(i) + ": " + tipVal(p[2])) + "</title></circle>"; });
        });
      } else if (scatter) {
        c.series.forEach((s, si) => s.pts.forEach((p) => {
          const px = x0 + (p.x - xs.lo) / (xs.hi - xs.lo) * pw, py = yPix(p.y);
          body += '<circle cx="' + r1(px) + '" cy="' + r1(py) + '" r="4"' + K.fill(si, ' fill-opacity="0.75"') + "><title>" + esc((s.name ? s.name + " — " : "") + "x " + fmt(p.x, false) + ", y " + tipVal(p.y)) + "</title></circle>";
        }));
      }
      // category labels
      if (horiz) {
        for (let i = 0; i < n; i++) body += "<g><title>" + esc(c.labels[i]) + '</title><text x="' + (x0 - 6) + '" y="' + r1(y0 + 4 + i * bandH + bandH / 2 + 3.5) + '" text-anchor="end" font-size="11"' + K.text("wb-ch-t") + ">" + esc(clip(c.labels[i], 22)) + "</text></g>";
      } else if (!scatter) {
        for (let i = 0; i < n; i += step) {
          const x = r1(x0 + (i + 0.5) * band), y = y1 + 15;
          body += "<g><title>" + esc(c.labels[i]) + "</title>" + (rotate
            ? '<text x="' + x + '" y="' + y + '" text-anchor="end" font-size="10" transform="rotate(-35 ' + x + " " + y + ')"' + K.text("wb-ch-t") + ">" + esc(clip(c.labels[i], 16)) + "</text>"
            : '<text x="' + x + '" y="' + y + '" text-anchor="middle" font-size="11"' + K.text("wb-ch-t") + ">" + esc(clip(c.labels[i], 16)) + "</text>") + "</g>";
        }
      }
      // axis titles
      const xt = horiz ? c.ylabel : c.xlabel;
      if (xt) body += '<text x="' + r1(x0 + pw / 2) + '" y="' + (y1 + xAxisH + 12) + '" text-anchor="middle" font-size="11"' + K.dim("wb-ch-t") + ">" + esc(xt) + "</text>";
      if (!horiz && c.ylabel) body += '<text transform="translate(12 ' + r1(y0 + plotH / 2) + ') rotate(-90)" text-anchor="middle" font-size="11"' + K.dim("wb-ch-t") + ">" + esc(c.ylabel) + "</text>";
      if (horiz && c.xlabel) body += '<text x="' + (x0 - catLabW - 2) + '" y="' + (y0 - 4) + '" font-size="11"' + K.dim("wb-ch-t") + ">" + esc(c.xlabel) + "</text>";
      body += legendBlock(y1 + xAxisH + xTitleH + 12);
    }

    // a short text description for screen readers: type, title, and the first few values
    const desc = describe(c);
    const label = (c.title || (c.type + " chart"));
    out.push('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' + W + " " + H + '" role="img" aria-labelledby="' + uid + "t " + uid + 'd" ' + font + (standalone ? ' width="' + W + '" height="' + H + '"' : ' preserveAspectRatio="xMidYMid meet"') + ' class="wb-chart-svg">');
    out.push("<title id=\"" + uid + "t\">" + esc(label) + '</title><desc id="' + uid + 'd">' + esc(desc) + "</desc>");
    if (standalone) out.push('<rect x="0" y="0" width="' + W + '" height="' + H + '" fill="' + T.bg + '"/>');
    out.push(titleBlock(), body);
    out.push("</svg>");
    return { ok: true, svg: out.join(""), chart: c, notes: nz.notes, desc, width: W, height: H };
  }

  function describe(c) {
    const names = { bar: "Bar", line: "Line", area: "Area", pie: "Pie", donut: "Donut", scatter: "Scatter" };
    let s = (names[c.type] || "") + " chart" + (c.title ? ": " + c.title : "") + ". ";
    if (c.type === "scatter") s += c.series.map((x) => (x.name ? x.name + ": " : "") + x.pts.length + " points").join("; ") + ".";
    else {
      const list = c.series.map((x) => (x.name ? x.name + ": " : "") + x.values.slice(0, 12).map((v, i) => c.labels[i] + " " + (v == null ? "n/a" : fmt(v, false))).join(", ") + (x.values.length > 12 ? ", and " + (x.values.length - 12) + " more" : ""));
      s += list.join("; ") + (c.unit ? " (" + c.unit + ")" : "") + ".";
    }
    return s.slice(0, 480);
  }

  // ── from a table ──
  // rows: [[header...], [cells...]...] of plain text. First column = labels, every mostly-numeric column = a series.
  function fromRows(rows, type) {
    if (!rows || rows.length < 2) return null;
    const head = rows[0], body = rows.slice(1, LIMITS.labels + 1);
    const cols = head.length;
    const numeric = [];
    for (let j = 1; j < cols; j++) {
      const vals = body.map((r) => num(r[j]));
      const have = vals.filter((v) => v != null).length;
      if (have && have >= body.length * 0.5) numeric.push({ j, vals });
    }
    if (!numeric.length) return null;
    // a unit only when every numeric column carries it (a share in % next to a count is not "300%")
    const unitOf = (c) => { const m = body.map((r) => r[c.j] || "").join(" "); return /%/.test(m) ? "%" : /\$/.test(m) ? "$" : ""; };
    const units = numeric.map(unitOf);
    const unitGuess = units.every((u) => u === units[0]) ? units[0] : "";
    return { type: type || "bar", title: "", labels: body.map((r) => String(r[0] == null ? "" : r[0])), x: { label: String(head[0] || "") }, series: numeric.slice(0, LIMITS.series).map((c) => ({ name: String(head[c.j] || ""), values: c.vals })), unit: unitGuess };
  }

  // ── the type "Chart this" starts with ──
  // Labels that run in order: years, dates, months, quarters, weekdays, "Day 3" / "Turn 2", or plain numbers that only go up (three or more of them).
  const MONTH = "jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec|january|february|march|april|june|july|august|september|october|november|december";
  const DAY = "mon|tue|tues|wed|thu|thur|thurs|fri|sat|sun|monday|tuesday|wednesday|thursday|friday|saturday|sunday";
  const TIME_LABEL = new RegExp("^(?:\\d{4}(?:[-/.]\\d{1,2}){0,2}|\\d{1,2}[-/.]\\d{1,2}[-/.]\\d{2,4}|(?:" + MONTH + ")\\.?(?:\\s*[-']?\\d{2,4})?|\\d{1,2}\\s+(?:" + MONTH + ")\\.?(?:\\s+\\d{2,4})?|q[1-4](?:\\s*[-']?\\s*\\d{2,4})?|\\d{4}\\s*[-]?\\s*q[1-4]|(?:" + DAY + ")\\.?|(?:year|yr|day|week|month|turn|round|session|level|lvl|age|era|hour|minute|step)\\s*\\d+)$", "i");
  function timeLike(labels) {
    const ls = (labels || []).map((l) => String(l == null ? "" : l).trim());
    if (ls.length < 3 || ls.some((l) => !l)) return false;
    if (ls.every((l) => TIME_LABEL.test(l))) return true;
    const ns = ls.map((l) => (/^[-+]?\d+(\.\d+)?$/.test(l) ? Number(l) : null));
    return ns.every((n) => n != null) && ns.every((n, i) => i === 0 || n > ns[i - 1]);
  }
  // spec: what fromRows gives. Time-like labels: line. One column of 2 to 8 values (none missing, none negative, something above zero): pie. Several columns: grouped bar. Else bar.
  function autoType(spec) {
    if (!spec || !Array.isArray(spec.series) || !spec.series.length || !Array.isArray(spec.labels)) return "bar";
    if (timeLike(spec.labels)) return "line";
    if (spec.series.length === 1) {
      const v = spec.series[0].values || [];
      if (v.length >= 2 && v.length <= 8 && v.every((x) => typeof x === "number" && isFinite(x) && x >= 0) && v.some((x) => x > 0)) return "pie";
    }
    return "bar";
  }

  // ── a chart's own data as CSV (the chart toolbar and node tests) ──
  function csvCell(v) {
    let s = v == null ? "" : String(v);
    if (/^[=+\-@\t\r]/.test(s) && !/^-?\d+(\.\d+)?$/.test(s)) s = "'" + s;
    return /[",\n\r]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
  }
  function toCsv(chart) {
    if (!chart) return "";
    if (chart.type === "scatter") return ["series,x,y"].concat([].concat.apply([], chart.series.map((s) => s.pts.map((p) => [csvCell(s.name), p.x, p.y].join(","))))).join("\n") + "\n";
    return [["", ...chart.series.map((s) => s.name)].map(csvCell).join(",")].concat(chart.labels.map((l, i) => [csvCell(l)].concat(chart.series.map((s) => s.values[i] == null ? "" : s.values[i])).join(","))).join("\n") + "\n";
  }

  const api = { LIMITS, TYPES, num, fmt, unitize, normalize, render, describe, fromRows, autoType, timeLike, toCsv, parseJson, niceScale, esc };
  root.wbChart = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
