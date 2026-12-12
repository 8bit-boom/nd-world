//! Charts as plain SVG text: a chart spec (JSON) in, one standalone `<svg>` out. The Rust twin of `static/js/workbench-chart.js` (same spec, same limits;
//! the page draws with classes and CSS variables, this draws with concrete light-theme colours because a file has no page around it). No crate beyond serde_json.
//!
//! Spec: `{"type":"bar|line|area|pie|donut|scatter","title":"","x":{"label":"","values":[...]} | "labels":[...],"y":{"label":""},
//!         "series":[{"name":"","values":[...]}],"stacked":false,"horizontal":false,"unit":""}`
//! scatter: x values and each series' values are the numbers (or series `points` [[x,y],...]). pie/donut: labels + the first series.
use serde_json::Value;

const MAX_LABELS: usize = 200;
const MAX_SERIES: usize = 12;
const MAX_POINTS: usize = 1500;
const MAX_MARKS: usize = 1000;
const MAX_SLICES: usize = 12;
const PAL: [&str; 12] = ["#2563eb", "#e8590c", "#2f9e44", "#9c36b5", "#d6336c", "#0c8599", "#d98e04", "#5c7cfa", "#74b816", "#c92a2a", "#495057", "#087f5b"];
const TEXT: &str = "#1f2933";
const DIM: &str = "#52606d";
const GRID: &str = "#dde2e7";
const AXIS: &str = "#8896a5";
const BG: &str = "#ffffff";
const W: f64 = 640.0;

struct Series {
    name: String,
    values: Vec<Option<f64>>,
    pts: Vec<(f64, f64)>,
}

pub struct Chart {
    typ: String,
    title: String,
    subtitle: String,
    unit: String,
    stacked: bool,
    horizontal: bool,
    labels: Vec<String>,
    series: Vec<Series>,
    xlabel: String,
    ylabel: String,
    #[allow(dead_code)]
    pub notes: Vec<String>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn clip(s: &str, n: usize) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.trim();
    if t.chars().count() > n { format!("{}…", t.chars().take(n - 1).collect::<String>()) } else { t.to_string() }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

/// A number from a number or a string like "1,200", "45%", "$3.5"; anything else is missing.
fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => {
            let t: String = s.chars().filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | '%') && !c.is_whitespace()).collect();
            let ok = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) && t.chars().any(|c| c.is_ascii_digit());
            if ok { t.parse::<f64>().ok().filter(|x| x.is_finite()) } else { None }
        }
        _ => None,
    }
}

/// The JSON of a spec, forgiving a trailing comma and typographic quotes.
pub fn parse_spec(text: &str) -> Result<Value, String> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Ok(v);
    }
    let fixed = t.replace(['\u{201c}', '\u{201d}'], "\"");
    let re = regex::Regex::new(r",\s*([}\]])").unwrap();
    let fixed = re.replace_all(&fixed, "$1").to_string();
    serde_json::from_str::<Value>(&fixed).map_err(|e| format!("The chart is not valid JSON ({})", clip(&e.to_string(), 120)))
}

fn series_values(s: &Value) -> Vec<Value> {
    match s {
        Value::Array(a) => a.clone(),
        Value::Object(o) => ["values", "data", "y", "points"].iter().find_map(|k| o.get(*k).and_then(Value::as_array).cloned()).unwrap_or_default(),
        _ => vec![],
    }
}

pub fn normalize(spec: &Value) -> Result<Chart, String> {
    let Some(obj) = spec.as_object() else {
        return Err("A chart is a JSON object: {\"type\":\"bar\",\"labels\":[...],\"series\":[{\"name\":\"...\",\"values\":[...]}]}".into());
    };
    let mut notes: Vec<String> = vec![];
    let get = |k: &str| obj.get(k);
    let mut typ = ["type", "kind", "chart"].iter().find_map(|k| get(k).and_then(Value::as_str)).unwrap_or("bar").to_lowercase().replace([' ', '-'], "_");
    if let Some(t) = typ.strip_suffix("_chart") { typ = t.to_string(); }
    let mut stacked = get("stacked").and_then(Value::as_bool).unwrap_or(false);
    let mut horizontal = get("horizontal").and_then(Value::as_bool).unwrap_or(false) || get("orientation").and_then(Value::as_str) == Some("horizontal") || get("indexAxis").and_then(Value::as_str) == Some("y");
    match typ.as_str() {
        "hbar" | "horizontal_bar" | "bar_horizontal" | "barh" => { typ = "bar".into(); horizontal = true; }
        "stacked_bar" | "stacked_column" => { typ = "bar".into(); stacked = true; }
        "stacked_area" => { typ = "area".into(); stacked = true; }
        "column" => typ = "bar".into(),
        "doughnut" => typ = "donut".into(),
        "xy" | "scatterplot" | "scatter_plot" => typ = "scatter".into(),
        _ => {}
    }
    if !["bar", "line", "area", "pie", "donut", "scatter"].contains(&typ.as_str()) {
        return Err(format!("Unknown chart type \"{}\": use bar, line, area, pie, donut, scatter", clip(&typ, 24)));
    }
    let xo = get("x").and_then(Value::as_object);
    let yo = get("y").and_then(Value::as_object);
    let arr = |v: Option<&Value>| v.and_then(Value::as_array).cloned();
    let mut labels: Option<Vec<Value>> = arr(get("labels")).or_else(|| arr(get("categories"))).or_else(|| xo.and_then(|o| arr(o.get("values")).or_else(|| arr(o.get("labels"))).or_else(|| arr(o.get("categories"))))).or_else(|| arr(get("x")));
    if typ == "scatter" {
        if let Some(v) = xo.and_then(|o| arr(o.get("values"))) { labels = Some(v); }
    }
    let mut raw: Option<Vec<Value>> = match get("series") {
        Some(Value::Array(a)) => Some(a.clone()),
        Some(Value::Object(m)) => Some(m.iter().map(|(k, v)| serde_json::json!({"name": k, "values": v})).collect()),
        _ => None,
    };
    if raw.is_none() {
        if let Some(d) = get("data").and_then(Value::as_array).filter(|d| d.first().map_or(false, Value::is_object)) {
            labels = Some(d.iter().map(|x| x.get("label").or_else(|| x.get("name")).cloned().unwrap_or(Value::Null)).collect());
            raw = Some(vec![serde_json::json!({"name": "", "values": d.iter().map(|x| x.get("value").or_else(|| x.get("y")).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()})]);
        } else if let Some(d) = get("slices").and_then(Value::as_array) {
            labels = Some(d.iter().map(|x| x.get("label").or_else(|| x.get("name")).cloned().unwrap_or(Value::Null)).collect());
            raw = Some(vec![serde_json::json!({"name": "", "values": d.iter().map(|x| x.get("value").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()})]);
        } else if let Some(v) = get("values").and_then(Value::as_array).or_else(|| get("data").and_then(Value::as_array)) {
            raw = Some(vec![serde_json::json!({"name": get("name").and_then(Value::as_str).unwrap_or(""), "values": v})]);
        }
    }
    let Some(mut raw) = raw.filter(|r| !r.is_empty()) else {
        return Err("The chart has no series: add \"series\": [{\"name\": \"...\", \"values\": [1, 2, 3]}]".into());
    };
    let pie = typ == "pie" || typ == "donut";
    if raw.len() > MAX_SERIES && !pie { notes.push(format!("Showing the first {MAX_SERIES} of {} series", raw.len())); }
    raw.truncate(if pie { 1 } else { MAX_SERIES });
    let scatter = typ == "scatter";
    let many = raw.len() > 1;
    let mut series: Vec<Series> = vec![];
    for (si, rs) in raw.iter().enumerate() {
        let name = rs.as_object().and_then(|o| ["name", "label", "title"].iter().find_map(|k| o.get(*k).map(text_of))).filter(|s| !s.is_empty()).unwrap_or_else(|| if many { format!("Series {}", si + 1) } else { String::new() });
        let name = clip(&name, 40);
        let vals = series_values(rs);
        if scatter {
            let used: usize = series.iter().map(|s| s.pts.len()).sum();
            let room = MAX_POINTS.saturating_sub(used);
            let mut pts = vec![];
            for (i, v) in vals.iter().enumerate() {
                if pts.len() >= room { break; }
                let p = match v {
                    Value::Array(a) => (a.first().and_then(num), a.get(1).and_then(num)),
                    Value::Object(o) => (o.get("x").and_then(num), o.get("y").and_then(num)),
                    _ => match &labels { Some(l) => (l.get(i).and_then(num), num(v)), None => (Some(i as f64 + 1.0), num(v)) },
                };
                if let (Some(x), Some(y)) = p { pts.push((x, y)); }
            }
            if vals.len() > pts.len() { notes.push(format!("Showing the first {MAX_POINTS} points")); }
            series.push(Series { name, values: vec![], pts });
        } else {
            if vals.len() > MAX_LABELS { notes.push(format!("Showing the first {MAX_LABELS} of {} values", vals.len())); }
            let values = vals.iter().take(MAX_LABELS).map(|v| match v { Value::Object(o) if o.contains_key("value") => o.get("value").and_then(num), _ => num(v) }).collect();
            series.push(Series { name, values, pts: vec![] });
        }
    }
    let mut labs: Vec<String> = vec![];
    if !scatter {
        let n = series.iter().map(|s| s.values.len()).chain(std::iter::once(labels.as_ref().map_or(0, |l| l.len().min(MAX_LABELS)))).max().unwrap_or(0);
        if n == 0 { return Err("The chart has no values to draw".into()); }
        labs = (0..n).map(|i| match labels.as_ref().and_then(|l| l.get(i)) { Some(v) if !v.is_null() && !v.is_object() && !v.is_array() => clip(&text_of(v), 40), _ => (i + 1).to_string() }).collect();
        for s in series.iter_mut() { s.values.resize(n, None); }
        let keep = (MAX_MARKS / series.len()).max(1);
        if n > keep {
            labs.truncate(keep);
            for s in series.iter_mut() { s.values.truncate(keep); }
            notes.push(format!("Showing the first {keep} of {n} values"));
        }
    }
    let any = if scatter { series.iter().any(|s| !s.pts.is_empty()) } else { series.iter().any(|s| s.values.iter().any(Option::is_some)) };
    if !any { return Err("The chart has no numeric values to draw (text and empty cells are skipped)".into()); }
    if pie {
        let mut neg = false;
        for v in series[0].values.iter_mut() { if matches!(v, Some(x) if *x < 0.0) { *v = Some(0.0); neg = true; } }
        if neg { notes.push("Negative values cannot be pie slices and were set to 0".into()); }
        if series[0].values.iter().flatten().sum::<f64>() <= 0.0 { return Err("A pie needs values that add up to more than 0".into()); }
    }
    let s_of = |k: &str| get(k).map(text_of).unwrap_or_default();
    let lab = |o: Option<&serde_json::Map<String, Value>>, fallback: &str| clip(&o.and_then(|o| o.get("label").or_else(|| o.get("title"))).map(text_of).filter(|s| !s.is_empty()).unwrap_or_else(|| s_of(fallback)), 60);
    let unit = { let u = s_of("unit"); if u.is_empty() { yo.and_then(|o| o.get("unit")).map(text_of).unwrap_or_default() } else { u } };
    Ok(Chart {
        stacked: stacked && (typ == "bar" || typ == "area"), horizontal: horizontal && typ == "bar", typ, title: clip(&s_of("title"), 120), subtitle: clip(&s_of("subtitle"), 120), unit: clip(&unit, 8),
        labels: labs, series, xlabel: lab(xo, "xlabel"), ylabel: lab(yo, "ylabel"), notes,
    })
}

// ── numbers ──
fn group(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 { out.push(','); }
        out.push(*c);
    }
    out
}
fn trim_num(x: f64, dec: usize) -> String {
    let s = format!("{:.*}", dec, x);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}
pub fn fmt(v: f64, compact: bool) -> String {
    if !v.is_finite() { return String::new(); }
    let a = v.abs();
    if compact {
        if a >= 1e9 { return format!("{}B", trim_num(v / 1e9, 1)); }
        if a >= 1e6 { return format!("{}M", trim_num(v / 1e6, 1)); }
        if a >= 1e4 { return format!("{}k", trim_num(v / 1e3, 1)); }
    }
    let s = if a >= 1000.0 { format!("{}", v.round() as i64) } else if a >= 100.0 { trim_num(v, 1) } else if a >= 1.0 { trim_num(v, 2) } else if a == 0.0 { "0".into() } else { trim_num(v, (2.0 - a.log10().floor()).clamp(0.0, 12.0) as usize) };
    let (neg, body) = match s.strip_prefix('-') { Some(b) => (true, b.to_string()), None => (false, s.clone()) };
    let mut parts = body.splitn(2, '.');
    let int = group(parts.next().unwrap_or(""));
    format!("{}{}{}", if neg { "-" } else { "" }, int, parts.next().map(|f| format!(".{f}")).unwrap_or_default())
}
fn unitize(s: String, unit: &str) -> String {
    if unit.is_empty() || s.is_empty() { return s; }
    if matches!(unit, "$" | "€" | "£" | "¥") { return match s.strip_prefix('-') { Some(r) => format!("-{unit}{r}"), None => format!("{unit}{s}") }; }
    format!("{s}{}{unit}", if unit.starts_with('%') || unit.starts_with('°') { "" } else { " " })
}
fn r1(x: f64) -> String { let r = (x * 10.0).round() / 10.0; if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") } }

fn nice_scale(mut lo: f64, mut hi: f64, want: f64) -> (f64, f64, Vec<f64>) {
    if !lo.is_finite() || !hi.is_finite() { lo = 0.0; hi = 1.0; }
    if lo == hi { if lo == 0.0 { hi = 1.0 } else { let d = lo.abs() * 0.1; lo -= d; hi += d; } }
    let raw = (hi - lo) / want.max(1.0);
    let p = 10f64.powf(raw.log10().floor());
    let f = raw / p;
    let step = (if f <= 1.0 { 1.0 } else if f <= 2.0 { 2.0 } else if f <= 5.0 { 5.0 } else { 10.0 }) * p;
    let a = (lo / step + 1e-9).floor() * step;
    let b = (hi / step - 1e-9).ceil() * step;
    let mut ticks = vec![];
    let mut v = a;
    let mut k = 0;
    while v <= b + step * 1e-6 && k < 40 { ticks.push(if v.abs() < step * 1e-9 { 0.0 } else { v }); v += step; k += 1; }
    (a, b, ticks)
}

fn fill(i: usize, extra: &str) -> String { format!(" fill=\"{}\"{extra}", PAL[i % 12]) }
fn stroke(i: usize) -> String { format!(" fill=\"none\" stroke=\"{}\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"", PAL[i % 12]) }
fn tw(s: &str) -> f64 { s.chars().count() as f64 * 6.3 }
fn text(x: f64, y: f64, anchor: &str, size: u32, color: &str, extra: &str, body: &str) -> String {
    format!("<text x=\"{}\" y=\"{}\" text-anchor=\"{anchor}\" font-size=\"{size}\"{extra} fill=\"{color}\">{}</text>", r1(x), r1(y), esc(body))
}

pub fn describe(c: &Chart) -> String {
    let names = match c.typ.as_str() { "bar" => "Bar", "line" => "Line", "area" => "Area", "pie" => "Pie", "donut" => "Donut", _ => "Scatter" };
    let mut s = format!("{names} chart{}. ", if c.title.is_empty() { String::new() } else { format!(": {}", c.title) });
    if c.typ == "scatter" {
        s += &c.series.iter().map(|x| format!("{}{} points", if x.name.is_empty() { String::new() } else { format!("{}: ", x.name) }, x.pts.len())).collect::<Vec<_>>().join("; ");
    } else {
        s += &c.series.iter().map(|x| {
            let vals = x.values.iter().take(12).enumerate().map(|(i, v)| format!("{} {}", c.labels[i], v.map(|v| fmt(v, false)).unwrap_or_else(|| "n/a".into()))).collect::<Vec<_>>().join(", ");
            format!("{}{}{}", if x.name.is_empty() { String::new() } else { format!("{}: ", x.name) }, vals, if x.values.len() > 12 { format!(", and {} more", x.values.len() - 12) } else { String::new() })
        }).collect::<Vec<_>>().join("; ");
        if !c.unit.is_empty() { s += &format!(" ({})", c.unit); }
    }
    s.push('.');
    s.chars().take(480).collect()
}

/// A chart spec (a JSON value) as a standalone SVG document string.
pub fn render_svg(spec: &Value) -> Result<String, String> {
    let c = normalize(spec)?;
    Ok(draw(&c))
}

fn draw(c: &Chart) -> String {
    let unit = c.unit.as_str();
    let tip = |v: f64| unitize(fmt(v, false), unit);
    let pie = c.typ == "pie" || c.typ == "donut";
    let multi = c.series.len() > 1 && !pie;
    // legend rows
    let mut leg_rows: Vec<Vec<(usize, String, f64, f64)>> = vec![];
    if multi {
        let (mut row, mut x) = (vec![], 0.0);
        for (i, s) in c.series.iter().enumerate() {
            let name = if s.name.is_empty() { format!("Series {}", i + 1) } else { s.name.clone() };
            let w = 22.0 + tw(&name) + 16.0;
            if x + w > W - 48.0 && !row.is_empty() { leg_rows.push(std::mem::take(&mut row)); x = 0.0; }
            row.push((i, name, x, w));
            x += w;
        }
        if !row.is_empty() { leg_rows.push(row); }
    }
    let leg_h = if leg_rows.is_empty() { 0.0 } else { leg_rows.len() as f64 * 18.0 + 6.0 };
    let top = if c.title.is_empty() { 14.0 } else if c.subtitle.is_empty() { 38.0 } else { 52.0 };
    let mut body = String::new();
    let h;
    if pie {
        let mut vals: Vec<(String, f64)> = c.series[0].values.iter().enumerate().map(|(i, v)| (c.labels[i].clone(), v.unwrap_or(0.0))).filter(|d| d.1 > 0.0).collect();
        vals.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let slices = if vals.len() > MAX_SLICES { let rest: f64 = vals[MAX_SLICES - 1..].iter().map(|d| d.1).sum(); let mut v = vals[..MAX_SLICES - 1].to_vec(); v.push(("Other".into(), rest)); v } else { vals };
        let total: f64 = slices.iter().map(|d| d.1).sum();
        h = 300f64.max(top + 26.0 * slices.len() as f64 + 30.0);
        let (cx, cy) = (190.0, top + (h - top) / 2.0);
        let r = 140f64.min((h - top - 20.0) / 2.0);
        let mut ang = -std::f64::consts::FRAC_PI_2;
        for (i, (label, v)) in slices.iter().enumerate() {
            let frac = v / total;
            let a1 = ang + frac * std::f64::consts::PI * 2.0;
            let t = format!("{label}: {} ({}%)", tip(*v), format!("{:.*}", if frac < 0.1 { 1 } else { 0 }, frac * 100.0));
            if slices.len() == 1 {
                body += &format!("<circle cx=\"{}\" cy=\"{}\" r=\"{}\"{}><title>{}</title></circle>", r1(cx), r1(cy), r1(r), fill(i, ""), esc(&t));
            } else {
                let (x0, y0, x1, y1) = (cx + r * ang.cos(), cy + r * ang.sin(), cx + r * a1.cos(), cy + r * a1.sin());
                body += &format!("<path d=\"M{} {} L{} {} A{} {} 0 {} 1 {} {} Z\"{} stroke=\"{BG}\" stroke-width=\"1.5\"><title>{}</title></path>", r1(cx), r1(cy), r1(x0), r1(y0), r1(r), r1(r), if frac > 0.5 { 1 } else { 0 }, r1(x1), r1(y1), fill(i, ""), esc(&t));
            }
            if frac >= 0.06 {
                let am = (ang + a1) / 2.0;
                let rr = if c.typ == "donut" { r * 0.775 } else { r * 0.62 };
                body += &format!("<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-size=\"11\" font-weight=\"600\" fill=\"#ffffff\">{}%</text>", r1(cx + rr * am.cos()), r1(cy + rr * am.sin() + 4.0), (frac * 100.0).round());
            }
            ang = a1;
        }
        if c.typ == "donut" {
            body += &format!("<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{BG}\"/>", r1(cx), r1(cy), r1(r * 0.55));
            body += &text(cx, cy + 2.0, "middle", 16, TEXT, " font-weight=\"600\"", &unitize(fmt(total, true), unit));
            body += &text(cx, cy + 18.0, "middle", 10, DIM, "", "total");
        }
        let lx = 380.0;
        for (i, (label, v)) in slices.iter().enumerate() {
            let y = cy - (slices.len() as f64 * 24.0) / 2.0 + i as f64 * 24.0 + 12.0;
            let share = format!("{:.*}", if v / total < 0.1 { 1 } else { 0 }, v / total * 100.0);
            body += &format!("<g><rect x=\"{}\" y=\"{}\" width=\"12\" height=\"12\" rx=\"2\"{}/><text x=\"{}\" y=\"{}\" font-size=\"12\" fill=\"{TEXT}\">{}<tspan dx=\"6\" fill=\"{DIM}\">{} · {share}%</tspan></text></g>", r1(lx), r1(y - 10.0), fill(i, ""), r1(lx + 18.0), r1(y), esc(&clip(label, 22)), esc(&unitize(fmt(*v, true), unit)));
        }
    } else {
        let scatter = c.typ == "scatter";
        let horiz = c.horizontal;
        let n = c.labels.len();
        let mut vals: Vec<f64> = vec![];
        let (mut xlo, mut xhi) = (f64::INFINITY, f64::NEG_INFINITY);
        if scatter {
            for s in &c.series { for p in &s.pts { vals.push(p.1); xlo = xlo.min(p.0); xhi = xhi.max(p.0); } }
        } else if c.stacked {
            for i in 0..n { let (mut pos, mut neg) = (0.0, 0.0); for s in &c.series { if let Some(v) = s.values[i] { if v >= 0.0 { pos += v } else { neg += v } } } vals.extend([pos, neg, 0.0]); }
        } else { for s in &c.series { vals.extend(s.values.iter().flatten()); } }
        let bounds = |v: &[f64]| v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| (l.min(*x), h.max(*x)));
        let (lo0, hi0) = bounds(&vals);
        if c.typ == "bar" || c.typ == "area" || (!scatter && lo0 > 0.0 && lo0 <= hi0 * 0.5) { vals.push(0.0); }
        let (lo, hi) = bounds(&vals);
        let (ylo, yhi, yticks) = nice_scale(lo, hi, 5.0);
        let xs = if scatter { Some(nice_scale(xlo, xhi, 6.0)) } else { None };
        let ylabs: Vec<String> = yticks.iter().map(|v| fmt(*v, true)).collect();
        let y_lab_w = ylabs.iter().map(|t| tw(t)).fold(0.0, f64::max) + 8.0;
        let cat_lab_w = if horiz { (c.labels.iter().map(|l| tw(&clip(l, 22))).fold(0.0, f64::max) + 8.0).min(150.0) } else { 0.0 };
        let left = (if horiz { cat_lab_w } else { y_lab_w }) + if !c.ylabel.is_empty() && !horiz { 20.0 } else { 0.0 } + 14.0;
        let (x0, x1) = (left, W - 20.0);
        let pw = x1 - x0;
        let k = c.series.len() as f64;
        let band_h = if horiz { 14f64.max(34f64.min(20.0 * (if c.stacked { 1.0 } else { k }) + 8.0)) } else { 0.0 };
        let plot_h = if horiz { 180f64.max(n as f64 * band_h + 8.0) } else { 230.0 };
        let band = if scatter { 0.0 } else { pw / (n.max(1) as f64) };
        let lab_max = if horiz || scatter { 0.0 } else { c.labels.iter().map(|l| tw(&clip(l, 16))).fold(0.0, f64::max) };
        let rotate = !horiz && !scatter && lab_max > band * 0.92;
        let step = if !horiz && !scatter { (((if rotate { 14.0 } else { lab_max + 6.0 }) / band.max(1.0)).ceil() as usize).max(1) } else { 1 };
        let x_axis_h = if horiz || scatter { 22.0 } else if rotate { 70f64.min(lab_max * 0.6 + 14.0) } else { 22.0 };
        let x_title_h = if horiz { if c.ylabel.is_empty() { 0.0 } else { 16.0 } } else if c.xlabel.is_empty() { 0.0 } else { 16.0 };
        let (y0, y1) = (top, top + plot_h);
        h = (y1 + x_axis_h + x_title_h + leg_h + 12.0).round();
        let ypix = |v: f64| y1 - (v - ylo) / (yhi - ylo) * plot_h;
        let xpix_v = |v: f64| x0 + (v - ylo) / (yhi - ylo) * pw;
        let grid = format!(" stroke=\"{GRID}\" stroke-width=\"1\"");
        let axis = format!(" stroke=\"{AXIS}\" stroke-width=\"1\"");
        if horiz {
            for (i, v) in yticks.iter().enumerate() { let x = xpix_v(*v); body += &format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{grid}/>{}", r1(x), r1(y0), r1(x), r1(y1), text(x, y1 + 15.0, "middle", 10, DIM, "", &ylabs[i])); }
        } else {
            for (i, v) in yticks.iter().enumerate() { let y = ypix(*v); body += &format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{}/>{}", r1(x0), r1(y), r1(x1), r1(y), if *v == 0.0 { &axis } else { &grid }, text(x0 - 6.0, y + 3.5, "end", 10, DIM, "", &ylabs[i])); }
        }
        if let Some((xl, xh, xt)) = &xs {
            for v in xt { let x = x0 + (v - xl) / (xh - xl) * pw; body += &format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{grid}/>{}", r1(x), r1(y0), r1(x), r1(y1), text(x, y1 + 15.0, "middle", 10, DIM, "", &fmt(*v, true))); }
        }
        body += &format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{axis}/>", r1(x0), r1(y1), r1(x1), r1(y1));
        if horiz { body += &format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{axis}/>", r1(xpix_v(0.0)), r1(y0), r1(xpix_v(0.0)), r1(y1)); }
        let sname = |s: &Series| if s.name.is_empty() { String::new() } else { format!("{} — ", s.name) };
        if c.typ == "bar" {
            for i in 0..n {
                let (mut pos, mut neg) = (0.0, 0.0);
                for (si, s) in c.series.iter().enumerate() {
                    let Some(v) = s.values[i] else { continue };
                    let t = format!("{}{}: {}", sname(s), c.labels[i], tip(v));
                    let (a, b) = if c.stacked { if v >= 0.0 { let a = pos; pos += v; (a, pos) } else { let a = neg; neg += v; (a, neg) } } else { (0.0, v) };
                    if horiz {
                        let bh = band_h * 0.7;
                        let slot = if c.stacked { bh } else { bh / k };
                        let yy = y0 + 4.0 + i as f64 * band_h + (band_h - bh) / 2.0 + if c.stacked { 0.0 } else { si as f64 * slot };
                        let (xa, xb) = (xpix_v(a.min(b)), xpix_v(a.max(b)));
                        body += &format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"2\"{}><title>{}</title></rect>", r1(xa), r1(yy), r1((xb - xa).max(0.5)), r1((slot - if c.stacked { 0.0 } else { 1.0 }).max(1.0)), fill(si, ""), esc(&t));
                        if !c.stacked && n * c.series.len() <= 30 { body += &text(if v >= 0.0 { xb + 4.0 } else { xa - 4.0 }, yy + slot / 2.0 + 3.5, if v >= 0.0 { "start" } else { "end" }, 10, DIM, "", &unitize(fmt(v, true), unit)); }
                    } else {
                        let gw = band * 0.78;
                        let slot = if c.stacked { gw } else { gw / k };
                        let xx = x0 + i as f64 * band + (band - gw) / 2.0 + if c.stacked { 0.0 } else { si as f64 * slot };
                        let (ya, yb) = (ypix(a.max(b)), ypix(a.min(b)));
                        body += &format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"2\"{}><title>{}</title></rect>", r1(xx), r1(ya), r1((slot - if c.stacked || k == 1.0 { 0.0 } else { 1.0 }).max(1.0)), r1((yb - ya).max(0.5)), fill(si, ""), esc(&t));
                        if !c.stacked && n * c.series.len() <= 24 { body += &text(xx + slot / 2.0, if v >= 0.0 { ya - 4.0 } else { yb + 11.0 }, "middle", 10, DIM, "", &unitize(fmt(v, true), unit)); }
                    }
                }
            }
        } else if c.typ == "line" || c.typ == "area" {
            let mut cum = vec![0.0; n];
            for (si, s) in c.series.iter().enumerate() {
                let mut pts: Vec<Option<(f64, f64, f64, f64)>> = vec![];
                for i in 0..n {
                    match s.values[i] {
                        None => pts.push(None),
                        Some(v) => {
                            let low = if c.stacked { cum[i] } else { 0.0 };
                            if c.stacked { cum[i] += v; }
                            let x = x0 + (i as f64 + 0.5) * band;
                            pts.push(Some((x, ypix(if c.stacked { cum[i] } else { v }), v, ypix(if c.stacked { low } else { 0f64.clamp(ylo, yhi) }))));
                        }
                    }
                }
                let mut runs: Vec<Vec<(f64, f64, f64, f64)>> = vec![];
                let mut cur = vec![];
                for p in &pts { match p { Some(q) => cur.push(*q), None => if !cur.is_empty() { runs.push(std::mem::take(&mut cur)); } } }
                if !cur.is_empty() { runs.push(cur); }
                for run in &runs {
                    if c.typ == "area" {
                        let top_path = run.iter().map(|q| format!("{} {}", r1(q.0), r1(q.1))).collect::<Vec<_>>().join(" L");
                        let back = run.iter().rev().map(|q| format!("{} {}", r1(q.0), r1(q.3))).collect::<Vec<_>>().join(" L");
                        body += &format!("<path d=\"M{top_path} L{back} Z\"{}/>", fill(si, " fill-opacity=\"0.28\""));
                    }
                    if run.len() > 1 { body += &format!("<path d=\"M{}\"{}/>", run.iter().map(|q| format!("{} {}", r1(q.0), r1(q.1))).collect::<Vec<_>>().join(" L"), stroke(si)); }
                }
                if n <= 60 {
                    for (i, p) in pts.iter().enumerate() { if let Some(q) = p { body += &format!("<circle cx=\"{}\" cy=\"{}\" r=\"{}\"{}><title>{}</title></circle>", r1(q.0), r1(q.1), if n > 30 { "2" } else { "3.2" }, fill(si, ""), esc(&format!("{}{}: {}", sname(s), c.labels[i], tip(q.2)))); } }
                }
            }
        } else if let Some((xl, xh, _)) = &xs {
            for (si, s) in c.series.iter().enumerate() {
                for p in &s.pts {
                    body += &format!("<circle cx=\"{}\" cy=\"{}\" r=\"4\"{}><title>{}</title></circle>", r1(x0 + (p.0 - xl) / (xh - xl) * pw), r1(ypix(p.1)), fill(si, " fill-opacity=\"0.75\""), esc(&format!("{}x {}, y {}", sname(s), fmt(p.0, false), tip(p.1))));
                }
            }
        }
        if horiz {
            for i in 0..n { body += &format!("<g><title>{}</title>{}</g>", esc(&c.labels[i]), text(x0 - 6.0, y0 + 4.0 + i as f64 * band_h + band_h / 2.0 + 3.5, "end", 11, TEXT, "", &clip(&c.labels[i], 22))); }
        } else if !scatter {
            let mut i = 0;
            while i < n {
                let (x, y) = (x0 + (i as f64 + 0.5) * band, y1 + 15.0);
                let t = if rotate { text(x, y, "end", 10, TEXT, &format!(" transform=\"rotate(-35 {} {})\"", r1(x), r1(y)), &clip(&c.labels[i], 16)) } else { text(x, y, "middle", 11, TEXT, "", &clip(&c.labels[i], 16)) };
                body += &format!("<g><title>{}</title>{t}</g>", esc(&c.labels[i]));
                i += step;
            }
        }
        let xt = if horiz { &c.ylabel } else { &c.xlabel };
        if !xt.is_empty() { body += &text(x0 + pw / 2.0, y1 + x_axis_h + 12.0, "middle", 11, DIM, "", xt); }
        if !horiz && !c.ylabel.is_empty() { body += &text(0.0, 0.0, "middle", 11, DIM, &format!(" transform=\"translate(12 {}) rotate(-90)\"", r1(y0 + plot_h / 2.0)), &c.ylabel); }
        if horiz && !c.xlabel.is_empty() { body += &text(x0 - cat_lab_w - 2.0, y0 - 4.0, "start", 11, DIM, "", &c.xlabel); }
        let ly = y1 + x_axis_h + x_title_h + 12.0;
        for (ri, row) in leg_rows.iter().enumerate() {
            let total: f64 = row.iter().map(|r| r.3).sum();
            let xs0 = (W - total) / 2.0;
            for (i, name, x, _) in row { body += &format!("<g transform=\"translate({},{})\"><rect x=\"0\" y=\"-9\" width=\"12\" height=\"12\" rx=\"2\"{}/>{}</g>", r1(xs0 + x), r1(ly + ri as f64 * 18.0), fill(*i, ""), text(17.0, 1.0, "start", 11, TEXT, "", &clip(name, 40))); }
        }
    }
    let label = if c.title.is_empty() { format!("{} chart", c.typ) } else { c.title.clone() };
    let mut out = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\" font-family=\"system-ui,-apple-system,Segoe UI,Roboto,sans-serif\" role=\"img\" aria-labelledby=\"ct cd\">", W, h, W, h);
    out += &format!("<title id=\"ct\">{}</title><desc id=\"cd\">{}</desc><rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"{BG}\"/>", esc(&label), esc(&describe(c)), W, h);
    if !c.title.is_empty() { out += &text(W / 2.0, 24.0, "middle", 15, TEXT, " font-weight=\"600\"", &c.title); }
    if !c.subtitle.is_empty() { out += &text(W / 2.0, 42.0, "middle", 11, DIM, "", &c.subtitle); }
    out += &body;
    out += "</svg>";
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(t: &str) -> Value {
        if t == "scatter" { json!({"type": t, "title": "T", "x": {"values": [1, 2, 3]}, "series": [{"name": "A", "values": [1, 2, 3.5]}, {"name": "B", "values": [3, null, "4%"]}]}) }
        else { json!({"type": t, "title": "T", "unit": "%", "labels": ["Mon", "Tue", "Wed"], "series": [{"name": "A", "values": [1, 2, 3.5]}, {"name": "B", "values": [3, null, "4%"]}]}) }
    }

    #[test]
    fn every_type_draws_clean_svg() {
        for t in ["bar", "line", "area", "pie", "donut", "scatter"] {
            let svg = render_svg(&base(t)).unwrap_or_else(|e| panic!("{t}: {e}"));
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"), "{t}");
            for bad in ["NaN", "inf", "undefined", "<script", "foreignObject", " onload", "javascript:"] { assert!(!svg.contains(bad), "{t} has {bad}"); }
            assert!(svg.contains("<title id=\"ct\">T</title>") && svg.contains("<desc"), "{t}");
            assert!(roxmltree::Document::parse(&svg).is_ok(), "{t} is well-formed XML");
        }
    }

    #[test]
    fn variants_and_bad_input() {
        let mut s = base("bar");
        s["stacked"] = json!(true);
        assert!(render_svg(&s).is_ok());
        s["horizontal"] = json!(true);
        assert!(render_svg(&s).is_ok());
        for bad in [json!({"type": "bar", "series": []}), json!({"type": "wat", "series": [{"values": [1]}]}), json!([]), json!({"type": "pie", "labels": ["a"], "series": [{"values": [0]}]}), json!({"labels": ["a"], "series": [{"values": ["x"]}]})] {
            assert!(render_svg(&bad).is_err(), "{bad}");
        }
        assert!(render_svg(&json!({"labels": ["a"], "series": [{"values": [-3]}]})).is_ok());
        assert!(parse_spec("{\"type\":\"bar\",\"series\":[{\"values\":[1,2,],}],}").is_ok());
        assert!(parse_spec("{nope").unwrap_err().contains("not valid JSON"));
    }

    #[test]
    fn hostile_text_is_escaped_and_big_data_is_capped() {
        let e = "\"><script>alert(1)</script><img src=x onerror=alert(1)>";
        let svg = render_svg(&json!({"type": "bar", "title": e, "unit": e, "x": {"label": e, "values": [e]}, "y": {"label": e}, "series": [{"name": e, "values": [1]}, {"name": e, "values": [2]}]})).unwrap();
        assert!(!svg.contains("<script") && !svg.contains("<img"), "{svg}");
        let big: Vec<i64> = (0..50_000).collect();
        let s = render_svg(&json!({"type": "line", "labels": big, "series": (0..30).map(|i| json!({"name": format!("s{i}"), "values": big})).collect::<Vec<_>>()})).unwrap();
        assert!(s.len() < 400_000, "{}", s.len());
        let n = normalize(&json!({"type": "scatter", "series": [{"values": big.iter().map(|v| json!([v, v * 2])).collect::<Vec<_>>()}]})).unwrap();
        assert_eq!(n.series[0].pts.len(), MAX_POINTS);
        assert!(render_svg(&json!({"type": "bar", "title": "x".repeat(5000), "labels": ["y".repeat(5000)], "series": [{"name": "z".repeat(5000), "values": [1]}]})).unwrap().len() < 6000);
    }

    #[test]
    fn numbers_and_shapes() {
        assert_eq!(fmt(1234567.0, false), "1,234,567");
        assert_eq!(fmt(1234567.0, true), "1.2M");
        assert_eq!(fmt(12500.0, true), "12.5k");
        assert_eq!(fmt(0.1234567, false), "0.123");
        assert_eq!(fmt(f64::NAN, false), "");
        assert_eq!(unitize("5".into(), "$"), "$5");
        assert_eq!(unitize("5".into(), "gp"), "5 gp");
        assert_eq!(num(&json!("1,200")), Some(1200.0));
        assert_eq!(num(&json!("n/a")), None);
        assert!(render_svg(&json!({"type": "pie", "data": [{"label": "a", "value": 1}, {"label": "b", "value": 2}]})).is_ok());
        assert!(render_svg(&json!({"type": "bar", "x": ["a", "b"], "series": {"Sales": [1, 2]}})).is_ok());
        assert!(render_svg(&json!({"type": "line", "labels": ["a", "b"], "series": [{"values": [5, 5]}]})).is_ok());
    }
}
