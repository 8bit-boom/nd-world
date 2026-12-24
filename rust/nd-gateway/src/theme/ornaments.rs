//! Ornaments and brand (TH-21): a frame around boxes, a divider, a mark beside headings, list bullets, and the world's own logo, name and tab icon in the
//! bar. Drawings come from the theme's assets or ship with the app; the rules use only their same-site addresses.

use super::limits::*;
use super::schema::{fmt_num, AssetSrc, LayerSrc, Level, P};
use serde_json::{json, Map, Value};

pub const FRAME_ON: [&str; 4] = ["card", "panel", "dialog", "hero"];
pub const HEADING_PLACES: [&str; 2] = ["before", "after"];

/// What a frame goes on. Cards only outside the small grids and above the phone width: there they are at least 220 px wide.
pub const FRAME_SELECTORS: [(&str, &[&str]); 4] = [
    ("card", &[".card-grid:not(.small):not(.nd-collection) > .entity-card", ".nd-collection[data-view=\"grid\"]:not([data-size=\"1\"]) .entity-card", ".nd-collection[data-view=\"compact\"] .entity-card"]),
    ("panel", &[".prose", ".home-welcome", ".getting-started"]),
    ("dialog", &[".nd-stats", ".fmt-modal", ".gallery-picker-box", ".nd-bulk-delete-dialog", ".nd-palette-box"]),
    ("hero", &[".hero"]),
];
/// The narrowest window where the card grid's columns are 220 px or more.
const CARD_FRAME_MIN_WIDTH_PX: u32 = 769;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub src: LayerSrc,
    pub slice: f64,
    pub width: f64,
    pub on: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub src: LayerSrc,
    pub after: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ornaments {
    pub frame: Option<Frame>,
    pub divider: Option<LayerSrc>,
    pub heading: Option<Mark>,
    pub bullet: Option<LayerSrc>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabIcon {
    /// The same drawing as the logo.
    Logo,
    Drawing(LayerSrc),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BrandText {
    World,
    Own(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brand {
    pub logo: Option<LayerSrc>,
    pub text: Option<BrandText>,
    pub tab_icon: Option<TabIcon>,
}

impl Ornaments {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The areas a frame draws.
    pub fn framed(&self) -> &[&'static str] {
        self.frame.as_ref().map_or(&[], |f| &f.on)
    }
}

impl Brand {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn tab_source(&self) -> Option<&LayerSrc> {
        match &self.tab_icon {
            Some(TabIcon::Logo) => self.logo.as_ref(),
            Some(TabIcon::Drawing(d)) => Some(d),
            None => None,
        }
    }
}

/// `"gilded"`, `{"builtin": "gilded"}` or `{"asset": "name"}`: a drawing by name, checked against `builtins`.
fn drawing(p: &mut P, v: &Value, path: &str, builtins: &[&str], asset_ok: &dyn Fn(&str) -> bool) -> Option<LayerSrc> {
    let refused = |p: &mut P| {
        p.dropped(path, format!("`{path}` must be one of: {}, or {{\"asset\": \"name\"}}; it was not used", builtins.join(", ")));
        None
    };
    match v {
        Value::String(w) if builtins.contains(&w.trim()) => Some(LayerSrc::Builtin(w.trim().to_string())),
        Value::Object(o) => match (o.get("asset").and_then(Value::as_str), o.get("builtin").and_then(Value::as_str)) {
            (Some(a), None) if asset_ok(a) => Some(LayerSrc::Asset(a.to_string())),
            (None, Some(b)) if builtins.contains(&b) => Some(LayerSrc::Builtin(b.to_string())),
            _ => refused(p),
        },
        _ => refused(p),
    }
}

pub(super) fn parse_ornaments(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Ornaments {
    let mut out = Ornaments::default();
    let Some(o) = v.as_object() else {
        p.dropped("ornaments", "`ornaments` must be an object with any of: frame, divider, heading, bullet");
        return out;
    };
    p.unknown_keys(o, "ornaments", &["frame", "divider", "heading", "bullet"]);
    let present = |k: &str| o.get(k).filter(|v| !v.is_null());
    if let Some(v) = present("frame") {
        let path = "ornaments.frame";
        if let Some(src) = drawing(p, v, path, &BUILTIN_FRAMES, asset_ok) {
            let mut f = Frame { src, slice: FRAME_SLICE.0, width: FRAME_WIDTH.0, on: FRAME_ON.to_vec() };
            if let Some(o) = v.as_object() {
                p.unknown_keys(o, path, &["asset", "builtin", "slice", "width", "on"]);
                if let Some(n) = o.get("slice").and_then(|x| p.num(x, "ornaments.frame.slice", FRAME_SLICE.1, FRAME_SLICE.2)) {
                    f.slice = n;
                }
                if let Some(n) = o.get("width").and_then(|x| p.num(x, "ornaments.frame.width", FRAME_WIDTH.1, FRAME_WIDTH.2)) {
                    f.width = n;
                }
                match o.get("on") {
                    None => {}
                    Some(on) => {
                        let list: Vec<&Value> = on.as_array().map_or_else(|| vec![on], |a| a.iter().collect());
                        let mut chosen = vec![];
                        for w in list.iter().take(FRAME_ON.len()) {
                            if let Some(w) = p.word(w, "ornaments.frame.on", &FRAME_ON) {
                                chosen.extend(FRAME_ON.iter().copied().find(|x| *x == w).filter(|x| !chosen.contains(x)));
                            }
                        }
                        if !chosen.is_empty() {
                            f.on = chosen;
                        }
                    }
                }
            }
            out.frame = Some(f);
        }
    }
    if let Some(v) = present("divider") {
        out.divider = drawing(p, v, "ornaments.divider", &BUILTIN_DIVIDERS, asset_ok);
    }
    if let Some(v) = present("heading") {
        let path = "ornaments.heading";
        if let Some(src) = drawing(p, v, path, &BUILTIN_EMBLEMS, asset_ok) {
            let mut after = false;
            if let Some(o) = v.as_object() {
                p.unknown_keys(o, path, &["asset", "builtin", "place"]);
                after = o.get("place").and_then(|w| p.word(w, "ornaments.heading.place", &HEADING_PLACES)) == Some("after");
            }
            out.heading = Some(Mark { src, after });
        }
    }
    if let Some(v) = present("bullet") {
        out.bullet = drawing(p, v, "ornaments.bullet", &BUILTIN_EMBLEMS, asset_ok);
    }
    out
}

pub(super) fn parse_brand(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Brand {
    let mut out = Brand::default();
    let Some(o) = v.as_object() else {
        p.dropped("brand", "`brand` must be an object with any of: logo, text, tab_icon");
        return out;
    };
    p.unknown_keys(o, "brand", &["logo", "text", "tab_icon"]);
    let present = |k: &str| o.get(k).filter(|v| !v.is_null());
    if let Some(v) = present("logo") {
        out.logo = drawing(p, v, "brand.logo", &BUILTIN_EMBLEMS, asset_ok);
    }
    if let Some(v) = present("text") {
        match v.as_str().map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()) {
            Some(s) if s == "world" => out.text = Some(BrandText::World),
            Some(s) if !s.is_empty() => {
                let cut: String = s.chars().take(BRAND_TEXT_MAX_CHARS).collect();
                if cut.len() < s.len() {
                    p.note("brand.text", Level::Changed, format!("`brand.text` was longer than {BRAND_TEXT_MAX_CHARS} characters, it was cut"));
                }
                out.text = Some(BrandText::Own(cut.trim_end().to_string()));
            }
            _ => p.dropped("brand.text", format!("`brand.text` must be \"world\" or 1-{BRAND_TEXT_MAX_CHARS} characters, it was not used")),
        }
    }
    match present("tab_icon") {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) if out.logo.is_some() => out.tab_icon = Some(TabIcon::Logo),
        Some(Value::Bool(true)) => p.dropped("brand.tab_icon", "`brand.tab_icon: true` uses the logo, and there is none; name a drawing"),
        Some(v) => out.tab_icon = drawing(p, v, "brand.tab_icon", &BUILTIN_EMBLEMS, asset_ok).map(TabIcon::Drawing),
    }
    out
}

fn src_value(s: &LayerSrc) -> Value {
    match s {
        LayerSrc::Builtin(n) => json!({"builtin": n}),
        LayerSrc::Asset(n) => json!({"asset": n}),
    }
}

/// The stored / exported keys.
pub(super) fn insert(out: &mut Map<String, Value>, o: &Ornaments, b: &Brand) {
    if !o.is_empty() {
        let mut m = Map::new();
        if let Some(f) = &o.frame {
            let mut v = src_value(&f.src);
            v["slice"] = json!(f.slice);
            v["width"] = json!(f.width);
            v["on"] = json!(f.on);
            m.insert("frame".into(), v);
        }
        if let Some(d) = &o.divider {
            m.insert("divider".into(), src_value(d));
        }
        if let Some(h) = &o.heading {
            let mut v = src_value(&h.src);
            v["place"] = json!(if h.after { "after" } else { "before" });
            m.insert("heading".into(), v);
        }
        if let Some(d) = &o.bullet {
            m.insert("bullet".into(), src_value(d));
        }
        out.insert("ornaments".into(), Value::Object(m));
    }
    if !b.is_empty() {
        let mut m = Map::new();
        if let Some(l) = &b.logo {
            m.insert("logo".into(), src_value(l));
        }
        if let Some(t) = &b.text {
            m.insert("text".into(), json!(match t { BrandText::World => "world", BrandText::Own(s) => s.as_str() }));
        }
        match &b.tab_icon {
            Some(TabIcon::Logo) => {
                m.insert("tab_icon".into(), json!(true));
            }
            Some(TabIcon::Drawing(d)) => {
                m.insert("tab_icon".into(), src_value(d));
            }
            None => {}
        }
        out.insert("brand".into(), Value::Object(m));
    }
}

/// The address of a drawing: one that ships with the app (in `folder`), or a stored asset of this theme.
pub fn url(assets: &[(String, AssetSrc)], src: &LayerSrc, folder: &str) -> Option<String> {
    match src {
        LayerSrc::Builtin(n) => Some(format!("/static/theme/{folder}/{n}.svg")),
        LayerSrc::Asset(n) => assets.iter().find(|(x, _)| x == n).and_then(|(_, s)| match s {
            AssetSrc::Stored { url, .. } => Some(url.clone()),
            _ => None,
        }),
    }
}

/// The drawing as a tinted stencil (a built-in divider is black) or as it is (everything else).
fn picture(url: &str, stencil: bool) -> String {
    if stencil {
        format!("background-color:var(--neon-ink,var(--neon));-webkit-mask:url('{url}') center/contain no-repeat;mask:url('{url}') center/contain no-repeat;")
    } else {
        format!("background:url('{url}') center/contain no-repeat;")
    }
}

const ALL: &str = ":root:not([data-theme=\"contrast\"])";

fn joined(selectors: &[&str], suffix: &str) -> String {
    joined_in("", selectors, suffix)
}

fn joined_in(scope: &str, selectors: &[&str], suffix: &str) -> String {
    selectors.iter().map(|s| format!("{ALL}{scope} {s}{suffix}")).collect::<Vec<_>>().join(",")
}

/// Writes the ornaments' rules (on screen only, not in forced colours).
pub fn css(o: &Ornaments, assets: &[(String, AssetSrc)], out: &mut String) {
    css_scoped(o, assets, "", out);
}

/// The same under `scope`, a ` body[...]` selector part (the frame of one kind of entry, TH-10).
pub fn css_scoped(o: &Ornaments, assets: &[(String, AssetSrc)], scope: &str, out: &mut String) {
    let joined = |selectors: &[&str], suffix: &str| joined_in(scope, selectors, suffix);
    let mut body = String::new();
    if let Some((f, u)) = o.frame.as_ref().and_then(|f| url(assets, &f.src, "frames").map(|u| (f, u))) {
        let w = fmt_num(f.width);
        let phone = fmt_num(f.width.min(f64::from(FRAME_PHONE_MAX_PX)));
        let frame = format!("border-style:solid !important;border-color:transparent !important;border-width:{w}px !important;border-image:url('{u}') {}% / {w}px stretch !important;border-radius:0 !important;", fmt_num(f.slice));
        for (area, selectors) in FRAME_SELECTORS {
            if !f.on.contains(&area) {
                continue;
            }
            let mut rules = format!("{}{{{frame}}}\n", joined(selectors, ""));
            rules.push_str(&format!("@media (max-width:640px){{{}{{border-width:{phone}px !important;border-image-width:{phone}px !important}}}}\n", joined(selectors, "")));
            if area == "card" {
                // the stripe of the card's kind moves inside the frame
                for (kind, _) in super::contrast::KINDS {
                    rules.push_str(&format!("{}{{box-shadow:inset 4px 0 0 var(--kind-{kind}) !important}}\n", joined(selectors, &format!(".kind-{kind}"))));
                }
                rules = format!("@media (min-width:{CARD_FRAME_MIN_WIDTH_PX}px){{\n{rules}}}\n");
            }
            body.push_str(&rules);
        }
    }
    if let Some((d, u)) = o.divider.as_ref().and_then(|d| url(assets, d, "dividers").map(|u| (d, u))) {
        let art = picture(&u, matches!(d, LayerSrc::Builtin(_)));
        body.push_str(&format!("{}{{border:0;height:18px;margin:1.2em auto;width:min(320px,80%);{art}}}\n", joined(&["#main-content hr"], "")));
        body.push_str(&format!("{}{{content:\"\";display:block;height:12px;width:min(180px,60%);margin-top:.3rem;{art}}}\n", joined(&["#main-content h2:not(.hero *)"], "::after")));
    }
    if let Some((h, u)) = o.heading.as_ref().and_then(|h| url(assets, &h.src, "emblems").map(|u| (h, u))) {
        // after a heading, the second one's `::after` may already be the divider
        let selectors: &[&str] = if h.after && o.divider.is_some() { &["#main-content h1:not(.hero *)"] } else { &["#main-content h1:not(.hero *)", "#main-content h2:not(.hero *)"] };
        let (pseudo, margin) = if h.after { ("::after", "0 0 0 .4em") } else { ("::before", "0 .4em 0 0") };
        body.push_str(&format!("{}{{content:\"\";display:inline-block;width:.9em;height:.9em;margin:{margin};vertical-align:-.08em;{}}}\n", joined(selectors, pseudo), picture(&u, false)));
    }
    if let Some(u) = o.bullet.as_ref().and_then(|d| url(assets, d, "emblems")) {
        body.push_str(&format!("{}{{list-style:none}}\n", joined(&[".prose ul", ".rendered-md ul"], "")));
        body.push_str(&format!("{}{{content:\"\";display:inline-block;width:.75em;height:.75em;margin:0 .4em 0 -1.15em;{}}}\n", joined(&[".prose ul > li", ".rendered-md ul > li"], "::before"), picture(&u, false)));
    }
    if !body.is_empty() {
        out.push_str(&format!("@media screen and (forced-colors: none){{\n{body}}}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::schema::{parse, Source, Theme};

    fn theme(v: Value) -> (Theme, Vec<crate::theme::schema::Note>) {
        parse(v.as_object().unwrap(), Source::File)
    }

    #[test]
    fn every_frame_selector_and_built_in_drawing_exists() {
        let all = crate::theme::areas::tests::every_style();
        for (_, selectors) in FRAME_SELECTORS {
            selectors.iter().for_each(|s| crate::theme::areas::tests::assert_exists(s, &all));
        }
        for f in BUILTIN_FRAMES {
            let text = std::fs::read_to_string(format!("{}/../../static/theme/frames/{f}.svg", env!("CARGO_MANIFEST_DIR"))).unwrap();
            assert!(text.len() <= 4096 && text.contains("width=\"96\" height=\"96\""), "{f}");
            crate::theme::assets::clean_svg(&text).unwrap_or_else(|e| panic!("{f}: {e}"));
        }
    }

    #[test]
    fn short_forms_ranges_and_round_trip() {
        let (t, notes) = theme(json!({"ornaments": {"frame": "gilded", "divider": "vine", "heading": "star", "bullet": "moon"}, "brand": {"logo": "ouroboros", "text": "world", "tab_icon": true}}));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.ornaments.frame.as_ref().unwrap().on, FRAME_ON);
        let css = crate::theme::compile::compile(&t, "#00f0ff");
        for want in ["/static/theme/frames/gilded.svg", "/static/theme/dividers/vine.svg", "/static/theme/emblems/star.svg", "/static/theme/emblems/moon.svg", "border-width:14px !important"] {
            assert!(css.contains(want), "{want}");
        }
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!((&again.ornaments, &again.brand), (&t.ornaments, &t.brand));

        let (t, notes) = theme(json!({"ornaments": {"frame": {"builtin": "iron", "slice": 90, "width": 1, "on": ["hero", "nav", "hero"]}, "heading": {"builtin": "eye", "place": "after"}},
            "brand": {"text": "  A name that is much longer than the bar takes  ", "tab_icon": true}}));
        let f = t.ornaments.frame.as_ref().unwrap();
        assert_eq!((f.slice, f.width, f.on.as_slice()), (45.0, 6.0, ["hero"].as_slice()));
        assert!(t.ornaments.heading.as_ref().unwrap().after);
        assert_eq!(t.brand.text, Some(BrandText::Own("A name that is much long".into())));
        assert!(t.brand.tab_icon.is_none(), "there is no logo to use");
        for p in ["ornaments.frame.slice", "ornaments.frame.on", "brand.text", "brand.tab_icon"] {
            assert!(notes.iter().any(|n| n.path == p), "{p}: {notes:?}");
        }
    }

    #[test]
    fn a_drawing_of_an_asset_that_is_not_there_is_dropped() {
        let (t, notes) = theme(json!({"ornaments": {"frame": {"asset": "none"}}, "brand": {"logo": {"asset": "none"}, "tab_icon": true}}));
        assert!(t.ornaments.is_empty() && t.brand.is_empty());
        assert!(notes.iter().any(|n| n.path == "ornaments.frame") && notes.iter().any(|n| n.path == "brand.logo"), "{notes:?}");
    }
}
