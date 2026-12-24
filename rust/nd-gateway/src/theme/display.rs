//! The second screen and printed handouts (TH-23). Only a theme with `surfaces.display` touches them: without it the three pages are what they were.
//!
//! Text on the screen is read from across a room, so it is corrected to 7:1 ([`SCREEN_CONTRAST_MIN`]). Maps and pictures are never covered: the background,
//! emblem and ambience are inside the idle layer only.

use super::background::{self, Background};
use super::compile::{self, THEME_COMPILER_VERSION};
use super::contrast::{self, mix, nearest_passing, on, parse_hex, ratio, to_hex, DARK};
use super::limits::*;
use super::schema::{self, fmt_num, Theme};
use super::surfaces::{self, SurfaceLook};
use serde_json::{json, Map, Value};

/// Contrast of words on the second screen.
pub const SCREEN_CONTRAST_MIN: f64 = 7.0;

pub const SHEETS: [&str; 2] = ["display", "handout"];

fn surface(t: &Theme) -> Option<&SurfaceLook> {
    surfaces::get(&t.surfaces, "display")
}

fn hex(h: &str) -> [u8; 3] {
    parse_hex(h).unwrap_or([0, 0, 0])
}

fn read(fg: [u8; 3], bgs: &[[u8; 3]]) -> [u8; 3] {
    nearest_passing(fg, bgs, SCREEN_CONTRAST_MIN).unwrap_or(fg)
}

struct Colours {
    bg: [u8; 3],
    panel: [u8; 3],
    active: [u8; 3],
    border: [u8; 3],
    text: [u8; 3],
    dim: [u8; 3],
    title: [u8; 3],
    link: [u8; 3],
}

/// The theme's palette (Dark's where it has none), corrected to read from across the room.
fn colours(t: &Theme, accent: &str) -> Colours {
    let mut flat = t.flat.clone();
    contrast::fill_palette(&mut flat);
    let own = |k: &str, d: &str| flat.get(k).and_then(Value::as_str).and_then(parse_hex).unwrap_or_else(|| hex(d));
    let (bg, panel, active) = (own("bg", DARK.bg), own("bg2", DARK.bg2), own("bg3", DARK.bg3));
    let all = [bg, panel, active];
    let accent = parse_hex(accent).unwrap_or([0, 240, 255]);
    let title = t.hero.title.as_ref().and_then(|x| x.colors.first()).and_then(|c| parse_hex(c)).unwrap_or(accent);
    Colours {
        bg,
        panel,
        active,
        border: own("border", DARK.border),
        text: read(own("text", DARK.text), &all),
        dim: read(mix(own("text_dim", DARK.text_dim), own("text", DARK.text), 0.4), &all),
        title: read(title, &all),
        link: read(accent, &all),
    }
}

fn font(t: &Theme, key: &str) -> Option<String> {
    // the parser let through letters, digits, spaces, commas, quotes and hyphens only
    let mut list = t.flat.clone();
    super::fonts::apply(&mut list, &t.to_stored());
    list.get(key).and_then(Value::as_str).map(str::to_string)
}

fn root_vars(c: &Colours, accent: &str) -> String {
    format!(":root{{--text:{};--neon:{};--bg:{}}}\n", to_hex(c.text), parse_hex(accent).map_or_else(|| "#00f0ff".into(), to_hex), to_hex(c.bg))
}

/// The idle screen's background: the display surface's own, else the theme's page or hero.
fn idle_background<'a>(t: &'a Theme, s: &'a SurfaceLook) -> Option<&'a Background> {
    [&s.backgrounds.page, &s.backgrounds.hero, &t.backgrounds.page, &t.backgrounds.hero].into_iter().flatten().find(|b| !b.layers.is_empty())
}

/// The least dimming at which `text` reads at 7:1 over what the layers can show.
fn screen_overlay(b: &Background, t: &Theme, c: &Colours) -> ([u8; 3], f64) {
    let under = background::behind(&b.layers, c.bg, c.text, &t.assets);
    let color = b.overlay.as_ref().and_then(|o| o.color.as_deref()).and_then(parse_hex).filter(|x| ratio(c.title, *x) >= SCREEN_CONTRAST_MIN).unwrap_or(c.bg);
    let needed = (0..=100).map(|s| f64::from(s) / 100.0).find(|s| under.iter().all(|e| ratio(c.title, mix(*e, color, *s)) >= SCREEN_CONTRAST_MIN)).unwrap_or(1.0);
    (color, b.overlay.as_ref().and_then(|o| o.strength).map_or(needed, |w| w.max(needed)))
}

fn ambience<'a>(t: &'a Theme, s: &'a SurfaceLook) -> Option<&'a super::ambience::Ambience> {
    let a = match &s.ambience {
        Some(own) => own.as_ref(),
        None => t.ambience.as_ref(),
    };
    a.filter(|a| a.amount > 0.0 && (!s.motion_off || a.def().still))
}

/// The second screen's sheet.
fn screen_css(t: &Theme, s: &SurfaceLook, accent: &str) -> String {
    let c = colours(t, accent);
    let hx = to_hex;
    let mut out = format!("/* nd world theme, compiler {THEME_COMPILER_VERSION}, second screen */\n");
    out.push_str(&root_vars(&c, accent));
    let body_font = font(t, "font").map(|f| format!(";font-family:{f}")).unwrap_or_default();
    let heading = font(t, "font_heading").or_else(|| font(t, "font_display")).map(|f| format!(";font-family:{f}")).unwrap_or_default();
    let display = font(t, "font_display").or_else(|| font(t, "font_heading")).map(|f| format!(";font-family:{f}")).unwrap_or_default();
    out.push_str(&format!("html,body{{background:{};color:{}{body_font}}}\n", hx(c.bg), hx(c.text)));
    out.push_str(&format!("#card{{background:{};border-color:{}}}\n", hx(c.panel), hx(c.border)));
    out.push_str(&format!("#card .title,h1#title{{color:{}{heading}}}\n", hx(c.title)));
    out.push_str(&format!("#card .body{{color:{}}}\n#card .body a{{color:{}}}\n", hx(c.text), hx(c.link)));
    out.push_str(&format!("#caption{{color:{};background:linear-gradient(transparent,{}f2 45%)}}\n#caption .c{{opacity:1}}\n", hx(c.text), hx(c.bg)));
    out.push_str(&format!("#idle{{color:{}{display}}}\n", hx(c.title)));
    // the turn order
    out.push_str(&format!("#bar{{color:{}}}\n#bar b{{color:{}}}\n", hx(c.dim), hx(c.text)));
    out.push_str(&format!(".row{{background:{};border-color:{}}}\n.row.active{{background:{};border-color:{3};box-shadow:0 0 0 2px {3}}}\n.row.acted{{opacity:.75}}\n", hx(c.panel), hx(c.border), hx(c.active), hx(c.title)));
    out.push_str(&format!(".tag{{background:{};color:{}}}\n.tag.go{{background:{};color:{}}}\n.tag.bad{{background:#a33;color:#fff}}\n", hx(c.active), hx(c.text), hx(c.title), hx(on(c.title))));
    out.push_str(&format!(".bar{{background:{}}}\n.conds,#empty{{color:{}}}\n", hx(c.active), hx(c.dim)));
    // the idle screen
    if let Some(b) = idle_background(t, s) {
        background::layers_css(b, t, ".nd-bg--idle .nd-bg-l", &mut out);
        let (color, strength) = screen_overlay(b, t, &c);
        out.push_str(&format!(".nd-bg--idle .nd-bg-o{{background-color:{};opacity:{}}}\n", hx(color), fmt_num(strength)));
    }
    if let Some(a) = ambience(t, s) {
        super::ambience::css(a, "", &mut out);
    }
    if let Some(e) = t.hero.emblem.as_ref().filter(|_| !s.emblem_off) {
        compile::emblem_css(t, e, None, &mut out);
        // as large as the theme says, within half the screen's height, and nothing of it leaves the screen
        let factor = e.extent_factor();
        let margin = fmt_num((factor - 1.0) / 2.0);
        out.push_str(&format!(
            ".idle-emblem .hero-emblem{{--emblem-w:calc(min({}px,56vh) / {});margin-top:calc(var(--emblem-w) * {margin});margin-bottom:calc(var(--emblem-w) * {margin} + 4vh)}}\n",
            e.size, fmt_num(factor)
        ));
    }
    out
}

/// A handout's sheet: fonts, the frame, the title colour, and a paper texture on screen (in print only when `print_texture` says so).
fn handout_css(t: &Theme, s: &SurfaceLook, accent: &str) -> String {
    let paper = [255, 255, 255];
    let accent = parse_hex(accent).unwrap_or([0, 0, 0]);
    let wanted = t.hero.title.as_ref().and_then(|x| x.colors.first()).and_then(|c| parse_hex(c)).unwrap_or(accent);
    let title = nearest_passing(wanted, &[paper], SCREEN_CONTRAST_MIN).unwrap_or(wanted);
    let mut out = format!("/* nd world theme, compiler {THEME_COMPILER_VERSION}, handout */\n");
    out.push_str(&format!(":root{{--text:#3a2a14;--neon:{}}}\n", to_hex(title)));
    if let Some(f) = font(t, "font") {
        out.push_str(&format!("body{{font-family:{f}}}\n"));
    }
    let heading = font(t, "font_heading").or_else(|| font(t, "font_display")).map(|f| format!(";font-family:{f}")).unwrap_or_default();
    out.push_str(&format!(".ho-name{{color:{0};border-bottom-color:{0}{heading}}}\n.ho-body h2,.ho-body h3{{color:{0}{heading}}}\n", to_hex(title)));
    if let Some(f) = &t.ornaments.frame {
        if let Some(url) = super::ornaments::url(&t.assets, &f.src, "frames") {
            let w = fmt_num(f.width);
            out.push_str(&format!(".handout{{border-style:solid;border-color:transparent;border-width:{w}px;border-image:url('{url}') {}% / {w}px stretch;-webkit-print-color-adjust:exact;print-color-adjust:exact}}\n", fmt_num(f.slice)));
        }
    }
    if let Some(b) = s.paper.as_ref().filter(|b| !b.layers.is_empty()) {
        background::layers_css(b, t, ".nd-bg--paper .nd-bg-l", &mut out);
        // dim the texture until black letters read over it
        let under = background::behind(&b.layers, paper, hex("#3a2a14"), &t.assets);
        let needed = background::lowest_strength(&under, paper, &[hex("#222222"), title]);
        let strength = b.overlay.as_ref().and_then(|o| o.strength).map_or(needed.max(0.35), |w| w.max(needed));
        out.push_str(&format!(".nd-bg--paper .nd-bg-o{{background-color:#ffffff;opacity:{}}}\n", fmt_num(strength)));
        if s.print_texture {
            out.push_str("@media print{.nd-bg--paper{display:block !important}.handout{-webkit-print-color-adjust:exact;print-color-adjust:exact}}\n");
        }
    }
    out
}

/// The sheet `theme.css?surface=<which>` serves; `None` when the theme leaves the second screen and handouts alone.
pub fn css(t: &Theme, accent: &str, which: &str) -> Option<String> {
    let s = surface(t)?;
    let out = if which == "handout" { handout_css(t, s, accent) } else { screen_css(t, s, accent) };
    Some(if out.len() > THEME_CSS_MAX_BYTES { String::new() } else { out })
}

/// What the three templates need, as `screen`; `None` (and so no byte of theirs changes) without `surfaces.display`.
pub fn view(world: &Map<String, Value>) -> Option<Value> {
    let wid = world.get("id")?.as_i64()?;
    let text = world.get("theme_json")?.as_str()?;
    let Value::Object(stored) = serde_json::from_str::<Value>(text).ok()? else { return None };
    if !stored.contains_key("surfaces") {
        return None;
    }
    let (t, _) = schema::parse(&stored, schema::Source::Stored);
    let s = surface(&t)?;
    let accent = world.get("theme_accent").or_else(|| world.get("accent")).and_then(Value::as_str).unwrap_or("");
    let hash = compile::hash_of(&nd_render::py_dumps(&Value::Object(stored.clone())), accent, true);
    let mut fonts = t.flat.clone();
    let font_css = super::fonts::apply(&mut fonts, &stored);
    let mut v = json!({
        "css": format!("/worlds/{wid}/theme.css?surface=display&v={hash}"),
        "handout_css": format!("/worlds/{wid}/theme.css?surface=handout&v={hash}"),
        "font_css": font_css,
        "still": s.motion_off,
        "frame": t.ornaments.frame.is_some(),
    });
    if let Some(b) = idle_background(&t, s) {
        v["layers"] = json!((0..b.layers.len()).collect::<Vec<_>>());
    }
    if let Some(a) = ambience(&t, s) {
        v["ambience"] = json!({"place": a.place, "still": a.def().still});
    }
    if let Some(e) = t.hero.emblem.as_ref().filter(|_| !s.emblem_off) {
        if let Some(emblem) = super::emblem_view(&t, e) {
            v["emblem"] = emblem;
        }
    }
    if let Some(p) = s.paper.as_ref().filter(|b| !b.layers.is_empty()) {
        v["paper"] = json!((0..p.layers.len()).collect::<Vec<_>>());
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::schema::{parse, Source};

    fn read_theme(v: Value) -> Theme {
        parse(v.as_object().unwrap(), Source::Stored).0
    }

    fn worm() -> Value {
        json!({"v": 2, "bg": "#150e07", "text": "#8a7a5a", "text_dim": "#5a4a3a", "hero": {"emblem": {"place": "above", "layers": [{"builtin": "ouroboros"}]}},
            "ambience": "embers", "ornaments": {"frame": {"builtin": "gilded"}}, "surfaces": {"display": {"backgrounds": {"page": "leather"}, "paper": "parchment"}}})
    }

    #[test]
    fn without_the_display_surface_there_is_no_sheet() {
        let mut v = worm();
        v.as_object_mut().unwrap().remove("surfaces");
        assert_eq!(css(&read_theme(v.clone()), "#e8b84a", "display"), None);
        assert_eq!(css(&read_theme(v), "#e8b84a", "handout"), None);
    }

    #[test]
    fn words_on_the_screen_reach_seven_to_one() {
        let t = read_theme(worm());
        let c = colours(&t, "#5a3000");
        for fg in [c.text, c.dim, c.title, c.link] {
            for bg in [c.bg, c.panel, c.active] {
                assert!(ratio(fg, bg) >= SCREEN_CONTRAST_MIN, "{fg:?} on {bg:?}: {}", ratio(fg, bg));
            }
        }
    }

    #[test]
    fn the_screen_has_its_idle_drawings_and_the_handout_its_paper_on_screen_only() {
        let t = read_theme(worm());
        let screen = css(&t, "#e8b84a", "display").unwrap();
        for want in [".nd-bg--idle .nd-bg-l0", ".nd-bg--idle .nd-bg-o", ".hero-emblem-layer--0", ".nd-ambience--hero", ".idle-emblem .hero-emblem"] {
            assert!(screen.contains(want), "{want}\n{screen}");
        }
        let paper = css(&t, "#e8b84a", "handout").unwrap();
        assert!(paper.contains(".nd-bg--paper .nd-bg-l0") && paper.contains("border-image:url('/static/theme/frames/gilded.svg')") && !paper.contains("@media print"), "{paper}");
        let mut v = worm();
        v["surfaces"]["display"]["print_texture"] = json!(true);
        assert!(css(&read_theme(v), "#e8b84a", "handout").unwrap().contains("@media print{.nd-bg--paper"));
        assert!(!screen.contains('<') && !screen.contains('\\'));
    }
}
