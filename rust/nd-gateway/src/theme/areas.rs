//! The app's skin (TH-07): `shape`, `areas.<area>` and `kinds`. The typed settings, how they are read, and the rules they become. Every value is a word
//! from a fixed list, a number in a range or a colour that matched `#rgb` / `#rrggbb`; every selector comes from [`AREA_SELECTORS`].
//!
//! Every rule starts with `:root:not([data-theme="contrast"])` (High contrast wins, and the rules beat the pages' own style sheets, which come later in the
//! document) and sits inside `@media screen and (forced-colors: none)`. Colours that carry text are measured; a colour that does not read is replaced on the
//! page (never in the file) and said in the report.

use super::contrast::{self, mix, nearest_passing, on, parse_hex, ratio, to_hex, Effective, CONTRAST_TEXT_MIN, KINDS, SEMANTIC};
use super::limits::*;
use super::schema::{fmt_num, Level, Note, P};
use super::surfaces::Palette;
use serde_json::{json, Map, Value};

pub const CORNERS: [&str; 4] = ["sharp", "soft", "round", "cut"];
pub const LINES: [&str; 5] = ["none", "thin", "thick", "double", "dashed"];
pub const DEPTHS: [&str; 4] = ["flat", "soft", "hard", "glow"];
/// Matched sets: one word for corners, lines, depth and a few extras.
pub const SETS: [&str; 6] = ["parchment", "terminal", "steel", "velvet", "paper", "glass"];
pub const BORDER_STYLES: [&str; 5] = ["solid", "dashed", "dotted", "double", "none"];
pub const HEADING_CASES: [&str; 3] = ["none", "upper", "small-caps"];

/// An area of the app and the selectors it covers. The tests check that every one of them exists in the style sheets.
pub const AREA_SELECTORS: [(&str, &[&str]); 15] = [
    ("nav", &[".topbar"]),
    ("card", &[".entity-card", ".dash-card", ".search-result-item", ".linked-card", ".quick-link-card", ".getting-started-link", ".ps-tile", ".ps-card"]),
    ("panel", &[".prose", ".home-welcome", ".getting-started", ".en-note", ".folder-sidebar"]),
    ("button", &[".btn-secondary", ".btn-edit", ".btn-cancel", ".btn-export", ".world-btn", ".tools-btn", ".nav-palette-launcher", ".search-form button"]),
    ("button_primary", &[".btn-primary", ".btn-save", ".btn-new"]),
    ("input", &[".form-group input:not([type=\"checkbox\"]):not([type=\"radio\"])", ".form-group select", ".form-group textarea", ".search-form input", ".filter-form input", ".search-full-form input"]),
    ("tab", &[".settings-tab", ".ep-tab", ".nd-stats-tab"]),
    ("chip", &[".tag", ".tag-chip"]),
    ("heading", &["#main-content h1:not(.hero *)", "#main-content h2:not(.hero *)", "#main-content h3:not(.hero *)"]),
    ("table", &[".stat-table", ".prose table", ".rendered-md table"]),
    ("dialog", &[".nd-stats", ".fmt-modal", ".gallery-picker-box", ".nd-bulk-delete-dialog", ".nd-palette-box"]),
    ("quote", &[".prose blockquote", ".rendered-md blockquote"]),
    ("link", &[".prose a", ".rendered-md a", "#main-content a:not([class])"]),
    ("scrollbar", &["html"]),
    ("selection", &["::selection"]),
];

/// The selected state of a tab.
pub const TAB_SELECTED: [&str; 3] = [".settings-tab.active", ".ep-tab[aria-selected=\"true\"]", ".nd-stats-tab.on"];

/// Cards with a coloured stripe of their kind on the left, which a theme's border leaves alone.
const STRIPED: [&str; 2] = [".entity-card", ".search-result-item"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub set: Option<&'static str>,
    pub corners: Option<&'static str>,
    pub lines: Option<&'static str>,
    pub depth: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Area {
    pub bg: Option<String>,
    pub text: Option<String>,
    pub border: Option<String>,
    pub radius: Option<f64>,
    pub border_width: Option<f64>,
    pub border_style: Option<&'static str>,
    pub shadow: Option<&'static str>,
    pub alpha: Option<f64>,
    /// Headings only.
    pub case: Option<&'static str>,
    pub weight: Option<u32>,
    pub spacing: Option<f64>,
}

impl Area {
    /// This area with what it does not set taken from `under` (a surface's area over the theme's).
    pub fn over(&self, under: &Area) -> Area {
        Area {
            bg: self.bg.clone().or_else(|| under.bg.clone()),
            text: self.text.clone().or_else(|| under.text.clone()),
            border: self.border.clone().or_else(|| under.border.clone()),
            radius: self.radius.or(under.radius),
            border_width: self.border_width.or(under.border_width),
            border_style: self.border_style.or(under.border_style),
            shadow: self.shadow.or(under.shadow),
            alpha: self.alpha.or(under.alpha),
            case: self.case.or(under.case),
            weight: self.weight.or(under.weight),
            spacing: self.spacing.or(under.spacing),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skin {
    pub shape: Option<Shape>,
    /// In the order of [`AREA_SELECTORS`].
    pub areas: Vec<(&'static str, Area)>,
    pub kinds: Vec<(&'static str, String)>,
}

impl Skin {
    pub fn is_empty(&self) -> bool {
        self.shape.is_none() && self.areas.is_empty() && self.kinds.is_empty()
    }

    fn area(&self, name: &str) -> Option<&Area> {
        self.areas.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
    }
}

fn pick(list: &[&'static str], w: &str) -> Option<&'static str> {
    list.iter().copied().find(|x| *x == w)
}

fn shape_words() -> String {
    format!("{} (a matched set), {} (corners), {} (lines), {} (depth)", SETS.join(", "), CORNERS.join(", "), LINES.join(", "), DEPTHS.join(", "))
}

/// `"shape": "parchment"`, up to three words such as `"cut thick glow"`, or `{corners, lines, depth, set}`.
pub(super) fn parse_shape(p: &mut P, v: &Value) -> Option<Shape> {
    let mut s = Shape::default();
    match v {
        Value::String(text) => {
            let words: Vec<String> = text.split(|c: char| c.is_whitespace() || c == ',' || c == '+').filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
            if words.len() > SHAPE_WORDS_MAX {
                p.note("shape", Level::Changed, format!("`shape` had {} words, used the first {SHAPE_WORDS_MAX}", words.len()));
            }
            for w in words.iter().take(SHAPE_WORDS_MAX) {
                if let Some(set) = pick(&SETS, w) {
                    s.set = Some(set);
                } else if w == "soft" && words.len() == 1 {
                    s.corners = Some("soft");
                    s.depth = Some("soft");
                } else if let Some(c) = pick(&CORNERS, w).filter(|_| s.corners.is_none()) {
                    s.corners = Some(c);
                } else if let Some(l) = pick(&LINES, w) {
                    s.lines = Some(l);
                } else if let Some(d) = pick(&DEPTHS, w) {
                    s.depth = Some(d);
                } else {
                    p.dropped("shape", format!("`shape` takes these words: {}; one of yours was not used", shape_words()));
                }
            }
        }
        Value::Object(o) => {
            p.unknown_keys(o, "shape", &["set", "corners", "lines", "depth"]);
            let mut one = |key: &str, list: &'static [&'static str]| o.get(key).and_then(|v| p.word(v, &format!("shape.{key}"), list).and_then(|w| pick(list, w)));
            s.set = one("set", &SETS);
            s.corners = one("corners", &CORNERS);
            s.lines = one("lines", &LINES);
            s.depth = one("depth", &DEPTHS);
        }
        _ => p.dropped("shape", format!("`shape` takes these words: {}", shape_words())),
    }
    (s != Shape::default()).then_some(s)
}

fn parse_area(p: &mut P, name: &'static str, v: &Value) -> Option<Area> {
    let path = format!("areas.{name}");
    let Some(o) = v.as_object() else {
        p.dropped(&path, format!("`{path}` must be an object such as {{\"bg\": \"#202030\", \"radius\": 8}}"));
        return None;
    };
    let mut known = vec!["bg", "text", "border", "radius", "border_width", "border_style", "shadow", "alpha"];
    if name == "heading" {
        known.extend(["case", "weight", "spacing"]);
    }
    p.unknown_keys(o, &path, &known);
    let mut a = Area {
        bg: o.get("bg").and_then(|c| p.hex(c, &format!("{path}.bg"))),
        text: o.get("text").and_then(|c| p.hex(c, &format!("{path}.text"))),
        border: o.get("border").and_then(|c| p.hex(c, &format!("{path}.border"))),
        ..Area::default()
    };
    let num = |p: &mut P, key: &str, (lo, hi): (f64, f64)| o.get(key).and_then(|v| p.num(v, &format!("{path}.{key}"), lo, hi));
    a.radius = num(p, "radius", AREA_RADIUS_RANGE);
    a.border_width = num(p, "border_width", AREA_BORDER_RANGE);
    a.alpha = num(p, "alpha", AREA_ALPHA_RANGE);
    let word = |p: &mut P, key: &str, list: &'static [&'static str]| o.get(key).and_then(|v| p.word(v, &format!("{path}.{key}"), list).and_then(|w| pick(list, w)));
    a.border_style = word(p, "border_style", &BORDER_STYLES);
    a.shadow = word(p, "shadow", &DEPTHS);
    if name == "heading" {
        a.case = word(p, "case", &HEADING_CASES);
        a.weight = num(p, "weight", HEADING_WEIGHT_RANGE).map(|n| n.round() as u32);
        a.spacing = num(p, "spacing", HEADING_SPACING_RANGE);
    }
    (a != Area::default()).then_some(a)
}

pub(super) fn parse_areas(p: &mut P, v: &Value) -> Vec<(&'static str, Area)> {
    let names: Vec<&'static str> = AREA_SELECTORS.iter().map(|(n, _)| *n).collect();
    let Some(o) = v.as_object() else {
        p.dropped("areas", format!("`areas` must be an object with any of: {}", names.join(", ")));
        return vec![];
    };
    p.unknown_keys(o, "areas", &names);
    names.iter().filter_map(|n| o.get(*n).and_then(|v| parse_area(p, n, v)).map(|a| (*n, a))).collect()
}

pub(super) fn parse_kinds(p: &mut P, v: &Value) -> Vec<(&'static str, String)> {
    let names: Vec<&'static str> = KINDS.iter().map(|(n, _)| *n).collect();
    let Some(o) = v.as_object() else {
        p.dropped("kinds", format!("`kinds` must be an object with a colour for any of: {}", names.join(", ")));
        return vec![];
    };
    p.unknown_keys(o, "kinds", &names);
    names.iter().filter_map(|n| o.get(*n).and_then(|c| p.hex(c, &format!("kinds.{n}"))).map(|c| (*n, c))).collect()
}

pub(super) fn shape_value(s: &Shape) -> Value {
    if let (Some(set), None, None, None) = (s.set, s.corners, s.lines, s.depth) {
        return json!(set);
    }
    let mut m = Map::new();
    for (k, v) in [("set", s.set), ("corners", s.corners), ("lines", s.lines), ("depth", s.depth)] {
        if let Some(v) = v {
            m.insert(k.into(), json!(v));
        }
    }
    Value::Object(m)
}

fn area_value(a: &Area) -> Value {
    let mut m = Map::new();
    let round = |x: f64| (x * 1000.0).round() / 1000.0;
    for (k, v) in [("bg", &a.bg), ("text", &a.text), ("border", &a.border)] {
        if let Some(v) = v {
            m.insert(k.into(), json!(v));
        }
    }
    for (k, v) in [("radius", a.radius), ("border_width", a.border_width), ("alpha", a.alpha), ("spacing", a.spacing)] {
        if let Some(v) = v {
            m.insert(k.into(), json!(round(v)));
        }
    }
    for (k, v) in [("border_style", a.border_style), ("shadow", a.shadow), ("case", a.case)] {
        if let Some(v) = v {
            m.insert(k.into(), json!(v));
        }
    }
    if let Some(w) = a.weight {
        m.insert("weight".into(), json!(w));
    }
    Value::Object(m)
}

/// The stored / exported keys of a skin.
pub(super) fn insert(out: &mut Map<String, Value>, s: &Skin) {
    if let Some(shape) = &s.shape {
        out.insert("shape".into(), shape_value(shape));
    }
    if !s.areas.is_empty() {
        out.insert("areas".into(), Value::Object(s.areas.iter().map(|(n, a)| (n.to_string(), area_value(a))).collect()));
    }
    if !s.kinds.is_empty() {
        out.insert("kinds".into(), Value::Object(s.kinds.iter().map(|(n, c)| (n.to_string(), json!(c))).collect()));
    }
}

// ---- what a shape and an area add up to ----

/// The geometry of one area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
    radius: Option<f64>,
    cut: Option<u32>,
    width: Option<f64>,
    style: Option<&'static str>,
    shadow: Option<&'static str>,
    alpha: Option<f64>,
    case: Option<&'static str>,
    weight: Option<u32>,
    spacing: Option<f64>,
}

fn geometry(skin: &Skin, name: &str, framed: bool) -> Geometry {
    let shape = skin.shape.clone().unwrap_or_default();
    let (mut corners, mut lines, mut depth) = match shape.set {
        Some("parchment") => (Some("soft"), Some("double"), Some("flat")),
        Some("terminal") => (Some("sharp"), Some("dashed"), Some("glow")),
        Some("steel") => (Some("cut"), Some("thick"), Some("hard")),
        Some("velvet") => (Some("round"), Some("thin"), Some("soft")),
        Some("paper") => (Some("sharp"), Some("thin"), Some("hard")),
        Some("glass") => (Some("round"), Some("thin"), Some("soft")),
        _ => (None, None, None),
    };
    corners = shape.corners.or(corners);
    lines = shape.lines.or(lines);
    depth = shape.depth.or(depth);
    let boxy = matches!(name, "card" | "panel" | "dialog");
    let button = matches!(name, "button" | "button_primary");
    let control = button || matches!(name, "input" | "tab" | "chip");
    let mut g = Geometry::default();
    if boxy || control {
        match corners {
            Some("sharp") => g.radius = Some(0.0),
            Some("soft") => g.radius = Some(CORNER_SOFT_PX),
            Some("round") => g.radius = Some(CORNER_ROUND_PX),
            Some("cut") => {
                g.radius = Some(0.0);
                g.cut = if boxy { Some(CUT_BOX_PX) } else if button { Some(CUT_CONTROL_PX) } else { None };
            }
            _ => {}
        }
    }
    if boxy || control || matches!(name, "nav" | "table" | "quote") {
        let (w, s) = match lines {
            Some("none") => (Some(0.0), None),
            Some("thin") => (Some(1.0), Some("solid")),
            Some("thick") => (Some(3.0), Some("solid")),
            Some("double") => (Some(4.0), Some("double")),
            Some("dashed") => (Some(1.0), Some("dashed")),
            _ => (None, None),
        };
        g.width = w;
        g.style = s;
        // a field always keeps an edge one can see (its focus is shown on it); small controls and table cells stay fine
        if name == "input" {
            g.width = g.width.filter(|w| *w > 0.0).map(|w| w.min(2.0));
        }
        if matches!(name, "chip" | "tab" | "table") {
            g.width = g.width.map(|w| if g.style == Some("double") { 3.0 } else { w.min(2.0) });
        }
    }
    if boxy || button || name == "nav" {
        g.shadow = depth;
    }
    if shape.set == Some("glass") && (boxy || name == "nav") {
        g.alpha = Some(GLASS_ALPHA);
    }
    if name == "heading" {
        (g.case, g.spacing) = match shape.set {
            Some("parchment") => (Some("small-caps"), None),
            Some("terminal") => (Some("upper"), Some(0.08)),
            Some("steel") => (Some("upper"), None),
            _ => (None, None),
        };
    }
    if let Some(a) = skin.area(name) {
        if let Some(r) = a.radius {
            g.radius = Some(r);
            g.cut = None;
        }
        g.width = a.border_width.or(g.width);
        g.style = a.border_style.or(g.style);
        // a border asked for by style alone is one pixel wide, and a width alone is a solid line
        if g.style.is_some_and(|s| s != "none") && g.width.is_none() {
            g.width = Some(1.0);
        }
        if g.width.is_some_and(|w| w > 0.0) && g.style.is_none() {
            g.style = Some("solid");
        }
        if name == "input" {
            g.width = g.width.map(|w| w.max(1.0));
            g.style = g.style.filter(|s| *s != "none");
        }
        g.shadow = a.shadow.or(g.shadow);
        g.alpha = a.alpha.or(g.alpha);
        g.case = a.case.or(g.case);
        g.weight = a.weight.or(g.weight);
        g.spacing = a.spacing.or(g.spacing);
    }
    // a frame ornament draws the corners of this area itself
    if framed {
        g.cut = None;
    }
    if g.cut.is_some() {
        g.shadow = None;
    }
    g
}

// ---- colours ----

/// The colours of one of the person's looks, or the theme's own when it has a palette.
struct Look {
    prefix: &'static str,
    e: Effective,
}

const ALL: &str = ":root:not([data-theme=\"contrast\"])";

fn looks(flat: &Map<String, Value>, accent: &str, kinds: &[(&'static str, String)]) -> Vec<Look> {
    let mut theme = flat.clone();
    let palette = theme.get("bg").and_then(Value::as_str).and_then(parse_hex).is_some() || ["bg2", "bg3", "border", "text", "text_dim"].iter().any(|k| theme.contains_key(*k));
    contrast::fill_palette(&mut theme);
    theme.insert("kinds".into(), kinds_value(kinds));
    let accent = parse_hex(accent).unwrap_or([0, 240, 255]);
    let all = [&contrast::DARK, &contrast::DIM, &contrast::LIGHT];
    let used = if palette { &all[..1] } else { &all[..] };
    used.iter().map(|l| Look { prefix: if palette { ALL } else { l.selector }, e: contrast::effective(&theme, accent, l) }).collect()
}

fn kinds_value(kinds: &[(&'static str, String)]) -> Value {
    Value::Object(kinds.iter().map(|(n, c)| (n.to_string(), json!(c))).collect())
}

/// The same, from the palettes of each look (a theme with `modes`).
fn looks_of(palettes: &[Palette], kinds: &[(&'static str, String)]) -> Vec<Look> {
    palettes
        .iter()
        .map(|p| {
            let mut theme = p.flat.clone();
            theme.insert("kinds".into(), kinds_value(kinds));
            Look { prefix: p.prefix, e: contrast::effective(&theme, parse_hex(&p.accent).unwrap_or([0, 240, 255]), p.look) }
        })
        .collect()
}

/// What an area shows in one look.
#[derive(Default)]
struct Paint {
    /// The surface, with its alpha; `None` leaves the app's.
    bg: Option<([u8; 3], f64)>,
    /// What a cut corner is filled with when the area sets no surface.
    fill: [u8; 3],
    text: Option<[u8; 3]>,
    border: Option<[u8; 3]>,
    edge: [u8; 3],
    /// The colours the area's own descendants get, when it has a surface of its own.
    local: Vec<(String, [u8; 3])>,
}

fn read(fg: [u8; 3], bgs: &[[u8; 3]]) -> [u8; 3] {
    nearest_passing(fg, bgs, CONTRAST_TEXT_MIN).unwrap_or(fg)
}

fn all_read(fg: [u8; 3], bgs: &[[u8; 3]]) -> bool {
    bgs.iter().all(|b| ratio(fg, *b) >= CONTRAST_TEXT_MIN)
}

/// What shows through a surface of this alpha, at worst.
fn composed(a: [u8; 3], alpha: f64) -> Vec<[u8; 3]> {
    if alpha >= 1.0 {
        return vec![a];
    }
    vec![a, mix(a, [0, 0, 0], 1.0 - alpha), mix(a, [255, 255, 255], 1.0 - alpha)]
}

fn hex_of(v: &Option<String>) -> Option<[u8; 3]> {
    v.as_deref().and_then(parse_hex)
}

/// The paint of one area in one look, and what had to be changed (said once, from the first look).
fn paint(skin: &Skin, name: &str, g: &Geometry, look: &Look, said: &mut Vec<String>) -> Paint {
    let e = &look.e;
    let [bg0, bg2, bg3] = e.backgrounds;
    let a = skin.area(name).cloned().unwrap_or_default();
    let (own_text, own_bg) = (hex_of(&a.text), hex_of(&a.bg));
    let surface = match name {
        "button" | "input" | "chip" => bg3,
        "button_primary" => e.neon,
        "table" | "quote" => bg0,
        _ => bg2,
    };
    let mut out = Paint { fill: surface, border: hex_of(&a.border), edge: hex_of(&a.border).unwrap_or(e.border), ..Paint::default() };
    if matches!(name, "heading" | "link" | "scrollbar" | "selection") && own_bg.is_none() {
        if let Some(t) = own_text.filter(|_| name != "scrollbar" && name != "selection") {
            let fixed = read(t, &e.backgrounds);
            if fixed != t {
                said.push(format!("The `{name}` text colour {} does not read on the page; the page shows it in `{}`.", to_hex(t), to_hex(fixed)));
            }
            out.text = Some(fixed);
        }
        return out;
    }
    let see_through = g.alpha.filter(|v| *v < 1.0);
    let Some(base) = own_bg.or_else(|| see_through.map(|_| surface)) else {
        // no surface of its own: the text is checked against what the app puts behind it
        if let Some(t) = own_text {
            let behind: Vec<[u8; 3]> = match name {
                "button" | "input" | "chip" => vec![bg3],
                "button_primary" => vec![e.neon, e.neon2],
                "nav" | "card" | "panel" | "dialog" | "tab" => vec![bg2],
                _ => e.backgrounds.to_vec(),
            };
            let fixed = read(t, &behind);
            if fixed != t {
                said.push(format!("The `{name}` text colour {} does not read there; the page shows it in `{}`.", to_hex(t), to_hex(fixed)));
            }
            if all_read(fixed, &behind) {
                out.text = Some(fixed);
                if matches!(name, "card" | "panel" | "dialog" | "nav" | "quote" | "table") {
                    out.local = vec![("text".into(), fixed), ("ink-text".into(), fixed), ("heading-c".into(), fixed)];
                }
            } else {
                said.push(format!("The `{name}` text colour was not used: no shade of it reads on both accent colours. Give the area a `bg` too."));
            }
        }
        return out;
    };
    let wanted = own_text.unwrap_or(if name == "button_primary" { on(base) } else { e.text });
    let mut alpha = g.alpha.unwrap_or(1.0);
    let mut text = read(wanted, &composed(base, alpha));
    // a surface too thin for any text is made thicker
    while alpha < 1.0 && !all_read(text, &composed(base, alpha)) {
        alpha = (alpha + 0.02).min(1.0);
        text = read(wanted, &composed(base, alpha));
    }
    if alpha > g.alpha.unwrap_or(1.0) + 1e-9 {
        said.push(format!("`areas.{name}.alpha` was raised to {} so that its text stays readable.", fmt_num(alpha)));
    }
    let mut hover = mix(base, text, 0.07);
    if !all_read(text, &[hover]) {
        hover = base;
    }
    let text = read(text, &[base, hover]);
    if own_text.is_some_and(|t| t != text) {
        said.push(format!("The `{name}` text colour {} does not read on its background; the page shows it in `{}`.", to_hex(wanted), to_hex(text)));
    }
    let bgs: Vec<[u8; 3]> = composed(base, alpha).into_iter().chain([hover]).collect();
    let dim = read(mix(text, base, 0.3), &bgs);
    let edge = out.border.unwrap_or_else(|| mix(base, text, 0.25));
    out.bg = Some((base, alpha));
    out.fill = base;
    out.text = Some(text);
    out.edge = edge;
    let neon = read(e.neon, &bgs);
    let mut local: Vec<(String, [u8; 3])> = [("bg", base), ("bg2", base), ("bg3", hover), ("border", edge), ("text", text), ("text-dim", dim), ("neon-ink", neon), ("neon-text", neon)]
        .into_iter()
        .map(|(n, c)| (n.to_string(), c))
        .collect();
    for (n, c) in [("neon2-ink", e.neon2), ("neon3-ink", e.neon3), ("yellow-ink", e.yellow)] {
        local.push((n.into(), read(c, &bgs)));
    }
    for (n, v) in SEMANTIC {
        local.push((n.into(), read(parse_hex(v).unwrap_or(text), &bgs)));
    }
    for (i, (n, _)) in KINDS.iter().enumerate() {
        local.push((format!("kind-{n}"), read(e.kinds[i].0, &bgs)));
    }
    local.extend([("ink-text", text), ("ink-soft", dim), ("ink-faint", dim), ("panel", base), ("panel-line", edge)].map(|(n, c)| (n.to_string(), c)));
    for (key, area) in [("heading-c", "heading"), ("link-c", "link")] {
        if let Some(c) = skin.area(area).and_then(|x| hex_of(&x.text)) {
            local.push((key.into(), read(c, &bgs)));
        }
    }
    // a control's own inline `background: var(--bg3)` shows the control's surface
    if matches!(name, "button" | "button_primary" | "input" | "chip" | "tab") {
        local.iter_mut().filter(|(n, _)| n == "bg3").for_each(|(_, c)| *c = base);
    }
    out.local = local;
    out
}

// ---- the rules ----

fn joined(prefix: &str, selectors: &[&str], suffix: &str) -> String {
    selectors.iter().map(|s| format!("{prefix} {s}{suffix}")).collect::<Vec<_>>().join(",")
}

fn rule(out: &mut String, selector: &str, body: &str) {
    if !body.is_empty() {
        out.push_str(&format!("{selector}{{{body}}}\n"));
    }
}

/// An eight-cornered box as a border image: the fill and the line are drawn by the picture, so that the element and its focus ring are not clipped.
fn cut_image(size: u32, fill: [u8; 3], alpha: f64, line: [u8; 3], width: f64) -> String {
    let c = size;
    let w = c * 2 + 12;
    let (lo, hi) = (width / 2.0, f64::from(w) - width / 2.0);
    let (a, b) = (c, w - c);
    let path = format!("M{a} {lo}H{b}L{hi} {a}V{b}L{b} {hi}H{a}L{lo} {b}V{a}Z", lo = fmt_num(lo), hi = fmt_num(hi));
    let line_part = if width > 0.0 { format!(" stroke='%23{}' stroke-width='{}'", &to_hex(line)[1..], fmt_num(width)) } else { String::new() };
    let fill_alpha = if alpha < 1.0 { format!(" fill-opacity='{}'", fmt_num(alpha)) } else { String::new() };
    format!(
        "border-image:url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{w}'%3E%3Cpath d='{path}' fill='%23{}'{fill_alpha}{line_part}/%3E%3C/svg%3E\") {s} fill / {s}px / 0 stretch;background:transparent",
        &to_hex(fill)[1..],
        s = c + 2
    )
}

fn geometry_rules(name: &str, selectors: &[&str], g: &Geometry, scope: &str, out: &mut String) {
    let all = &format!("{ALL}{scope}");
    let mut body = String::new();
    if let Some(r) = g.radius {
        body.push_str(&format!("border-radius:{}px;", fmt_num(r)));
    }
    match g.shadow {
        Some("flat") => body.push_str("box-shadow:none;"),
        Some("soft") => body.push_str("box-shadow:0 4px 14px rgba(0,0,0,.3);"),
        Some("hard") => {
            let d = if matches!(name, "button" | "button_primary") { 2 } else { 4 };
            body.push_str(&format!("box-shadow:{d}px {d}px 0 var(--border);"));
        }
        Some("glow") => body.push_str("box-shadow:0 0 14px color-mix(in srgb,var(--neon) 40%,transparent);"),
        _ => {}
    }
    match g.case {
        Some("upper") => body.push_str("text-transform:uppercase;"),
        Some("small-caps") => body.push_str("font-variant:small-caps;"),
        Some("none") => body.push_str("text-transform:none;font-variant:normal;"),
        _ => {}
    }
    if let Some(w) = g.weight {
        body.push_str(&format!("font-weight:{w};"));
    }
    if let Some(s) = g.spacing {
        body.push_str(&format!("letter-spacing:{}em;", fmt_num(s)));
    }
    rule(out, &joined(all, selectors, ""), &body);
    // the line: the bar has one below, a quote one on its left, a card with a kind stripe keeps it
    if g.cut.is_some() {
        return;
    }
    let style = g.style.map(|s| format!("{s};")).unwrap_or_default();
    let width = g.width.map(|w| format!("{}px;", fmt_num(w))).unwrap_or_default();
    let sides: &[&str] = match name {
        "nav" => &["bottom"],
        "quote" => &["left"],
        "heading" => &["bottom"],
        "card" => &["top", "right", "bottom"],
        _ => &[""],
    };
    let declare = |side: &str| {
        let dash = if side.is_empty() { String::new() } else { format!("-{side}") };
        let mut b = String::new();
        if !width.is_empty() {
            b.push_str(&format!("border{dash}-width:{width}"));
        }
        if !style.is_empty() {
            b.push_str(&format!("border{dash}-style:{style}"));
        }
        b
    };
    let body: String = sides.iter().map(|s| declare(s)).collect();
    rule(out, &joined(all, selectors, ""), &body);
    if name == "card" {
        rule(out, &joined(all, &STRIPED, ":not([class*=\"kind-\"])"), &declare("left"));
        let others: Vec<&str> = selectors.iter().copied().filter(|s| !STRIPED.contains(s)).collect();
        rule(out, &joined(all, &others, ""), &declare("left"));
    }
    if name == "table" {
        let cells: Vec<String> = selectors.iter().flat_map(|s| [format!("{s} th"), format!("{s} td")]).collect();
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        rule(out, &joined(all, &cells, ""), &declare(""));
    }
}

fn colour_rules(skin: &Skin, name: &str, selectors: &[&str], g: &Geometry, look: &Look, scope: &str, out: &mut String) {
    let p = paint(skin, name, g, look, &mut vec![]);
    let pre: &str = &format!("{}{scope}", look.prefix);
    if name == "scrollbar" {
        let a = skin.area(name).cloned().unwrap_or_default();
        if a.bg.is_none() && a.border.is_none() && a.text.is_none() {
            return;
        }
        let track = hex_of(&a.bg).unwrap_or(look.e.backgrounds[0]);
        let mut thumb = hex_of(&a.border).or_else(|| hex_of(&a.text)).unwrap_or(look.e.neon);
        thumb = nearest_passing(thumb, &[track], contrast::CONTRAST_LARGE_MIN).unwrap_or(thumb);
        rule(out, pre, &format!("scrollbar-color:{} {};", to_hex(thumb), to_hex(track)));
        return;
    }
    if name == "selection" {
        let a = skin.area(name).cloned().unwrap_or_default();
        if a.bg.is_none() && a.text.is_none() {
            return;
        }
        let bg = hex_of(&a.bg).unwrap_or(look.e.neon);
        let text = read(hex_of(&a.text).unwrap_or_else(|| on(bg)), &[bg]);
        rule(out, &format!("{pre} ::selection"), &format!("background-color:{};color:{};", to_hex(bg), to_hex(text)));
        return;
    }
    // headings and links inside a box with its own surface take the colour that reads there
    if matches!(name, "heading" | "link") && p.bg.is_none() {
        if let Some(t) = p.text {
            let var = if name == "heading" { "heading-c" } else { "link-c" };
            rule(out, &joined(pre, selectors, ""), &format!("color:var(--{var},{});", to_hex(t)));
        }
    }
    let mut body = String::new();
    if let Some((bg, alpha)) = p.bg.filter(|_| g.cut.is_none()) {
        if alpha < 1.0 {
            body.push_str(&format!("background-color:rgba({},{},{},{});", bg[0], bg[1], bg[2], fmt_num(alpha)));
        } else {
            body.push_str(&format!("background-color:{};", to_hex(bg)));
        }
    }
    if let Some(t) = p.text.filter(|_| !matches!(name, "heading" | "link") || p.bg.is_some()) {
        body.push_str(&format!("color:{};", to_hex(t)));
    }
    for (n, c) in &p.local {
        body.push_str(&format!("--{n}:{};", to_hex(*c)));
    }
    rule(out, &joined(pre, selectors, ""), &body);
    if let Some(size) = g.cut {
        let width = g.width.unwrap_or(1.0);
        let alpha = p.bg.map_or(1.0, |b| b.1);
        rule(out, &joined(pre, selectors, ""), &format!("{};", cut_image(size, p.fill, alpha, p.edge, width)));
        // `.btn-new` is filled with the second accent; without a surface of the area's own it stays so
        let second = name == "button_primary" && p.bg.is_none();
        if second {
            rule(out, &joined(pre, &[".btn-new"], ""), &format!("{};", cut_image(size, look.e.neon2, alpha, p.edge, width)));
        }
        if matches!(name, "button" | "button_primary") {
            // the letters are named too: the app's own hover would set them for a filled button
            let ink = |fill: [u8; 3]| p.text.unwrap_or_else(|| if name == "button" { read(look.e.neon, &[fill]) } else { on(fill) });
            let hover = |fill: [u8; 3]| format!("{};color:{};", cut_image(size, fill, alpha, look.e.neon, width.max(2.0)), to_hex(ink(fill)));
            rule(out, &joined(pre, selectors, ":hover:not(:disabled)"), &hover(p.fill));
            if second {
                rule(out, &joined(pre, &[".btn-new"], ":hover:not(:disabled)"), &hover(look.e.neon2));
            }
        }
        if name == "card" {
            for (i, (kind, _)) in KINDS.iter().enumerate() {
                let stripe: Vec<String> = STRIPED.iter().map(|s| format!("{s}.kind-{kind}")).collect();
                let stripe: Vec<&str> = stripe.iter().map(String::as_str).collect();
                rule(out, &joined(pre, &stripe, ""), &format!("{};", cut_image(size, p.fill, alpha, look.e.kinds[i].0, width.max(2.0))));
            }
        }
    } else {
        // the edge colour, leaving hover and focus to the app
        let colour = p.border.or_else(|| p.bg.map(|_| p.edge));
        if let Some(c) = colour {
            let c = to_hex(c);
            let calm = if name == "input" { ":not(:focus)" } else { ":not(:hover)" };
            match name {
                "nav" => rule(out, &joined(pre, selectors, ""), &format!("border-bottom-color:{c};")),
                "quote" => rule(out, &joined(pre, selectors, ""), &format!("border-left-color:{c};")),
                "heading" => rule(out, &joined(pre, selectors, ""), &format!("border-bottom-color:{c};")),
                "card" => {
                    rule(out, &joined(pre, selectors, calm), &format!("border-top-color:{c};border-right-color:{c};border-bottom-color:{c};"));
                    rule(out, &joined(pre, &STRIPED, ":not([class*=\"kind-\"]):not(:hover)"), &format!("border-left-color:{c};"));
                }
                _ => rule(out, &joined(pre, selectors, calm), &format!("border-color:{c};")),
            }
        }
        if p.bg.is_some() && matches!(name, "button" | "button_primary") {
            rule(out, &joined(pre, selectors, ":hover:not(:disabled)"), "filter:brightness(1.12);");
        }
    }
    if name == "tab" {
        if let Some((bg, _)) = p.bg {
            let sel_bg = mix(bg, p.text.unwrap_or(look.e.text), 0.14);
            let ink = read(look.e.neon, &[sel_bg]);
            rule(out, &joined(pre, &TAB_SELECTED, ""), &format!("background-color:{};color:{};border-color:{};", to_hex(sel_bg), to_hex(ink), to_hex(ink)));
        }
    }
}

/// Writes the skin's rules. `framed`: the areas a frame ornament draws.
pub fn css(skin: &Skin, palettes: &[Palette], framed: &[&str], out: &mut String) {
    css_scoped(skin, palettes, "", framed, out);
}

/// The same under `scope`, a ` body[...]` selector part (a surface of TH-10).
pub fn css_scoped(skin: &Skin, palettes: &[Palette], scope: &str, framed: &[&str], out: &mut String) {
    if skin.shape.is_none() && skin.areas.is_empty() {
        return;
    }
    let looks = looks_of(palettes, &skin.kinds);
    let mut body = String::new();
    for (name, selectors) in AREA_SELECTORS {
        if !scope.is_empty() && name == "scrollbar" {
            continue;
        }
        let g = geometry(skin, name, framed.contains(&name));
        let set = skin.area(name);
        let colours = set.is_some_and(|a| a.bg.is_some() || a.text.is_some() || a.border.is_some()) || g.cut.is_some() || g.alpha.is_some_and(|a| a < 1.0);
        if colours {
            for look in &looks {
                colour_rules(skin, name, selectors, &g, look, scope, &mut body);
            }
        }
        if !matches!(name, "scrollbar" | "selection") {
            geometry_rules(name, selectors, &g, scope, &mut body);
        }
    }
    if !body.is_empty() {
        out.push_str(&format!("@media screen and (forced-colors: none){{\n{body}}}\n"));
    }
}

/// What does not read in the skin, and what the page shows instead (settings page and import notes).
pub fn report(skin: &Skin, flat: &Map<String, Value>, accent: &str) -> Vec<String> {
    let mut said = vec![];
    if skin.shape.is_none() && skin.areas.is_empty() {
        return said;
    }
    let looks = looks(flat, accent, &skin.kinds);
    for (name, _) in AREA_SELECTORS {
        paint(skin, name, &geometry(skin, name, false), &looks[0], &mut said);
    }
    said
}

pub fn notes(skin: &Skin, flat: &Map<String, Value>, accent: &str) -> Vec<Note> {
    report(skin, flat, accent).into_iter().map(|text| Note { path: "areas".into(), level: Level::Info, text }).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::theme::schema::{parse, Source, Theme};

    fn theme(v: Value) -> (Theme, Vec<Note>) {
        parse(v.as_object().unwrap(), Source::File)
    }

    fn sheet(t: &Theme, accent: &str) -> String {
        crate::theme::compile::compile(t, accent)
    }

    /// Every style sheet of the app, and the `<style>` blocks of its templates (some areas are styled there).
    pub(crate) fn every_style() -> String {
        fn read(dir: std::path::PathBuf, out: &mut String) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    read(p, out);
                } else if p.extension().is_some_and(|x| x == "css" || x == "html" || x == "js") {
                    out.push_str(&std::fs::read_to_string(p).unwrap_or_default());
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut all = String::new();
        for d in ["static/css", "static/js", "assets/templates"] {
            read(root.join(d), &mut all);
        }
        all.push_str(&std::fs::read_to_string(root.join("static/style.css")).unwrap());
        all
    }

    /// The classes and ids of a selector exist in the app's styles or markup.
    pub(crate) fn assert_exists(selector: &str, all: &str) {
        let re = regex::Regex::new(r"[.#][A-Za-z][A-Za-z0-9_-]*").unwrap();
        for m in re.find_iter(selector) {
            let name = &m.as_str()[1..];
            let found = all.contains(m.as_str()) || all.contains(&format!("\"{name}")) || all.contains(&format!(" {name}\"")) || all.contains(&format!("'{name}"));
            assert!(found, "`{}` of `{selector}` is nowhere in the app", m.as_str());
        }
    }

    #[test]
    fn every_selector_of_an_area_exists_in_the_app() {
        let all = every_style();
        for (_, selectors) in AREA_SELECTORS {
            selectors.iter().for_each(|s| assert_exists(s, &all));
        }
        TAB_SELECTED.iter().for_each(|s| assert_exists(s, &all));
    }

    #[test]
    fn a_shape_is_one_to_three_words_or_an_object() {
        for set in SETS {
            let (t, notes) = theme(json!({"shape": set}));
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(t.skin.shape.as_ref().unwrap().set, Some(set));
            assert_eq!(t.to_stored()["shape"], set);
            assert!(sheet(&t, "#00f0ff").contains("border-"), "{set}");
        }
        let (t, notes) = theme(json!({"shape": "cut thick glow"}));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.to_stored()["shape"], json!({"corners": "cut", "lines": "thick", "depth": "glow"}));
        let (t, _) = theme(json!({"shape": "soft"}));
        assert_eq!((t.skin.shape.as_ref().unwrap().corners, t.skin.shape.as_ref().unwrap().depth), (Some("soft"), Some("soft")));
        let (t, notes) = theme(json!({"shape": "parchment sharp wobbly more", "name": "x"}));
        assert_eq!(t.skin.shape.as_ref().unwrap().corners, Some("sharp"));
        assert!(notes.iter().any(|n| n.text.contains("had 4 words")) && notes.iter().any(|n| n.text.contains("takes these words")), "{notes:?}");
    }

    #[test]
    fn areas_and_kinds_are_read_clamped_and_round_trip() {
        let v = json!({"areas": {"card": {"bg": "#101020", "radius": 99, "border_width": 9, "alpha": 0.1, "border_style": "dashed", "shadow": "hard", "case": "upper"},
            "heading": {"case": "upper", "weight": 2000, "spacing": 1}, "sidebar": {}, "nav": {"text": "gold"}}, "kinds": {"item": "#123", "dragon": "#fff"}});
        let (t, notes) = theme(v);
        let card = t.skin.area("card").unwrap();
        assert_eq!((card.radius, card.border_width, card.alpha, card.case), (Some(24.0), Some(4.0), Some(0.7), None));
        let h = t.skin.area("heading").unwrap();
        assert_eq!((h.weight, h.spacing), (Some(900), Some(0.3)));
        assert_eq!(t.skin.kinds, vec![("item", "#123".to_string())]);
        for p in ["areas.card.case", "areas.sidebar", "kinds.dragon", "areas.card.radius", "areas.nav.text"] {
            assert!(notes.iter().any(|n| n.path == p), "{p}: {notes:?}");
        }
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!(again.skin, t.skin);
        assert_eq!(t.to_file(None, &|_| None)["areas"], stored["areas"]);
    }

    #[test]
    fn a_surface_of_its_own_carries_readable_letters_for_everything_in_it() {
        let (t, _) = theme(json!({"bg": "#0b0906", "areas": {"card": {"bg": "#f4e9d0", "text": "#e8e8e8"}}}));
        let css = sheet(&t, "#00f0ff");
        let card = css.lines().find(|l| l.contains(".entity-card,") && l.contains("background-color:#f4e9d0")).expect("the card's colours");
        let value = |key: &str| parse_hex(card.split(key).nth(1).unwrap().split(';').next().unwrap()).unwrap();
        let bg = parse_hex("#f4e9d0").unwrap();
        for key in ["{background-color:#f4e9d0;color:", "--text-dim:", "--neon-ink:", "--neon2-ink:", "--kind-event:", "--danger:", "--ink-faint:"] {
            assert!(ratio(value(key), bg) >= CONTRAST_TEXT_MIN, "{key} {card}");
        }
        let said = report(&t.skin, &t.flat, "#00f0ff");
        assert!(said.iter().any(|s| s.contains("`card` text colour #e8e8e8 does not read")), "{said:?}");
    }

    #[test]
    fn a_thin_surface_is_made_thicker_until_it_reads() {
        let (t, _) = theme(json!({"areas": {"panel": {"bg": "#777777", "text": "#ffffff", "alpha": 0.7}}}));
        let said = report(&t.skin, &t.flat, "#00f0ff");
        assert!(said.iter().any(|s| s.contains("alpha` was raised") || s.contains("does not read")), "{said:?}");
        let (t, _) = theme(json!({"areas": {"panel": {"bg": "#101010", "alpha": 0.7}}}));
        assert!(sheet(&t, "#00f0ff").contains("background-color:rgba(16,16,16,0.7)"));
    }

    #[test]
    fn lines_never_take_a_fields_edge_away_and_a_frame_takes_the_cut_corners() {
        let (t, _) = theme(json!({"shape": "cut none"}));
        assert_eq!(geometry(&t.skin, "input", false).width, None);
        assert_eq!(geometry(&t.skin, "card", false).cut, Some(CUT_BOX_PX));
        assert_eq!(geometry(&t.skin, "card", true).cut, None);
        let (t, _) = theme(json!({"areas": {"input": {"border_width": 0, "border_style": "none"}}}));
        assert_eq!(geometry(&t.skin, "input", false), Geometry { width: Some(1.0), ..Geometry::default() });
    }

    #[test]
    fn a_card_keeps_the_stripe_of_its_kind_and_the_sheet_stays_within_its_cap() {
        let areas: Map<String, Value> = AREA_SELECTORS.iter().map(|(n, _)| (n.to_string(), json!({"bg": "#202030", "text": "#ffffff", "border": "#ff0000", "radius": 24, "border_width": 4, "shadow": "glow", "alpha": 0.8}))).collect();
        // no palette of its own: every colour rule is written for each of the three looks
        let (t, _) = theme(json!({"shape": "cut thick", "areas": areas, "ornaments": {"frame": "thorn", "divider": "vine", "heading": "star", "bullet": "moon"}}));
        let css = sheet(&t, "#00f0ff");
        assert!(css.len() > 1000 && css.len() < THEME_CSS_MAX_BYTES * 3 / 4, "{}", css.len());
        assert!(!css.contains(".entity-card:not(:hover){border-color"), "the left edge of a striped card is its kind's");
    }

    #[test]
    fn odd_values_never_reach_the_sheet() {
        for bad in ["</style>", "}", "\\", "javascript:alert(1)", "\u{0}", "url(http://x)", &"x".repeat(1_000_000)] {
            let (t, _) = theme(json!({"shape": bad, "areas": {"card": {"bg": bad, "text": bad, "border": bad, "radius": bad, "border_style": bad, "shadow": bad}, bad: {}},
                "kinds": {"item": bad}, "ornaments": {"frame": bad, "divider": {"asset": bad}, "heading": {"builtin": bad}}, "brand": {"logo": bad, "tab_icon": bad}}));
            assert!(t.skin.is_empty() && t.ornaments.is_empty() && t.brand.is_empty(), "{:?} {:?} {:?}", t.skin, t.ornaments, t.brand);
            assert_eq!(sheet(&t, "#00f0ff").lines().count(), 1);
        }
    }
}
