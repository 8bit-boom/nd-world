//! The style sheet of a theme (TH-04): written by Rust from the typed [`Theme`], never copied from the file. Everything dynamic is a number in a range, a
//! colour that matched `#rgb` / `#rrggbb`, a word from a fixed list, or an address that matched the stored-asset pattern.

use super::limits::*;
use super::schema::{fmt_num, Anim, AnimName, Emblem, Layer, LayerSrc, Place, Theme};
use sha2::{Digest, Sha256};

/// Bump when the compiler's output changes, so cached style sheets are refetched.
pub const THEME_COMPILER_VERSION: u32 = 2;

/// A phone: where `size_phone` and the phone hero height apply.
pub const PHONE_MAX_WIDTH_PX: u32 = 640;

/// What the page links: `?v=<this>`. Covers the stored theme and the compiler.
pub fn hash_of(stored_theme_json: &str) -> String {
    let mut h = Sha256::new();
    h.update(stored_theme_json.as_bytes());
    h.update(THEME_COMPILER_VERSION.to_le_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn anim_css(a: &Anim, timing: &str) -> String {
    format!("nd-th-{} {}s {} infinite{}", a.name.word(), fmt_num(a.seconds), timing, if a.reverse { " reverse" } else { "" })
}

fn timing(n: AnimName) -> &'static str {
    match n {
        AnimName::Rotate => "linear",
        AnimName::Flicker => "linear",
        _ => "ease-in-out",
    }
}

/// The URL of a layer's picture: a stored asset, or a drawing that ships with the app.
pub fn layer_url(t: &Theme, l: &Layer) -> Option<String> {
    match &l.src {
        LayerSrc::Builtin(n) => BUILTIN_EMBLEMS.contains(&n.as_str()).then(|| format!("/static/theme/emblems/{n}.svg")),
        LayerSrc::Asset(n) => t.assets.iter().find(|(x, _)| x == n).and_then(|(_, s)| match s {
            super::schema::AssetSrc::Stored { url, .. } => Some(url.clone()),
            _ => None,
        }),
    }
}

fn emblem_css(t: &Theme, e: &Emblem, hero_min: Option<u32>, out: &mut String) {
    let around = matches!(e.place, Place::AroundTitle | Place::Behind);
    // TH-17 c: nothing of the emblem leaves the hero. A layer larger than the emblem lowers the width limit; `extent` is what the emblem shows.
    let factor = e.extent_factor();
    let width = fmt_num(f64::from(EMBLEM_WIDTH_PERCENT) / e.max_scale());
    out.push_str(&format!(".hero--emblem{{--emblem-size:{}px;--emblem-w:min(var(--emblem-size),{width}%)}}\n", e.size));
    // on a phone the emblem and what it shows stay within 60 % of the screen height
    let phone_vh = fmt_num(f64::from(HERO_PHONE_HEIGHT_PERCENT) / factor);
    out.push_str(&format!("@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero--emblem{{--emblem-size:min({}px,{phone_vh}vh)}}}}\n", e.size_phone));
    // the hero is as tall as an emblem that sits in it, unless the theme says otherwise
    let natural = |size: String, shows: String| match (around, factor > 1.0) {
        (true, true) => format!("max(calc({size} + 3rem),{shows})"),
        (true, false) => format!("calc({size} + 3rem)"),
        _ => "0px".to_string(),
    };
    let min = hero_min.map_or_else(|| natural(format!("{}px", e.size), format!("{}px", e.extent_px())), |m| format!("{m}px"));
    out.push_str(&format!(".hero--emblem{{min-height:{min}}}\n"));
    let phone_shows = format!("calc(var(--emblem-size) * {})", fmt_num(factor));
    let phone_min = match hero_min {
        Some(m) if around && factor > 1.0 => format!("max(min({m}px,{HERO_PHONE_HEIGHT_PERCENT}vh),{phone_shows})"),
        Some(m) => format!("min({m}px,{HERO_PHONE_HEIGHT_PERCENT}vh)"),
        None => natural("var(--emblem-size)".to_string(), phone_shows),
    };
    out.push_str(&format!("@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero--emblem{{min-height:{phone_min}}}}}\n"));
    // above the title the box reserves what the emblem shows outside it
    if e.place == Place::Above && factor > 1.0 {
        let k = fmt_num((factor - 1.0) / 2.0);
        out.push_str(&format!(".hero--emblem-above .hero-emblem{{margin-top:calc(var(--emblem-w) * {k});margin-bottom:calc(var(--emblem-w) * {k} + 1rem)}}\n"));
    }
    // on a phone a side emblem goes above the title, so it needs the same room there
    if matches!(e.place, Place::Left | Place::Right) && factor > 1.0 {
        let k = fmt_num((factor - 1.0) / 2.0);
        let place = e.place.word();
        out.push_str(&format!("@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero--emblem-{place} .hero-emblem{{margin-top:calc(var(--emblem-w) * {k});margin-bottom:calc(var(--emblem-w) * {k} + 1rem)}}}}\n"));
    }
    if let Some(g) = &e.glow {
        let color = g.color.as_deref().map_or("var(--hero-glow, var(--neon))".to_string(), str::to_string);
        let mut rule = format!(".hero-emblem-glow{{--glow-color:{color};--glow-size:{};--glow-strength:{}", fmt_num(g.size), fmt_num(g.strength));
        if let Some(a) = &g.animate {
            rule.push_str(&format!(";animation:{}", anim_css(a, timing(a.name))));
        }
        rule.push_str("}\n");
        out.push_str(&rule);
    }
    for (i, l) in e.layers.iter().enumerate() {
        let mut rule = format!(".hero-emblem-layer--{i}{{--o:{};--s:{}", fmt_num(l.opacity), fmt_num(l.scale));
        if l.blend != "normal" {
            rule.push_str(&format!(";mix-blend-mode:{}", l.blend));
        }
        if let Some(a) = &l.animate {
            rule.push_str(&format!(";animation:{}", anim_css(a, timing(a.name))));
        }
        if let (Some(tint), Some(url)) = (&l.tint, layer_url(t, l)) {
            rule.push_str(&format!(";background-color:{tint};-webkit-mask-image:url('{url}');mask-image:url('{url}')"));
        }
        rule.push_str("}\n");
        out.push_str(&rule);
    }
}

/// The whole style sheet of a theme. Empty when the theme has nothing for it.
pub fn compile(t: &Theme) -> String {
    let mut out = format!("/* nd world theme, compiler {THEME_COMPILER_VERSION} */\n");
    if let Some(e) = &t.hero.emblem {
        emblem_css(t, e, t.hero.min_height, &mut out);
    } else if let Some(m) = t.hero.min_height {
        out.push_str(&format!(".hero{{min-height:{m}px}}\n@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero{{min-height:min({m}px,{HERO_PHONE_HEIGHT_PERCENT}vh)}}}}\n"));
    }
    if out.len() > THEME_CSS_MAX_BYTES {
        out.truncate(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::schema::{parse, Source};
    use serde_json::{json, Value};

    fn stored_worm() -> Theme {
        let v: Value = json!({"v": 2, "hero": {"min_height": 525, "emblem": {"place": "around_title", "size": 420, "size_phone": 300,
            "glow": {"color": "#e8b84a", "size": 1.3, "strength": 0.5, "animate": {"name": "pulse", "seconds": 9}},
            "layers": [{"asset": "worm", "animate": {"name": "rotate", "seconds": 120, "direction": "reverse"}, "opacity": 1}, {"builtin": "star", "tint": "#ff0000", "blend": "screen", "opacity": 0.4}]}},
            "assets": {"worm": {"id": 1, "type": "svg", "url": "/uploads/themes/1/0123456789abcdef0123456789abcdef.svg"}}});
        parse(v.as_object().unwrap(), Source::Stored).0
    }

    #[test]
    fn the_worm_compiles_to_this_sheet() {
        let css = compile(&stored_worm());
        let want = "/* nd world theme, compiler 2 */
.hero--emblem{--emblem-size:420px;--emblem-w:min(var(--emblem-size),82%)}
@media (max-width:640px){.hero--emblem{--emblem-size:min(300px,48.077vh)}}
.hero--emblem{min-height:525px}
@media (max-width:640px){.hero--emblem{min-height:max(min(525px,60vh),calc(var(--emblem-size) * 1.248))}}
.hero-emblem-glow{--glow-color:#e8b84a;--glow-size:1.3;--glow-strength:0.5;animation:nd-th-pulse 9s ease-in-out infinite}
.hero-emblem-layer--0{--o:1;--s:1;animation:nd-th-rotate 120s linear infinite reverse}
.hero-emblem-layer--1{--o:0.4;--s:1;mix-blend-mode:screen;background-color:#ff0000;-webkit-mask-image:url('/static/theme/emblems/star.svg');mask-image:url('/static/theme/emblems/star.svg')}
";
        assert_eq!(css, want);
    }

    fn emblem(place: &str, min: u32) -> (Theme, Vec<crate::theme::schema::Note>) {
        let v: Value = json!({"hero": {"min_height": min, "emblem": {"place": place, "size": 640, "size_phone": 360, "glow": {"size": 2}, "layers": [{"builtin": "star", "scale": 1.5}]}}});
        parse(v.as_object().unwrap(), Source::File)
    }

    #[test]
    fn nothing_of_the_largest_emblem_leaves_the_hero() {
        let (t, notes) = emblem("around_title", 120);
        // 640 * max(1.5, 2 * 0.96)
        assert_eq!(t.hero.min_height, Some(1229));
        assert!(notes.iter().any(|n| n.path == "hero.min_height" && n.text.contains("used 1229")), "{notes:?}");
        let css = compile(&t);
        assert!(css.contains("--emblem-w:min(var(--emblem-size),54.667%)"), "82 % divided by the largest layer: {css}");
        assert!(css.contains("--emblem-size:min(360px,31.25vh)"), "{css}");
        let (t, notes) = emblem("above", 120);
        assert_eq!(t.hero.min_height, Some(120), "only a hero around or behind its emblem is raised");
        assert!(notes.is_empty(), "{notes:?}");
        assert!(compile(&t).contains(".hero--emblem-above .hero-emblem{margin-top:calc(var(--emblem-w) * 0.46)"), "{}", compile(&t));
        assert!(compile(&emblem("left", 120).0).contains("{.hero--emblem-left .hero-emblem{margin-top:calc(var(--emblem-w) * 0.46)"), "a side emblem sits above the title on a phone");
    }

    #[test]
    fn the_hash_changes_with_the_theme_and_not_without() {
        assert_eq!(hash_of("{}"), hash_of("{}"));
        assert_ne!(hash_of("{}"), hash_of("{\"a\":1}"));
        assert_eq!(hash_of("x").len(), 16);
    }

    #[test]
    fn nothing_from_a_file_can_reach_the_sheet_but_typed_values() {
        let css = compile(&stored_worm());
        for bad in ["</style>", "javascript:", "expression", "@import", "\\", "<"] {
            assert!(!css.contains(bad), "{bad}");
        }
        assert!(compile(&Theme::default()).lines().count() == 1, "an empty theme compiles to a comment");
    }
}
