//! The style sheet of a theme (TH-04): written by Rust from the typed [`Theme`], never copied from the file. Everything dynamic is a number in a range, a
//! colour that matched `#rgb` / `#rrggbb`, a word from a fixed list, or an address that matched the stored-asset pattern.

use super::limits::*;
use super::schema::{fmt_num, Anim, AnimName, Emblem, Layer, LayerSrc, Place, Theme};
use sha2::{Digest, Sha256};

/// Bump when the compiler's output changes, so cached style sheets are refetched.
pub const THEME_COMPILER_VERSION: u32 = 1;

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
    out.push_str(&format!(".hero--emblem{{--emblem-size:{}px;--emblem-w:min(var(--emblem-size),{}%)}}\n", e.size, EMBLEM_WIDTH_PERCENT));
    out.push_str(&format!("@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero--emblem{{--emblem-size:{}px}}}}\n", e.size_phone));
    // the hero is as tall as an emblem that sits in it, unless the theme says otherwise
    let natural = |size: u32| if around { format!("calc({size}px + 3rem)") } else { "0px".to_string() };
    let min = hero_min.map_or_else(|| natural(e.size), |m| format!("{m}px"));
    out.push_str(&format!(".hero--emblem{{min-height:{min}}}\n"));
    let phone_min = hero_min.map_or_else(|| natural(e.size_phone), |m| format!("min({m}px,{HERO_PHONE_HEIGHT_PERCENT}vh)"));
    out.push_str(&format!("@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero--emblem{{min-height:{phone_min}}}}}\n"));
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
        let v: Value = json!({"v": 2, "hero": {"min_height": 460, "emblem": {"place": "around_title", "size": 420, "size_phone": 300,
            "glow": {"color": "#e8b84a", "size": 1.3, "strength": 0.5, "animate": {"name": "pulse", "seconds": 9}},
            "layers": [{"asset": "worm", "animate": {"name": "rotate", "seconds": 120, "direction": "reverse"}, "opacity": 1}, {"builtin": "star", "tint": "#ff0000", "blend": "screen", "opacity": 0.4}]}},
            "assets": {"worm": {"id": 1, "type": "svg", "url": "/uploads/themes/1/0123456789abcdef0123456789abcdef.svg"}}});
        parse(v.as_object().unwrap(), Source::Stored).0
    }

    #[test]
    fn the_worm_compiles_to_this_sheet() {
        let css = compile(&stored_worm());
        let want = "/* nd world theme, compiler 1 */
.hero--emblem{--emblem-size:420px;--emblem-w:min(var(--emblem-size),82%)}
@media (max-width:640px){.hero--emblem{--emblem-size:300px}}
.hero--emblem{min-height:460px}
@media (max-width:640px){.hero--emblem{min-height:min(460px,60vh)}}
.hero-emblem-glow{--glow-color:#e8b84a;--glow-size:1.3;--glow-strength:0.5;animation:nd-th-pulse 9s ease-in-out infinite}
.hero-emblem-layer--0{--o:1;--s:1;animation:nd-th-rotate 120s linear infinite reverse}
.hero-emblem-layer--1{--o:0.4;--s:1;mix-blend-mode:screen;background-color:#ff0000;-webkit-mask-image:url('/static/theme/emblems/star.svg');mask-image:url('/static/theme/emblems/star.svg')}
";
        assert_eq!(css, want);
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
