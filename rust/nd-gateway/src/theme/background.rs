//! Layered backgrounds (TH-06): `backgrounds.hero` and `backgrounds.page`, the CSS they become, and the dimming (overlay) that keeps the text over them
//! readable. Rust works out the lightest and darkest colour each stack can show, so the GM does not have to.

use super::contrast::{self, mix, parse_hex, ratio, to_hex, Look, CONTRAST_TEXT_MIN};
use super::limits::*;
use super::schema::{fmt_num, AssetSrc, Level, Note, Theme, BLENDS, P};
use super::surfaces::Palette;
use serde_json::{json, Map, Value};

pub const FITS: [&str; 4] = ["cover", "contain", "tile", "size"];
pub const FADES: [&str; 3] = ["none", "edges", "bottom"];
pub const GRADIENTS: [&str; 3] = ["linear", "radial", "conic"];

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub color: String,
    pub alpha: f64,
    pub at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BgKind {
    Asset(String),
    Gradient { kind: &'static str, angle: f64, stops: Vec<Stop> },
    Pattern { name: &'static str, color: Option<String>, scale: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct BgLayer {
    pub kind: BgKind,
    pub fit: &'static str,
    /// The width in px for `fit: size`.
    pub size: u32,
    pub x: f64,
    pub y: f64,
    pub opacity: f64,
    pub blend: &'static str,
    pub fade: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    pub color: Option<String>,
    pub strength: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Background {
    pub layers: Vec<BgLayer>,
    pub overlay: Option<Overlay>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Backgrounds {
    pub hero: Option<Background>,
    pub page: Option<Background>,
}

impl Backgrounds {
    pub fn is_empty(&self) -> bool {
        self.hero.is_none() && self.page.is_none()
    }

    /// Names of the assets any layer draws.
    pub fn asset_names(&self) -> Vec<&str> {
        [&self.hero, &self.page]
            .into_iter()
            .flatten()
            .flat_map(|b| &b.layers)
            .filter_map(|l| match &l.kind {
                BgKind::Asset(n) => Some(n.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The address of a pattern's tile.
pub fn pattern_url(name: &str) -> String {
    let ext = if PATTERNS_WEBP.contains(&name) { "webp" } else { "svg" };
    format!("/static/theme/patterns/{name}.{ext}")
}

/// (name, tile width in px, the strongest the pattern's ink gets) for the files of `static/theme/patterns/`.
pub fn pattern(name: &str) -> Option<(&'static str, u32, f64)> {
    PATTERNS.iter().copied().find(|p| p.0 == name)
}

fn pick(list: &[&'static str], w: &str) -> Option<&'static str> {
    list.iter().copied().find(|x| *x == w)
}

fn word(p: &mut P, o: &Map<String, Value>, key: &str, path: &str, list: &[&'static str]) -> Option<&'static str> {
    let w = p.word(o.get(key)?, &format!("{path}.{key}"), list)?;
    pick(list, w)
}

fn number(p: &mut P, o: &Map<String, Value>, key: &str, path: &str, lo: f64, hi: f64) -> Option<f64> {
    p.num(o.get(key)?, &format!("{path}.{key}"), lo, hi)
}

fn pattern_name(p: &mut P, w: &str, path: &str) -> Option<&'static str> {
    let found = pattern(w.trim()).map(|x| x.0);
    if found.is_none() {
        let names: Vec<&str> = PATTERNS.iter().map(|x| x.0).collect();
        p.dropped(path, format!("`{path}` must be one of the patterns: {}", names.join(", ")));
    }
    found
}

fn plain_layer(kind: BgKind) -> BgLayer {
    let fit = if matches!(kind, BgKind::Pattern { .. }) { "tile" } else { "cover" };
    BgLayer { kind, fit, size: BG_SIZE_DEFAULT, x: 50.0, y: 50.0, opacity: 1.0, blend: "normal", fade: "none" }
}

fn parse_gradient(p: &mut P, v: &Value, path: &str) -> Option<BgKind> {
    let Some(o) = v.as_object() else {
        p.dropped(path, format!("`{path}` must be an object with `type`, `angle` and `stops`"));
        return None;
    };
    p.unknown_keys(o, path, &["type", "angle", "stops"]);
    let kind = word(p, o, "type", path, &GRADIENTS).unwrap_or("linear");
    let angle = number(p, o, "angle", path, 0.0, 360.0).unwrap_or(180.0);
    let Some(Value::Array(list)) = o.get("stops") else {
        p.dropped(&format!("{path}.stops"), format!("`{path}.stops` must be a list of {} to {} colours", GRADIENT_STOPS.0, GRADIENT_STOPS.1));
        return None;
    };
    if list.len() > GRADIENT_STOPS.1 {
        p.note(&format!("{path}.stops"), Level::Changed, format!("`{path}.stops` had {} colours, used the first {}", list.len(), GRADIENT_STOPS.1));
    }
    let mut stops = vec![];
    for (i, s) in list.iter().take(GRADIENT_STOPS.1).enumerate() {
        let sp = format!("{path}.stops[{i}]");
        match s {
            Value::String(_) => stops.extend(p.hex(s, &sp).map(|color| Stop { color, alpha: 1.0, at: None })),
            Value::Object(so) => {
                p.unknown_keys(so, &sp, &["color", "alpha", "at"]);
                let Some(color) = so.get("color").and_then(|c| p.hex(c, &format!("{sp}.color"))) else { continue };
                stops.push(Stop { color, alpha: number(p, so, "alpha", &sp, 0.0, 1.0).unwrap_or(1.0), at: number(p, so, "at", &sp, 0.0, 100.0) });
            }
            _ => p.dropped(&sp, format!("`{sp}` must be a colour or an object with `color`, `alpha`, `at`")),
        }
    }
    if stops.len() < GRADIENT_STOPS.0 {
        p.dropped(path, format!("`{path}` needs at least {} colours, it was not used", GRADIENT_STOPS.0));
        return None;
    }
    Some(BgKind::Gradient { kind, angle, stops })
}

fn parse_layer(p: &mut P, v: &Value, path: &str, asset_name_ok: &dyn Fn(&str) -> bool) -> Option<BgLayer> {
    if let Some(s) = v.as_str() {
        let name = pattern_name(p, s, path)?;
        return Some(plain_layer(BgKind::Pattern { name, color: None, scale: 1.0 }));
    }
    let Some(o) = v.as_object() else {
        p.dropped(path, format!("`{path}` must be an object with an `asset`, a `gradient` or a `pattern`"));
        return None;
    };
    p.unknown_keys(o, path, &["asset", "gradient", "pattern", "color", "scale", "fit", "size", "x", "y", "opacity", "blend", "fade"]);
    let given: Vec<&str> = ["asset", "gradient", "pattern"].into_iter().filter(|k| o.contains_key(*k)).collect();
    if given.len() != 1 {
        p.dropped(path, format!("`{path}` needs exactly one of `asset`, `gradient`, `pattern`; it was not used"));
        return None;
    }
    let kind = match given[0] {
        "asset" => match o.get("asset").and_then(Value::as_str) {
            Some(a) if asset_name_ok(a) => BgKind::Asset(a.to_string()),
            _ => {
                p.dropped(path, format!("`{path}.asset` must be a name in `assets`; the layer was dropped"));
                return None;
            }
        },
        "gradient" => parse_gradient(p, &o["gradient"], &format!("{path}.gradient"))?,
        _ => {
            let w = o.get("pattern").and_then(Value::as_str).unwrap_or("");
            let name = pattern_name(p, w, &format!("{path}.pattern"))?;
            let color = o.get("color").and_then(|c| p.hex(c, &format!("{path}.color")));
            let scale = number(p, o, "scale", path, PATTERN_SCALE_RANGE.0, PATTERN_SCALE_RANGE.1).unwrap_or(1.0);
            BgKind::Pattern { name, color, scale }
        }
    };
    let mut l = plain_layer(kind);
    if let Some(f) = word(p, o, "fit", path, &FITS) {
        l.fit = f;
    }
    l.size = number(p, o, "size", path, f64::from(BG_SIZE_RANGE.0), f64::from(BG_SIZE_RANGE.1)).map_or(BG_SIZE_DEFAULT, |n| n.round() as u32);
    l.x = number(p, o, "x", path, 0.0, 100.0).unwrap_or(50.0);
    l.y = number(p, o, "y", path, 0.0, 100.0).unwrap_or(50.0);
    l.opacity = number(p, o, "opacity", path, 0.0, 1.0).unwrap_or(1.0);
    l.blend = word(p, o, "blend", path, &BLENDS).unwrap_or("normal");
    l.fade = word(p, o, "fade", path, &FADES).unwrap_or("none");
    Some(l)
}

fn parse_background(p: &mut P, v: &Value, path: &str, asset_name_ok: &dyn Fn(&str) -> bool) -> Option<Background> {
    if v.is_string() {
        return parse_layer(p, v, path, asset_name_ok).map(|l| Background { layers: vec![l], overlay: None });
    }
    let Some(o) = v.as_object() else {
        p.dropped(path, format!("`{path}` must be a pattern name or an object with `layers` and `overlay`"));
        return None;
    };
    p.unknown_keys(o, path, &["layers", "overlay"]);
    let mut b = Background::default();
    match o.get("layers") {
        None => {}
        Some(Value::Array(list)) => {
            if list.len() > THEME_BG_LAYERS_MAX {
                p.note(&format!("{path}.layers"), Level::Changed, format!("`{path}.layers` had {} layers, used the first {THEME_BG_LAYERS_MAX}", list.len()));
            }
            for (i, l) in list.iter().take(THEME_BG_LAYERS_MAX).enumerate() {
                b.layers.extend(parse_layer(p, l, &format!("{path}.layers[{i}]"), asset_name_ok));
            }
        }
        Some(_) => p.dropped(&format!("{path}.layers"), format!("`{path}.layers` must be a list")),
    }
    if let Some(ov) = o.get("overlay") {
        let op = format!("{path}.overlay");
        match ov.as_object() {
            Some(oo) => {
                p.unknown_keys(oo, &op, &["color", "strength"]);
                let color = oo.get("color").and_then(|c| p.hex(c, &format!("{op}.color")));
                let strength = number(p, oo, "strength", &op, 0.0, 1.0);
                if color.is_some() || strength.is_some() {
                    b.overlay = Some(Overlay { color, strength });
                }
            }
            None => p.dropped(&op, format!("`{op}` must be an object with `color` and `strength`")),
        }
    }
    (!b.layers.is_empty() || b.overlay.is_some()).then_some(b)
}

pub(super) fn parse(p: &mut P, v: &Value, asset_name_ok: &dyn Fn(&str) -> bool) -> Backgrounds {
    let Some(o) = v.as_object() else {
        p.dropped("backgrounds", "`backgrounds` must be an object with `hero` and `page`");
        return Backgrounds::default();
    };
    p.unknown_keys(o, "backgrounds", &["hero", "page"]);
    let mut one = |k: &str| o.get(k).filter(|v| !v.is_null()).and_then(|v| parse_background(p, v, &format!("backgrounds.{k}"), asset_name_ok));
    Backgrounds { hero: one("hero"), page: one("page") }
}

fn layer_value(l: &BgLayer) -> Value {
    let mut m = Map::new();
    match &l.kind {
        BgKind::Asset(n) => {
            m.insert("asset".into(), json!(n));
        }
        BgKind::Gradient { kind, angle, stops } => {
            let stops: Vec<Value> = stops
                .iter()
                .map(|s| {
                    let mut o = json!({"color": s.color, "alpha": s.alpha});
                    if let Some(at) = s.at {
                        o["at"] = json!(at);
                    }
                    o
                })
                .collect();
            m.insert("gradient".into(), json!({"type": kind, "angle": angle, "stops": stops}));
        }
        BgKind::Pattern { name, color, scale } => {
            m.insert("pattern".into(), json!(name));
            if let Some(c) = color {
                m.insert("color".into(), json!(c));
            }
            m.insert("scale".into(), json!(scale));
        }
    }
    m.insert("fit".into(), json!(l.fit));
    if l.fit == "size" {
        m.insert("size".into(), json!(l.size));
    }
    for (k, v) in [("x", l.x), ("y", l.y), ("opacity", l.opacity)] {
        m.insert(k.into(), json!(v));
    }
    m.insert("blend".into(), json!(l.blend));
    m.insert("fade".into(), json!(l.fade));
    Value::Object(m)
}

fn background_value(b: &Background) -> Value {
    let mut m = Map::new();
    if !b.layers.is_empty() {
        m.insert("layers".into(), Value::Array(b.layers.iter().map(layer_value).collect()));
    }
    if let Some(o) = &b.overlay {
        let mut om = Map::new();
        if let Some(c) = &o.color {
            om.insert("color".into(), json!(c));
        }
        if let Some(s) = o.strength {
            om.insert("strength".into(), json!(s));
        }
        m.insert("overlay".into(), Value::Object(om));
    }
    Value::Object(m)
}

pub fn value(b: &Backgrounds) -> Option<Value> {
    let mut m = Map::new();
    if let Some(h) = &b.hero {
        m.insert("hero".into(), background_value(h));
    }
    if let Some(p) = &b.page {
        m.insert("page".into(), background_value(p));
    }
    (!m.is_empty()).then(|| Value::Object(m))
}

// ---- the dimming that keeps text readable ----

/// The grey of a luminance (so that a picture's light and dark ends can be composed like colours).
pub fn grey(l: f64) -> [u8; 3] {
    let l = l.clamp(0.0, 1.0);
    let s = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    let v = (s * 255.0).round().clamp(0.0, 255.0) as u8;
    [v, v, v]
}

/// The darkest and lightest colour that can show: enough, since contrast depends only on luminance.
fn extremes(set: Vec<[u8; 3]>) -> Vec<[u8; 3]> {
    let by = |a: &&[u8; 3], b: &&[u8; 3]| contrast::luminance(**a).total_cmp(&contrast::luminance(**b));
    let lo = set.iter().min_by(by).copied().unwrap_or([0, 0, 0]);
    let hi = set.iter().max_by(by).copied().unwrap_or([255, 255, 255]);
    vec![lo, hi]
}

/// The lightest and darkest colour the layers can put behind the text, over `base`. `ink`: a pattern's colour when it names none.
pub fn behind(layers: &[BgLayer], base: [u8; 3], ink: [u8; 3], assets: &[(String, AssetSrc)]) -> Vec<[u8; 3]> {
    let mut set = vec![base];
    for l in layers {
        let normal = l.blend == "normal";
        let mut next = set.clone();
        match &l.kind {
            // blended layers count as pure black and white
            _ if !normal => {
                for e in &set {
                    next.push(mix(*e, [0, 0, 0], l.opacity));
                    next.push(mix(*e, [255, 255, 255], l.opacity));
                }
            }
            BgKind::Gradient { stops, .. } => {
                let solid = l.opacity >= 1.0 && l.fade == "none" && stops.iter().all(|s| s.alpha >= 1.0);
                let mut shown = vec![];
                for e in &set {
                    for s in stops {
                        shown.push(mix(*e, parse_hex(&s.color).unwrap_or(*e), s.alpha * l.opacity));
                    }
                }
                if solid {
                    next = shown;
                } else {
                    next.extend(shown);
                }
            }
            BgKind::Pattern { name, color, .. } => {
                let c = color.as_deref().and_then(parse_hex).unwrap_or(ink);
                let peak = pattern(name).map_or(0.0, |p| p.2) * l.opacity;
                for e in &set {
                    next.push(mix(*e, c, peak));
                }
            }
            BgKind::Asset(n) => {
                let ends = assets.iter().find(|(x, _)| x == n).and_then(|(_, s)| match s {
                    AssetSrc::Stored { ends, .. } => *ends,
                    _ => None,
                });
                // not measured: assume it can be anything
                let ends = ends.unwrap_or(super::assets::Ends { lo: 0.0, hi: 1.0, opaque: false });
                let covers = ends.opaque && l.fit == "cover" && l.opacity >= 1.0 && l.fade == "none";
                let shown: Vec<[u8; 3]> = set.iter().flat_map(|e| [mix(*e, grey(ends.lo), l.opacity), mix(*e, grey(ends.hi), l.opacity)]).collect();
                if covers {
                    next = shown;
                } else {
                    next.extend(shown);
                }
            }
        }
        set = extremes(next);
    }
    extremes(set)
}

/// Whether `text` reads on every one of `ends` once they are dimmed: 4.5:1, and always on the same side (a text between the two ends would not read on some
/// place between them).
fn reads(text: [u8; 3], ends: &[[u8; 3]]) -> bool {
    let t = contrast::luminance(text);
    ends.iter().all(|e| ratio(text, *e) >= CONTRAST_TEXT_MIN) && (ends.iter().all(|e| t > contrast::luminance(*e)) || ends.iter().all(|e| t < contrast::luminance(*e)))
}

/// The lowest strength of an overlay of `color` over `ends` at which every text reads. A text that does not read even on the bare overlay colour cannot be
/// helped by dimming and is left out (the title gets an edge instead).
pub fn lowest_strength(ends: &[[u8; 3]], color: [u8; 3], texts: &[[u8; 3]]) -> f64 {
    let texts: Vec<[u8; 3]> = texts.iter().copied().filter(|t| reads(*t, &[color])).collect();
    for step in 0..=100 {
        let s = f64::from(step) / 100.0;
        let dimmed: Vec<[u8; 3]> = ends.iter().map(|e| mix(*e, color, s)).collect();
        if texts.iter().all(|t| reads(*t, &dimmed)) {
            return s;
        }
    }
    1.0
}

/// The colours one look shows once a theme is over it.
pub struct Ink {
    pub bg: [u8; 3],
    pub text: [u8; 3],
    pub dim: [u8; 3],
    pub neon: [u8; 3],
    pub neon2: [u8; 3],
}

/// Which looks the sheet needs rules for, and their colours: one set when the theme paints its own page, otherwise one per look of the person.
pub fn looks(flat: &Map<String, Value>, accent: &str) -> Vec<(&'static str, Ink)> {
    let palette = flat.get("bg").and_then(Value::as_str).and_then(parse_hex).is_some();
    let accent = parse_hex(accent).unwrap_or([0, 240, 255]);
    let all: [&Look; 3] = [&contrast::DARK, &contrast::DIM, &contrast::LIGHT];
    let used = if palette { &all[..1] } else { &all[..] };
    used.iter()
        .map(|look| {
            let c = contrast::inks(flat, accent, look);
            let prefix = if palette { ":root:not([data-theme=\"contrast\"])" } else { look.selector };
            (prefix, Ink { bg: c.0, text: c.1, dim: c.2, neon: c.3, neon2: c.4 })
        })
        .collect()
}

/// Dim letters over a page background are lifted halfway to the body text, so that the background needs less dimming.
pub fn lifted_dim(i: &Ink) -> [u8; 3] {
    mix(i.dim, i.text, 0.5)
}

/// What the text on a background is: (the ends, the overlay colour, the strength used).
pub struct Dimmed {
    pub ends: Vec<[u8; 3]>,
    pub color: [u8; 3],
    pub strength: f64,
    pub needed: f64,
}

pub fn dimmed(b: &Background, ink: &Ink, texts: &[[u8; 3]], assets: &[(String, AssetSrc)]) -> Dimmed {
    let base = behind(&b.layers, ink.bg, ink.text, assets);
    let own = b.overlay.as_ref().and_then(|o| o.color.as_deref()).and_then(parse_hex);
    let mut color = own.unwrap_or(ink.bg);
    let mut needed = lowest_strength(&base, color, texts);
    // a chosen overlay colour that no dimming can make readable gives way to the page's own
    if own.is_some() && texts.iter().all(|t| !reads(*t, &[color])) {
        color = ink.bg;
        needed = lowest_strength(&base, color, texts);
    }
    let strength = b.overlay.as_ref().and_then(|o| o.strength).map_or(needed, |s| s.max(needed));
    let ends = extremes(base.iter().map(|e| mix(*e, color, strength)).collect());
    Dimmed { ends, color, strength, needed }
}

/// The texts that sit on a hero: the title's first colour (or the accent) and the subtitle.
pub fn hero_texts(t: &Theme, ink: &Ink) -> Vec<[u8; 3]> {
    let title = t.hero.title.as_ref().and_then(|x| x.colors.first()).and_then(|c| parse_hex(c)).unwrap_or(ink.neon);
    let sub = t.hero.subtitle.as_ref().and_then(|s| s.color.as_deref()).and_then(parse_hex).unwrap_or(ink.text);
    vec![title, sub]
}

pub fn page_texts(ink: &Ink) -> Vec<[u8; 3]> {
    vec![ink.text, lifted_dim(ink), ink.neon, ink.neon2]
}

/// The overlay for a picture the GM uploaded to the home page, when the theme only says how dark it should be. The picture is not measured (it can change),
/// so it may be anything from black to white.
pub const UPLOAD_OVERLAY: [u8; 3] = [5, 5, 10];

pub fn upload_dim(t: &Theme, ink: &Ink) -> Option<(f64, f64)> {
    let b = t.backgrounds.hero.as_ref().filter(|b| b.layers.is_empty())?;
    let wanted = b.overlay.as_ref()?.strength?;
    let needed = lowest_strength(&[[0, 0, 0], [255, 255, 255]], UPLOAD_OVERLAY, &hero_texts(t, ink));
    Some((wanted.max(needed), needed))
}

/// What an import says about the dimming: a strength the GM asked for that had to be raised, and one so strong that the picture looks dull.
pub fn notes(t: &Theme, accent: &str) -> Vec<Note> {
    let mut flat = t.flat.clone();
    contrast::fill_palette(&mut flat);
    let mut out = vec![];
    let mut say = |path: &str, text: String| out.push(Note { path: path.into(), level: Level::Changed, text });
    let looks = looks(&flat, accent);
    let Some((_, ink)) = looks.first() else { return out };
    if let Some((used, needed)) = upload_dim(t, ink) {
        if let Some(w) = t.backgrounds.hero.as_ref().and_then(|b| b.overlay.as_ref()).and_then(|o| o.strength).filter(|w| *w < needed) {
            say("backgrounds.hero.overlay.strength", format!("`strength` was {}, used {} so that the title reads over any picture", fmt_num(w), fmt_num(used)));
        }
    }
    for (name, b, texts) in [("hero", &t.backgrounds.hero, hero_texts(t, ink)), ("page", &t.backgrounds.page, page_texts(ink))] {
        let Some(b) = b.as_ref().filter(|b| !b.layers.is_empty()) else { continue };
        let d = dimmed(b, ink, &texts, &t.assets);
        let path = format!("backgrounds.{name}.overlay.strength");
        if let Some(w) = b.overlay.as_ref().and_then(|o| o.strength).filter(|w| *w < d.needed) {
            say(&path, format!("`strength` was {}, used {} so that the text reads", fmt_num(w), fmt_num(d.strength)));
        }
        if d.needed > BG_STRONG_OVERLAY {
            say(&path, format!("the {name} background is dimmed to {} % so that the text reads; a darker picture, or a light theme for a light one, needs less", fmt_num((d.needed * 100.0).round())));
        }
    }
    out
}

// ---- CSS ----

fn rgba(hex: &str, a: f64) -> String {
    let c = parse_hex(hex).unwrap_or([0, 0, 0]);
    format!("rgba({},{},{},{})", c[0], c[1], c[2], fmt_num(a))
}

fn layer_css(l: &BgLayer, assets: &[(String, AssetSrc)], sel: &str, out: &mut String) {
    let pos = format!("{}% {}%", fmt_num(l.x), fmt_num(l.y));
    let (size, repeat) = match l.fit {
        "contain" => ("contain".to_string(), "no-repeat"),
        "tile" => ("auto".to_string(), "repeat"),
        "size" => (format!("{}px auto", l.size), "no-repeat"),
        _ => ("cover".to_string(), "no-repeat"),
    };
    let fade = match l.fade {
        "edges" => Some("radial-gradient(ellipse farthest-side at 50% 50%,#000 55%,transparent 100%)"),
        "bottom" => Some("linear-gradient(180deg,#000 45%,transparent 100%)"),
        _ => None,
    };
    let mut rule = vec![];
    let mut mask: Vec<(String, String, String, &str)> = vec![];
    match &l.kind {
        BgKind::Asset(n) => {
            let Some(AssetSrc::Stored { url, .. }) = assets.iter().find(|(x, _)| x == n).map(|(_, s)| s) else { return };
            rule.push(format!("background-image:url('{url}');background-size:{size};background-position:{pos};background-repeat:{repeat}"));
        }
        BgKind::Gradient { kind, angle, stops } => {
            let list: Vec<String> = stops.iter().map(|s| format!("{}{}", rgba(&s.color, s.alpha), s.at.map_or(String::new(), |a| format!(" {}%", fmt_num(a))))).collect();
            let g = match *kind {
                "radial" => format!("radial-gradient(circle farthest-corner at {pos},{})", list.join(",")),
                "conic" => format!("conic-gradient(from {}deg at {pos},{})", fmt_num(*angle), list.join(",")),
                _ => format!("linear-gradient({}deg,{})", fmt_num(*angle), list.join(",")),
            };
            rule.push(format!("background-image:{g}"));
        }
        BgKind::Pattern { name, color, scale } => {
            let Some((_, tile, _)) = pattern(name) else { return };
            rule.push(format!("background-color:{}", color.as_deref().unwrap_or("var(--text)")));
            let width = (f64::from(tile) * scale).round();
            mask.push((format!("url('{}')", pattern_url(name)), format!("{}px", fmt_num(width)), "0 0".into(), "repeat"));
        }
    }
    if let Some(f) = fade {
        mask.push((f.to_string(), "100% 100%".into(), "0 0".into(), "no-repeat"));
    }
    if !mask.is_empty() {
        let j = |f: fn(&(String, String, String, &str)) -> String| mask.iter().map(f).collect::<Vec<_>>().join(",");
        let (image, msize, mpos, mrep) = (j(|m| m.0.clone()), j(|m| m.1.clone()), j(|m| m.2.clone()), j(|m| m.3.to_string()));
        rule.push(format!("-webkit-mask-image:{image};mask-image:{image};-webkit-mask-size:{msize};mask-size:{msize};-webkit-mask-position:{mpos};mask-position:{mpos};-webkit-mask-repeat:{mrep};mask-repeat:{mrep}"));
        if mask.len() > 1 {
            rule.push("-webkit-mask-composite:source-in;mask-composite:intersect".into());
        }
    }
    if l.opacity < 1.0 {
        rule.push(format!("opacity:{}", fmt_num(l.opacity)));
    }
    if l.blend != "normal" {
        rule.push(format!("mix-blend-mode:{}", l.blend));
    }
    out.push_str(&format!("{sel}{{{}}}\n", rule.join(";")));
}

/// The rules of a stack's layers: `{selector}0`, `{selector}1` ...
pub fn layers_css(b: &Background, t: &Theme, selector: &str, out: &mut String) {
    for (i, l) in b.layers.iter().enumerate() {
        layer_css(l, &t.assets, &format!("{selector}{i}"), out);
    }
}

/// The dimming of one stack in one look, under `prefix`: the overlay of `container`, and on a page background the lifted dim letters. Returns the darkest and
/// lightest colours the stack shows once dimmed.
pub fn overlay_css(b: &Background, t: &Theme, which: &str, p: &Palette, prefix: &str, container: &str, out: &mut String) -> Vec<[u8; 3]> {
    let c = contrast::inks(&p.flat, parse_hex(&p.accent).unwrap_or([0, 240, 255]), p.look);
    let ink = Ink { bg: c.0, text: c.1, dim: c.2, neon: c.3, neon2: c.4 };
    let texts = if which == "hero" { hero_texts(t, &ink) } else { page_texts(&ink) };
    let d = dimmed(b, &ink, &texts, &t.assets);
    out.push_str(&format!("{prefix} {container} .nd-bg-o{{background-color:{};opacity:{}}}\n", to_hex(d.color), fmt_num(d.strength)));
    if which != "hero" {
        out.push_str(&format!("{prefix}{}:has(> .nd-bg--page){{--text-dim:{}}}\n", if prefix.contains("body[") { "" } else { " body" }, to_hex(lifted_dim(&ink))));
    }
    d.ends
}

/// The part of the sheet for the backgrounds. Returns the hero's darkest and lightest colours in each look (for the title's edge), when it has layers.
pub fn css(t: &Theme, accent: &str, out: &mut String) -> Vec<(String, Vec<[u8; 3]>)> {
    let looks = super::surfaces::palettes(t, accent);
    let mut hero_ends = vec![];
    for (which, b) in [("hero", &t.backgrounds.hero), ("page", &t.backgrounds.page)] {
        let Some(b) = b.as_ref().filter(|b| !b.layers.is_empty()) else { continue };
        layers_css(b, t, &format!(".nd-bg--{which} .nd-bg-l"), out);
        for p in &looks {
            let ends = overlay_css(b, t, which, p, p.prefix, &format!(".nd-bg--{which}"), out);
            if which == "hero" {
                hero_ends.push((format!("{} .hero--titled", p.prefix), ends));
            }
        }
    }
    hero_ends
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::assets::Ends;
    use crate::theme::compile::compile;
    use crate::theme::schema::{parse, Source};

    fn read(v: Value) -> (Theme, Vec<Note>) {
        parse(v.as_object().unwrap(), Source::File)
    }

    fn picture(lo: f64, hi: f64, opaque: bool) -> Vec<(String, AssetSrc)> {
        vec![("p".into(), AssetSrc::Stored { id: 1, kind: "image".into(), url: "/uploads/themes/1/0123456789abcdef0123456789abcdef.webp".into(), ends: Some(Ends { lo, hi, opaque }), cyrillic: false })]
    }

    fn asset_layer() -> BgLayer {
        plain_layer(BgKind::Asset("p".into()))
    }

    const WHITE: [u8; 3] = [255, 255, 255];
    const BLACK: [u8; 3] = [0, 0, 0];

    #[test]
    fn the_overlay_is_the_lowest_that_makes_the_text_read() {
        let dark = [10, 10, 15];
        // white letters over a white picture need the picture dimmed; over a black one nothing
        for (lo, hi, expect_zero) in [(1.0, 1.0, false), (0.0, 0.0, true), (0.0, 1.0, false)] {
            let ends = behind(&[asset_layer()], dark, WHITE, &picture(lo, hi, true));
            let s = lowest_strength(&ends, dark, &[WHITE]);
            assert_eq!(s == 0.0, expect_zero, "{lo} {hi}: {s}");
            assert!(ends.iter().all(|e| ratio(WHITE, mix(*e, dark, s)) >= 4.5));
            if s > 0.0 {
                assert!(ends.iter().any(|e| ratio(WHITE, mix(*e, dark, s - 0.01)) < 4.5), "not the lowest: {s}");
            }
        }
        // a light page with dark letters over a black picture is lightened
        let ends = behind(&[asset_layer()], WHITE, BLACK, &picture(0.0, 0.0, true));
        assert!(lowest_strength(&ends, WHITE, &[BLACK]) > 0.4);
        // letters between the two ends never read without dimming
        let mid = [128, 128, 128];
        assert!(lowest_strength(&[BLACK, WHITE], BLACK, &[mid]) > 0.5);
    }

    #[test]
    fn layers_compose_from_the_bottom_and_a_blend_counts_as_black_and_white() {
        let base = [10, 10, 15];
        let g = |a: f64| plain_layer(BgKind::Gradient { kind: "linear", angle: 180.0, stops: vec![Stop { color: "#ffffff".into(), alpha: a, at: None }, Stop { color: "#ff0000".into(), alpha: a, at: None }] });
        let solid = behind(&[asset_layer(), g(1.0)], base, WHITE, &picture(0.0, 1.0, true));
        assert_eq!(solid, vec![[255, 0, 0], WHITE], "an opaque gradient hides what is under it");
        let see_through = behind(&[g(0.2)], base, WHITE, &[]);
        assert_eq!(see_through[0], base);
        assert!(contrast::luminance(see_through[1]) > contrast::luminance(base));
        let mut blended = g(1.0);
        blended.blend = "screen";
        assert_eq!(behind(&[blended], base, WHITE, &[]), vec![BLACK, WHITE]);
        // a picture with holes keeps what is under it in play
        let holes = behind(&[asset_layer()], BLACK, WHITE, &picture(1.0, 1.0, false));
        assert_eq!(holes, vec![BLACK, WHITE]);
    }

    #[test]
    fn a_word_is_a_pattern_and_the_keys_are_read_clamped_and_round_trip() {
        let (t, notes) = read(json!({"backgrounds": {"page": "parchment"}}));
        assert!(notes.is_empty(), "{notes:?}");
        assert!(t.has_v2() && !t.has_nothing(false));
        assert_eq!(t.to_stored()["backgrounds"]["page"]["layers"][0]["pattern"], "parchment");
        let v = json!({"backgrounds": {"hero": {"layers": [
            {"gradient": {"type": "radial", "angle": 900, "stops": [{"color": "gold", "alpha": 4, "at": 10}, "#000"]}, "x": -4, "blend": "screen", "fade": "bottom"},
            {"pattern": "stars", "scale": 9, "color": "#fff", "opacity": 0.5},
            {"pattern": "hex", "fit": "size", "size": 5000},
            {"pattern": "grid"}, {"pattern": "rust"}], "overlay": {"color": "#000", "strength": 3}}}});
        let (t, notes) = read(v);
        let h = t.backgrounds.hero.as_ref().unwrap();
        assert_eq!(h.layers.len(), 4);
        assert_eq!((h.layers[0].x, h.overlay.as_ref().unwrap().strength), (0.0, Some(1.0)));
        assert!(notes.len() >= 5, "{notes:?}");
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!(again.backgrounds, t.backgrounds);
    }

    #[test]
    fn odd_values_never_reach_the_sheet() {
        for odd in ["</style>", "}", "\\", "javascript:alert(1)", "url(http://x)", "\u{0}", &"x".repeat(1_000_000)] {
            for v in [
                json!({"backgrounds": {"page": odd, "hero": odd}}),
                json!({"backgrounds": {"hero": {"layers": [{"asset": odd}, {"pattern": odd, "color": odd, "fit": odd, "blend": odd, "fade": odd}, {"gradient": {"type": odd, "stops": [odd, odd]}}], "overlay": {"color": odd, "strength": odd}}}}),
            ] {
                let (t, notes) = read(v);
                assert!(!notes.is_empty());
                let css = compile(&t, "#00f0ff");
                for bad in ["</style>", "javascript:", "\\", "http://", "\u{0}", "xxxx"] {
                    assert!(!css.contains(bad), "{bad}: {css}");
                }
            }
        }
    }

    #[test]
    fn a_weaker_strength_than_needed_is_raised_and_said() {
        let v = json!({"bg": "#101010", "text": "#ffffff", "backgrounds": {"page": {"layers": [{"pattern": "stars", "color": "#ffffff"}], "overlay": {"strength": 0}}}});
        let (mut t, _) = read(v);
        t.assets = vec![];
        let n = notes(&t, "#00f0ff");
        assert!(n.iter().any(|n| n.path == "backgrounds.page.overlay.strength" && n.text.starts_with("`strength` was 0, used 0.")), "{n:?}");
    }

    #[test]
    fn the_sheet_has_layers_an_overlay_per_look_and_lifted_dim_letters() {
        let (t, _) = read(json!({"backgrounds": {"page": "parchment", "hero": {"layers": [{"gradient": {"stops": ["#402000", "#000000"]}}, {"pattern": "runes"}]}}}));
        let css = compile(&t, "#e8b84a");
        assert!(css.contains(".nd-bg--page .nd-bg-l0{background-color:var(--text);-webkit-mask-image:url('/static/theme/patterns/parchment.webp')"), "{css}");
        assert!(css.contains(".nd-bg--hero .nd-bg-l0{background-image:linear-gradient(180deg,rgba(64,32,0,1),rgba(0,0,0,1))}"), "{css}");
        // no palette of its own: one rule per look of the person
        assert_eq!(css.matches(".nd-bg--page .nd-bg-o").count(), 3, "{css}");
        assert!(css.contains("body:has(> .nd-bg--page){--text-dim:#"), "{css}");
        let (t, _) = read(json!({"bg": "#101010", "backgrounds": {"page": "grid"}}));
        assert_eq!(compile(&t, "#e8b84a").matches(".nd-bg-o").count(), 1);
    }

    #[test]
    fn a_picture_with_nothing_else_only_sets_how_dark_an_upload_is() {
        let (t, _) = read(json!({"backgrounds": {"hero": {"overlay": {"strength": 0.9}}}}));
        let ink = looks(&Map::new(), "#00f0ff").remove(0).1;
        assert_eq!(upload_dim(&t, &ink).unwrap().0, 0.9);
        let (t, _) = read(json!({"backgrounds": {"hero": {"overlay": {"strength": 0.1}}}}));
        let (used, needed) = upload_dim(&t, &ink).unwrap();
        assert!(used == needed && used > 0.5, "{used}");
        assert!(notes(&t, "#00f0ff").iter().any(|n| n.text.contains("over any picture")));
    }
}
