//! World themes (docs/WORLD_THEMES_PLAN.md). `TH/` of the plan.
//!
//! Rule of this module: nothing from a theme file is copied into CSS or HTML unless it was parsed and is written back from its parsed form.

pub mod aliases;
pub mod ai;
pub mod ambience;
pub mod areas;
pub mod assets;
pub mod background;
pub mod bundle;
pub mod colors;
pub mod compile;
pub mod contrast;
pub mod display;
pub mod draft;
pub mod editor;
pub mod fonts;
pub mod gallery;
pub mod history;
pub mod intake;
pub mod limits;
pub mod moods;
pub mod ornaments;
pub mod palette;
pub mod prompt;
pub mod reader;
pub mod report;
pub mod routes;
pub mod schema;
pub mod surfaces;
pub mod svg;
pub mod title;

use serde_json::{Map, Value};

/// Longest same-site path accepted for a background picture.
pub const CSS_URL_MAX_CHARS: usize = 512;

/// The hero's length class for its title (`s`, `m`, `l`, `xl`); no title of its own is "WORLD DATABASE" (TH-17 d).
pub fn hero_title_class(title: Option<&str>) -> &'static str {
    let n = title.map(str::trim).filter(|t| !t.is_empty()).unwrap_or("WORLD DATABASE").chars().count();
    match n {
        n if n <= limits::HERO_TITLE_S_CHARS => "s",
        n if n <= limits::HERO_TITLE_M_CHARS => "m",
        n if n <= limits::HERO_TITLE_L_CHARS => "l",
        _ => "xl",
    }
}

/// The pages that may carry a decorated or moving background (rule 11 of docs/WORLD_THEMES_PLAN.md): home, search, lists and entity pages; never in an embedded
/// window, never on maps, cockpit, combat, boards, dice or the editors.
pub fn calm_page(path: &str, embedded: bool) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    !embedded
        && (path == "/"
            || path == "/search"
            || path.strip_prefix("/kind/").is_some_and(|k| !k.is_empty() && !k.contains('/'))
            || path.strip_prefix("/entity/").is_some_and(digits))
}

/// What a page is, for the parts of a theme that depend on it (TH-10).
#[derive(Clone, Debug, Default)]
pub struct View {
    /// A page that may carry the theme's own backgrounds ([`calm_page`]).
    pub calm: bool,
    pub embedded: bool,
    /// From [`surfaces::surface_of`].
    pub surface: Option<&'static str>,
    /// An entry page: the entry's kind.
    pub kind: Option<String>,
    /// The GM or an assistant: their sheet has the `gm` surface.
    pub gm_side: bool,
}

/// [`render_for`] for a page that is no surface, as the GM sees it.
pub fn render_theme(stored: &Map<String, Value>, accent: &str, world_id: Option<i64>, calm: bool) -> Map<String, Value> {
    render_for(stored, accent, world_id, &View { calm, gm_side: true, ..View::default() })
}

/// What `layout` puts in the page context as `world_theme` for one render: the stored theme with the missing palette keys filled when any is set,
/// plus `contrast_css`, the readable text colours for each of the person's looks (TH-11). The stored row is never changed.
pub fn render_for(stored: &Map<String, Value>, accent: &str, world_id: Option<i64>, view: &View) -> Map<String, Value> {
    let mut theme = stored.clone();
    add_v2_view(&mut theme, stored, accent, world_id, view);
    contrast::fill_palette(&mut theme);
    // TH-08: the shipped and the theme's own fonts, and a font with Cyrillic letters behind one without
    let font_css = fonts::apply(&mut theme, stored);
    if !font_css.is_empty() {
        theme.insert("font_css".into(), Value::String(font_css));
    }
    // with a light/dark pair the looks were worked out one by one
    let css = match theme.remove("mode_css") {
        Some(Value::String(s)) => s,
        _ => contrast::page_css(&theme, accent, !stored.is_empty()),
    };
    if !css.is_empty() {
        theme.insert("contrast_css".into(), Value::String(css));
    }
    theme
}

/// What `_hero.html` and `base.html` need of the v2 part of a theme: `emblem` {place, glow, layers[{n, tint, src}]}, the background layers and ambience of
/// this page, `surface` and `kind` for `<body>`, and `css_href`.
fn add_v2_view(theme: &mut Map<String, Value>, stored: &Map<String, Value>, accent: &str, world_id: Option<i64>, view: &View) {
    use schema::{parse, Source};
    if !["hero", "assets", "backgrounds", "ambience", "shape", "areas", "kinds", "ornaments", "brand", "surfaces", "modes"].iter().any(|k| stored.contains_key(*k)) {
        return;
    }
    let (t, _) = parse(stored, Source::Stored);
    let Some(wid) = world_id else { return };
    if t.hero.emblem.is_none() && t.hero.min_height.is_none() && !t.hero.styled() && t.backgrounds.is_empty() && t.ambience.is_none() && !t.has_skin() && t.surfaces.is_empty() && t.modes.is_empty() {
        return;
    }
    let surface = view.surface.filter(|s| view.gm_side || *s != "gm");
    let look = surface.and_then(|s| surfaces::get(&t.surfaces, s));
    let kind = view.kind.as_deref().filter(|k| surface == Some("entity") && surfaces::kind_ok(k));
    let kind_look = kind.and_then(|k| look.and_then(|l| l.kind(k)));
    if let Some(s) = surface {
        theme.insert("surface".into(), Value::String(s.to_string()));
    }
    if let Some(k) = kind {
        theme.insert("kind".into(), Value::String(k.to_string()));
    }
    let still = look.is_some_and(|l| l.motion_off);
    if still {
        theme.insert("still".into(), Value::Bool(true));
    }
    if !t.modes.is_empty() {
        let css = [surfaces::mode_vars_css(&t, accent), contrast::page_css_looks(&surfaces::palettes(&t, accent))].concat();
        theme.insert("mode_css".into(), Value::String(css));
    }
    // TH-06: a theme background covers the uploaded one, which stays and returns when the theme is cleared; an overlay alone only sets how dark it is
    let surface_hero = look.and_then(|l| l.backgrounds.hero.as_ref()).filter(|b| !b.layers.is_empty());
    if surface_hero.is_some() {
        theme.insert("covers_upload".into(), Value::Bool(true));
    }
    if let Some(b) = &t.backgrounds.hero {
        if !b.layers.is_empty() {
            theme.insert("covers_upload".into(), Value::Bool(true));
        }
        let mut flat = t.flat.clone();
        contrast::fill_palette(&mut flat);
        if let Some((_, ink)) = background::looks(&flat, accent).first() {
            if let Some((used, _)) = background::upload_dim(&t, ink) {
                theme.insert("hero_dim".into(), Value::String(schema::fmt_num(used)));
            }
        }
    }
    // the ambience: the surface's own where it has one (never in an embedded window), else the theme's on the calm pages (rule 11)
    let ambience = match look.and_then(|l| l.ambience.as_ref()) {
        Some(own) => own.as_ref().filter(|_| !view.embedded),
        None => t.ambience.as_ref().filter(|_| view.calm),
    };
    if let Some(a) = ambience.filter(|a| a.amount > 0.0 && (!still || a.def().still)) {
        theme.insert(format!("{}_ambience", a.place), serde_json::json!({"still": a.def().still}));
    }
    // the backgrounds: one kind of entry's, the surface's, or the theme's (with the pair's own beside it)
    let layers = |b: &background::Background| serde_json::json!((0..b.layers.len()).collect::<Vec<_>>());
    for (slot, base, own) in [
        ("hero", &t.backgrounds.hero, look.and_then(|l| l.backgrounds.hero.as_ref())),
        ("page", &t.backgrounds.page, look.and_then(|l| l.backgrounds.page.as_ref())),
    ] {
        let of_kind = kind.zip(kind_look.and_then(|k| k.background.as_ref())).filter(|_| slot == "page");
        let chosen = match (of_kind, own.filter(|b| !b.layers.is_empty())) {
            (Some((k, b)), _) => Some((b, format!("k{k}-"))),
            (None, Some(b)) => surface.map(|s| (b, format!("{s}-"))),
            (None, None) => None,
        };
        if let Some((b, key)) = chosen {
            if !view.embedded {
                theme.insert(format!("{slot}_bg_layers"), layers(b));
                theme.insert(format!("{slot}_bg_key"), Value::String(key));
            }
            continue;
        }
        if !view.calm {
            continue;
        }
        if let Some(b) = base.as_ref().filter(|b| !b.layers.is_empty()) {
            theme.insert(format!("{slot}_bg_layers"), layers(b));
        }
        let mut groups = vec![];
        let mut hide = String::new();
        for (mode, m) in surfaces::resolved(&t, accent) {
            let own = if slot == "hero" { &m.backgrounds.hero } else { &m.backgrounds.page };
            if let Some(b) = own.as_ref().filter(|b| !b.layers.is_empty()) {
                groups.push(serde_json::json!({"mode": mode, "layers": layers(b)}));
                hide.push_str(&format!(" nd-bg--base-{mode}"));
            }
        }
        if !groups.is_empty() {
            theme.insert(format!("{slot}_bg_modes"), Value::Array(groups));
            theme.insert(format!("{slot}_bg_hide"), Value::String(hide));
        }
    }
    if let Some(src) = kind_look.and_then(|k| k.emblem.as_ref()).and_then(|e| ornaments::url(&t.assets, e, "emblems")) {
        theme.insert("kind_emblem".into(), Value::String(src));
    }
    if t.hero.title.is_some() || t.hero.subtitle.is_some() || t.hero.divider.is_some() {
        theme.insert("titled".into(), Value::Bool(true));
    }
    if let Some(d) = &t.hero.divider {
        let src = match d {
            schema::LayerSrc::Builtin(_) => String::new(),
            schema::LayerSrc::Asset(_) => compile::src_url(&t, d).unwrap_or_default(),
        };
        theme.insert("divider".into(), serde_json::json!({"src": src}));
    }
    if t.hero.wide {
        theme.insert("hero_wide".into(), Value::Bool(true));
    }
    if let Some(emblem) = t.hero.emblem.as_ref().filter(|_| !look.is_some_and(|l| l.emblem_off)).and_then(|e| emblem_view(&t, e)) {
        theme.insert("emblem".into(), emblem);
    }
    // TH-21: the bar's logo and name, and the tab icon
    let drawing = |d: Option<&schema::LayerSrc>| d.and_then(|d| ornaments::url(&t.assets, d, "emblems")).unwrap_or_default();
    if t.brand.logo.is_some() || t.brand.text.is_some() {
        let (text, world) = match &t.brand.text {
            Some(ornaments::BrandText::Own(s)) => (s.clone(), false),
            Some(ornaments::BrandText::World) => (String::new(), true),
            None => (String::new(), false),
        };
        theme.insert("brand".into(), serde_json::json!({"logo": drawing(t.brand.logo.as_ref()), "text": text, "world": world}));
    }
    let tab = drawing(t.brand.tab_source());
    if !tab.is_empty() {
        theme.insert("tab_icon".into(), Value::String(tab));
    }
    let text = nd_render::py_dumps(&Value::Object(stored.clone()));
    theme.insert("css_href".into(), Value::String(format!("/worlds/{wid}/theme.css?v={}", compile::hash_of(&text, accent, view.gm_side))));
}

/// The emblem as the templates draw it: `{place, glow, layers: [{n, tint, src}]}`.
pub(crate) fn emblem_view(t: &schema::Theme, e: &schema::Emblem) -> Option<Value> {
    let layers: Vec<Value> = e
        .layers
        .iter()
        .enumerate()
        .filter_map(|(n, l)| {
            let src = compile::layer_url(t, l)?;
            let tint = l.tint.is_some();
            let frames: Vec<String> = l.frames.iter().filter_map(|f| compile::src_url(t, &schema::LayerSrc::Asset(f.clone()))).collect();
            Some(serde_json::json!({"n": n, "tint": tint, "src": if tint { String::new() } else { src }, "frames": if frames.len() > 1 { frames } else { Vec::new() }}))
        })
        .collect();
    let place = match e.place {
        schema::Place::AroundTitle => "around_title",
        other => other.word(),
    };
    (!layers.is_empty()).then(|| serde_json::json!({"place": place, "glow": e.glow.is_some(), "layers": layers}))
}

/// A value safe inside `url('…')` for a hero background: a same-site path of `[A-Za-z0-9/._~%-]` without `..`, or an `http(s)` address with every
/// byte outside the URL set (quotes, brackets, space, backslash, control and non-ASCII bytes) percent-encoded. `None` for anything else.
pub fn css_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().count() > CSS_URL_MAX_CHARS {
        return None;
    }
    if raw.starts_with('/') && !raw.starts_with("//") {
        let ok = raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'~' | b'%' | b'-'));
        return (ok && !raw.contains("..")).then(|| raw.to_string());
    }
    let rest = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://"))?;
    if rest.is_empty() || rest.starts_with('/') {
        return None;
    }
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~:/?#@!$&*+,;=%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn css_url_refuses_break_outs_and_encodes_the_rest() {
        assert_eq!(css_url("/uploads/home/a.png").as_deref(), Some("/uploads/home/a.png"));
        for bad in ["/a.png'), url('/injected.png", "/a/../b.png", "//evil.test/a.png", "javascript:alert(1)", "/a b.png", "/a\\b", "", "data:image/png;base64,AA", "https://", "/a.png)"] {
            assert!(css_url(bad).is_none(), "{bad}");
        }
        let u = css_url("https://x.test/a.png'),url('/injected.png").unwrap();
        assert!(!u.contains('\'') && !u.contains('(') && !u.contains(')'), "{u}");
        assert!(u.starts_with("https://x.test/a.png%27%29%2Curl%28%27/injected.png") || u.contains("%27"), "{u}");
    }

    #[test]
    fn a_partial_palette_is_completed_and_the_stored_row_is_left_alone() {
        let stored = json!({"bg": "#102030"}).as_object().unwrap().clone();
        let t = render_theme(&stored, "#00f0ff", None, true);
        assert_eq!(t["text"], "#c8d0e0");
        assert_eq!(t["bg"], "#102030");
        assert_eq!(stored.len(), 1, "the stored row is not changed");
        let none = render_theme(&json!({"accent": "#fff"}).as_object().unwrap().clone(), "#00f0ff", None, true);
        assert!(none.get("bg").is_none(), "an accent-only theme sets no palette");
    }

    #[test]
    fn only_calm_pages_get_backgrounds() {
        for p in ["/", "/search", "/kind/character", "/entity/12"] {
            assert!(calm_page(p, false), "{p}");
            assert!(!calm_page(p, true), "{p} embedded");
        }
        for p in ["/maps", "/cockpit", "/combat/1", "/boards", "/dice", "/new", "/entity/12/edit", "/kind/a/b", "/settings", "/worlds/1/edit", "/display"] {
            assert!(!calm_page(p, false), "{p}");
        }
    }

    #[test]
    fn a_title_gets_its_length_class() {
        for (n, want) in [(1, "s"), (14, "s"), (15, "m"), (28, "m"), (29, "l"), (60, "l"), (61, "xl"), (92, "xl")] {
            assert_eq!(hero_title_class(Some(&"я".repeat(n))), want, "{n}");
        }
        assert_eq!(hero_title_class(None), "s");
        assert_eq!(hero_title_class(Some("  ")), "s");
    }

    #[test]
    fn an_accent_without_a_palette_also_reads_on_dim() {
        let t = render_theme(&Map::new(), "#6a40c0", None, true);
        let css = t["contrast_css"].as_str().unwrap();
        let dim = css.lines().find(|l| l.starts_with(contrast::DIM.selector)).expect("a Dim block");
        let fixed = contrast::parse_hex(dim.split("--neon-ink:").nth(1).unwrap().split(' ').next().unwrap()).unwrap();
        for bg in [contrast::DIM.bg, contrast::DIM.bg2, contrast::DIM.bg3] {
            assert!(contrast::ratio(fixed, contrast::parse_hex(bg).unwrap()) >= 4.5, "{bg}");
        }
        assert!(render_theme(&Map::new(), "#00f0ff", None, true).get("contrast_css").is_none(), "an unthemed world keeps its colours");
    }
}
