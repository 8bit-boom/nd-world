//! The style sheet of a theme (TH-04): written by Rust from the typed [`Theme`], never copied from the file. Everything dynamic is a number in a range, a
//! colour that matched `#rgb` / `#rrggbb`, a word from a fixed list, or an address that matched the stored-asset pattern.

use super::contrast::{self, parse_hex};
use super::limits::*;
use super::schema::{fmt_num, Anim, AnimName, Emblem, Layer, LayerSrc, Place, Theme};
use sha2::{Digest, Sha256};

/// Bump when the compiler's output changes, so cached style sheets are refetched.
pub const THEME_COMPILER_VERSION: u32 = 11;

/// A phone: where `size_phone` and the phone hero height apply.
pub const PHONE_MAX_WIDTH_PX: u32 = 640;

/// What the page links: `?v=<this>`. Covers the stored theme and the compiler.
pub fn hash_of(stored_theme_json: &str, accent: &str, gm_side: bool) -> String {
    let mut h = Sha256::new();
    h.update(stored_theme_json.as_bytes());
    // the dimming of a background depends on the accent (links are drawn in it)
    h.update(accent.as_bytes());
    h.update(THEME_COMPILER_VERSION.to_le_bytes());
    // a player's sheet leaves the GM's surface out (TH-10)
    h.update([u8::from(gm_side)]);
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// One entry of an `animation:` list. `layer`: which layer's circle an orbit uses.
fn anim_css(a: &Anim, delay: f64, layer: usize) -> String {
    let name = match a.name {
        AnimName::Orbit => format!("nd-th-orbit-{layer}"),
        AnimName::Tick => "nd-th-rotate".to_string(),
        n => format!("nd-th-{}", n.word()),
    };
    let timing = match a.name {
        AnimName::Rotate | AnimName::Flicker | AnimName::Orbit => "linear".to_string(),
        AnimName::Tick => format!("steps({})", a.steps),
        _ => "ease-in-out".to_string(),
    };
    let wait = if delay > 0.0 { format!(" {}s", fmt_num(delay)) } else { String::new() };
    // before a delayed animation starts, the layer shows its first frame, not its resting look
    let fill = if delay > 0.0 { " backwards" } else { "" };
    format!("{name} {}s {timing}{wait} infinite{}{fill}", fmt_num(a.seconds), if a.reverse { " reverse" } else { "" })
}

/// The variables an animation reads from its element.
fn anim_vars(a: &Anim) -> String {
    match a.name {
        AnimName::Sway => format!(";--sway:{}deg", fmt_num(a.degrees)),
        AnimName::Fade => format!(";--fade-from:{};--fade-to:{}", fmt_num(a.from), fmt_num(a.to)),
        _ => String::new(),
    }
}

/// The keyframes of a layer that circles the middle: its own offset, turned once, as a translation in percent of the layer's box.
fn orbit_css(i: usize, l: &Layer, out: &mut String) {
    let scale = l.scale.max(0.01);
    out.push_str(&format!("@keyframes nd-th-orbit-{i}{{"));
    for k in 0..=ORBIT_KEYFRAMES {
        let a = std::f64::consts::TAU * f64::from(k) / f64::from(ORBIT_KEYFRAMES);
        let (nx, ny) = (l.x * a.cos() - l.y * a.sin(), l.x * a.sin() + l.y * a.cos());
        let clean = |v: f64| fmt_num(if v.abs() < 0.0005 { 0.0 } else { v });
        out.push_str(&format!("{}%{{translate:{}% {}%}}", fmt_num(100.0 * f64::from(k) / f64::from(ORBIT_KEYFRAMES)), clean((nx - l.x) / scale), clean((ny - l.y) / scale)));
    }
    out.push_str("}
");
}

/// The crossfade of a layer's `frames`: every picture has the same keyframes, each starting one slot later. The first is fully shown at the start.
fn frames_css(i: usize, l: &Layer, out: &mut String) {
    let n = l.frames.len();
    if n < 2 {
        return;
    }
    let slot = 100.0 / n as f64;
    let fade = slot * 0.3;
    out.push_str(&format!(
        "@keyframes nd-th-frames-{i}{{0%{{opacity:0}}{}%,{}%{{opacity:1}}{}%,100%{{opacity:0}}}}\n",
        fmt_num(fade),
        fmt_num(slot),
        fmt_num(slot + fade)
    ));
    for k in 0..n {
        let delay = l.round * (k as f64 / n as f64) - l.round - l.round * fade / 100.0;
        out.push_str(&format!(".hero-emblem-layer--{i} > .nd-frame:nth-child({}){{animation:nd-th-frames-{i} {}s linear {}s infinite}}\n", k + 1, fmt_num(l.round), fmt_num(delay)));
    }
}

/// The URL of a layer's picture: a stored asset, or a drawing that ships with the app.
pub fn layer_url(t: &Theme, l: &Layer) -> Option<String> {
    src_url(t, &l.src)
}

pub fn src_url(t: &Theme, src: &LayerSrc) -> Option<String> {
    match src {
        LayerSrc::Builtin(n) => BUILTIN_EMBLEMS.contains(&n.as_str()).then(|| format!("/static/theme/emblems/{n}.svg")),
        LayerSrc::Asset(n) => t.assets.iter().find(|(x, _)| x == n).and_then(|(_, s)| match s {
            super::schema::AssetSrc::Stored { url, .. } => Some(url.clone()),
            _ => None,
        }),
    }
}

pub(super) fn emblem_css(t: &Theme, e: &Emblem, hero_min: Option<u32>, out: &mut String) {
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
            rule.push_str(&anim_vars(a));
            rule.push_str(&format!(";animation:{}", anim_css(a, 0.0, 0)));
        }
        rule.push_str("}\n");
        out.push_str(&rule);
    }
    for (i, l) in e.layers.iter().enumerate() {
        let mut rule = format!(".hero-emblem-layer--{i}{{--o:{};--s:{}", fmt_num(l.opacity), fmt_num(l.scale));
        if l.blend != "normal" {
            rule.push_str(&format!(";mix-blend-mode:{}", l.blend));
        }
        if l.x != 0.0 {
            rule.push_str(&format!(";--x:{}%", fmt_num(l.x)));
        }
        if l.y != 0.0 {
            rule.push_str(&format!(";--y:{}%", fmt_num(l.y)));
        }
        if l.turn != 0.0 {
            rule.push_str(&format!(";transform:rotate({}deg)", fmt_num(l.turn)));
        }
        if !l.animate.is_empty() {
            for a in &l.animate {
                rule.push_str(&anim_vars(a));
            }
            let list: Vec<String> = l.animate.iter().map(|a| anim_css(a, l.delay, i)).collect();
            rule.push_str(&format!(";animation:{}", list.join(",")));
        }
        if let (Some(tint), Some(url)) = (&l.tint, layer_url(t, l)) {
            rule.push_str(&format!(";background-color:{tint};-webkit-mask-image:url('{url}');mask-image:url('{url}')"));
        }
        rule.push_str("}\n");
        out.push_str(&rule);
        frames_css(i, l, out);
        if l.animate.iter().any(|a| a.name == AnimName::Orbit) {
            orbit_css(i, l, out);
        }
    }
}

/// The hero's darkest and lightest colours per look, for the title's edge: the theme's own background when it sets one, otherwise the app's in each look.
/// The uploaded picture's inline style (`.hero[style]`) is dimmed by 55 %, so its range is that of black to white under the dimming.
fn title_backgrounds(t: &Theme) -> Vec<(String, Vec<[u8; 3]>)> {
    let mut flat = t.flat.clone();
    contrast::fill_palette(&mut flat);
    let bg = flat.get("bg").and_then(|v| v.as_str()).and_then(parse_hex);
    // with a light/dark pair each look has its own page colour
    let pair: Vec<(String, Vec<[u8; 3]>)> = super::surfaces::palettes(t, "#000000")
        .iter()
        .filter(|_| !t.modes.is_empty())
        .filter_map(|p| {
            let own = p.flat.get("bg").and_then(|v| v.as_str()).and_then(parse_hex).or_else(|| parse_hex(p.look.bg))?;
            Some((format!("{} .hero--titled", p.prefix), vec![own]))
        })
        .collect();
    let mut out: Vec<(String, Vec<[u8; 3]>)> = match bg {
        Some(bg) => vec![("html:not([data-theme=\"contrast\"]) .hero--titled".to_string(), vec![bg])],
        None => [&contrast::DARK, &contrast::DIM, &contrast::LIGHT].iter().filter_map(|l| parse_hex(l.bg).map(|b| (format!("{} .hero--titled", l.selector), vec![b]))).collect(),
    };
    if !pair.is_empty() {
        out = pair;
    }
    out.push(("html:not([data-theme=\"contrast\"]) .hero--titled[style]".to_string(), vec![[2, 2, 5], [117, 117, 120]]));
    out
}

/// The divider's drawing (a built-in one is a stencil in the title's colour).
fn divider_css(t: &Theme, out: &mut String) {
    if let Some(LayerSrc::Builtin(n)) = &t.hero.divider {
        if BUILTIN_DIVIDERS.contains(&n.as_str()) {
            let url = format!("/static/theme/dividers/{n}.svg");
            out.push_str(&format!(".hero-divider--mask{{-webkit-mask-image:url('{url}');mask-image:url('{url}')}}\n"));
        }
    }
    if let Some(c) = t.hero.title.as_ref().and_then(|x| x.colors.first()) {
        out.push_str(&format!("html:not([data-theme=\"contrast\"]) .hero-divider--mask{{background-color:{c}}}\n"));
    }
}

/// The whole style sheet of a theme for the GM's side. Empty when the theme has nothing for it.
pub fn compile(t: &Theme, accent: &str) -> String {
    compile_for(t, accent, true)
}

/// The sheet a viewer gets: a player's leaves out the `gm` surface (TH-10). Empty when it is over [`THEME_CSS_MAX_BYTES`]; an import refuses such a theme.
pub fn compile_for(t: &Theme, accent: &str, gm_side: bool) -> String {
    let mut out = compile_full(t, accent, gm_side);
    if out.len() > THEME_CSS_MAX_BYTES {
        out.truncate(0);
    }
    out
}

/// The sheet without the size limit.
pub fn compile_full(t: &Theme, accent: &str, gm_side: bool) -> String {
    let mut out = format!("/* nd world theme, compiler {THEME_COMPILER_VERSION} */\n");
    if let Some(e) = &t.hero.emblem {
        emblem_css(t, e, t.hero.min_height, &mut out);
    } else if let Some(m) = t.hero.min_height {
        out.push_str(&format!(".hero{{min-height:{m}px}}\n@media (max-width:{PHONE_MAX_WIDTH_PX}px){{.hero{{min-height:min({m}px,{HERO_PHONE_HEIGHT_PERCENT}vh)}}}}\n"));
    }
    let base_ends = super::background::css(t, accent, &mut out);
    if let Some(a) = &t.ambience {
        super::ambience::css(a, "", &mut out);
    }
    let mut extra = String::new();
    let surface_ends = super::surfaces::css(t, accent, gm_side, &mut extra);
    if t.hero.styled() || !base_ends.is_empty() || !surface_ends.is_empty() {
        // on a theme background the title is checked against what that shows once dimmed
        let mut behind = if base_ends.is_empty() && t.hero.styled() { title_backgrounds(t) } else { base_ends };
        behind.extend(surface_ends);
        super::title::css(t.hero.title.as_ref(), t.hero.subtitle.as_ref(), &behind, &mut out);
        divider_css(t, &mut out);
    }
    let palettes = super::surfaces::palettes(t, accent);
    super::areas::css(&t.skin, &palettes, t.ornaments.framed(), &mut out);
    super::ornaments::css(&t.ornaments, &t.assets, &mut out);
    out.push_str(&extra);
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
        let css = compile(&stored_worm(), "#00f0ff");
        let want = "/* nd world theme, compiler 11 */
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
        let css = compile(&t, "#00f0ff");
        assert!(css.contains("--emblem-w:min(var(--emblem-size),54.667%)"), "82 % divided by the largest layer: {css}");
        assert!(css.contains("--emblem-size:min(360px,31.25vh)"), "{css}");
        let (t, notes) = emblem("above", 120);
        assert_eq!(t.hero.min_height, Some(120), "only a hero around or behind its emblem is raised");
        assert!(notes.is_empty(), "{notes:?}");
        assert!(compile(&t, "#00f0ff").contains(".hero--emblem-above .hero-emblem{margin-top:calc(var(--emblem-w) * 0.46)"), "{}", compile(&t, "#00f0ff"));
        assert!(compile(&emblem("left", 120).0, "#00f0ff").contains("{.hero--emblem-left .hero-emblem{margin-top:calc(var(--emblem-w) * 0.46)"), "a side emblem sits above the title on a phone");
    }

    #[test]
    fn two_animations_move_different_things_and_the_worm_with_two_compiles_to_this_sheet() {
        let v: Value = json!({"hero": {"emblem": {"place": "above", "size": 200, "layers": [
            {"builtin": "thorn_ring", "turn": 30, "animate": [{"name": "rotate", "seconds": 100}, {"name": "breathe", "seconds": 7}]},
            {"builtin": "rune_ring", "delay": 4, "animate": [{"name": "tick", "seconds": 60, "steps": 24, "direction": "reverse"}, {"name": "fade", "from": 0.1, "to": 0.9}]},
            {"builtin": "moon", "scale": 0.2, "x": 40, "animate": [{"name": "orbit", "seconds": 30}, {"name": "sway", "degrees": 12}]},
            {"builtin": "eye", "animate": [{"name": "rotate"}, {"name": "tick"}]}]}}});
        let (t, notes) = parse(v.as_object().unwrap(), Source::File);
        assert!(notes.iter().any(|n| n.path == "hero.emblem.layers[3].animate[1]" && n.text.contains("both move `rotate`")), "{notes:?}");
        assert_eq!(t.hero.emblem.as_ref().unwrap().layers[3].animate.len(), 1);
        let css = compile(&t, "#00f0ff");
        for want in [
            ".hero-emblem-layer--0{--o:1;--s:1;transform:rotate(30deg);animation:nd-th-rotate 100s linear infinite,nd-th-breathe 7s ease-in-out infinite}",
            ".hero-emblem-layer--1{--o:1;--s:1;--fade-from:0.1;--fade-to:0.9;animation:nd-th-rotate 60s steps(24) 4s infinite reverse backwards,nd-th-fade 8s ease-in-out 4s infinite backwards}",
            ".hero-emblem-layer--2{--o:1;--s:0.2;--x:40%;--sway:12deg;animation:nd-th-orbit-2 30s linear infinite,nd-th-sway 10s ease-in-out infinite}",
            "@keyframes nd-th-orbit-2{0%{translate:0% 0%}",
            "50%{translate:-400% 0%}",
        ] {
            assert!(css.contains(want), "{want}\n{css}");
        }
        // an orbit circle of 40 % around the middle: the emblem is narrowed so that it stays inside the hero
        assert_eq!(t.hero.emblem.as_ref().unwrap().max_scale(), 1.0);
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!(again.hero.emblem, t.hero.emblem);
    }

    #[test]
    fn an_offset_layer_reaches_further_and_narrows_the_emblem() {
        let (t, _) = parse(json!({"hero": {"emblem": {"layers": [{"builtin": "star", "scale": 1.0, "x": 30, "y": -50}]}}}).as_object().unwrap(), Source::File);
        assert_eq!(t.hero.emblem.unwrap().max_scale(), 2.0);
        let (t, _) = parse(json!({"hero": {"emblem": {"layers": [{"builtin": "star", "x": 30, "y": 40, "animate": {"name": "orbit"}}]}}}).as_object().unwrap(), Source::File);
        assert_eq!(t.hero.emblem.unwrap().max_scale(), 2.0, "an orbit reaches the circle's radius");
    }

    #[test]
    fn the_hash_changes_with_the_theme_and_not_without() {
        assert_eq!(hash_of("{}", "#fff", true), hash_of("{}", "#fff", true));
        assert_ne!(hash_of("{}", "#fff", true), hash_of("{\"a\":1}", "#fff", true));
        assert_ne!(hash_of("{}", "#fff", true), hash_of("{}", "#000", true));
        assert_ne!(hash_of("{}", "#fff", true), hash_of("{}", "#fff", false), "a player's sheet has its own address");
        assert_eq!(hash_of("x", "", true).len(), 16);
    }

    #[test]
    fn nothing_from_a_file_can_reach_the_sheet_but_typed_values() {
        let css = compile(&stored_worm(), "#00f0ff");
        for bad in ["</style>", "javascript:", "expression", "@import", "\\", "<"] {
            assert!(!css.contains(bad), "{bad}");
        }
        assert!(compile(&Theme::default(), "#00f0ff").lines().count() == 1, "an empty theme compiles to a comment");
    }
}
