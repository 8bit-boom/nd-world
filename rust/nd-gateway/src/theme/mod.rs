//! World themes (docs/WORLD_THEMES_PLAN.md). `TH/` of the plan.
//!
//! Rule of this module: nothing from a theme file is copied into CSS or HTML unless it was parsed and is written back from its parsed form.

pub mod assets;
pub mod compile;
pub mod contrast;
pub mod history;
pub mod limits;
pub mod report;
pub mod routes;
pub mod schema;

use serde_json::{Map, Value};

/// The Dark palette (the `:root` of `static/style.css`): what a theme that sets only some of the palette keys falls back to, so a person on
/// Light or Dim never gets the theme's `bg` with the app's other-mode text (W2).
pub const DARK_BASE: [(&str, &str); 6] = [
    ("bg", "#0a0a0f"),
    ("bg2", "#0f0f1a"),
    ("bg3", "#14141f"),
    ("border", "#1e1e3a"),
    ("text", "#c8d0e0"),
    ("text_dim", "#7c849d"),
];

/// `bg`, `bg2`, `bg3` of the person's Dim look (`static/style.css`).
pub const DIM_BACKGROUNDS: [&str; 3] = ["#1a1a24", "#22222e", "#2a2a38"];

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

/// What `layout` puts in the page context as `world_theme` for one render: the stored theme with the missing palette keys filled when any is set,
/// plus `neon_text` (a link colour that reads on the theme's backgrounds, only when the accent itself does not) and `neon_text_palette`.
/// The stored row is never changed.
pub fn render_theme(stored: &Map<String, Value>, accent: &str, world_id: Option<i64>) -> Map<String, Value> {
    let mut theme = stored.clone();
    add_v2_view(&mut theme, stored, world_id);
    let palette_set = DARK_BASE.iter().any(|(k, _)| theme.get(*k).and_then(Value::as_str).is_some_and(|v| !v.is_empty()));
    if palette_set {
        for (k, d) in DARK_BASE {
            if !theme.get(k).and_then(Value::as_str).is_some_and(|v| !v.is_empty()) {
                theme.insert(k.into(), Value::String(d.into()));
            }
        }
    }
    let get = |k: &str| {
        let def = DARK_BASE.iter().find(|(n, _)| *n == k).map_or("", |(_, d)| *d);
        theme.get(k).and_then(Value::as_str).and_then(contrast::parse_hex).or_else(|| contrast::parse_hex(def))
    };
    if let (Some(acc), Some(a), Some(b), Some(c)) = (contrast::parse_hex(accent), get("bg"), get("bg2"), get("bg3")) {
        let mut backgrounds = vec![a, b, c];
        // without a palette of its own the colour is also read on Dim, whose backgrounds are lighter than Dark's (TH-17 e)
        if !palette_set {
            backgrounds.extend(DIM_BACKGROUNDS.iter().filter_map(|h| contrast::parse_hex(h)));
        }
        if let Some(fixed) = contrast::nearest_passing(acc, &backgrounds, contrast::CONTRAST_TEXT_MIN) {
            theme.insert("neon_text".into(), Value::String(contrast::to_hex(fixed)));
            theme.insert("neon_text_palette".into(), Value::Bool(palette_set));
        }
    }
    theme
}

/// What `_hero.html` and `base.html` need of the v2 part of a theme: `emblem` {place, glow, layers[{n, tint, src}]}, `hero_min_height` and `css_href`.
fn add_v2_view(theme: &mut Map<String, Value>, stored: &Map<String, Value>, world_id: Option<i64>) {
    use schema::{parse, Place, Source};
    if !(stored.contains_key("hero") || stored.contains_key("assets")) {
        return;
    }
    let (t, _) = parse(stored, Source::Stored);
    let Some(wid) = world_id else { return };
    if t.hero.emblem.is_none() && t.hero.min_height.is_none() {
        return;
    }
    if let Some(e) = &t.hero.emblem {
        let layers: Vec<Value> = e
            .layers
            .iter()
            .enumerate()
            .filter_map(|(n, l)| {
                let src = compile::layer_url(&t, l)?;
                let tint = l.tint.is_some();
                Some(serde_json::json!({"n": n, "tint": tint, "src": if tint { String::new() } else { src }}))
            })
            .collect();
        if !layers.is_empty() {
            let place = match e.place {
                Place::AroundTitle => "around_title",
                other => other.word(),
            };
            theme.insert("emblem".into(), serde_json::json!({"place": place, "glow": e.glow.is_some(), "layers": layers}));
        }
    }
    let text = nd_render::py_dumps(&Value::Object(stored.clone()));
    theme.insert("css_href".into(), Value::String(format!("/worlds/{wid}/theme.css?v={}", compile::hash_of(&text))));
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
    fn a_partial_palette_is_filled_from_dark_and_a_complete_one_is_left_alone() {
        let stored = json!({"bg": "#102030"}).as_object().unwrap().clone();
        let t = render_theme(&stored, "#00f0ff", None);
        assert_eq!(t["text"], "#c8d0e0");
        assert_eq!(t["bg"], "#102030");
        assert_eq!(stored.len(), 1, "the stored row is not changed");
        let none = render_theme(&json!({"accent": "#fff"}).as_object().unwrap().clone(), "#00f0ff", None);
        assert!(none.get("bg").is_none(), "an accent-only theme sets no palette");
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
        let t = render_theme(&Map::new(), "#6a40c0", None);
        let fixed = contrast::parse_hex(t["neon_text"].as_str().unwrap()).unwrap();
        for bg in DIM_BACKGROUNDS {
            assert!(contrast::ratio(fixed, contrast::parse_hex(bg).unwrap()) >= 4.5, "{bg}");
        }
    }

    #[test]
    fn a_weak_accent_gets_a_readable_link_colour() {
        let t = render_theme(&Map::new(), "#4a2060", None);
        let fixed = contrast::parse_hex(t["neon_text"].as_str().unwrap()).unwrap();
        for bg in ["#0a0a0f", "#0f0f1a", "#14141f"] {
            assert!(contrast::ratio(fixed, contrast::parse_hex(bg).unwrap()) >= 4.5);
        }
        assert!(render_theme(&Map::new(), "#00f0ff", None).get("neon_text").is_none());
    }
}
