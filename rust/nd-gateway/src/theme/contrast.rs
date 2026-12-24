//! WCAG 2 contrast arithmetic, and what TH-11 does with it: a theme's own colours stay as they are in the file and the row, and the page gets corrected
//! *text* colours beside them (`--neon-ink`, `--on-neon`, `--text` ...) for each of the person's looks, plus a short report for the GM.

use serde_json::{Map, Value};

/// Contrast needed for normal-size text (WCAG AA).
pub const CONTRAST_TEXT_MIN: f64 = 4.5;
/// Contrast needed for large text and UI shapes.
pub const CONTRAST_LARGE_MIN: f64 = 3.0;

/// `#rgb` / `#rrggbb` to 0..255 channels.
pub fn parse_hex(h: &str) -> Option<[u8; 3]> {
    let h = h.strip_prefix('#')?;
    let one = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        3 => {
            let c: Vec<u8> = h.chars().map(|c| one(&format!("{c}{c}"))).collect::<Option<_>>()?;
            Some([c[0], c[1], c[2]])
        }
        6 => Some([one(&h[0..2])?, one(&h[2..4])?, one(&h[4..6])?]),
        _ => None,
    }
}

pub fn to_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn lin(v: u8) -> f64 {
    let s = f64::from(v) / 255.0;
    if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

pub fn luminance(c: [u8; 3]) -> f64 {
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG 2 contrast ratio, 1.0 ..= 21.0.
pub fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// The least change of `fg` (towards white, or towards black when that is nearer to passing) that reaches `min` on every background.
/// `None` when `fg` already passes everywhere.
pub fn nearest_passing(fg: [u8; 3], backgrounds: &[[u8; 3]], min: f64) -> Option<[u8; 3]> {
    let passes = |c: [u8; 3]| backgrounds.iter().all(|b| ratio(c, *b) >= min);
    if passes(fg) {
        return None;
    }
    let mix = |target: u8, t: f64| -> [u8; 3] { [0, 1, 2].map(|i| (f64::from(fg[i]) + (f64::from(target) - f64::from(fg[i])) * t).round().clamp(0.0, 255.0) as u8) };
    // lighter when the backgrounds are dark, darker when they are light
    let avg = backgrounds.iter().map(|b| luminance(*b)).sum::<f64>() / backgrounds.len().max(1) as f64;
    let target = if avg < 0.4 { 255 } else { 0 };
    for step in 1..=100 {
        let c = mix(target, f64::from(step) / 100.0);
        if passes(c) {
            return Some(c);
        }
    }
    Some([target; 3])
}

/// `a` with `t` (0..1) of `b` in it.
pub fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> [u8; 3] {
    [0, 1, 2].map(|i| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t).round().clamp(0.0, 255.0) as u8)
}

/// A background above this luminance is a light one: the theme's missing colours then come from the app's Light palette.
pub const LIGHT_BG_LUMINANCE: f64 = 0.4;

/// One of the person's looks, as `static/style.css` defines it. High contrast is not here: no theme reaches it.
pub struct Look {
    pub selector: &'static str,
    pub bg: &'static str,
    pub bg2: &'static str,
    pub bg3: &'static str,
    pub border: &'static str,
    pub text: &'static str,
    pub text_dim: &'static str,
    pub neon2: &'static str,
    pub neon3: &'static str,
    pub yellow: &'static str,
}

pub const DARK: Look = Look {
    selector: ":root:not([data-theme=\"contrast\"]):not([data-theme=\"light\"]):not([data-theme=\"dim\"])",
    bg: "#0a0a0f", bg2: "#0f0f1a", bg3: "#14141f", border: "#1e1e3a", text: "#c8d0e0", text_dim: "#7c849d", neon2: "#ff2d78", neon3: "#b44fff", yellow: "#ffe600",
};
pub const DIM: Look = Look {
    selector: ":root[data-theme=\"dim\"]",
    bg: "#1a1a24", bg2: "#22222e", bg3: "#2a2a38", border: "#3a3a4d", text: "#d8dce6", text_dim: "#8a8fa3", neon2: "#ff5c95", neon3: "#c07dff", yellow: "#ffe14d",
};
pub const LIGHT: Look = Look {
    selector: ":root[data-theme=\"light\"]",
    bg: "#f4f5fa", bg2: "#ffffff", bg3: "#eceef5", border: "#d6d9e6", text: "#1c1e29", text_dim: "#5a5f72", neon2: "#d81b60", neon3: "#7c3aed", yellow: "#b8860b",
};

/// The lightest of the dark cards with a fixed colour (`var(--panel, #161616)`, `#1a1a1a`) that accent text is written on. A dark look does not override them, so
/// accent-coloured text must read on them too; a light look replaces `--panel` with its own `bg2`.
const FIXED_PANEL: [u8; 3] = [26, 26, 26];

/// What accent-coloured text is read on: the three backgrounds, and on a dark page the fixed card too.
fn accent_backgrounds(backgrounds: &[[u8; 3]; 3]) -> Vec<[u8; 3]> {
    let mut all = backgrounds.to_vec();
    if luminance(backgrounds[0]) <= LIGHT_BG_LUMINANCE {
        all.push(FIXED_PANEL);
    }
    all
}

const PALETTE_KEYS: [&str; 6] = ["bg", "bg2", "bg3", "border", "text", "text_dim"];
/// Colours of the app that mean something (errors, success ...), as text. Today's value is the fallback in the style sheets; the page overrides one only
/// where it does not read on the theme's backgrounds.
pub(super) const SEMANTIC: [(&str, &str); 4] = [("danger", "#c44444"), ("ok", "#44ff44"), ("warn", "#ffaa00"), ("info", "#44aaff")];
pub(super) const KINDS: [(&str, &str); 8] = [("character", "#00f0ff"), ("location", "#00ff99"), ("organization", "#ff2d78"), ("creature", "#ff6b00"), ("event", "#ffe600"), ("item", "#ff9f1c"), ("feat", "#39ff14"), ("note", "#b44fff")];

fn colour(theme: &Map<String, Value>, key: &str) -> Option<[u8; 3]> {
    theme.get(key).and_then(Value::as_str).and_then(parse_hex)
}

/// Fills the palette keys a theme left out, when it sets any: `bg2`, `bg3` and `border` are mixed from the theme's own `bg` and `text`, and `bg`, `text` and
/// `text_dim` come from the app's Light palette for a light theme and from Dark otherwise (B4: a light theme used to get Dark's light text).
pub fn fill_palette(theme: &mut Map<String, Value>) {
    if !PALETTE_KEYS.iter().any(|k| colour(theme, k).is_some()) {
        return;
    }
    let light = match (colour(theme, "bg"), colour(theme, "text")) {
        (Some(bg), _) => luminance(bg) > LIGHT_BG_LUMINANCE,
        // no background of its own: dark letters mean a light page
        (None, Some(text)) => luminance(text) < 0.2,
        _ => false,
    };
    let base = if light { &LIGHT } else { &DARK };
    let hex = |h: &str| parse_hex(h).unwrap_or([0, 0, 0]);
    let bg = colour(theme, "bg").unwrap_or_else(|| hex(base.bg));
    let text = colour(theme, "text").unwrap_or_else(|| hex(base.text));
    for (key, value) in [("bg", bg), ("bg2", mix(bg, text, 0.04)), ("bg3", mix(bg, text, 0.08)), ("border", mix(bg, text, 0.18)), ("text", text), ("text_dim", hex(base.text_dim))] {
        if colour(theme, key).is_none() {
            theme.insert(key.into(), Value::String(to_hex(value)));
        }
    }
}

/// The colour that reads on every background: the colour itself when it does.
fn ink(fg: [u8; 3], backgrounds: &[[u8; 3]]) -> [u8; 3] {
    nearest_passing(fg, backgrounds, CONTRAST_TEXT_MIN).unwrap_or(fg)
}

/// Black or white, whichever reads better on a button of this colour.
pub fn on(fill: [u8; 3]) -> [u8; 3] {
    if ratio([0, 0, 0], fill) >= ratio([255, 255, 255], fill) { [0, 0, 0] } else { [255, 255, 255] }
}

/// What the page shows as text in one look: (background, body text, dim text, link, second accent), corrected the way [`page_css`] corrects them.
pub fn inks(theme: &Map<String, Value>, accent: [u8; 3], look: &Look) -> ([u8; 3], [u8; 3], [u8; 3], [u8; 3], [u8; 3]) {
    let e = effective(theme, accent, look);
    let b = &e.backgrounds;
    (b[0], ink(e.text, b), ink(e.text_dim, b), ink(e.neon, b), ink(e.neon2, b))
}

/// The colours of one look once the theme is over it.
pub(super) struct Effective {
    pub backgrounds: [[u8; 3]; 3],
    pub text: [u8; 3],
    pub text_dim: [u8; 3],
    pub neon: [u8; 3],
    pub neon2: [u8; 3],
    pub neon3: [u8; 3],
    pub yellow: [u8; 3],
    pub border: [u8; 3],
    /// The entity-kind colours, the theme's own (`kinds`) where it has one, and whether it does (TH-07).
    pub kinds: [([u8; 3], bool); 8],
}

pub(super) fn effective(theme: &Map<String, Value>, accent: [u8; 3], look: &Look) -> Effective {
    let get = |k: &str, d: &str| colour(theme, k).or_else(|| parse_hex(d)).unwrap_or([0, 0, 0]);
    Effective {
        backgrounds: [get("bg", look.bg), get("bg2", look.bg2), get("bg3", look.bg3)],
        text: get("text", look.text),
        text_dim: get("text_dim", look.text_dim),
        neon: accent,
        neon2: get("neon2", look.neon2),
        neon3: get("neon3", look.neon3),
        yellow: get("yellow", look.yellow),
        border: get("border", look.border),
        kinds: std::array::from_fn(|i| {
            let (name, default) = KINDS[i];
            let own = theme.get("kinds").and_then(|k| k.get(name)).and_then(Value::as_str).and_then(parse_hex);
            (own.or_else(|| parse_hex(default)).unwrap_or([0, 0, 0]), own.is_some())
        }),
    }
}

/// The declarations of one look of a themed world (`palette`: the theme has colours of its own for the page).
fn declarations(e: &Effective, palette: bool) -> Vec<(String, [u8; 3])> {
    let bgs = &e.backgrounds;
    let neon = ink(e.neon, &accent_backgrounds(bgs));
    let mut out: Vec<(String, [u8; 3])> = vec![
        ("neon-text".into(), neon),
        ("neon-ink".into(), neon),
        ("neon2-ink".into(), ink(e.neon2, bgs)),
        ("neon3-ink".into(), ink(e.neon3, bgs)),
        ("yellow-ink".into(), ink(e.yellow, bgs)),
        ("on-neon".into(), on(e.neon)),
        ("on-neon2".into(), on(e.neon2)),
    ];
    if palette {
        for (name, fg) in [("text", e.text), ("text-dim", e.text_dim)] {
            if let Some(fixed) = nearest_passing(fg, bgs, CONTRAST_TEXT_MIN) {
                out.push((name.into(), fixed));
            }
        }
    }
    for (name, value) in SEMANTIC {
        if let Some(fixed) = parse_hex(value).and_then(|v| nearest_passing(v, bgs, CONTRAST_TEXT_MIN)) {
            out.push((name.into(), fixed));
        }
    }
    for (i, (name, _)) in KINDS.iter().enumerate() {
        let (value, own) = e.kinds[i];
        match nearest_passing(value, bgs, CONTRAST_TEXT_MIN) {
            Some(fixed) => out.push((format!("kind-{name}"), fixed)),
            None if own => out.push((format!("kind-{name}"), value)),
            None => {}
        }
    }
    // the app's fixed greys and dark panels: the darkest greys read nowhere and follow the theme's dim letters; on a light page the light greys and the dark
    // panels would be unreadable too, so they follow the theme as well
    let dim = ink(e.text_dim, bgs);
    out.push(("ink-faint".into(), dim));
    if luminance(bgs[0]) > LIGHT_BG_LUMINANCE {
        out.extend([("ink-text".into(), ink(e.text, bgs)), ("ink-soft".into(), dim), ("panel".into(), bgs[1]), ("panel-line".into(), e.border)]);
    }
    out
}

fn block(selector: &str, declarations: &[(String, [u8; 3])]) -> String {
    let body: String = declarations.iter().map(|(n, c)| format!("--{n}:{} !important;", to_hex(*c))).collect();
    format!("{selector}{{{body}}}\n")
}

/// A themed world's look: the variables, then what a variable cannot say: faded headings are shown in full (`--faded`) and the browser's own grey of an empty
/// field is replaced by the theme's dim letters.
fn themed_block(selector: &str, declarations: &[(String, [u8; 3])]) -> String {
    let body = block(selector, declarations).replace("}\n", "--faded:1;}\n");
    format!("{body}{selector} ::placeholder{{color:var(--ink-faint);opacity:1}}\n")
}

/// The text colours the page adds in its `<style>`, after the theme's own variables. `theme` is the stored theme with its palette filled; `themed` says
/// that the world has one. A world without a theme keeps the app's colours, and only gets a readable link colour when its accent is too weak for Dark or Dim.
pub fn page_css(theme: &Map<String, Value>, accent: &str, themed: bool) -> String {
    let Some(accent) = parse_hex(accent) else { return String::new() };
    let palette = PALETTE_KEYS.iter().any(|k| colour(theme, k).is_some());
    if !themed {
        let mut out = String::new();
        for look in [&DARK, &DIM] {
            let e = effective(&Map::new(), accent, look);
            if let Some(fixed) = nearest_passing(accent, &accent_backgrounds(&e.backgrounds), CONTRAST_TEXT_MIN) {
                out.push_str(&block(look.selector, &[("neon-text".into(), fixed), ("neon-ink".into(), fixed)]));
            }
        }
        return out;
    }
    [&DARK, &DIM, &LIGHT].iter().map(|look| themed_block(look.selector, &declarations(&effective(theme, accent, look), palette))).collect()
}

/// [`page_css`] for a theme with a light/dark pair: each look is corrected against its own colours.
pub fn page_css_looks(palettes: &[super::surfaces::Palette]) -> String {
    palettes
        .iter()
        .filter_map(|p| {
            let accent = parse_hex(&p.accent)?;
            let own = PALETTE_KEYS.iter().any(|k| colour(&p.flat, k).is_some());
            Some(themed_block(p.prefix, &declarations(&effective(&p.flat, accent, p.look), own)))
        })
        .collect()
}

/// What the settings page tells the GM about the live theme: every colour of theirs that does not read, its ratio, and what the page shows instead. A theme
/// without a palette is measured against Dark.
pub fn report(theme: &Map<String, Value>, accent: &str) -> Vec<String> {
    let Some(accent) = parse_hex(accent) else { return vec![] };
    let e = effective(theme, accent, &DARK);
    let worst = |c: [u8; 3]| e.backgrounds.iter().map(|b| ratio(c, *b)).fold(f64::INFINITY, f64::min);
    let mut out = vec![];
    let checks = [
        ("Links (the accent) on the background", e.neon, "them", true),
        ("The second accent on the background", e.neon2, "it", colour(theme, "neon2").is_some()),
        ("The third accent on the background", e.neon3, "it", colour(theme, "neon3").is_some()),
        ("Yellow text on the background", e.yellow, "it", colour(theme, "yellow").is_some()),
        ("Body text on the background", e.text, "it", colour(theme, "text").is_some()),
        ("Dim text on the background", e.text_dim, "it", colour(theme, "text_dim").is_some()),
    ];
    for (what, fg, them, set) in checks {
        if !set {
            continue;
        }
        if let Some(fixed) = nearest_passing(fg, &e.backgrounds, CONTRAST_TEXT_MIN) {
            out.push(format!("{what}: {:.1}:1, needs {CONTRAST_TEXT_MIN}:1. The page shows {them} in `{}`.", worst(fg), to_hex(fixed)));
        }
    }
    for (what, fill) in [("accent", e.neon), ("second accent", e.neon2)] {
        if on(fill) == [255, 255, 255] {
            out.push(format!("Black text on {what} buttons: {:.1}:1, needs {CONTRAST_TEXT_MIN}:1. The page writes on them in white.", ratio([0, 0, 0], fill)));
        }
    }
    for (i, (name, _)) in KINDS.iter().enumerate() {
        let (value, own) = e.kinds[i];
        if let Some(fixed) = own.then(|| nearest_passing(value, &e.backgrounds, CONTRAST_TEXT_MIN)).flatten() {
            out.push(format!("The `{name}` colour on the background: {:.1}:1, needs {CONTRAST_TEXT_MIN}:1. The page shows it in `{}`.", worst(value), to_hex(fixed)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn black_on_white_is_21() {
        assert!((ratio([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 1e-9);
        assert_eq!(parse_hex("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_hex("#0a0a0f"), Some([10, 10, 15]));
        assert_eq!(parse_hex("red"), None);
    }

    #[test]
    fn a_weak_accent_gets_a_passing_shade_and_a_strong_one_none() {
        let bg = [parse_hex("#0a0a0f").unwrap(), parse_hex("#0f0f1a").unwrap(), parse_hex("#14141f").unwrap()];
        let weak = parse_hex("#4a2060").unwrap();
        let fixed = nearest_passing(weak, &bg, CONTRAST_TEXT_MIN).expect("weak");
        assert!(bg.iter().all(|b| ratio(fixed, *b) >= CONTRAST_TEXT_MIN));
        assert!(nearest_passing(parse_hex("#00f0ff").unwrap(), &bg, CONTRAST_TEXT_MIN).is_none());
    }

    /// The home page paints some cards in a fixed dark grey: the accent used as text has to read on it too.
    #[test]
    fn a_red_accent_reads_on_the_fixed_grey_card_with_and_without_a_theme() {
        let ink = |css: &str| css.split("--neon-ink:").nth(1).and_then(|r| r.split([';', '}', '!']).next()).map(|c| c.trim().to_string()).expect("an ink");
        for (theme, themed) in [(obj(json!({})), false), (obj(json!({"bg": "#0a0a0f"})), true)] {
            let css = page_css(&theme, "#d03030", themed);
            let c = ink(&css);
            assert!(passes(&c, "#1a1a1a") && passes(&c, "#161616"), "{themed}: {c} in {css}");
        }
    }

    fn obj(v: serde_json::Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn passes(a: &str, b: &str) -> bool {
        ratio(parse_hex(a).unwrap(), parse_hex(b).unwrap()) >= CONTRAST_TEXT_MIN
    }

    #[test]
    fn a_light_one_key_theme_is_filled_from_light_and_mixed_from_its_own_colours() {
        let mut t = obj(serde_json::json!({"bg": "#f4e9d0"}));
        fill_palette(&mut t);
        assert_eq!(t["text"], "#1c1e29");
        assert_eq!(t["text_dim"], "#5a5f72");
        assert_eq!(t["bg2"], to_hex(mix([0xf4, 0xe9, 0xd0], [0x1c, 0x1e, 0x29], 0.04)));
        for k in ["bg", "bg2", "bg3"] {
            assert!(passes("#1c1e29", t[k].as_str().unwrap()), "{k}");
        }
        let mut dark = obj(serde_json::json!({"bg": "#102030", "text": "#ffffff"}));
        fill_palette(&mut dark);
        assert_eq!(dark["text_dim"], "#7c849d");
        assert_ne!(dark["bg2"], "#0f0f1a", "mixed from the theme's own background, not copied");
        let mut none = obj(serde_json::json!({"neon2": "#ff0000"}));
        fill_palette(&mut none);
        assert_eq!(none.len(), 1);
    }

    #[test]
    fn every_computed_pair_passes_for_every_shipped_preset() {
        let presets = nd_render::app::data().get("theme_presets_clean").unwrap().as_array().unwrap().clone();
        assert_eq!(presets.len(), 16);
        for pair in presets {
            let (name, items) = (pair[0].as_str().unwrap().to_string(), pair[1].as_array().unwrap().clone());
            let mut theme: Map<String, Value> = items.iter().map(|kv| (kv[0].as_str().unwrap().to_string(), kv[1].clone())).collect();
            let accent = parse_hex(theme["accent"].as_str().unwrap()).unwrap();
            fill_palette(&mut theme);
            for look in [&DARK, &DIM, &LIGHT] {
                let e = effective(&theme, accent, look);
                let d = declarations(&e, true);
                let value = |n: &str| d.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
                let text = value("text").unwrap_or(e.text);
                let dim = value("text-dim").unwrap_or(e.text_dim);
                for bg in e.backgrounds {
                    for (what, fg) in [("text", text), ("dim", dim), ("neon", value("neon-ink").unwrap()), ("neon2", value("neon2-ink").unwrap()), ("neon3", value("neon3-ink").unwrap()), ("yellow", value("yellow-ink").unwrap())] {
                        assert!(ratio(fg, bg) >= CONTRAST_TEXT_MIN, "{name} {} {what}", look.selector);
                    }
                }
                assert!(ratio(value("on-neon").unwrap(), e.neon) >= CONTRAST_TEXT_MIN, "{name}");
                assert!(ratio(value("on-neon2").unwrap(), e.neon2) >= CONTRAST_TEXT_MIN, "{name}");
            }
        }
    }

    #[test]
    fn an_unthemed_world_gets_nothing_unless_its_accent_is_weak() {
        assert_eq!(page_css(&Map::new(), "#00f0ff", false), "");
        let css = page_css(&Map::new(), "#3a1a50", false);
        assert!(css.contains("--neon-ink:#") && !css.contains("data-theme=\"light\"]{") && !css.contains("--on-neon"), "{css}");
    }

    #[test]
    fn a_theme_that_does_not_read_is_reported_with_the_colour_shown_instead() {
        let t = obj(serde_json::json!({"bg": "#100510", "neon2": "#300030"}));
        let notes = report(&t, "#4a2060");
        assert!(notes[0].starts_with("Links (the accent) on the background: ") && notes[0].contains("needs 4.5:1. The page shows them in `#"), "{notes:?}");
        assert!(notes.iter().any(|n| n.starts_with("The second accent")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("The page writes on them in white")), "{notes:?}");
        assert!(report(&Map::new(), "#00f0ff").is_empty());
    }
}
