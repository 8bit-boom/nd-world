//! Ambience (TH-20): embers, snow, fog and the like, behind the content. Each is two tiles from `static/theme/ambience/` used as masks over the colour and
//! moved by exactly one tile, so the loop has no jump. The motion switches (reduced motion, World effects, High contrast, print) are in static/style.css.

use super::limits::*;
use super::schema::{fmt_num, P};
use serde_json::{json, Map, Value};

pub struct Kind {
    pub name: &'static str,
    /// Which way a tile moves, in tiles.
    pub way: (i32, i32),
    /// Pixels a second at speed 1.
    pub pace: f64,
    pub color: &'static str,
    /// Opacity comes and goes as well.
    pub twinkle: bool,
    /// Shown as a still picture under reduced motion (the others are not shown).
    pub still: bool,
}

const fn kind(name: &'static str, way: (i32, i32), pace: f64, color: &'static str, twinkle: bool, still: bool) -> Kind {
    Kind { name, way, pace, color, twinkle, still }
}

pub const KINDS: [Kind; 12] = [
    kind("embers", (0, -1), 34.0, "#ff8a2a", false, false),
    kind("snow", (0, 1), 40.0, "#ffffff", false, false),
    kind("rain", (0, 1), 640.0, "#9ab4d8", false, false),
    kind("ash", (1, 1), 22.0, "#b8b0a8", false, false),
    kind("fog", (1, 0), 14.0, "#c8d0dc", true, false),
    kind("stars", (1, 0), 3.0, "#ffffff", true, true),
    kind("fireflies", (1, -1), 10.0, "#d8ff70", true, false),
    kind("spores", (-1, -1), 12.0, "#b0e080", false, false),
    kind("petals", (-1, 1), 36.0, "#ffb0c8", false, false),
    kind("dust", (1, 0), 7.0, "#e8d8b0", false, true),
    kind("data", (0, 1), 150.0, "#40ff90", false, false),
    kind("scanlines", (0, 1), 12.0, "var(--text)", false, true),
];
pub const PLACES: [&str; 2] = ["hero", "page"];

#[derive(Clone, Debug, PartialEq)]
pub struct Ambience {
    pub kind: &'static str,
    pub color: Option<String>,
    pub amount: f64,
    pub speed: f64,
    pub place: &'static str,
}

impl Ambience {
    pub fn def(&self) -> &'static Kind {
        KINDS.iter().find(|k| k.name == self.kind).unwrap_or(&KINDS[0])
    }

    /// How strong the tiles are drawn: the amount, under the limit of the place.
    pub fn opacity(&self) -> f64 {
        let cap = if self.place == "page" { AMBIENCE_PAGE_OPACITY } else { AMBIENCE_HERO_OPACITY };
        ((cap * (0.3 + 0.7 * self.amount)) * 100.0).round() / 100.0
    }
}

pub(super) fn parse(p: &mut P, v: &Value) -> Option<Ambience> {
    let names: Vec<&str> = KINDS.iter().map(|k| k.name).collect();
    let empty = Map::new();
    let (o, word) = match v {
        Value::String(s) => (&empty, Some(s.as_str())),
        Value::Object(o) => (o, o.get("kind").and_then(Value::as_str)),
        _ => (&empty, None),
    };
    let Some(def) = word.and_then(|w| KINDS.iter().find(|k| k.name == w.trim())) else {
        p.dropped("ambience", format!("`ambience` needs a `kind`, one of: {}", names.join(", ")));
        return None;
    };
    p.unknown_keys(o, "ambience", &["kind", "color", "amount", "speed", "where"]);
    let color = o.get("color").and_then(|c| p.hex(c, "ambience.color"));
    let amount = o.get("amount").and_then(|n| p.num(n, "ambience.amount", 0.0, 1.0)).unwrap_or(AMBIENCE_AMOUNT_DEFAULT);
    let speed = o.get("speed").and_then(|n| p.num(n, "ambience.speed", AMBIENCE_SPEED_RANGE.0, AMBIENCE_SPEED_RANGE.1)).unwrap_or(1.0);
    let place = o.get("where").and_then(|w| p.word(w, "ambience.where", &PLACES)).and_then(|w| PLACES.iter().copied().find(|x| *x == w)).unwrap_or("hero");
    Some(Ambience { kind: def.name, color, amount, speed, place })
}

pub fn value(a: &Ambience) -> Value {
    let mut v = json!({"kind": a.kind, "amount": a.amount, "speed": a.speed, "where": a.place});
    if let Some(c) = &a.color {
        v["color"] = json!(c);
    }
    v
}

/// `scope`: empty, or `body[...] ` for a surface's own ambience.
pub fn css(a: &Ambience, scope: &str, out: &mut String) {
    if a.amount <= 0.0 {
        return;
    }
    let def = a.def();
    let sel = format!("{scope}.nd-ambience--{}", a.place);
    out.push_str(&format!("{sel}{{--amb-c:{};--amb-a:{}}}\n", a.color.as_deref().unwrap_or(def.color), fmt_num(a.opacity())));
    // the second tile is drawn smaller and slower, which reads as further away
    for (i, (tile, pace, offset)) in [(AMBIENCE_TILES.0, 1.0, "0 0"), (AMBIENCE_TILES.1, 0.7, "137px 211px")].into_iter().enumerate() {
        let n = i + 1;
        let secs = f64::from(tile) / (def.pace * pace * a.speed);
        let (dx, dy) = (def.way.0 * tile as i32, def.way.1 * tile as i32);
        let mut anim = format!("nd-amb-move {}s linear infinite", fmt_num((secs * 100.0).round() / 100.0));
        if def.twinkle {
            anim.push_str(&format!(",nd-amb-twinkle {}s ease-in-out infinite", 5 + 2 * i));
        }
        let url = format!("url('/static/theme/ambience/{}.svg')", def.name);
        // the layer reaches one tile further only on the side it moves in from
        let out_by = |needed: bool| if needed { format!("-{tile}px") } else { "0".to_string() };
        let inset = [out_by(dy > 0), out_by(dx < 0), out_by(dy < 0), out_by(dx > 0)].join(" ");
        out.push_str(&format!(
            "{sel} .nd-amb-{n}{{inset:{inset};--dx:{dx}px;--dy:{dy}px;-webkit-mask-image:{url};mask-image:{url};-webkit-mask-size:{tile}px {tile}px;mask-size:{tile}px {tile}px;-webkit-mask-position:{offset};mask-position:{offset};animation:{anim}}}\n"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::compile::compile;
    use crate::theme::schema::{parse, Note, Source, Theme};

    fn read(v: Value) -> (Theme, Vec<Note>) {
        parse(v.as_object().unwrap(), Source::File)
    }

    #[test]
    fn a_word_is_a_kind_and_the_keys_are_clamped_and_round_trip() {
        let (t, notes) = read(json!({"ambience": "embers"}));
        assert!(notes.is_empty() && t.has_v2() && !t.has_nothing(false), "{notes:?}");
        assert_eq!(t.to_stored()["ambience"], json!({"kind": "embers", "amount": 0.4, "speed": 1.0, "where": "hero"}));
        let (t, notes) = read(json!({"ambience": {"kind": "snow", "color": "gold", "amount": 7, "speed": 0, "where": "page", "wind": 1}}));
        let a = t.ambience.as_ref().unwrap();
        assert_eq!((a.amount, a.speed, a.place), (1.0, 0.5, "page"));
        assert_eq!(notes.len(), 4, "{notes:?}");
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty() && again.ambience == t.ambience, "{more:?}");
    }

    #[test]
    fn every_kind_loops_by_one_tile_and_stays_under_the_limits() {
        for k in &KINDS {
            for place in PLACES {
                let (t, _) = read(json!({"ambience": {"kind": k.name, "amount": 1, "speed": 2, "where": place}}));
                let css = compile(&t, "#00f0ff");
                for tile in [AMBIENCE_TILES.0 as i32, AMBIENCE_TILES.1 as i32] {
                    assert!(css.contains(&format!("--dx:{}px;--dy:{}px", k.way.0 * tile, k.way.1 * tile)), "{css}");
                }
                assert!(t.ambience.unwrap().opacity() <= if place == "page" { 0.35 } else { 0.7 });
                // nothing comes and goes faster than twice a second
                assert!(!k.twinkle || css.contains("nd-amb-twinkle 5s"));
            }
        }
        assert!(!compile(&read(json!({"ambience": {"kind": "fog", "amount": 0}})).0, "#fff").contains(".nd-amb"));
    }

    #[test]
    fn odd_values_never_reach_the_sheet() {
        for odd in ["</style>", "}", "javascript:alert(1)", "url(http://x)", "\u{0}", &"x".repeat(1_000_000)] {
            for v in [json!({"ambience": odd}), json!({"ambience": {"kind": "snow", "color": odd, "amount": odd, "speed": odd, "where": odd}})] {
                let (t, notes) = read(v);
                assert!(!notes.is_empty());
                let css = compile(&t, "#00f0ff");
                for bad in ["</style>", "javascript:", "http://", "\u{0}", "xxxx"] {
                    assert!(!css.contains(bad), "{bad}: {css}");
                }
            }
        }
    }
}
