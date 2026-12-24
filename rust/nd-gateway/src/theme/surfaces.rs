//! Per-page looks (`surfaces`), the light/dark pair (`modes`) and the second screen (`surfaces.display`), TH-10 and TH-23.
//!
//! Every selector here comes from fixed lists (the surface names, the route table, the two modes) or from a kind name that matched [`kind_ok`];
//! every value from the parsers of the theme's other parts.

use super::ambience::{self, Ambience};
use super::areas::{self, Area, Skin};
use super::background::{self, Background, Backgrounds};
use super::contrast::{self, mix, nearest_passing, parse_hex, to_hex, Look, CONTRAST_TEXT_MIN, DARK, DIM, LIGHT};
use super::ornaments::{self, Brand, Frame, Ornaments};
use super::schema::{Level, LayerSrc, Theme, P};
use serde_json::{json, Map, Value};

/// The surfaces a theme may style. `display` is the second screen and the handouts (TH-23).
pub const NAMES: [&str; 7] = ["home", "player_home", "entity", "room", "gm", "player", "display"];
pub const MODE_NAMES: [&str; 2] = ["light", "dark"];
const COLOUR_KEYS: [&str; 11] = ["accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color"];
const KINDS_MAX: usize = 16;

/// The one route table: which surface a page is. Pages that must stay calm (maps, cockpit, combat, boards, dice, the editors) are not in it.
/// `Staff` pages are `gm` for the GM and the assistants and `player` for everyone else.
enum Route {
    Home,
    Only(&'static str),
    Staff,
}

const ROUTES: [(&str, Route); 29] = [
    ("/", Route::Home),
    ("/entity/{n}", Route::Only("entity")),
    ("/campaign", Route::Only("room")),
    ("/search", Route::Staff),
    ("/kind/{k}", Route::Staff),
    ("/quests", Route::Staff),
    ("/quests/{n}", Route::Staff),
    ("/parties", Route::Staff),
    ("/parties/{n}", Route::Staff),
    ("/calendar", Route::Staff),
    ("/calendar/agenda", Route::Staff),
    ("/calendar/year", Route::Staff),
    ("/sessions", Route::Staff),
    ("/sessions/{n}", Route::Staff),
    ("/handouts", Route::Staff),
    ("/rules", Route::Staff),
    ("/account", Route::Staff),
    ("/characters", Route::Staff),
    ("/tables", Route::Staff),
    ("/races", Route::Staff),
    ("/professions", Route::Staff),
    ("/session-log", Route::Staff),
    ("/pages", Route::Staff),
    ("/audio", Route::Staff),
    ("/video", Route::Staff),
    ("/facts", Route::Staff),
    ("/settings", Route::Staff),
    ("/schedule", Route::Staff),
    ("/direct-interactions", Route::Staff),
];

fn matches(pattern: &str, path: &str) -> bool {
    if let Some(head) = pattern.strip_suffix("{n}") {
        return path.strip_prefix(head).is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    }
    if let Some(head) = pattern.strip_suffix("{k}") {
        return path.strip_prefix(head).is_some_and(|s| !s.is_empty() && !s.contains('/'));
    }
    pattern == path
}

/// The surface of a page, or `None`. `staff`: the GM or an assistant; `as_player`: they are looking at the players' start page.
pub fn surface_of(path: &str, staff: bool, as_player: bool) -> Option<&'static str> {
    let (_, route) = ROUTES.iter().find(|(p, _)| matches(p, path))?;
    Some(match route {
        Route::Home if staff && !as_player => "home",
        Route::Home => "player_home",
        Route::Only(n) => n,
        Route::Staff if staff => "gm",
        Route::Staff => "player",
    })
}

/// An entity kind as it may appear in a selector.
pub fn kind_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 32 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KindLook {
    pub background: Option<Background>,
    pub frame: Option<Frame>,
    pub emblem: Option<LayerSrc>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceLook {
    pub backgrounds: Backgrounds,
    /// `Some(None)`: no ambience here. `None`: the theme's own.
    pub ambience: Option<Option<Ambience>>,
    pub areas: Vec<(&'static str, Area)>,
    pub emblem_off: bool,
    pub motion_off: bool,
    pub kinds: Vec<(String, KindLook)>,
    /// `display` only: a texture behind handouts, and whether it is printed.
    pub paper: Option<Background>,
    pub print_texture: bool,
}

impl SurfaceLook {
    pub fn kind(&self, k: &str) -> Option<&KindLook> {
        self.kinds.iter().find(|(n, _)| n == k).map(|(_, l)| l)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mode {
    pub colours: Map<String, Value>,
    pub backgrounds: Backgrounds,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Modes {
    /// `"modes": "auto"`: the other side is derived from the theme's own colours.
    pub auto: bool,
    pub light: Option<Mode>,
    pub dark: Option<Mode>,
}

impl Modes {
    pub fn is_empty(&self) -> bool {
        !self.auto && self.light.is_none() && self.dark.is_none()
    }
}

pub type Surfaces = Vec<(&'static str, SurfaceLook)>;

pub fn get<'a>(s: &'a Surfaces, name: &str) -> Option<&'a SurfaceLook> {
    s.iter().find(|(n, _)| *n == name).map(|(_, l)| l)
}

// ---- reading ----

/// Runs a parser and puts `prefix.` in front of the paths of what it says.
fn under<T>(p: &mut P, prefix: &str, f: impl FnOnce(&mut P) -> T) -> T {
    let mut q = P::new();
    let out = f(&mut q);
    for mut n in q.into_notes() {
        n.path = format!("{prefix}.{}", n.path);
        p.push(n);
    }
    out
}

fn shown(name: &str) -> String {
    name.chars().take(40).map(|c| if c.is_control() || matches!(c, '<' | '>' | '{' | '}' | '\\') { '?' } else { c }).collect()
}

fn one_background(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Option<Background> {
    background::parse(p, &json!({ "page": v }), asset_ok).page
}

pub(super) fn parse_surfaces(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Surfaces {
    let mut out = Surfaces::new();
    let Some(o) = v.as_object() else {
        p.dropped("surfaces", format!("`surfaces` must be an object with any of: {}", NAMES.join(", ")));
        return out;
    };
    for (key, v) in o {
        let Some(name) = NAMES.iter().copied().find(|n| *n == key.as_str()) else {
            p.dropped(&format!("surfaces.{}", shown(key)), format!("`surfaces` knows: {}; \"{}\" was not used", NAMES.join(", "), shown(key)));
            continue;
        };
        let path = format!("surfaces.{name}");
        let Some(o) = v.as_object() else {
            p.dropped(&path, format!("`{path}` must be an object"));
            continue;
        };
        let mut known = vec!["backgrounds", "ambience", "areas", "emblem", "motion"];
        if name == "entity" {
            known.push("kinds");
        }
        if name == "display" {
            known = vec!["backgrounds", "ambience", "emblem", "motion", "paper", "print_texture"];
        }
        p.unknown_keys(o, &path, &known);
        let present = |k: &str| o.get(k).filter(|v| !v.is_null() && known.contains(&k));
        let mut look = SurfaceLook::default();
        if let Some(v) = present("backgrounds") {
            look.backgrounds = under(p, &path, |p| background::parse(p, v, asset_ok));
        }
        match present("ambience") {
            None => {}
            Some(Value::Bool(false)) => look.ambience = Some(None),
            Some(v) => look.ambience = under(p, &path, |p| ambience::parse(p, v)).map(Some),
        }
        if let Some(v) = present("areas") {
            look.areas = under(p, &path, |p| areas::parse_areas(p, v));
            if look.areas.iter().any(|(n, _)| *n == "scrollbar") {
                p.note(&format!("{path}.areas.scrollbar"), Level::Dropped, "the scrollbar is the window's, not a page's; set it under `areas`");
                look.areas.retain(|(n, _)| *n != "scrollbar");
            }
        }
        for (key, off) in [("emblem", &mut look.emblem_off), ("motion", &mut look.motion_off)] {
            match present(key) {
                None | Some(Value::Bool(true)) => {}
                Some(Value::Bool(false)) => *off = true,
                Some(_) => p.dropped(&format!("{path}.{key}"), format!("`{path}.{key}` must be true or false")),
            }
        }
        if let Some(v) = present("kinds") {
            look.kinds = parse_kind_looks(p, v, asset_ok);
        }
        if let Some(v) = present("paper") {
            look.paper = under(p, &path, |p| one_background(p, v, asset_ok));
        }
        match present("print_texture") {
            None => {}
            Some(Value::Bool(b)) => look.print_texture = *b,
            Some(_) => p.dropped(&format!("{path}.print_texture"), "`print_texture` must be true or false"),
        }
        // `display` with nothing in it still says "the second screen follows the theme"
        if name == "display" || look != SurfaceLook::default() {
            out.push((name, look));
        }
    }
    out.sort_by_key(|(n, _)| NAMES.iter().position(|x| x == n));
    out
}

fn parse_kind_looks(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Vec<(String, KindLook)> {
    let mut out: Vec<(String, KindLook)> = vec![];
    let Some(o) = v.as_object() else {
        p.dropped("surfaces.entity.kinds", "`surfaces.entity.kinds` must be an object from an entry's kind to its look");
        return out;
    };
    for (kind, v) in o {
        let path = format!("surfaces.entity.kinds.{}", shown(kind));
        if !kind_ok(kind) {
            p.dropped(&path, "a kind is 1-32 characters of a-z, 0-9, _ and -; it was not used");
            continue;
        }
        if out.len() >= KINDS_MAX {
            p.dropped(&path, format!("at most {KINDS_MAX} kinds, this one and the ones after it were not used"));
            break;
        }
        let Some(o) = v.as_object() else {
            p.dropped(&path, format!("`{path}` must be an object with any of: background, frame, emblem"));
            continue;
        };
        p.unknown_keys(o, &path, &["background", "frame", "emblem"]);
        let present = |k: &str| o.get(k).filter(|v| !v.is_null());
        let mut look = KindLook::default();
        if let Some(v) = present("background") {
            look.background = under(p, &path, |p| one_background(p, v, asset_ok)).filter(|b| !b.layers.is_empty());
        }
        if let Some(v) = present("frame") {
            look.frame = under(p, &path, |p| ornaments::parse_ornaments(p, &json!({ "frame": v }), asset_ok).frame);
        }
        if let Some(v) = present("emblem") {
            look.emblem = under(p, &path, |p| ornaments::parse_brand(p, &json!({ "logo": v }), asset_ok).logo);
        }
        if look != KindLook::default() {
            out.push((kind.clone(), look));
        }
    }
    out
}

pub(super) fn parse_modes(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Modes {
    let mut out = Modes::default();
    let o = match v {
        Value::String(s) if s.trim() == "auto" => {
            out.auto = true;
            return out;
        }
        Value::Object(o) => o,
        _ => {
            p.dropped("modes", "`modes` must be \"auto\" or an object with `light` and/or `dark`");
            return out;
        }
    };
    p.unknown_keys(o, "modes", &MODE_NAMES);
    for name in MODE_NAMES {
        let Some(v) = o.get(name).filter(|v| !v.is_null()) else { continue };
        let path = format!("modes.{name}");
        let Some(o) = v.as_object() else {
            p.dropped(&path, format!("`{path}` must be an object with colours and/or `backgrounds`"));
            continue;
        };
        let known: Vec<&str> = COLOUR_KEYS.iter().copied().chain(["backgrounds"]).collect();
        p.unknown_keys(o, &path, &known);
        let mut mode = Mode::default();
        for k in COLOUR_KEYS {
            if let Some(v) = o.get(k).filter(|v| !v.is_null() && v.as_str() != Some("")) {
                if let Some(h) = p.hex(v, &format!("{path}.{k}")) {
                    mode.colours.insert(k.into(), Value::String(h));
                }
            }
        }
        if let Some(v) = o.get("backgrounds").filter(|v| !v.is_null()) {
            mode.backgrounds = under(p, &path, |p| background::parse(p, v, asset_ok));
        }
        if mode != Mode::default() {
            if name == "light" {
                out.light = Some(mode);
            } else {
                out.dark = Some(mode);
            }
        }
    }
    out
}

// ---- writing back ----

fn background_value(b: &Background) -> Option<Value> {
    background::value(&Backgrounds { hero: None, page: Some(b.clone()) }).and_then(|v| v.get("page").cloned())
}

fn areas_value(a: &[(&'static str, Area)]) -> Option<Value> {
    let mut m = Map::new();
    areas::insert(&mut m, &Skin { shape: None, areas: a.to_vec(), kinds: vec![] });
    m.remove("areas")
}

fn surface_value(l: &SurfaceLook) -> Value {
    let mut m = Map::new();
    if let Some(b) = background::value(&l.backgrounds) {
        m.insert("backgrounds".into(), b);
    }
    match &l.ambience {
        None => {}
        Some(None) => {
            m.insert("ambience".into(), json!(false));
        }
        Some(Some(a)) => {
            m.insert("ambience".into(), ambience::value(a));
        }
    }
    if let Some(a) = areas_value(&l.areas) {
        m.insert("areas".into(), a);
    }
    if l.emblem_off {
        m.insert("emblem".into(), json!(false));
    }
    if l.motion_off {
        m.insert("motion".into(), json!(false));
    }
    if !l.kinds.is_empty() {
        let mut kinds = Map::new();
        for (name, k) in &l.kinds {
            let mut v = Map::new();
            if let Some(b) = k.background.as_ref().and_then(background_value) {
                v.insert("background".into(), b);
            }
            if let Some(f) = &k.frame {
                let mut o = Map::new();
                ornaments::insert(&mut o, &Ornaments { frame: Some(f.clone()), ..Ornaments::default() }, &Brand::default());
                if let Some(f) = o.get("ornaments").and_then(|x| x.get("frame")) {
                    v.insert("frame".into(), f.clone());
                }
            }
            if let Some(e) = &k.emblem {
                let mut o = Map::new();
                ornaments::insert(&mut o, &Ornaments::default(), &Brand { logo: Some(e.clone()), ..Brand::default() });
                if let Some(e) = o.get("brand").and_then(|x| x.get("logo")) {
                    v.insert("emblem".into(), e.clone());
                }
            }
            kinds.insert(name.clone(), Value::Object(v));
        }
        m.insert("kinds".into(), Value::Object(kinds));
    }
    if let Some(b) = l.paper.as_ref().and_then(background_value) {
        m.insert("paper".into(), b);
    }
    if l.print_texture {
        m.insert("print_texture".into(), json!(true));
    }
    Value::Object(m)
}

/// The `surfaces` and `modes` keys of the stored row and of an export.
pub(super) fn insert(out: &mut Map<String, Value>, s: &Surfaces, modes: &Modes) {
    if !s.is_empty() {
        out.insert("surfaces".into(), Value::Object(s.iter().map(|(n, l)| (n.to_string(), surface_value(l))).collect()));
    }
    if modes.auto {
        out.insert("modes".into(), json!("auto"));
    } else if !modes.is_empty() {
        let mut m = Map::new();
        for (name, mode) in [("light", &modes.light), ("dark", &modes.dark)] {
            let Some(mode) = mode else { continue };
            let mut v = mode.colours.clone();
            if let Some(b) = background::value(&mode.backgrounds) {
                v.insert("backgrounds".into(), b);
            }
            m.insert(name.into(), Value::Object(v));
        }
        out.insert("modes".into(), Value::Object(m));
    }
}

// ---- assets ----

/// Every background of the surfaces and the modes, with the name a note gives it.
fn all_backgrounds<'a>(s: &'a mut Surfaces, modes: &'a mut Modes) -> Vec<(String, &'a mut Option<Background>)> {
    let mut out: Vec<(String, &mut Option<Background>)> = vec![];
    for (name, l) in s {
        let SurfaceLook { backgrounds, kinds, paper, .. } = l;
        out.push((format!("surfaces.{name}.backgrounds.hero"), &mut backgrounds.hero));
        out.push((format!("surfaces.{name}.backgrounds.page"), &mut backgrounds.page));
        out.push((format!("surfaces.{name}.paper"), paper));
        for (kind, k) in kinds {
            out.push((format!("surfaces.{name}.kinds.{kind}.background"), &mut k.background));
        }
    }
    for (name, m) in [("light", &mut modes.light), ("dark", &mut modes.dark)] {
        if let Some(m) = m {
            out.push((format!("modes.{name}.backgrounds.hero"), &mut m.backgrounds.hero));
            out.push((format!("modes.{name}.backgrounds.page"), &mut m.backgrounds.page));
        }
    }
    out
}

/// Names of the assets their backgrounds draw (measured for the dimming).
pub fn background_asset_names<'a>(s: &'a Surfaces, modes: &'a Modes) -> Vec<&'a str> {
    let mut backgrounds: Vec<&Background> = vec![];
    for (_, l) in s {
        backgrounds.extend([&l.backgrounds.hero, &l.backgrounds.page, &l.paper].into_iter().flatten());
        backgrounds.extend(l.kinds.iter().filter_map(|(_, k)| k.background.as_ref()));
    }
    for m in [&modes.light, &modes.dark].into_iter().flatten() {
        backgrounds.extend([&m.backgrounds.hero, &m.backgrounds.page].into_iter().flatten());
    }
    backgrounds
        .iter()
        .flat_map(|b| &b.layers)
        .filter_map(|l| match &l.kind {
            background::BgKind::Asset(n) => Some(n.as_str()),
            _ => None,
        })
        .collect()
}

pub fn used_assets<'a>(s: &'a Surfaces, modes: &'a Modes) -> Vec<&'a str> {
    let mut out = background_asset_names(s, modes);
    for (_, l) in s {
        for (_, k) in &l.kinds {
            let srcs = [k.frame.as_ref().map(|f| &f.src), k.emblem.as_ref()];
            out.extend(srcs.into_iter().flatten().filter_map(|s| match s {
                LayerSrc::Asset(n) => Some(n.as_str()),
                LayerSrc::Builtin(_) => None,
            }));
        }
    }
    out
}

/// Drops what draws an asset that is not there.
pub(super) fn prune(s: &mut Surfaces, modes: &mut Modes, have: &[String], notes: &mut Vec<super::schema::Note>) {
    let mut gone = |path: &str, n: &str| {
        notes.push(super::schema::Note { path: path.into(), level: Level::Dropped, text: format!("`{path}` uses the asset \"{n}\", which is not in `assets` or could not be used; it was not used") });
    };
    for (path, b) in all_backgrounds(s, modes) {
        let Some(bg) = b else { continue };
        bg.layers.retain(|l| match &l.kind {
            background::BgKind::Asset(n) if !have.contains(n) => {
                gone(&path, n);
                false
            }
            _ => true,
        });
        if bg.layers.is_empty() && bg.overlay.is_none() {
            *b = None;
        }
    }
    let missing = |src: &LayerSrc| match src {
        LayerSrc::Asset(n) if !have.contains(n) => Some(n.clone()),
        _ => None,
    };
    for (_, l) in s.iter_mut() {
        for (kind, k) in &mut l.kinds {
            if let Some(n) = k.frame.as_ref().and_then(|f| missing(&f.src)) {
                gone(&format!("surfaces.entity.kinds.{kind}.frame"), &n);
                k.frame = None;
            }
            if let Some(n) = k.emblem.as_ref().and_then(missing) {
                gone(&format!("surfaces.entity.kinds.{kind}.emblem"), &n);
                k.emblem = None;
            }
        }
    }
}

// ---- colours per look ----

/// What one of the person's looks sees of a theme's palette.
pub struct Palette {
    /// The selector prefix of the rules for it.
    pub prefix: &'static str,
    pub look: &'static Look,
    /// The flat keys, the mode's colours over them, the palette filled.
    pub flat: Map<String, Value>,
    pub accent: String,
    /// `light` or `dark` when the look has colours of its own from `modes`.
    pub mode: Option<&'static str>,
}

const ALL: &str = ":root:not([data-theme=\"contrast\"])";
const DARK_AND_DIM: &str = ":root:not([data-theme=\"contrast\"]):not([data-theme=\"light\"])";
const PALETTE_KEYS: [&str; 6] = ["bg", "bg2", "bg3", "border", "text", "text_dim"];

fn colour(m: &Map<String, Value>, k: &str) -> Option<[u8; 3]> {
    m.get(k).and_then(Value::as_str).and_then(parse_hex)
}

/// The other side of a theme, derived from its own colours and the accent (`"modes": "auto"`): `(name, mode)`.
fn derived(flat: &Map<String, Value>, accent: &str) -> Option<(&'static str, Mode)> {
    let mut flat = flat.clone();
    contrast::fill_palette(&mut flat);
    let bg = colour(&flat, "bg")?;
    let accent = parse_hex(accent)?;
    let light_already = contrast::luminance(bg) > contrast::LIGHT_BG_LUMINANCE;
    let (name, base) = if light_already { ("dark", &DARK) } else { ("light", &LIGHT) };
    let hex = |h: &str| parse_hex(h).unwrap_or([0, 0, 0]);
    let (b0, b2, b3) = (mix(hex(base.bg), accent, 0.07), mix(hex(base.bg2), accent, 0.03), mix(hex(base.bg3), accent, 0.1));
    let link = nearest_passing(accent, &[b0, b2, b3], CONTRAST_TEXT_MIN).unwrap_or(accent);
    let pairs = [("bg", b0), ("bg2", b2), ("bg3", b3), ("border", mix(hex(base.border), accent, 0.2)), ("text", mix(hex(base.text), bg, 0.15)), ("text_dim", hex(base.text_dim)), ("accent", link)];
    let colours = pairs.into_iter().map(|(k, c)| (k.to_string(), Value::String(to_hex(c)))).collect();
    Some((name, Mode { colours, backgrounds: Backgrounds::default() }))
}

/// The modes a theme has, `auto` resolved.
pub fn resolved(t: &Theme, accent: &str) -> Vec<(&'static str, Mode)> {
    if t.modes.auto {
        return derived(&t.flat, accent).into_iter().collect();
    }
    [("light", &t.modes.light), ("dark", &t.modes.dark)].into_iter().filter_map(|(n, m)| m.clone().map(|m| (n, m))).collect()
}

/// The theme's colours with a mode's over them. A mode that sets its own page colour does not keep the other side's surfaces and letters.
fn merged(flat: &Map<String, Value>, mode: &Mode) -> Map<String, Value> {
    let mut out = flat.clone();
    if mode.colours.contains_key("bg") {
        for k in PALETTE_KEYS {
            out.shift_remove(k);
        }
    }
    for (k, v) in &mode.colours {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// One entry for a theme with its own page colours, one per look of the person otherwise (and always one per look when it has `modes`).
pub fn palettes(t: &Theme, accent: &str) -> Vec<Palette> {
    let modes = resolved(t, accent);
    let looks: [&Look; 3] = [&DARK, &DIM, &LIGHT];
    let has_colours = modes.iter().any(|(_, m)| !m.colours.is_empty());
    if !has_colours {
        let mut flat = t.flat.clone();
        contrast::fill_palette(&mut flat);
        if colour(&flat, "bg").is_some() {
            return vec![Palette { prefix: ALL, look: &DARK, flat, accent: accent.to_string(), mode: None }];
        }
        return looks.into_iter().map(|l| Palette { prefix: l.selector, look: l, flat: flat.clone(), accent: accent.to_string(), mode: None }).collect();
    }
    let mut out: Vec<Palette> = looks
        .into_iter()
        .map(|look| {
            let want = if look.selector == LIGHT.selector { "light" } else { "dark" };
            let mode = modes.iter().find(|(n, m)| *n == want && !m.colours.is_empty());
            let mut flat = mode.map_or_else(|| t.flat.clone(), |(_, m)| merged(&t.flat, m));
            contrast::fill_palette(&mut flat);
            let accent = mode.and_then(|(_, m)| m.colours.get("accent")).and_then(Value::as_str).unwrap_or(accent).to_string();
            Palette { prefix: look.selector, look, flat, accent, mode: mode.map(|_| want) }
        })
        .collect();
    // where Dark and Dim show the same colours, one set of rules serves both (a third less of a big sheet)
    if colour(&out[0].flat, "bg").is_some() && out[0].flat == out[1].flat && out[0].accent == out[1].accent {
        out[0].prefix = DARK_AND_DIM;
        out.remove(1);
    }
    out
}

/// The page variables a mode sets, after the theme's own in the page's `<style>` (same importance, later and no weaker a selector).
pub fn mode_vars_css(t: &Theme, accent: &str) -> String {
    let mut out = String::new();
    for p in palettes(t, accent) {
        if p.mode.is_none() {
            continue;
        }
        let mut body = String::new();
        for (key, var) in [("bg", "bg"), ("bg2", "bg2"), ("bg3", "bg3"), ("border", "border"), ("text", "text"), ("text_dim", "text-dim"), ("neon2", "neon2"), ("neon3", "neon3"), ("yellow", "yellow"), ("hero_glow_color", "hero-glow")] {
            // a key the mode's palette does not have goes back to the look's own colour
            let own = colour(&p.flat, key).or_else(|| {
                parse_hex(match key {
                    "neon2" => p.look.neon2,
                    "neon3" => p.look.neon3,
                    "yellow" => p.look.yellow,
                    _ => "",
                })
            });
            if let Some(c) = own {
                body.push_str(&format!("--{var}:{} !important;", to_hex(c)));
            }
        }
        if let Some(c) = parse_hex(&p.accent) {
            body.push_str(&format!("--neon:{} !important;", to_hex(c)));
        }
        out.push_str(&format!("{}{{{body}}}\n", p.prefix));
    }
    out
}

// ---- the style sheet ----

fn mode_prefixes(mode: &str, palettes: &[Palette]) -> Vec<usize> {
    palettes.iter().enumerate().filter(|(_, p)| (mode == "light") == (p.look.selector == LIGHT.selector)).map(|(i, _)| i).collect()
}

/// A scoped rule prefix: the look's, then the page's `<body>`.
pub fn scoped(prefix: &str, surface: &str) -> String {
    format!("{prefix} body[data-surface=\"{surface}\"]")
}

/// Writes the rules of the surfaces and the modes. `gm_side`: the sheet is for the GM or an assistant; a player's leaves out the `gm` surface and every
/// address it names. Returns the hero colours of the backgrounds it adds, for the title's edge.
pub fn css(t: &Theme, accent: &str, gm_side: bool, out: &mut String) -> Vec<(String, Vec<[u8; 3]>)> {
    let mut hero_ends = vec![];
    let modes = resolved(t, accent);
    let base = palettes(t, accent);
    // a theme with page colours of its own has one palette; mode backgrounds still need one rule per look
    let per_look: Vec<Palette> = if base.len() == 1 {
        let b = &base[0];
        [&DARK, &DIM, &LIGHT].into_iter().map(|l| Palette { prefix: l.selector, look: l, flat: b.flat.clone(), accent: b.accent.clone(), mode: None }).collect()
    } else {
        base
    };
    // modes: their own background groups, shown only in their look
    let mut shown = String::new();
    for (mode, m) in &modes {
        let at = mode_prefixes(mode, &per_look);
        for (which, b) in [("hero", &m.backgrounds.hero), ("page", &m.backgrounds.page)] {
            let Some(b) = b.as_ref().filter(|b| !b.layers.is_empty()) else { continue };
            background::layers_css(b, t, &format!(".nd-bg--{which} .nd-bg-{mode}-l"), out);
            for i in &at {
                let p = &per_look[*i];
                let ends = background::overlay_css(b, t, which, p, p.prefix, &format!(".nd-bg--{which}.nd-bg--{mode}"), out);
                if which == "hero" {
                    hero_ends.push((format!("{} .hero--titled", p.prefix), ends));
                }
                shown.push_str(&format!("{0} .nd-bg--{which}.nd-bg--{mode}{{display:block}}\n{0} .nd-bg--{which}.nd-bg--base-{mode}{{display:none}}\n", p.prefix));
            }
        }
    }
    if !shown.is_empty() {
        out.push_str(&format!(".nd-bg--light,.nd-bg--dark{{display:none}}\n@media screen and (forced-colors: none){{\n{shown}}}\n"));
    }
    let looks = palettes(t, accent);
    for (name, l) in &t.surfaces {
        if *name == "display" || (*name == "gm" && !gm_side) {
            continue;
        }
        for (which, b) in [("hero", &l.backgrounds.hero), ("page", &l.backgrounds.page)] {
            let Some(b) = b.as_ref().filter(|b| !b.layers.is_empty()) else { continue };
            background::layers_css(b, t, &format!(".nd-bg--{which} .nd-bg-{name}-l"), out);
            for p in &looks {
                let ends = background::overlay_css(b, t, which, p, &scoped(p.prefix, name), &format!(".nd-bg--{which}"), out);
                if which == "hero" {
                    hero_ends.push((format!("{} .hero--titled", scoped(p.prefix, name)), ends));
                }
            }
        }
        if let Some(Some(a)) = &l.ambience {
            ambience::css(a, &format!("body[data-surface=\"{name}\"] "), out);
        }
        if !l.areas.is_empty() {
            // the surface's areas are laid over the theme's, field by field
            let merged: Vec<(&'static str, Area)> = l.areas.iter().map(|(n, a)| (*n, t.skin.areas.iter().find(|(x, _)| x == n).map_or_else(|| a.clone(), |(_, under)| a.over(under)))).collect();
            let skin = Skin { shape: t.skin.shape.clone(), areas: merged, kinds: t.skin.kinds.clone() };
            areas::css_scoped(&skin, &looks, &format!(" body[data-surface=\"{name}\"]"), t.ornaments.framed(), out);
        }
        for (kind, k) in &l.kinds {
            let body = format!("body[data-surface=\"{name}\"][data-kind=\"{kind}\"]");
            if let Some(b) = &k.background {
                background::layers_css(b, t, &format!(".nd-bg--page .nd-bg-k{kind}-l"), out);
                for p in &looks {
                    background::overlay_css(b, t, "page", p, &format!("{} {body}", p.prefix), ".nd-bg--page", out);
                }
            }
            if let Some(f) = &k.frame {
                ornaments::css_scoped(&Ornaments { frame: Some(f.clone()), ..Ornaments::default() }, &t.assets, &format!(" {body}"), out);
            }
        }
    }
    hero_ends
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::compile::{compile, compile_for};
    use crate::theme::schema::{parse, Note, Source};

    const SECRET: &str = "/uploads/themes/1/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.webp";

    fn read(v: Value) -> (Theme, Vec<Note>) {
        parse(v.as_object().unwrap(), Source::Stored)
    }

    fn lively() -> Theme {
        let (t, n) = read(json!({"v": 2, "bg": "#101014", "text": "#eeeeee",
            "surfaces": {
                "home": {"ambience": "embers"},
                "entity": {"backgrounds": {"page": "parchment"}, "areas": {"card": {"bg": "#f0e0c0"}},
                    "kinds": {"creature": {"background": "runes", "frame": {"builtin": "thorn"}, "emblem": {"builtin": "eye"}}}},
                "room": {"motion": false, "emblem": false, "ambience": false},
                "gm": {"backgrounds": {"page": {"layers": [{"asset": "villain"}]}}}
            },
            "assets": {"villain": {"id": 3, "type": "image", "url": SECRET, "lum": [0, 1, 1]}}}));
        assert!(n.iter().all(|n| !n.path.starts_with("surfaces.home")), "{n:?}");
        t
    }

    #[test]
    fn each_route_has_its_surface_and_an_unknown_one_none() {
        for (path, staff, as_player, want) in [
            ("/", true, false, "home"),
            ("/", true, true, "player_home"),
            ("/", false, false, "player_home"),
            ("/entity/5", false, false, "entity"),
            ("/campaign", true, false, "room"),
            ("/search", true, false, "gm"),
            ("/search", false, false, "player"),
            ("/kind/creature", false, false, "player"),
            ("/quests/3", true, false, "gm"),
        ] {
            assert_eq!(surface_of(path, staff, as_player), Some(want), "{path}");
        }
        for path in ["/maps", "/cockpit", "/player-cockpit", "/combat", "/combat/1", "/boards", "/dice", "/entity/5/edit", "/new", "/display", "/kind/a/b", "/worlds/1/theme", "/nope"] {
            assert_eq!(surface_of(path, true, false), None, "{path}");
        }
    }

    #[test]
    fn a_players_sheet_names_no_gm_asset() {
        let t = lively();
        let gm = compile_for(&t, "#00f0ff", true);
        let player = compile_for(&t, "#00f0ff", false);
        assert!(gm.contains(SECRET) && gm.contains("data-surface=\"gm\""), "{gm}");
        for secret in [SECRET, "aaaaaaaa", "villain", "data-surface=\"gm\""] {
            assert!(!player.contains(secret), "{secret}");
        }
        assert!(player.contains("data-surface=\"entity\"") && player.contains("[data-kind=\"creature\"]"), "{player}");
        assert_eq!(compile(&t, "#00f0ff"), gm);
    }

    #[test]
    fn surfaces_and_modes_round_trip_and_keep_their_assets() {
        let (t, _) = read(json!({"v": 2, "bg": "#101014", "modes": {"light": {"bg": "#f4e9d0", "backgrounds": {"page": "parchment"}}},
            "surfaces": {"display": {}, "entity": {"kinds": {"location": {"background": {"layers": [{"asset": "a"}]}}}}},
            "assets": {"a": {"id": 1, "type": "image", "url": SECRET}}}));
        assert!(t.used_assets().contains(&"a"), "{:?}", t.used_assets());
        assert_eq!(background_asset_names(&t.surfaces, &t.modes), vec!["a"]);
        let stored = Value::Object(t.to_stored());
        let (again, more) = parse(stored.as_object().unwrap(), Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!((&again.surfaces, &again.modes), (&t.surfaces, &t.modes));
        let file = t.to_file(None, &|_| None);
        assert_eq!(file["surfaces"]["display"], json!({}));
        assert_eq!(file["modes"]["light"]["bg"], "#f4e9d0");
        // a layer whose asset is not there is dropped and named
        let (t, notes) = read(json!({"surfaces": {"gm": {"backgrounds": {"page": {"layers": [{"asset": "no"}]}}}}}));
        assert!(notes.iter().any(|n| n.path == "surfaces.gm.backgrounds.page"), "{notes:?} {:?}", t.surfaces);
    }

    #[test]
    fn a_light_pair_has_its_own_colours_and_without_one_the_theme_keeps_its_own() {
        let (t, _) = read(json!({"bg": "#101014", "text": "#eeeeee"}));
        assert_eq!(palettes(&t, "#00f0ff").len(), 1);
        assert_eq!(mode_vars_css(&t, "#00f0ff"), "");
        let (t, _) = read(json!({"bg": "#101014", "text": "#eeeeee", "modes": {"light": {"bg": "#f4e9d0"}}}));
        let p = palettes(&t, "#00f0ff");
        assert_eq!(p.len(), 2, "Dark and Dim share one set");
        assert_eq!((p[0].mode, p[1].mode), (None, Some("light")));
        assert_eq!(p[0].flat["bg"], "#101014");
        assert_eq!(p[1].flat["bg"], "#f4e9d0");
        assert_eq!(p[1].flat["text"], "#1c1e29", "letters from Light, not the dark side's");
        let css = mode_vars_css(&t, "#00f0ff");
        assert!(css.starts_with(":root[data-theme=\"light\"]{--bg:#f4e9d0 !important;"), "{css}");
        assert_eq!(css.lines().count(), 1);
        // auto derives the other side of a dark theme, and of a light one
        for (bg, side) in [("#101014", "light"), ("#f4f4f0", "dark")] {
            let (t, _) = read(json!({"bg": bg, "modes": "auto"}));
            let m = resolved(&t, "#e8b84a");
            assert_eq!((m.len(), m[0].0), (1, side));
            let c = &m[0].1.colours;
            for k in ["text", "accent"] {
                assert!(contrast::ratio(parse_hex(c[k].as_str().unwrap()).unwrap(), parse_hex(c["bg"].as_str().unwrap()).unwrap()) >= 4.5, "{side} {k}");
            }
        }
    }

    #[test]
    fn odd_values_never_reach_the_sheet_or_the_row() {
        for odd in ["</style>", "}", "\\", "javascript:alert(1)", "url(http://x)", "\u{0}", &"x".repeat(1_000_000)] {
            let mut kinds = Map::new();
            kinds.insert(odd.to_string(), json!({"emblem": {"builtin": "eye"}}));
            kinds.insert("ok".into(), json!({"background": odd, "frame": odd, "emblem": odd}));
            let mut surfaces = json!({"home": {"backgrounds": {"page": odd}, "ambience": odd, "areas": {"card": {"bg": odd}}, "emblem": odd, "motion": odd},
                "entity": {"kinds": kinds}, "display": {"paper": odd, "print_texture": odd}});
            surfaces[odd] = json!({"emblem": false});
            for v in [json!({"surfaces": odd, "modes": odd}), json!({"surfaces": surfaces, "modes": {"light": {"bg": odd, "accent": odd, "backgrounds": {"hero": odd}}, "dark": odd}})] {
                let (t, notes) = parse(v.as_object().unwrap(), Source::File);
                assert!(!notes.is_empty());
                let css = compile(&t, "#00f0ff");
                let row = Value::Object(t.to_stored()).to_string();
                for bad in ["</style>", "javascript:", "http://", "xxxx"] {
                    assert!(!css.contains(bad), "{bad}: {css}");
                    assert!(!row.contains(bad), "{bad}: {row}");
                }
                assert!(!css.contains('\u{0}') && !css.contains('\\'));
                assert!(notes.iter().all(|n| n.path.len() < 200 && n.text.len() < 600), "{}", notes.len());
            }
        }
    }
}
