//! World themes (docs/WORLD_THEMES_PLAN.md). `TH/` of the plan.
//!
//! Rule of this module: nothing from a theme file is copied into CSS or HTML unless it was parsed and is written back from its parsed form.

pub mod aliases;
pub mod assets;
pub mod colors;
pub mod compile;
pub mod contrast;
pub mod history;
pub mod limits;
pub mod reader;
pub mod report;
pub mod routes;
pub mod schema;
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

/// What `layout` puts in the page context as `world_theme` for one render: the stored theme with the missing palette keys filled when any is set,
/// plus `contrast_css`, the readable text colours for each of the person's looks (TH-11). The stored row is never changed.
pub fn render_theme(stored: &Map<String, Value>, accent: &str, world_id: Option<i64>) -> Map<String, Value> {
    let mut theme = stored.clone();
    add_v2_view(&mut theme, stored, world_id);
    contrast::fill_palette(&mut theme);
    let css = contrast::page_css(&theme, accent, !stored.is_empty());
    if !css.is_empty() {
        theme.insert("contrast_css".into(), Value::String(css));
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
    if t.hero.emblem.is_none() && t.hero.min_height.is_none() && !t.hero.styled() {
        return;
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
    fn a_partial_palette_is_completed_and_the_stored_row_is_left_alone() {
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
        let css = t["contrast_css"].as_str().unwrap();
        let dim = css.lines().find(|l| l.starts_with(contrast::DIM.selector)).expect("a Dim block");
        let fixed = contrast::parse_hex(dim.split("--neon-ink:").nth(1).unwrap().split(' ').next().unwrap()).unwrap();
        for bg in [contrast::DIM.bg, contrast::DIM.bg2, contrast::DIM.bg3] {
            assert!(contrast::ratio(fixed, contrast::parse_hex(bg).unwrap()) >= 4.5, "{bg}");
        }
        assert!(render_theme(&Map::new(), "#00f0ff", None).get("contrast_css").is_none(), "an unthemed world keeps its colours");
    }
}
