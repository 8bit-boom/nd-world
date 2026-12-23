//! The hero title, subtitle and divider (TH-19): the typed settings, how they are read, and the CSS they become. Every value is a word from a fixed list,
//! a number in a range or a colour that matched `#rgb` / `#rrggbb`.

use super::contrast::{self, parse_hex, ratio, to_hex, CONTRAST_LARGE_MIN};
use super::limits::*;
use super::schema::{fmt_num, LayerSrc, Level, P};
use serde_json::{json, Map, Value};

pub const STYLES: [&str; 7] = ["plain", "glow", "gradient", "outline", "engraved", "embossed", "neon"];
pub const CASES: [&str; 3] = ["none", "upper", "small-caps"];
pub const ALIGNS: [&str; 3] = ["left", "center", "right"];
pub const PLACES: [&str; 3] = ["top", "middle", "bottom"];
pub const SUB_STYLES: [&str; 3] = ["plain", "italic", "spaced"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Title {
    pub style: Option<&'static str>,
    pub colors: Vec<String>,
    pub glow: Option<f64>,
    pub case: Option<&'static str>,
    pub weight: Option<u32>,
    pub size: Option<f64>,
    pub align: Option<&'static str>,
    pub place: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subtitle {
    pub color: Option<String>,
    pub style: Option<&'static str>,
}

fn pick(list: &[&'static str], w: &str) -> Option<&'static str> {
    list.iter().copied().find(|x| *x == w)
}

fn word(p: &mut P, o: &Map<String, Value>, key: &str, path: &str, list: &'static [&'static str]) -> Option<&'static str> {
    let v = o.get(key)?;
    let w = p.word(v, &format!("{path}.{key}"), list)?;
    pick(list, w)
}

/// `"title": "engraved"` or the object form.
pub(super) fn parse_title(p: &mut P, v: &Value) -> Option<Title> {
    let path = "hero.title";
    if v.is_string() {
        let style = p.word(v, path, &STYLES).and_then(|w| pick(&STYLES, w))?;
        return Some(Title { style: Some(style), ..Title::default() });
    }
    let Some(o) = v.as_object() else {
        p.dropped(path, "`hero.title` must be a style word (plain, glow, gradient, outline, engraved, embossed, neon) or an object");
        return None;
    };
    p.unknown_keys(o, path, &["style", "colors", "glow", "case", "weight", "size", "align", "place"]);
    let mut t = Title {
        style: word(p, o, "style", path, &STYLES),
        case: word(p, o, "case", path, &CASES),
        align: word(p, o, "align", path, &ALIGNS),
        place: word(p, o, "place", path, &PLACES),
        ..Title::default()
    };
    match o.get("colors") {
        None | Some(Value::Null) => {}
        Some(Value::String(_)) => t.colors.extend(o.get("colors").and_then(|c| p.hex(c, "hero.title.colors"))),
        Some(Value::Array(a)) => {
            if a.len() > TITLE_COLORS_MAX {
                p.note("hero.title.colors", Level::Changed, format!("`hero.title.colors` had {} colours, used the first {TITLE_COLORS_MAX}", a.len()));
            }
            for (i, c) in a.iter().take(TITLE_COLORS_MAX).enumerate() {
                t.colors.extend(p.hex(c, &format!("hero.title.colors[{i}]")));
            }
        }
        Some(_) => p.dropped("hero.title.colors", "`hero.title.colors` must be a list of one to three colours"),
    }
    t.glow = o.get("glow").and_then(|x| p.num(x, "hero.title.glow", 0.0, 1.0));
    t.weight = o.get("weight").and_then(|x| p.num(x, "hero.title.weight", TITLE_WEIGHT_RANGE.0, TITLE_WEIGHT_RANGE.1)).map(|n| n.round() as u32);
    t.size = o.get("size").and_then(|x| p.num(x, "hero.title.size", TITLE_SIZE_RANGE.0, TITLE_SIZE_RANGE.1));
    (t != Title::default()).then_some(t)
}

pub(super) fn parse_subtitle(p: &mut P, v: &Value) -> Option<Subtitle> {
    let path = "hero.subtitle";
    let Some(o) = v.as_object() else {
        p.dropped(path, "`hero.subtitle` must be an object with `color` and `style`");
        return None;
    };
    p.unknown_keys(o, path, &["color", "style"]);
    let s = Subtitle { color: o.get("color").and_then(|c| p.hex(c, "hero.subtitle.color")), style: word(p, o, "style", path, &SUB_STYLES) };
    (s != Subtitle::default()).then_some(s)
}

/// `"divider": "vine"`, `{"builtin": "vine"}` or `{"asset": "name"}`.
pub(super) fn parse_divider(p: &mut P, v: &Value, asset_name_ok: &dyn Fn(&str) -> bool) -> Option<LayerSrc> {
    let path = "hero.divider";
    let builtin = |p: &mut P, b: &str| {
        if BUILTIN_DIVIDERS.contains(&b) {
            Some(LayerSrc::Builtin(b.to_string()))
        } else {
            p.dropped(path, format!("`hero.divider` must be one of: {}, or an asset", BUILTIN_DIVIDERS.join(", ")));
            None
        }
    };
    if let Some(s) = v.as_str() {
        return builtin(p, s.trim());
    }
    let Some(o) = v.as_object() else {
        p.dropped(path, "`hero.divider` must be a word or an object with `builtin` or `asset`");
        return None;
    };
    p.unknown_keys(o, path, &["builtin", "asset"]);
    match (o.get("asset").and_then(Value::as_str), o.get("builtin").and_then(Value::as_str)) {
        (Some(a), None) if asset_name_ok(a) => Some(LayerSrc::Asset(a.to_string())),
        (None, Some(b)) => builtin(p, b),
        _ => {
            p.dropped(path, "`hero.divider` needs one of `builtin` or `asset`");
            None
        }
    }
}

pub fn title_value(t: &Title) -> Value {
    let mut m = Map::new();
    if let Some(v) = t.style {
        m.insert("style".into(), json!(v));
    }
    if !t.colors.is_empty() {
        m.insert("colors".into(), json!(t.colors));
    }
    if let Some(v) = t.glow {
        m.insert("glow".into(), json!(v));
    }
    if let Some(v) = t.case {
        m.insert("case".into(), json!(v));
    }
    if let Some(v) = t.weight {
        m.insert("weight".into(), json!(v));
    }
    if let Some(v) = t.size {
        m.insert("size".into(), json!(v));
    }
    if let Some(v) = t.align {
        m.insert("align".into(), json!(v));
    }
    if let Some(v) = t.place {
        m.insert("place".into(), json!(v));
    }
    Value::Object(m)
}

pub fn subtitle_value(s: &Subtitle) -> Value {
    let mut m = Map::new();
    if let Some(v) = &s.color {
        m.insert("color".into(), json!(v));
    }
    if let Some(v) = s.style {
        m.insert("style".into(), json!(v));
    }
    Value::Object(m)
}

fn mixed(a: &str, b: [u8; 3], t: f64) -> String {
    to_hex(contrast::mix(parse_hex(a).unwrap_or([0, 0, 0]), b, t))
}

/// The colours of the letters that the person actually sees, as far as the file names them.
pub fn visible_stops(t: &Title) -> Vec<[u8; 3]> {
    let cols: Vec<[u8; 3]> = t.colors.iter().filter_map(|c| parse_hex(c)).collect();
    match t.style {
        // the letters are nearly white
        Some("neon") => cols.iter().map(|c| contrast::mix(*c, [255, 255, 255], 0.65)).collect(),
        _ => cols,
    }
}

/// The edge a title needs on these backgrounds: `None` when every colour of the letters reads (3:1, large text) on each; otherwise black or white, whichever
/// separates the failing colour best.
pub fn edge_for(stops: &[[u8; 3]], backgrounds: &[[u8; 3]]) -> Option<[u8; 3]> {
    stops.iter().find(|s| backgrounds.iter().any(|b| ratio(**s, *b) < CONTRAST_LARGE_MIN)).map(|s| contrast::on(*s))
}

fn edge_filter(e: [u8; 3]) -> String {
    let e = to_hex(e);
    format!("drop-shadow(0 0 1px {e}) drop-shadow(0 0 1px {e}) drop-shadow(0 0 3px {e})")
}

/// The part of the sheet for the title and subtitle. `backgrounds` are the looks to check the title against: (selector prefix, the hero's darkest and lightest
/// colours in that look). The colour rules only apply on screen, not in forced colours and not in High contrast (plain text there); the layout rules always.
pub fn css(title: Option<&Title>, subtitle: Option<&Subtitle>, backgrounds: &[(String, Vec<[u8; 3]>)], out: &mut String) {
    let mut look = String::new();
    const P_: &str = "html:not([data-theme=\"contrast\"]) .hero--titled";
    if let Some(t) = title {
        if let Some(k) = t.size {
            out.push_str(&format!(".hero--titled{{--title-scale:{}}}\n", fmt_num(k)));
        }
        let mut layout = vec![];
        match t.case {
            Some("upper") => layout.push("text-transform:uppercase".to_string()),
            Some("small-caps") => layout.push("font-variant:small-caps;text-transform:none".to_string()),
            Some(_) => layout.push("text-transform:none".to_string()),
            None => {}
        }
        if let Some(w) = t.weight {
            layout.push(format!("font-weight:{w}"));
        }
        if !layout.is_empty() {
            out.push_str(&format!(".hero--titled > h1{{{}}}\n", layout.join(";")));
        }
        if let Some(a) = t.align {
            let own = match a {
                "left" => "flex-start",
                "right" => "flex-end",
                _ => "center",
            };
            // a title inside a ring stays in the middle of it
            let not_ring = ".hero--titled:not(.hero--emblem-around_title)";
            out.push_str(&format!("{not_ring}{{text-align:{a}}}\n{not_ring}:not(.hero--emblem-left):not(.hero--emblem-right){{display:flex;flex-direction:column}}\n"));
            out.push_str(&format!("{not_ring} > h1,{not_ring} > .hero-sub,{not_ring} > .hero-divider{{align-self:{own};text-align:{a};margin-left:0;margin-right:0}}\n"));
        }
        if let Some(pl) = t.place {
            let j = match pl {
                "top" => "flex-start",
                "middle" => "center",
                _ => "flex-end",
            };
            let stack = ".hero--titled:not(.hero--emblem-around_title):not(.hero--emblem-left):not(.hero--emblem-right)";
            out.push_str(&format!("{stack}{{display:flex;flex-direction:column;justify-content:{j}}}\n.hero--titled.hero--emblem-left,.hero--titled.hero--emblem-right{{align-content:{j}}}\n"));
        }

        let first = t.colors.first().map(String::as_str);
        let second = t.colors.get(1).map(String::as_str).or(first);
        let c = first.unwrap_or("var(--neon-ink, var(--neon))");
        let style = t.style.unwrap_or("glow");
        let glow = t.glow.unwrap_or(if style == "glow" { 1.0 } else { 0.0 });
        let mut h1 = vec![];
        let mut span = vec![];
        let mut gradient = None;
        if first.is_some() {
            h1.push(format!("color:{c}"));
            span.push(format!("color:{}", second.unwrap_or(c)));
        }
        let halo = first.unwrap_or("var(--hero-glow, var(--neon))");
        match style {
            "plain" => h1.push("text-shadow:none".into()),
            "glow" => h1.push(format!("text-shadow:0 0 {}px {halo},0 0 {}px {halo}", fmt_num(30.0 * glow), fmt_num(60.0 * glow))),
            "neon" => {
                if let Some(f) = first {
                    h1.push(format!("color:{}", mixed(f, [255, 255, 255], 0.65)));
                    span.push(format!("color:{}", mixed(second.unwrap_or(f), [255, 255, 255], 0.65)));
                }
                h1.push(format!("text-shadow:0 0 .04em #fff,0 0 .18em {halo},0 0 .5em {halo}"));
            }
            "outline" => {
                h1.push(format!("color:transparent;-webkit-text-stroke:.028em {c};text-shadow:none"));
                span.push(format!("color:transparent;-webkit-text-stroke-color:{};text-shadow:none", second.unwrap_or(c)));
            }
            "engraved" => h1.push("text-shadow:-.022em -.028em 0 rgba(0,0,0,.9),.022em .032em 0 rgba(255,244,214,.55)".into()),
            "embossed" => h1.push("text-shadow:-.02em -.022em 0 rgba(255,255,255,.55),.028em .038em 0 rgba(0,0,0,.85),.06em .09em .1em rgba(0,0,0,.6)".into()),
            _ => {
                h1.push("text-shadow:none".into());
                span.push("text-shadow:none".into());
                let stops: Vec<String> = match (first, t.colors.len()) {
                    (Some(f), 1) => vec![mixed(f, [255, 255, 255], 0.45), f.to_string(), mixed(f, [0, 0, 0], 0.25)],
                    (Some(_), _) => t.colors.clone(),
                    (None, _) => vec!["var(--neon-ink, var(--neon))".into(), "var(--neon2-ink, var(--neon2))".into()],
                };
                gradient = Some(stops.join(","));
            }
        }
        if matches!(style, "engraved" | "embossed" | "plain") {
            span.push("text-shadow:inherit".into());
        }
        let mut filters = vec![];
        if style != "glow" && glow > 0.0 {
            filters.push(format!("drop-shadow(0 0 {}px {halo})", fmt_num(18.0 * glow)));
        }
        if !h1.is_empty() {
            look.push_str(&format!("{P_} > h1{{{}}}\n", h1.join(";")));
        }
        if !span.is_empty() {
            look.push_str(&format!("{P_} > h1 span{{{}}}\n", span.join(";")));
        }
        if let Some(stops) = gradient {
            look.push_str(&format!(
                "@supports (background-clip:text) or (-webkit-background-clip:text){{{P_} > h1{{background-image:linear-gradient(180deg,{stops});-webkit-background-clip:text;background-clip:text;color:transparent}}{P_} > h1 span{{color:transparent}}}}\n"
            ));
        }
        if !filters.is_empty() {
            look.push_str(&format!("{P_} > h1{{filter:{}}}\n", filters.join(" ")));
        }
        // a title colour that does not read on the hero gets a dark or light edge
        let stops = visible_stops(t);
        for (prefix, bgs) in backgrounds {
            if let Some(e) = edge_for(&stops, bgs) {
                let mut f = filters.clone();
                f.push(edge_filter(e));
                look.push_str(&format!("{prefix} > h1{{filter:{}}}\n", f.join(" ")));
            }
        }
    }
    if let Some(s) = subtitle {
        let mut r = vec![];
        match s.style {
            Some("italic") => r.push("font-style:italic".to_string()),
            Some("spaced") => r.push("letter-spacing:.35em".to_string()),
            Some(_) => r.push("font-style:normal;letter-spacing:.1em".to_string()),
            None => {}
        }
        if !r.is_empty() {
            out.push_str(&format!(".hero--titled > .hero-sub{{{}}}\n", r.join(";")));
        }
        if let Some(c) = &s.color {
            look.push_str(&format!("{P_} > .hero-sub{{color:{c}}}\n"));
        }
    }
    if !look.is_empty() {
        out.push_str(&format!("@media screen and (forced-colors:none){{\n{look}}}\n"));
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::compile::compile;
    use crate::theme::schema::{parse, Level, Source};
    use serde_json::{json, Value};

    fn read(v: Value) -> (crate::theme::schema::Theme, Vec<crate::theme::schema::Note>) {
        parse(v.as_object().unwrap(), Source::File)
    }

    #[test]
    fn a_word_is_the_short_form_of_a_title_and_a_divider() {
        let (t, notes) = read(json!({"hero": {"title": "engraved", "divider": "vine"}}));
        assert!(notes.is_empty(), "{notes:?}");
        assert!(t.has_v2() && !t.has_nothing(false));
        let stored = Value::Object(t.to_stored());
        assert_eq!(stored["hero"]["title"], json!({"style": "engraved"}));
        assert_eq!(stored["hero"]["divider"], json!({"builtin": "vine"}));
    }

    #[test]
    fn every_key_is_read_clamped_and_round_trips() {
        let v = json!({"hero": {"wide": true, "divider": {"builtin": "swords"}, "subtitle": {"color": "gold", "style": "spaced"},
            "title": {"style": "gradient", "colors": ["#fff", "#c8a24a", "rgb(10,20,30)", "#000"], "glow": 7, "case": "small-caps", "weight": 50, "size": 9, "align": "left", "place": "bottom"}}});
        let (t, notes) = read(v);
        let title = t.hero.title.as_ref().unwrap();
        assert_eq!(title.colors, ["#fff", "#c8a24a", "#0a141e"]);
        assert_eq!((title.glow, title.weight, title.size), (Some(1.0), Some(300), Some(1.6)));
        for p in ["hero.title.colors", "hero.title.glow", "hero.title.weight", "hero.title.size"] {
            assert!(notes.iter().any(|n| n.path == p && n.level == Level::Changed), "{p}: {notes:?}");
        }
        assert!(t.hero.wide);
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!((again.hero.title, again.hero.subtitle, again.hero.divider, again.hero.wide), (t.hero.title, t.hero.subtitle, t.hero.divider, true));
    }

    #[test]
    fn odd_values_are_dropped_and_never_reach_the_sheet() {
        for odd in ["</style>", "}", "\\", "javascript:alert(1)", "\u{0}", &"x".repeat(1_000_000)] {
            for v in [
                json!({"hero": {"title": odd}}),
                json!({"hero": {"title": {"style": odd, "case": odd, "align": odd, "place": odd, "colors": [odd], "size": odd}}}),
                json!({"hero": {"subtitle": {"color": odd, "style": odd}, "divider": odd, "wide": odd}}),
                json!({"hero": {"divider": {"asset": odd}}}),
            ] {
                let (t, notes) = read(v);
                assert!(!t.hero.styled(), "{:?}", t.hero);
                assert!(!notes.is_empty());
                let css = compile(&t, "#00f0ff");
                for bad in ["</style>", "javascript:", "\\", "\u{0}", "xxxx"] {
                    assert!(!css.contains(bad), "{bad}");
                }
            }
        }
    }

    #[test]
    fn each_style_compiles_to_its_own_rules() {
        let css = |style: &str| compile(&read(json!({"bg": "#101010", "hero": {"title": {"style": style, "colors": ["#e8b84a", "#ff7a4d"]}}})).0, "#00f0ff");
        assert!(css("plain").contains("text-shadow:none"));
        assert!(css("glow").contains("text-shadow:0 0 30px #e8b84a,0 0 60px #e8b84a"));
        assert!(css("gradient").contains("linear-gradient(180deg,#e8b84a,#ff7a4d)") && css("gradient").contains("@supports"));
        assert!(css("outline").contains("-webkit-text-stroke:.028em #e8b84a"));
        assert!(css("engraved").contains("rgba(0,0,0,.9)"));
        assert!(css("embossed").contains("rgba(255,255,255,.55)"));
        assert!(css("neon").contains("0 0 .18em #e8b84a"));
        for s in super::STYLES {
            let c = css(s);
            assert!(c.contains("@media screen and (forced-colors:none)"), "{s}");
            assert!(c.contains("html:not([data-theme=\"contrast\"]) .hero--titled > h1"), "plain text in High contrast: {s}");
        }
    }

    #[test]
    fn a_colour_that_does_not_read_gets_an_edge_against_it() {
        let c = compile(&read(json!({"bg": "#101010", "hero": {"title": {"colors": ["#1a1a1a"]}}})).0, "#00f0ff");
        assert!(c.contains("drop-shadow(0 0 1px #ffffff)"), "a dark letter on a dark page gets a light edge: {c}");
        let ok = compile(&read(json!({"bg": "#101010", "hero": {"title": {"colors": ["#e8b84a"]}}})).0, "#00f0ff");
        assert!(!ok.contains("drop-shadow(0 0 1px #000000) drop-shadow") || ok.contains("[style]"), "{ok}");
    }

    #[test]
    fn layout_keys_are_outside_the_colour_block_and_a_ring_keeps_its_middle() {
        let c = compile(&read(json!({"hero": {"title": {"case": "upper", "weight": 700, "size": 1.4, "align": "right", "place": "middle"}}})).0, "#00f0ff");
        assert!(c.contains(".hero--titled{--title-scale:1.4}"), "{c}");
        assert!(c.contains("text-transform:uppercase;font-weight:700"), "{c}");
        assert!(c.contains(".hero--titled:not(.hero--emblem-around_title){text-align:right}"), "{c}");
        assert!(c.contains("justify-content:center"), "{c}");
        let (_, notes) = read(json!({"hero": {"title": {"align": "left"}, "emblem": {"place": "around_title", "layers": [{"builtin": "moon"}]}}}));
        assert!(notes.iter().any(|n| n.path == "hero.title" && n.text.contains("around_title")), "{notes:?}");
    }
}
