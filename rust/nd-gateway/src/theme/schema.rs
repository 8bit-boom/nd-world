//! The theme file, typed (TH-02). `parse` reads a JSON value into a [`Theme`] and names everything it dropped or changed; the stored form and all CSS are
//! written back from the typed values, never copied from the file. A file of the old flat shape (v1) parses to the same stored row as before.

use super::limits::*;
use super::ambience::Ambience;
use super::areas::Skin;
use super::ornaments::{Brand, Ornaments};
use super::background::Backgrounds;
use super::title::{Subtitle, Title};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Something to know, nothing lost.
    Info,
    /// A value was changed to fit (clamped).
    Changed,
    /// A key or value was not used.
    Dropped,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub path: String,
    pub level: Level,
    pub text: String,
}

impl Note {
    pub fn to_value(&self) -> Value {
        let level = match self.level {
            Level::Info => "info",
            Level::Changed => "changed",
            Level::Dropped => "dropped",
        };
        json!({"path": self.path, "level": level, "text": self.text})
    }
}

/// The notes a [`notes_value`] wrote (a draft keeps them until it is applied).
pub fn notes_from_value(v: &Value) -> Vec<Note> {
    let text = |n: &Value, k: &str| n.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let level = match n.get("level").and_then(Value::as_str) {
                Some("info") => Level::Info,
                Some("changed") => Level::Changed,
                _ => Level::Dropped,
            };
            Note { path: text(n, "path"), level, text: text(n, "text") }
        })
        .collect()
}

pub fn notes_value(notes: &[Note]) -> Value {
    Value::Array(notes.iter().map(Note::to_value).collect())
}

/// Where a file comes from: an import (assets inline) or the stored row (assets are references to files).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    File,
    Stored,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssetSrc {
    /// SVG text from a file, not yet sanitised or stored.
    InlineSvg(String),
    /// Raster bytes from a file (decoded from base64), not yet checked or stored.
    InlineImage(Vec<u8>),
    /// Font bytes from a file (decoded from base64), not yet checked or stored (TH-08).
    InlineFont(Vec<u8>),
    /// A stored asset: `kind` `svg`, `image` or `font`, `url` under `/uploads/themes/<world>/`. `cyrillic`: a font that can write Russian.
    Stored { id: i64, kind: String, url: String, ends: Option<super::assets::Ends>, cyrillic: bool },
}

impl AssetSrc {
    pub fn is_font(&self) -> bool {
        matches!(self, Self::InlineFont(_)) || matches!(self, Self::Stored { kind, .. } if kind == "font")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimName {
    Rotate,
    Pulse,
    Float,
    Flicker,
    Drift,
    Sway,
    Breathe,
    Tick,
    Orbit,
    Fade,
}

pub const ANIM_WORDS: &str = "rotate, pulse, float, flicker, drift, sway, breathe, tick, orbit or fade";

impl AnimName {
    pub fn word(self) -> &'static str {
        match self {
            Self::Rotate => "rotate",
            Self::Pulse => "pulse",
            Self::Float => "float",
            Self::Flicker => "flicker",
            Self::Drift => "drift",
            Self::Sway => "sway",
            Self::Breathe => "breathe",
            Self::Tick => "tick",
            Self::Orbit => "orbit",
            Self::Fade => "fade",
        }
    }
    fn from_word(w: &str) -> Option<Self> {
        Some(match w {
            "rotate" => Self::Rotate,
            "pulse" => Self::Pulse,
            "float" => Self::Float,
            "flicker" => Self::Flicker,
            "drift" => Self::Drift,
            "sway" => Self::Sway,
            "breathe" => Self::Breathe,
            "tick" => Self::Tick,
            "orbit" => Self::Orbit,
            "fade" => Self::Fade,
            _ => return None,
        })
    }
    /// (default, min, max) seconds.
    pub fn seconds(self) -> (f64, f64, f64) {
        match self {
            Self::Rotate => ANIM_ROTATE_SECONDS,
            Self::Pulse => ANIM_PULSE_SECONDS,
            Self::Flicker => ANIM_FLICKER_SECONDS,
            Self::Float => ANIM_FLOAT_SECONDS,
            Self::Drift => ANIM_DRIFT_SECONDS,
            Self::Sway => ANIM_SWAY_SECONDS,
            Self::Breathe => ANIM_BREATHE_SECONDS,
            Self::Tick => ANIM_TICK_SECONDS,
            Self::Orbit => ANIM_ORBIT_SECONDS,
            Self::Fade => ANIM_FADE_SECONDS,
        }
    }
    /// The CSS properties it moves: two animations on one layer must not share one.
    pub fn properties(self) -> &'static [&'static str] {
        match self {
            Self::Rotate | Self::Sway | Self::Tick => &["rotate"],
            Self::Pulse => &["opacity", "scale"],
            Self::Breathe => &["scale"],
            Self::Float | Self::Drift | Self::Orbit => &["translate"],
            Self::Flicker | Self::Fade => &["opacity"],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Anim {
    pub name: AnimName,
    pub seconds: f64,
    pub reverse: bool,
    /// `sway`: degrees each way.
    pub degrees: f64,
    /// `tick`: steps of one turn.
    pub steps: u32,
    /// `fade`: the two opacity factors.
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Above,
    AroundTitle,
    Behind,
    Left,
    Right,
}

impl Place {
    pub fn word(self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::AroundTitle => "around_title",
            Self::Behind => "behind",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
    fn from_word(w: &str) -> Option<Self> {
        Some(match w {
            "above" => Self::Above,
            "around_title" => Self::AroundTitle,
            "behind" => Self::Behind,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }
}

pub const BLENDS: [&str; 5] = ["normal", "screen", "multiply", "overlay", "soft-light"];

#[derive(Clone, Debug, PartialEq)]
pub enum LayerSrc {
    Asset(String),
    Builtin(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub src: LayerSrc,
    pub opacity: f64,
    pub scale: f64,
    pub blend: &'static str,
    pub tint: Option<String>,
    pub animate: Vec<Anim>,
    /// Offset from the middle, percent of the emblem (TH-19).
    pub x: f64,
    pub y: f64,
    /// Start angle, degrees.
    pub turn: f64,
    /// Seconds before its animations start.
    pub delay: f64,
    /// Assets the layer shows one after another, fading (empty: just `src`, which is the first of them).
    pub frames: Vec<String>,
    /// Seconds of one whole round of `frames`.
    pub round: f64,
}

impl Layer {
    /// How many times the emblem's box is what this layer shows: its size, plus the offset from the middle on both sides (a circle of it when it orbits).
    pub fn reach(&self) -> f64 {
        let off = if self.animate.iter().any(|a| a.name == AnimName::Orbit) { self.x.hypot(self.y) } else { self.x.abs().max(self.y.abs()) };
        self.scale + 2.0 * off / 100.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Glow {
    pub color: Option<String>,
    pub size: f64,
    pub strength: f64,
    pub animate: Option<Anim>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Emblem {
    pub place: Place,
    pub size: u32,
    pub size_phone: u32,
    pub glow: Option<Glow>,
    pub layers: Vec<Layer>,
}

impl Emblem {
    /// The farthest any layer reaches (size and offset), and at least 1: the width limit of the emblem is divided by it.
    pub fn max_scale(&self) -> f64 {
        self.layers.iter().map(Layer::reach).fold(1.0, f64::max)
    }

    /// How many times the emblem's box is what it shows: the largest layer, or the glow (which fades out at 96 % of its box), and at least 1.
    pub fn extent_factor(&self) -> f64 {
        self.max_scale().max(self.glow.as_ref().map_or(0.0, |g| g.size * GLOW_VISIBLE_SHARE))
    }

    pub fn extent_px(&self) -> u32 {
        (f64::from(self.size) * self.extent_factor()).ceil() as u32
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hero {
    pub min_height: Option<u32>,
    pub emblem: Option<Emblem>,
    pub title: Option<Title>,
    pub subtitle: Option<Subtitle>,
    pub divider: Option<LayerSrc>,
    pub wide: bool,
}

impl Hero {
    /// Whether the title, its lines or the width of the hero are set.
    pub fn styled(&self) -> bool {
        self.title.is_some() || self.subtitle.is_some() || self.divider.is_some() || self.wide
    }
}

#[derive(Clone, Debug, Default)]
pub struct Theme {
    /// The cleaned flat (v1) keys, in the order the stored row has always had; `accent` is among them.
    pub flat: Map<String, Value>,
    pub hero: Hero,
    pub backgrounds: Backgrounds,
    pub ambience: Option<Ambience>,
    /// `shape`, `areas` and `kinds` (TH-07).
    pub skin: Skin,
    pub ornaments: Ornaments,
    pub brand: Brand,
    /// Per-page looks (TH-10) and the second screen (TH-23).
    pub surfaces: super::surfaces::Surfaces,
    /// The light and dark pair (TH-10).
    pub modes: super::surfaces::Modes,
    /// Named looks switched during play (TH-22).
    pub moods: Vec<super::moods::Mood>,
    pub assets: Vec<(String, AssetSrc)>,
    /// A file said it is newer than this server knows.
    pub newer: bool,
}

impl Theme {
    /// Whether the app's own look (cards, buttons, frames, the bar) is set.
    pub fn has_skin(&self) -> bool {
        !self.skin.is_empty() || !self.ornaments.is_empty() || !self.brand.is_empty()
    }

    /// Whether the file carried anything beyond the flat palette.
    pub fn has_v2(&self) -> bool {
        self.hero.min_height.is_some() || self.hero.emblem.is_some() || self.hero.styled() || !self.backgrounds.is_empty() || self.ambience.is_some() || self.has_skin() || !self.surfaces.is_empty() || !self.modes.is_empty() || !self.moods.is_empty() || !self.assets.is_empty()
    }

    /// Whether applying this theme would set nothing: no key but `name`, no emblem, no asset, and no hero height of its own. `emblem_was_refused`: the file
    /// had an emblem that did not survive the check of its drawings; a hero height alone does not count then (TH-17 a).
    pub fn has_nothing(&self, emblem_was_refused: bool) -> bool {
        self.flat.keys().all(|k| k == "name")
            && self.hero.emblem.is_none()
            && self.assets.is_empty()
            && !self.hero.styled()
            && self.backgrounds.is_empty()
            && self.ambience.is_none()
            && !self.has_skin()
            && self.surfaces.is_empty()
            && self.modes.is_empty()
            && self.moods.is_empty()
            && (self.hero.min_height.is_none() || emblem_was_refused)
    }

    /// The row for `worlds.theme_json` (without `accent`, which has its own column). Assets must be `Stored` by now.
    pub fn to_stored(&self) -> Map<String, Value> {
        let mut out = self.flat.clone();
        out.shift_remove("accent");
        if self.has_v2() {
            out.insert("v".into(), json!(2));
            if let Some(h) = hero_value(&self.hero) {
                out.insert("hero".into(), h);
            }
            if let Some(b) = super::background::value(&self.backgrounds) {
                out.insert("backgrounds".into(), b);
            }
            if let Some(a) = &self.ambience {
                out.insert("ambience".into(), super::ambience::value(a));
            }
            super::areas::insert(&mut out, &self.skin);
            super::ornaments::insert(&mut out, &self.ornaments, &self.brand);
            super::surfaces::insert(&mut out, &self.surfaces, &self.modes);
            super::moods::insert(&mut out, &self.moods);
            let mut a = Map::new();
            for (name, src) in &self.assets {
                if let AssetSrc::Stored { id, kind, url, ends, cyrillic } = src {
                    let mut entry = json!({"id": id, "type": kind, "url": url});
                    if kind == "font" {
                        entry["cyrillic"] = json!(cyrillic);
                    }
                    // measured light and dark ends, only kept for what a background shows
                    if let Some(e) = ends.filter(|_| self.background_asset_names().contains(&name.as_str())) {
                        entry["lum"] = json!([r3(e.lo), r3(e.hi), u8::from(e.opaque)]);
                    }
                    a.insert(name.clone(), entry);
                }
            }
            if !a.is_empty() {
                out.insert("assets".into(), Value::Object(a));
            }
        }
        out
    }

    /// The theme as a file a person can share (what an import reads): the flat keys with the accent first, `v`, `hero`, and the assets inline
    /// (`inline` turns a stored asset into its file form; an asset it cannot read is left out).
    pub fn to_file(&self, accent: Option<&str>, inline: &dyn Fn(&AssetSrc) -> Option<Value>) -> Map<String, Value> {
        let mut out = Map::new();
        if self.has_v2() {
            out.insert("v".into(), json!(2));
        }
        if let Some(n) = self.flat.get("name") {
            out.insert("name".into(), n.clone());
        }
        if let Some(a) = accent.or_else(|| self.flat.get("accent").and_then(|v| v.as_str())) {
            out.insert("accent".into(), json!(a));
        }
        for (k, v) in &self.flat {
            if k != "name" && k != "accent" {
                out.insert(k.clone(), v.clone());
            }
        }
        if let Some(h) = hero_value(&self.hero) {
            out.insert("hero".into(), h);
        }
        if let Some(b) = super::background::value(&self.backgrounds) {
            out.insert("backgrounds".into(), b);
        }
        if let Some(a) = &self.ambience {
            out.insert("ambience".into(), super::ambience::value(a));
        }
        super::areas::insert(&mut out, &self.skin);
        super::ornaments::insert(&mut out, &self.ornaments, &self.brand);
        super::surfaces::insert(&mut out, &self.surfaces, &self.modes);
        super::moods::insert(&mut out, &self.moods);
        let mut assets = Map::new();
        for (name, src) in &self.assets {
            if let Some(v) = inline(src) {
                assets.insert(name.clone(), v);
            }
        }
        if !assets.is_empty() {
            out.insert("assets".into(), Value::Object(assets));
        }
        out
    }

    /// Drops the layers whose asset is not declared, the emblem when no layer is left, and the assets no layer uses.
    pub fn prune(&mut self, notes: &mut Vec<Note>) {
        let names = self.drawing_names();
        if let Some(e) = &mut self.hero.emblem {
            let before = e.layers.len();
            for l in e.layers.iter_mut().filter(|l| !l.frames.is_empty()) {
                let all = l.frames.len();
                l.frames.retain(|f| names.iter().any(|x| x == f));
                if l.frames.len() < all {
                    notes.push(Note { path: "hero.emblem.layers".into(), level: Level::Dropped, text: "a `frames` picture is not in `assets` or could not be used; it was left out".into() });
                }
                // nothing left: the missing `src` drops the layer below
                l.src = LayerSrc::Asset(l.frames.first().cloned().unwrap_or_default());
            }
            e.layers.retain(|l| match &l.src {
                LayerSrc::Asset(n) => {
                    let ok = names.iter().any(|x| x == n);
                    if !ok {
                        notes.push(Note { path: "hero.emblem.layers".into(), level: Level::Dropped, text: format!("a layer uses the asset \"{n}\", which is not in `assets` or could not be used; the layer was dropped") });
                    }
                    ok
                }
                LayerSrc::Builtin(_) => true,
            });
            if e.layers.is_empty() && before > 0 {
                notes.push(Note { path: "hero.emblem".into(), level: Level::Dropped, text: "the emblem has no usable layer left, it was not used".into() });
                self.hero.emblem = None;
            }
        }
        if let Some(LayerSrc::Asset(n)) = &self.hero.divider {
            if !self.drawing_names().iter().any(|x| x == n) {
                notes.push(Note { path: "hero.divider".into(), level: Level::Dropped, text: format!("the divider uses the asset \"{n}\", which is not in `assets` or could not be used; it was not used") });
                self.hero.divider = None;
            }
        }
        self.prune_ornaments(notes);
        let have_now = self.drawing_names();
        super::surfaces::prune(&mut self.surfaces, &mut self.modes, &have_now, notes);
        super::moods::prune(&mut self.moods, &have_now, notes);
        let have = self.drawing_names();
        for (which, b) in [("hero", &mut self.backgrounds.hero), ("page", &mut self.backgrounds.page)] {
            let Some(bg) = b else { continue };
            bg.layers.retain(|l| match &l.kind {
                super::background::BgKind::Asset(n) if !have.contains(n) => {
                    notes.push(Note { path: format!("backgrounds.{which}.layers"), level: Level::Dropped, text: format!("a layer uses the asset \"{n}\", which is not in `assets` or could not be used; the layer was dropped") });
                    false
                }
                _ => true,
            });
            if bg.layers.is_empty() && bg.overlay.is_none() {
                *b = None;
            }
        }
        let used: Vec<String> = self.used_assets().iter().map(|s| s.to_string()).collect();
        let before = self.assets.len();
        self.assets.retain(|(n, _)| used.contains(n));
        if self.assets.len() < before {
            notes.push(Note { path: "assets".into(), level: Level::Info, text: format!("{} asset(s) that nothing uses were not kept", before - self.assets.len()) });
        }
    }

    /// The assets that are pictures or drawings: what a layer, a frame or a logo can show.
    pub fn drawing_names(&self) -> Vec<String> {
        self.assets.iter().filter(|(_, s)| !s.is_font()).map(|(n, _)| n.clone()).collect()
    }

    /// The font assets one of the three font lists names.
    fn used_fonts(&self) -> Vec<&str> {
        let named: Vec<String> = super::fonts::KEYS.iter().filter_map(|k| self.flat.get(*k).and_then(Value::as_str)).flat_map(super::fonts::names).collect();
        self.assets.iter().filter(|(n, s)| s.is_font() && named.contains(n)).map(|(n, _)| n.as_str()).collect()
    }

    /// Drops the ornaments and brand drawings whose asset is not declared.
    fn prune_ornaments(&mut self, notes: &mut Vec<Note>) {
        let have = self.drawing_names();
        let mut gone = |path: &str, src: &LayerSrc| {
            let LayerSrc::Asset(n) = src else { return false };
            let missing = !have.contains(n);
            if missing {
                notes.push(Note { path: path.into(), level: Level::Dropped, text: format!("`{path}` uses the asset \"{n}\", which is not in `assets` or could not be used; it was not used") });
            }
            missing
        };
        if self.ornaments.frame.as_ref().is_some_and(|f| gone("ornaments.frame", &f.src)) {
            self.ornaments.frame = None;
        }
        if self.ornaments.divider.as_ref().is_some_and(|d| gone("ornaments.divider", d)) {
            self.ornaments.divider = None;
        }
        if self.ornaments.heading.as_ref().is_some_and(|h| gone("ornaments.heading", &h.src)) {
            self.ornaments.heading = None;
        }
        if self.ornaments.bullet.as_ref().is_some_and(|d| gone("ornaments.bullet", d)) {
            self.ornaments.bullet = None;
        }
        if self.brand.logo.as_ref().is_some_and(|d| gone("brand.logo", d)) {
            self.brand.logo = None;
        }
        if matches!(&self.brand.tab_icon, Some(super::ornaments::TabIcon::Drawing(d)) if gone("brand.tab_icon", d)) || (self.brand.logo.is_none() && self.brand.tab_icon == Some(super::ornaments::TabIcon::Logo)) {
            self.brand.tab_icon = None;
        }
    }

    /// Names of the assets any background draws: those are measured for the dimming.
    pub fn background_asset_names(&self) -> Vec<&str> {
        let mut v = self.backgrounds.asset_names();
        v.extend(super::surfaces::background_asset_names(&self.surfaces, &self.modes));
        v.extend(super::moods::background_asset_names(&self.moods));
        v
    }

    /// Names of the assets the theme uses.
    pub fn used_assets(&self) -> Vec<&str> {
        let mut v = vec![];
        if let Some(e) = &self.hero.emblem {
            for l in &e.layers {
                if let LayerSrc::Asset(n) = &l.src {
                    v.push(n.as_str());
                }
                v.extend(l.frames.iter().map(String::as_str));
            }
        }
        if let Some(LayerSrc::Asset(n)) = &self.hero.divider {
            v.push(n.as_str());
        }
        v.extend(self.backgrounds.asset_names());
        v.extend(super::surfaces::used_assets(&self.surfaces, &self.modes));
        v.extend(super::moods::used_assets(&self.moods));
        v.extend(self.used_fonts());
        let o = &self.ornaments;
        let skin = [o.frame.as_ref().map(|f| &f.src), o.divider.as_ref(), o.heading.as_ref().map(|h| &h.src), o.bullet.as_ref(), self.brand.logo.as_ref(), self.brand.tab_source()];
        v.extend(skin.into_iter().flatten().filter_map(|s| match s {
            LayerSrc::Asset(n) => Some(n.as_str()),
            LayerSrc::Builtin(_) => None,
        }));
        v
    }
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn anim_value(a: &Anim) -> Value {
    let mut m = json!({"name": a.name.word(), "seconds": r3(a.seconds), "direction": if a.reverse { "reverse" } else { "normal" }});
    match a.name {
        AnimName::Sway => m["degrees"] = json!(r3(a.degrees)),
        AnimName::Tick => m["steps"] = json!(a.steps),
        AnimName::Fade => {
            m["from"] = json!(r3(a.from));
            m["to"] = json!(r3(a.to));
        }
        _ => {}
    }
    m
}

pub(super) fn hero_value(h: &Hero) -> Option<Value> {
    let mut m = Map::new();
    if let Some(v) = h.min_height {
        m.insert("min_height".into(), json!(v));
    }
    if let Some(e) = &h.emblem {
        let mut em = Map::new();
        em.insert("place".into(), json!(e.place.word()));
        em.insert("size".into(), json!(e.size));
        em.insert("size_phone".into(), json!(e.size_phone));
        if let Some(g) = &e.glow {
            let mut gm = Map::new();
            if let Some(c) = &g.color {
                gm.insert("color".into(), json!(c));
            }
            gm.insert("size".into(), json!(r3(g.size)));
            gm.insert("strength".into(), json!(r3(g.strength)));
            if let Some(a) = &g.animate {
                gm.insert("animate".into(), anim_value(a));
            }
            em.insert("glow".into(), Value::Object(gm));
        }
        let layers: Vec<Value> = e
            .layers
            .iter()
            .map(|l| {
                let mut lm = Map::new();
                if l.frames.is_empty() {
                    match &l.src {
                        LayerSrc::Asset(n) => lm.insert("asset".into(), json!(n)),
                        LayerSrc::Builtin(n) => lm.insert("builtin".into(), json!(n)),
                    };
                } else {
                    lm.insert("frames".into(), json!(l.frames));
                    lm.insert("seconds".into(), json!(r3(l.round)));
                }
                lm.insert("opacity".into(), json!(r3(l.opacity)));
                lm.insert("scale".into(), json!(r3(l.scale)));
                lm.insert("blend".into(), json!(l.blend));
                if let Some(t) = &l.tint {
                    lm.insert("tint".into(), json!(t));
                }
                // one animation keeps the form older files and rows have
                match l.animate.as_slice() {
                    [] => {}
                    [a] => {
                        lm.insert("animate".into(), anim_value(a));
                    }
                    more => {
                        lm.insert("animate".into(), Value::Array(more.iter().map(anim_value).collect()));
                    }
                }
                for (k, v) in [("x", l.x), ("y", l.y), ("turn", l.turn), ("delay", l.delay)] {
                    if v != 0.0 {
                        lm.insert(k.into(), json!(r3(v)));
                    }
                }
                Value::Object(lm)
            })
            .collect();
        em.insert("layers".into(), Value::Array(layers));
        m.insert("emblem".into(), Value::Object(em));
    }
    if let Some(t) = &h.title {
        m.insert("title".into(), super::title::title_value(t));
    }
    if let Some(s) = &h.subtitle {
        m.insert("subtitle".into(), super::title::subtitle_value(s));
    }
    match &h.divider {
        Some(LayerSrc::Builtin(n)) => {
            m.insert("divider".into(), json!({"builtin": n}));
        }
        Some(LayerSrc::Asset(n)) => {
            m.insert("divider".into(), json!({"asset": n}));
        }
        None => {}
    }
    if h.wide {
        m.insert("wide".into(), json!(true));
    }
    (!m.is_empty()).then(|| Value::Object(m))
}

struct Res {
    hex: regex::Regex,
    font: regex::Regex,
    ls: regex::Regex,
    asset_name: regex::Regex,
    stored_url: regex::Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| Res {
        hex: regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").unwrap(),
        font: regex::Regex::new(r"^[A-Za-z0-9 ,'\-]{1,120}$").unwrap(),
        ls: regex::Regex::new(r"^(-?\d*\.?\d+)(em|rem|px)$|^normal$").unwrap(),
        asset_name: regex::Regex::new(r"^[a-z0-9_-]{1,40}$").unwrap(),
        stored_url: regex::Regex::new(r"^/uploads/themes/\d{1,15}/[0-9a-f]{32}\.(svg|png|jpg|webp|gif|avif|woff2|ttf|otf)$").unwrap(),
    })
}

/// The address of a stored theme asset, as the row may hold it.
pub fn is_stored_url(s: &str) -> bool {
    res().stored_url.is_match(s)
}

/// A colour the theme may use (`#rgb` / `#rrggbb`), as text.
pub fn is_hex(s: &str) -> bool {
    res().hex.is_match(s)
}

pub(super) struct P {
    notes: Vec<Note>,
}

impl P {
    pub(super) fn new() -> P {
        P { notes: vec![] }
    }
    pub(super) fn into_notes(self) -> Vec<Note> {
        self.notes
    }
    pub(super) fn push(&mut self, n: Note) {
        match self.notes.len() {
            len if len < THEME_NOTES_MAX => self.notes.push(n),
            THEME_NOTES_MAX => self.notes.push(Note { path: String::new(), level: Level::Info, text: format!("Only the first {THEME_NOTES_MAX} notes are shown.") }),
            _ => {}
        }
    }
    pub(super) fn note(&mut self, path: &str, level: Level, text: impl Into<String>) {
        self.push(Note { path: path.to_string(), level, text: text.into() });
    }
    pub(super) fn dropped(&mut self, path: &str, text: impl Into<String>) {
        self.note(path, Level::Dropped, text);
    }

    /// A number in `lo..=hi`; outside is clamped with a note; a wrong type is dropped with a note.
    pub(super) fn num(&mut self, v: &Value, path: &str, lo: f64, hi: f64) -> Option<f64> {
        let Some(n) = v.as_f64() else {
            self.dropped(path, format!("`{path}` must be a number, it was not used"));
            return None;
        };
        if n < lo || n > hi {
            let used = n.clamp(lo, hi);
            self.note(path, Level::Changed, format!("`{path}` was {}, used {}", fmt_num(n), fmt_num(used)));
            return Some(used);
        }
        Some(n)
    }

    pub(super) fn hex(&mut self, v: &Value, path: &str) -> Option<String> {
        match v {
            Value::String(s) if is_hex(s.trim()) => Some(s.trim().to_string()),
            Value::String(s) => match super::colors::to_hex(s) {
                Some((hex, alpha)) => {
                    let lost = if alpha { "; its transparency is not used here" } else { "" };
                    self.note(path, Level::Changed, format!("`{path}` was written as {}, stored as {hex}{lost}", s.trim().chars().take(40).collect::<String>().replace(['<', '>', '{', '}', '\\'], "?")));
                    Some(hex)
                }
                None => {
                    self.dropped(path, format!("`{path}` is not a colour like #c8a24a, it was not used"));
                    None
                }
            },
            _ => {
                self.dropped(path, format!("`{path}` must be text like \"#c8a24a\", it was not used"));
                None
            }
        }
    }

    pub(super) fn word<'a>(&mut self, v: &'a Value, path: &str, allowed: &[&str]) -> Option<&'a str> {
        match v.as_str().map(str::trim) {
            Some(w) if allowed.contains(&w) => Some(w),
            _ => {
                self.dropped(path, format!("`{path}` must be one of: {}", allowed.join(", ")));
                None
            }
        }
    }

    pub(super) fn anim(&mut self, v: &Value, path: &str) -> Option<Anim> {
        let Some(o) = v.as_object() else {
            self.dropped(path, format!("`{path}` must be an object like {{\"name\": \"rotate\", \"seconds\": 60}}"));
            return None;
        };
        self.unknown_keys(o, path, &["name", "seconds", "direction", "degrees", "steps", "from", "to"]);
        let name = o.get("name").and_then(|n| n.as_str()).and_then(AnimName::from_word);
        let Some(name) = name else {
            self.dropped(&format!("{path}.name"), format!("an animation needs a `name`: {ANIM_WORDS}"));
            return None;
        };
        let (def, lo, hi) = name.seconds();
        let seconds = match o.get("seconds") {
            Some(s) => self.num(s, &format!("{path}.seconds"), lo, hi).unwrap_or(def),
            None => def,
        };
        let reverse = match o.get("direction") {
            None => false,
            Some(d) => self.word(d, &format!("{path}.direction"), &["normal", "reverse"]) == Some("reverse"),
        };
        let own = |p: &mut Self, key: &str, wanted: AnimName, (def, lo, hi): (f64, f64, f64)| match o.get(key) {
            Some(v) if name == wanted => p.num(v, &format!("{path}.{key}"), lo, hi).unwrap_or(def),
            Some(_) => {
                p.dropped(&format!("{path}.{key}"), format!("`{key}` only means something for `{}`, it was ignored", wanted.word()));
                def
            }
            None => def,
        };
        let degrees = own(self, "degrees", AnimName::Sway, SWAY_DEGREES);
        let steps = own(self, "steps", AnimName::Tick, TICK_STEPS).round() as u32;
        let from = own(self, "from", AnimName::Fade, (FADE_FROM_DEFAULT, 0.0, 1.0));
        let to = own(self, "to", AnimName::Fade, (FADE_TO_DEFAULT, 0.0, 1.0));
        Some(Anim { name, seconds, reverse, degrees, steps, from, to })
    }

    /// A layer's `animate`: one animation, or a list of up to two that move different things.
    fn anims(&mut self, v: &Value, path: &str) -> Vec<Anim> {
        let Value::Array(list) = v else { return self.anim(v, path).into_iter().collect() };
        if list.len() > LAYER_ANIMATIONS_MAX {
            self.note(path, Level::Changed, format!("`{path}` had {} animations, used the first {LAYER_ANIMATIONS_MAX}", list.len()));
        }
        let mut out: Vec<Anim> = vec![];
        for (i, a) in list.iter().take(LAYER_ANIMATIONS_MAX).enumerate() {
            let p = format!("{path}[{i}]");
            let Some(a) = self.anim(a, &p) else { continue };
            let clash = out.iter().find_map(|b| a.name.properties().iter().find(|x| b.name.properties().contains(x)).map(|x| (b.name.word(), *x)));
            match clash {
                Some((other, prop)) => self.dropped(&p, format!("`{p}` ({}) and `{other}` both move `{prop}`, so the second was not used", a.name.word())),
                None => out.push(a),
            }
        }
        out
    }

    pub(super) fn unknown_keys(&mut self, o: &Map<String, Value>, path: &str, known: &[&str]) {
        for k in o.keys() {
            if self.notes.len() > THEME_NOTES_MAX {
                break;
            }
            if !known.contains(&k.as_str()) {
                // a key from a file may be as long as the file: the note shows its start
                let shown: String = k.chars().take(40).collect();
                let p = if path.is_empty() { shown } else { format!("{path}.{shown}") };
                let hint = super::aliases::did_you_mean(k, known).map_or(String::new(), |g| format!(" Did you mean `{g}`?"));
                self.dropped(&p, format!("`{p}` is not a theme setting, it was ignored.{hint}"));
            }
        }
    }
}

pub fn fmt_num(n: f64) -> String {
    let s = format!("{:.3}", n);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

const V1_COLOURS: [&str; 11] = ["accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color"];
const V1_FONTS: [&str; 3] = ["font", "font_heading", "font_display"];
/// Every top-level setting a theme file may have; `docs/WORLD_THEMES.md` lists the same (a test compares them). `extends` and `palette` are expanded before
/// these are read.
pub const TOP_KEYS: [&str; 28] = [
    "accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color", "font", "font_heading", "font_display",
    "google_fonts_url", "hero_letter_spacing", "hero_graphic", "name", "v", "hero", "assets", "backgrounds", "ambience", "shape", "areas", "kinds", "ornaments", "brand",
];
/// The settings of a whole look beyond one side of it.
pub const LOOK_KEYS: [&str; 3] = ["surfaces", "modes", "moods"];
/// Settings a later version of the plan adds; named so an early file says so instead of "not a setting".
const LATER_KEYS: [&str; 1] = ["extra"];

/// Is a value "empty" the way the old importer read it (`str(v or "")`): absent, null, false, 0, "", [] or {}.
fn falsy(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Null) | Some(Value::Bool(false)))
        || matches!(v, Some(Value::String(s)) if s.trim().is_empty())
        || matches!(v, Some(Value::Array(a)) if a.is_empty())
        || matches!(v, Some(Value::Object(o)) if o.is_empty())
        || matches!(v, Some(Value::Number(n)) if n.as_f64() == Some(0.0))
}

/// Reads a theme file (or a stored row). Never fails: whatever cannot be used is dropped and named in the notes.
pub fn parse(data: &Map<String, Value>, source: Source) -> (Theme, Vec<Note>) {
    parse_with(data, source, &[])
}

/// [`parse`], for the editor (TH-25): an asset of a file written as `{"type": …, "stored": true}` is the one of that name in `kept`, which the server
/// built from this world's own draft and theme. A file cannot name a stored file itself, so it cannot reach another world's.
pub fn parse_with(data: &Map<String, Value>, source: Source, kept: &[(String, AssetSrc)]) -> (Theme, Vec<Note>) {
    let mut p = P { notes: vec![] };
    let mut t = Theme::default();
    let r = res();
    let known: Vec<&str> = TOP_KEYS.iter().chain(LOOK_KEYS.iter()).copied().chain([super::moods::MOOD_ON]).collect();
    let rewritten;
    let data = if source == Source::File {
        let mut own = data.clone();
        // TH-24: `palette` with a seed makes the colours; without one it is another name for the colours themselves (aliases)
        let seeded = own.get("palette").is_some_and(|v| v.is_string() || v.get("seed").is_some());
        let palette = seeded.then(|| own.shift_remove("palette")).flatten();
        super::aliases::apply(&mut own, &known, &mut p.notes);
        if let Some(made) = palette.and_then(|v| super::palette::read(&mut p, &v)) {
            for (k, v) in made {
                if falsy(own.get(k)) {
                    own.insert(k.to_string(), Value::String(v));
                }
            }
        }
        extend(&mut own, &mut p);
        rewritten = own;
        &rewritten
    } else {
        data
    };

    for k in V1_COLOURS {
        let v = data.get(k);
        if falsy(v) {
            continue;
        }
        if let Some(h) = p.hex(v.unwrap(), k) {
            t.flat.insert(k.into(), Value::String(h));
        }
    }
    for k in V1_FONTS {
        let v = data.get(k);
        if falsy(v) {
            continue;
        }
        match v.unwrap().as_str().map(str::trim) {
            Some(s) if r.font.is_match(s) => {
                t.flat.insert(k.into(), Value::String(s.to_string()));
            }
            Some(_) => p.dropped(k, format!("`{k}` may hold only letters, digits, spaces, commas, quotes and hyphens (up to 120), it was not used")),
            None => p.dropped(k, format!("`{k}` must be text, it was not used")),
        }
    }
    // TH-08: fonts are served by this server. A Google address is read for the names it asks for and then not used; a stored row that still has one (made
    // before this) is left as it is and simply never linked.
    if let Some(v) = data.get("google_fonts_url").filter(|v| source == Source::File && !falsy(Some(v))) {
        let names = v.as_str().map(super::fonts::google_families).unwrap_or_default();
        let (here, missing): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| super::fonts::family(n).is_some());
        let list = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
        let mut text = "`google_fonts_url` is not used: fonts come from this server and no other site is asked".to_string();
        if !here.is_empty() {
            text.push_str(&format!(". This server has: {}", list(&here)));
        }
        if !missing.is_empty() {
            text.push_str(&format!(". It does not have: {} (put the font file in `assets` to use it)", list(&missing)));
        }
        p.dropped("google_fonts_url", text);
    }
    if let Some(v) = data.get("hero_letter_spacing").filter(|v| !falsy(Some(v))) {
        match v.as_str().map(str::trim) {
            Some(s) if r.ls.is_match(s) => {
                let caps = r.ls.captures(s).unwrap();
                if let (Some(n), Some(unit)) = (caps.get(1), caps.get(2)) {
                    let (lo, hi) = if unit.as_str() == "px" { LETTER_SPACING_PX_RANGE } else { LETTER_SPACING_EM_RANGE };
                    let x: f64 = n.as_str().parse().unwrap_or(0.0);
                    if x < lo || x > hi {
                        let used = format!("{}{}", fmt_num(x.clamp(lo, hi)), unit.as_str());
                        p.note("hero_letter_spacing", Level::Changed, format!("`hero_letter_spacing` was {s}, used {used}"));
                        t.flat.insert("hero_letter_spacing".into(), Value::String(used));
                    } else {
                        t.flat.insert("hero_letter_spacing".into(), Value::String(s.to_string()));
                    }
                } else {
                    t.flat.insert("hero_letter_spacing".into(), Value::String(s.to_string()));
                }
            }
            _ => p.dropped("hero_letter_spacing", "`hero_letter_spacing` must be a number with em, rem or px (for example -0.02em), or normal; it was not used"),
        }
    }
    if let Some(v) = data.get("hero_graphic").filter(|v| !falsy(Some(v))) {
        match v.as_str().map(str::trim) {
            Some(s) if s.is_ascii() && ["moon", "circle", "none"].contains(&s.to_ascii_lowercase().as_str()) => {
                t.flat.insert("hero_graphic".into(), Value::String(s.to_ascii_lowercase()));
            }
            _ => p.dropped("hero_graphic", "`hero_graphic` must be moon, circle or none (use `hero.emblem` for more), it was not used"),
        }
    }
    if let Some(v) = data.get("name").filter(|v| !falsy(Some(v))) {
        match v.as_str() {
            Some(s) => {
                let clean: String = s.chars().filter(|c| !c.is_control()).map(|c| if matches!(c, '<' | '>' | '{' | '}' | '\\') { ' ' } else { c }).collect();
                let clean = clean.trim();
                if !clean.is_empty() {
                    let cut: String = clean.chars().take(NAME_MAX_CHARS).collect();
                    if cut.chars().count() < clean.chars().count() {
                        p.note("name", Level::Changed, format!("`name` was longer than {NAME_MAX_CHARS} characters, it was cut"));
                    }
                    t.flat.insert("name".into(), Value::String(cut));
                }
            }
            None => p.dropped("name", "`name` must be text, it was not used"),
        }
    }

    // ---- v2 ----
    match data.get("v") {
        None | Some(Value::Null) => {}
        Some(v) => match v.as_u64() {
            Some(n) if n <= 2 => {}
            Some(n) => {
                t.newer = true;
                p.note("v", Level::Info, format!("this file is theme version {n}; this server knows version 2 and used what it understands"));
            }
            None => p.dropped("v", "`v` must be a whole number"),
        },
    }
    if let Some(v) = data.get("assets").filter(|v| !falsy(Some(v))) {
        parse_assets(&mut p, &mut t, v, source, kept);
    }
    if let Some(v) = data.get("hero").filter(|v| !falsy(Some(v))) {
        parse_hero(&mut p, &mut t, v);
    }
    if let Some(v) = data.get("ambience").filter(|v| !falsy(Some(v))) {
        t.ambience = super::ambience::parse(&mut p, v);
    }
    if let Some(v) = data.get("backgrounds").filter(|v| !falsy(Some(v))) {
        t.backgrounds = super::background::parse(&mut p, v, &|a| res().asset_name.is_match(a));
    }
    if let Some(v) = data.get("shape").filter(|v| !falsy(Some(v))) {
        t.skin.shape = super::areas::parse_shape(&mut p, v);
    }
    if let Some(v) = data.get("areas").filter(|v| !falsy(Some(v))) {
        t.skin.areas = super::areas::parse_areas(&mut p, v);
    }
    if let Some(v) = data.get("kinds").filter(|v| !falsy(Some(v))) {
        t.skin.kinds = super::areas::parse_kinds(&mut p, v);
    }
    let asset_ok = |a: &str| res().asset_name.is_match(a);
    if let Some(v) = data.get("ornaments").filter(|v| !falsy(Some(v))) {
        t.ornaments = super::ornaments::parse_ornaments(&mut p, v, &asset_ok);
    }
    if let Some(v) = data.get("brand").filter(|v| !falsy(Some(v))) {
        t.brand = super::ornaments::parse_brand(&mut p, v, &asset_ok);
    }
    if let Some(v) = data.get("surfaces").filter(|v| !falsy(Some(v))) {
        t.surfaces = super::surfaces::parse_surfaces(&mut p, v, &asset_ok);
    }
    if let Some(v) = data.get("modes").filter(|v| !falsy(Some(v))) {
        t.modes = super::surfaces::parse_modes(&mut p, v, &asset_ok);
    }
    if let Some(v) = data.get("moods").filter(|v| !falsy(Some(v))) {
        t.moods = super::moods::parse(&mut p, v, &asset_ok);
    }
    t.prune(&mut p.notes);

    for k in data.keys() {
        if known.contains(&k.as_str()) {
            continue;
        }
        if LATER_KEYS.contains(&k.as_str()) {
            p.dropped(k, format!("`{k}` is not supported by this version of the server, it was ignored"));
        } else {
            let hint = super::aliases::did_you_mean(k, &known).map_or(String::new(), |g| format!(" Did you mean `{g}`?"));
            p.dropped(k, format!("`{k}` is not a theme setting, it was ignored.{hint}"));
        }
    }
    (t, p.notes)
}

/// `"extends": "<preset>"`: the file starts from a theme that ships with the app and changes it. What is stored is the complete theme, with no link back.
fn extend(data: &mut Map<String, Value>, p: &mut P) {
    let Some(v) = data.shift_remove("extends") else { return };
    let presets = nd_render::app::data().get("theme_presets_clean").and_then(Value::as_array).cloned().unwrap_or_default();
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_ascii_lowercase();
    let wanted = v.as_str().map(squash).unwrap_or_default();
    let found = presets.iter().find(|pair| pair.get(0).and_then(Value::as_str).is_some_and(|k| !wanted.is_empty() && squash(k) == wanted));
    let Some(pairs) = found.and_then(|f| f.get(1)).and_then(Value::as_array) else {
        let names: Vec<&str> = presets.iter().filter_map(|pair| pair.get(0).and_then(Value::as_str)).collect();
        p.dropped("extends", format!("`extends` must be one of: {}; it was ignored", names.join(", ")));
        return;
    };
    for pair in pairs {
        if let (Some(k), Some(v)) = (pair.get(0).and_then(Value::as_str), pair.get(1)) {
            if k != "google_fonts_url" && !data.contains_key(k) {
                data.insert(k.to_string(), v.clone());
            }
        }
    }
    p.note("extends", Level::Info, "the theme starts from the shipped one and changes what the file says");
}

fn parse_assets(p: &mut P, t: &mut Theme, v: &Value, source: Source, kept: &[(String, AssetSrc)]) {
    let Some(o) = v.as_object() else {
        p.dropped("assets", "`assets` must be an object of named drawings and pictures");
        return;
    };
    for (name, a) in o {
        let path = format!("assets.{name}");
        if t.assets.len() >= THEME_ASSETS_MAX {
            p.dropped(&path, format!("a theme holds at most {THEME_ASSETS_MAX} assets, \"{name}\" and the ones after it were not used"));
            break;
        }
        if !res().asset_name.is_match(name) {
            p.dropped(&path, format!("an asset name is 1-{ASSET_NAME_MAX_CHARS} characters of a-z, 0-9, _ and -; \"{}\" was not used", name.chars().take(40).collect::<String>().replace(['<', '>', '{', '}', '\\'], "?")));
            continue;
        }
        let Some(ao) = a.as_object() else {
            p.dropped(&path, format!("`{path}` must be an object with a `type`"));
            continue;
        };
        let ty = ao.get("type").and_then(|x| x.as_str()).unwrap_or("");
        if source == Source::File && ao.get("stored").and_then(Value::as_bool) == Some(true) {
            match kept.iter().find(|(n, _)| n == name) {
                Some((_, s)) => t.assets.push((name.clone(), s.clone())),
                None => p.dropped(&path, format!("the file of \"{name}\" is not kept any more; add it again")),
            }
            continue;
        }
        let src = match (source, ty) {
            (Source::Stored, "svg" | "image" | "font") => {
                let (id, url) = (ao.get("id").and_then(|x| x.as_i64()), ao.get("url").and_then(|x| x.as_str()));
                match (id, url) {
                    (Some(id), Some(url)) if res().stored_url.is_match(url) => {
                        let ends = ao.get("lum").and_then(Value::as_array).and_then(|a| {
                            let n = |i: usize| a.get(i).and_then(Value::as_f64);
                            Some(super::assets::Ends { lo: n(0)?.clamp(0.0, 1.0), hi: n(1)?.clamp(0.0, 1.0), opaque: n(2)? == 1.0 })
                        });
                        Some(AssetSrc::Stored { id, kind: ty.to_string(), url: url.to_string(), ends, cyrillic: ao.get("cyrillic").and_then(Value::as_bool).unwrap_or(false) })
                    }
                    _ => {
                        p.dropped(&path, format!("`{path}` is not a stored asset"));
                        None
                    }
                }
            }
            (Source::File, "svg") => match ao.get("svg").and_then(|x| x.as_str()) {
                Some(s) if s.len() <= THEME_SVG_MAX_BYTES => Some(AssetSrc::InlineSvg(s.to_string())),
                Some(_) => {
                    p.dropped(&path, format!("the drawing \"{name}\" is larger than {} KiB, it was not used", THEME_SVG_MAX_BYTES / 1024));
                    None
                }
                None => {
                    p.dropped(&path, format!("`{path}` of type svg needs the drawing as text in `svg`"));
                    None
                }
            },
            (Source::File, "image") => match ao.get("data").and_then(|x| x.as_str()) {
                Some(d) => {
                    use base64::Engine;
                    let cleaned: String = d.split_once(',').filter(|(h, _)| h.starts_with("data:")).map_or(d, |(_, b)| b).chars().filter(|c| !c.is_whitespace()).collect();
                    match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
                        Ok(b) if b.len() <= THEME_IMAGE_MAX_BYTES => Some(AssetSrc::InlineImage(b)),
                        Ok(_) => {
                            p.dropped(&path, format!("the picture \"{name}\" is larger than {} MiB, it was not used", THEME_IMAGE_MAX_BYTES / (1024 * 1024)));
                            None
                        }
                        Err(_) => {
                            p.dropped(&path, format!("`{path}.data` is not valid base64"));
                            None
                        }
                    }
                }
                None => {
                    p.dropped(&path, format!("`{path}` of type image needs the picture as base64 text in `data`"));
                    None
                }
            },
            (Source::File, "font") => match ao.get("data").and_then(|x| x.as_str()) {
                Some(d) => {
                    use base64::Engine;
                    let cleaned: String = d.split_once(',').filter(|(h, _)| h.starts_with("data:")).map_or(d, |(_, b)| b).chars().filter(|c| !c.is_whitespace()).collect();
                    match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
                        Ok(_) if t.assets.iter().filter(|(_, s)| s.is_font()).count() >= THEME_FONTS_MAX => {
                            p.dropped(&path, format!("a theme holds at most {THEME_FONTS_MAX} fonts, \"{name}\" was not used"));
                            None
                        }
                        Ok(b) if b.len() <= THEME_FONT_MAX_BYTES => Some(AssetSrc::InlineFont(b)),
                        Ok(_) => {
                            p.dropped(&path, format!("the font \"{name}\" is larger than {} KiB, it was not used", THEME_FONT_MAX_BYTES / 1024));
                            None
                        }
                        Err(_) => {
                            p.dropped(&path, format!("`{path}.data` is not valid base64"));
                            None
                        }
                    }
                }
                None => {
                    p.dropped(&path, format!("`{path}` of type font needs the file as base64 text in `data`"));
                    None
                }
            },
            _ => {
                p.dropped(&path, format!("`{path}.type` must be svg, image or font"));
                None
            }
        };
        if let Some(s) = src {
            t.assets.push((name.clone(), s));
        }
    }
}

pub(super) fn parse_hero(p: &mut P, t: &mut Theme, v: &Value) {
    let Some(o) = v.as_object() else {
        p.dropped("hero", "`hero` must be an object");
        return;
    };
    p.unknown_keys(o, "hero", &["min_height", "emblem", "title", "subtitle", "divider", "wide"]);
    if let Some(v) = o.get("title").filter(|v| !falsy(Some(v))) {
        t.hero.title = super::title::parse_title(p, v);
    }
    if let Some(v) = o.get("subtitle").filter(|v| !falsy(Some(v))) {
        t.hero.subtitle = super::title::parse_subtitle(p, v);
    }
    if let Some(v) = o.get("divider").filter(|v| !falsy(Some(v))) {
        t.hero.divider = super::title::parse_divider(p, v, &|a| res().asset_name.is_match(a));
    }
    match o.get("wide") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => t.hero.wide = *b,
        Some(_) => p.dropped("hero.wide", "`hero.wide` must be true or false"),
    }
    if let Some(mh) = o.get("min_height") {
        if let Some(n) = p.num(mh, "hero.min_height", 0.0, f64::from(HERO_MIN_HEIGHT_MAX)) {
            t.hero.min_height = Some(n.round() as u32);
        }
    }
    let Some(ev) = o.get("emblem").filter(|v| !falsy(Some(v))) else { return };
    let Some(eo) = ev.as_object() else {
        p.dropped("hero.emblem", "`hero.emblem` must be an object");
        return;
    };
    p.unknown_keys(eo, "hero.emblem", &["place", "size", "size_phone", "glow", "layers"]);
    let place = match eo.get("place") {
        None => Place::Above,
        Some(w) => p.word(w, "hero.emblem.place", &["above", "around_title", "behind", "left", "right"]).and_then(Place::from_word).unwrap_or(Place::Above),
    };
    let size = match eo.get("size") {
        Some(s) => p.num(s, "hero.emblem.size", f64::from(EMBLEM_SIZE_RANGE.0), f64::from(EMBLEM_SIZE_RANGE.1)).map_or(EMBLEM_SIZE_DEFAULT, |n| n.round() as u32),
        None => EMBLEM_SIZE_DEFAULT,
    };
    let size_phone = match eo.get("size_phone") {
        Some(s) => p.num(s, "hero.emblem.size_phone", f64::from(EMBLEM_SIZE_PHONE_RANGE.0), f64::from(EMBLEM_SIZE_PHONE_RANGE.1)).map_or(EMBLEM_SIZE_PHONE_DEFAULT, |n| n.round() as u32),
        None => EMBLEM_SIZE_PHONE_DEFAULT.min(size),
    };
    let glow = eo.get("glow").filter(|v| !falsy(Some(v))).and_then(|g| parse_glow(p, g));
    let mut layers = vec![];
    match eo.get("layers") {
        Some(Value::Array(arr)) => {
            if arr.len() > THEME_EMBLEM_LAYERS_MAX {
                p.note("hero.emblem.layers", Level::Changed, format!("`hero.emblem.layers` had {} layers, used the first {THEME_EMBLEM_LAYERS_MAX}", arr.len()));
            }
            for (i, l) in arr.iter().take(THEME_EMBLEM_LAYERS_MAX).enumerate() {
                if let Some(layer) = parse_layer(p, l, i) {
                    layers.push(layer);
                }
            }
        }
        Some(_) => p.dropped("hero.emblem.layers", "`hero.emblem.layers` must be a list"),
        None => p.dropped("hero.emblem.layers", "an emblem needs `layers` (a list of one to four drawings)"),
    }
    if layers.is_empty() {
        p.dropped("hero.emblem", "the emblem has no usable layer, it was not used");
        return;
    }
    let emblem = Emblem { place, size, size_phone, glow, layers };
    if let Some(title) = &t.hero.title {
        if place == Place::AroundTitle && (title.align.is_some() || title.place.is_some()) {
            p.note("hero.title", Level::Info, "`align` and `place` do nothing while the title sits inside the emblem (`around_title`)");
        }
    }
    // TH-17 c: a hero around or behind its emblem is never lower than what the emblem shows
    if let (true, Some(min)) = (matches!(place, Place::AroundTitle | Place::Behind), t.hero.min_height) {
        let need = emblem.extent_px();
        if min < need {
            p.note("hero.min_height", Level::Changed, format!("`hero.min_height` was {min}, used {need} so that the emblem is not cut off"));
            t.hero.min_height = Some(need);
        }
    }
    t.hero.emblem = Some(emblem);
}

fn parse_glow(p: &mut P, v: &Value) -> Option<Glow> {
    let Some(o) = v.as_object() else {
        p.dropped("hero.emblem.glow", "`hero.emblem.glow` must be an object");
        return None;
    };
    p.unknown_keys(o, "hero.emblem.glow", &["color", "size", "strength", "animate"]);
    let color = o.get("color").and_then(|c| p.hex(c, "hero.emblem.glow.color"));
    let size = o.get("size").and_then(|s| p.num(s, "hero.emblem.glow.size", GLOW_SIZE_RANGE.0, GLOW_SIZE_RANGE.1)).unwrap_or(GLOW_SIZE_DEFAULT);
    let strength = o.get("strength").and_then(|s| p.num(s, "hero.emblem.glow.strength", 0.0, 1.0)).unwrap_or(GLOW_STRENGTH_DEFAULT);
    let animate = o.get("animate").filter(|v| !falsy(Some(v))).and_then(|a| p.anim(a, "hero.emblem.glow.animate"));
    Some(Glow { color, size, strength, animate })
}

fn parse_layer(p: &mut P, v: &Value, i: usize) -> Option<Layer> {
    let path = format!("hero.emblem.layers[{i}]");
    let Some(o) = v.as_object() else {
        p.dropped(&path, format!("`{path}` must be an object with an `asset` or a `builtin`"));
        return None;
    };
    p.unknown_keys(o, &path, &["asset", "builtin", "opacity", "scale", "blend", "tint", "animate", "x", "y", "turn", "delay", "frames", "seconds"]);
    let mut frames: Vec<String> = Vec::new();
    let mut round = 0.0;
    if let Some(v) = o.get("frames").filter(|v| !falsy(Some(v))) {
        let given = v.as_array().map(Vec::as_slice).unwrap_or_default();
        frames = given.iter().filter_map(Value::as_str).filter(|a| res().asset_name.is_match(a)).map(str::to_string).collect();
        if frames.len() < given.len() || frames.len() > THEME_FRAMES_MAX {
            frames.truncate(THEME_FRAMES_MAX);
            p.note(&format!("{path}.frames"), Level::Changed, format!("`frames` takes up to {THEME_FRAMES_MAX} names from `assets`; the rest was left out"));
        }
        if frames.is_empty() {
            p.dropped(&path, "`frames` must be a list of names from `assets`; the layer was dropped");
            return None;
        }
        let (lo, hi) = THEME_FRAMES_SECONDS;
        round = o.get("seconds").and_then(|x| p.num(x, &format!("{path}.seconds"), lo, hi)).unwrap_or((6.0 * frames.len() as f64).clamp(lo, hi));
        let shortest = THEME_FRAME_MIN_SECONDS * frames.len() as f64;
        if round < shortest {
            p.note(&format!("{path}.seconds"), Level::Changed, format!("`frames` change at most twice a second: the round was made {} seconds", fmt_num(shortest)));
            round = shortest;
        }
        if o.contains_key("asset") || o.contains_key("builtin") || o.contains_key("tint") {
            p.note(&path, Level::Changed, "a layer with `frames` takes its pictures from the list only: `asset`, `builtin` and `tint` were not used");
        }
    }
    let src = match (o.get("asset").and_then(|x| x.as_str()), o.get("builtin").and_then(|x| x.as_str())) {
        _ if !frames.is_empty() => LayerSrc::Asset(frames[0].clone()),
        (Some(a), None) if res().asset_name.is_match(a) => LayerSrc::Asset(a.to_string()),
        (None, Some(b)) if BUILTIN_EMBLEMS.contains(&b) => LayerSrc::Builtin(b.to_string()),
        (None, Some(_)) => {
            p.dropped(&path, format!("`builtin` must be one of: {}; the layer was dropped", BUILTIN_EMBLEMS.join(", ")));
            return None;
        }
        (Some(_), Some(_)) => {
            p.dropped(&path, "a layer has an `asset` or a `builtin`, not both; the layer was dropped");
            return None;
        }
        _ => {
            p.dropped(&path, "a layer needs an `asset` (a name in `assets`) or a `builtin`; the layer was dropped");
            return None;
        }
    };
    let opacity = o.get("opacity").and_then(|x| p.num(x, &format!("{path}.opacity"), 0.0, 1.0)).unwrap_or(1.0);
    let scale = o.get("scale").and_then(|x| p.num(x, &format!("{path}.scale"), LAYER_SCALE_RANGE.0, LAYER_SCALE_RANGE.1)).unwrap_or(1.0);
    let blend = match o.get("blend") {
        None => "normal",
        Some(b) => {
            match p.word(b, &format!("{path}.blend"), &BLENDS) {
                Some(w) => BLENDS.iter().copied().find(|x| *x == w).unwrap_or("normal"),
                None => "normal",
            }
        }
    };
    let tint = o.get("tint").filter(|v| !falsy(Some(v))).and_then(|c| p.hex(c, &format!("{path}.tint"))).filter(|_| frames.is_empty());
    let animate = o.get("animate").filter(|v| !falsy(Some(v))).map(|a| p.anims(a, &format!("{path}.animate"))).unwrap_or_default();
    let mut at = |key: &str, lo: f64, hi: f64| o.get(key).and_then(|v| p.num(v, &format!("{path}.{key}"), lo, hi)).unwrap_or(0.0);
    let x = at("x", -LAYER_OFFSET_MAX, LAYER_OFFSET_MAX);
    let y = at("y", -LAYER_OFFSET_MAX, LAYER_OFFSET_MAX);
    let turn = at("turn", 0.0, 360.0);
    let delay = at("delay", 0.0, LAYER_DELAY_MAX);
    Some(Layer { src, opacity, scale, blend, tint, animate, x, y, turn, delay, frames, round })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn parse_str(v: Value) -> (Theme, Vec<Note>) {
        parse(&obj(v), Source::File)
    }

    #[test]
    fn frames_never_change_faster_than_twice_a_second_and_the_notes_are_capped() {
        let names: Vec<String> = (0..24).map(|i| format!("f{i}")).collect();
        for (given, want) in [(json!(4), 12.0), (json!(30), 30.0), (json!(null), 144.0)] {
            let mut p = P::new();
            let layer = json!({"frames": names, "seconds": given});
            let layer = layer.as_object().unwrap().iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>();
            let l = parse_layer(&mut p, &Value::Object(layer), 0).unwrap();
            assert_eq!(l.round, want, "{given}");
            assert_eq!(p.into_notes().iter().any(|n| n.text.contains("twice a second")), given == json!(4), "{given}");
        }
        let many: Map<String, Value> = (0..5000).map(|i| (format!("nonsense{i}"), json!(1))).collect();
        let (_, notes) = parse(&many, Source::File);
        assert!(notes.len() <= THEME_NOTES_MAX + 20 && notes.iter().any(|n| n.text.starts_with("Only the first")), "{}", notes.len());
    }

    #[test]
    fn a_palette_fills_only_what_the_file_leaves_out_and_odd_values_are_dropped() {
        let (t, notes) = parse_str(json!({"palette": "#c43a2e"}));
        assert!(t.flat.contains_key("bg") && t.flat.contains_key("accent"), "{notes:?}");
        let (t, _) = parse_str(json!({"palette": {"seed": "#c43a2e", "base": "light"}, "background": "#000000"}));
        assert_eq!(t.flat["bg"], "#000000", "a key under another name wins too");
        // without a seed, `palette` is still another name for the colours
        let (t, _) = parse_str(json!({"palette": {"bg": "#010203"}}));
        assert_eq!(t.flat["bg"], "#010203");
        let long = "x".repeat(1_000_000);
        for odd in ["</style>", "}", "\\", "javascript:alert(1)", "\u{0}", long.as_str()] {
            for v in [json!({"palette": odd}), json!({"palette": {"seed": odd, "base": odd, "feel": odd}}), json!({"palette": {"seed": "#111111", "base": odd, "feel": odd, "x": odd}})] {
                let (t, notes) = parse_str(v);
                assert!(!notes.is_empty());
                let row = Value::Object(t.to_stored()).to_string();
                assert!(!row.contains("</style>") && !row.contains("javascript") && row.len() < 600, "{row}");
                assert!(notes.iter().all(|n| n.path.len() < 200 && n.text.len() < 600));
            }
        }
    }

    #[test]
    fn a_v1_file_gives_the_same_flat_keys_in_the_same_order() {
        let (t, notes) = parse_str(json!({"name": "Old", "accent": "#112233", "bg": "#0a0b0c", "font": "Georgia, serif", "hero_graphic": "Moon", "text": "#fff", "hero_glow_color": "#abc"}));
        assert!(notes.is_empty(), "{notes:?}");
        let keys: Vec<&str> = t.flat.keys().map(String::as_str).collect();
        assert_eq!(keys, ["accent", "bg", "text", "hero_glow_color", "font", "hero_graphic", "name"]);
        assert_eq!(t.flat["hero_graphic"], "moon");
        assert!(!t.has_v2());
        let stored = t.to_stored();
        assert!(!stored.contains_key("accent") && !stored.contains_key("v"), "a v1 row stays a v1 row");
    }

    #[test]
    fn a_wrong_type_drops_the_key_and_says_so_instead_of_refusing_the_file() {
        let (t, notes) = parse_str(json!({"name": 5, "bg": "#101010", "text": "reddish", "font": ["x"], "hero_graphic": "dragon", "hero_letter_spacing": "wide"}));
        assert_eq!(t.flat.len(), 1);
        for k in ["name", "text", "font", "hero_graphic", "hero_letter_spacing"] {
            assert!(notes.iter().any(|n| n.path == k && n.level == Level::Dropped), "{k}: {notes:?}");
        }
    }

    #[test]
    fn numbers_are_clamped_with_a_note_that_names_both_values() {
        let (t, notes) = parse_str(json!({"hero": {"min_height": 9000, "emblem": {"size": 5000, "size_phone": 1, "layers": [{"builtin": "moon", "opacity": 3, "scale": 0, "animate": {"name": "rotate", "seconds": 1}}]}}}));
        let e = t.hero.emblem.as_ref().unwrap();
        assert_eq!((t.hero.min_height, e.size, e.size_phone), (Some(720), 640, 48));
        assert_eq!((e.layers[0].opacity, e.layers[0].scale, e.layers[0].animate[0].seconds), (1.0, 0.1, 8.0));
        assert!(notes.iter().any(|n| n.text == "`hero.emblem.size` was 5000, used 640"), "{notes:?}");
        assert!(notes.iter().any(|n| n.text == "`hero.min_height` was 9000, used 720"), "{notes:?}");
    }

    #[test]
    fn the_limits_hold_at_the_edge() {
        let (t, notes) = parse_str(json!({"hero": {"min_height": 720, "emblem": {"size": 48, "size_phone": 360, "glow": {"size": 2, "strength": 1}, "layers": [{"builtin": "gear", "opacity": 0, "scale": 1.5}]}}}));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.hero.emblem.unwrap().layers.len(), 1);
    }

    #[test]
    fn unknown_words_layers_and_keys_are_named() {
        let (t, notes) = parse_str(json!({"hero": {"emblem": {"place": "sideways", "layers": [{"builtin": "nope"}, {"asset": "missing"}, {"builtin": "eye", "blend": "burn"}], "wobble": 1}}, "areas": {}, "zzz": 1, "extra": {"a": 1}}));
        let e = t.hero.emblem.unwrap();
        assert_eq!(e.place, Place::Above);
        assert_eq!(e.layers.len(), 1);
        assert_eq!(e.layers[0].blend, "normal");
        for p in ["hero.emblem.place", "hero.emblem.wobble", "zzz", "extra", "hero.emblem.layers"] {
            assert!(notes.iter().any(|n| n.path == p), "{p}: {notes:?}");
        }
    }

    #[test]
    fn more_than_four_layers_keeps_four() {
        let layers: Vec<Value> = (0..7).map(|_| json!({"builtin": "star"})).collect();
        let (t, notes) = parse_str(json!({"hero": {"emblem": {"layers": layers}}}));
        assert_eq!(t.hero.emblem.unwrap().layers.len(), 4);
        assert!(notes.iter().any(|n| n.text.contains("had 7 layers, used the first 4")));
    }

    #[test]
    fn the_worm_fixture_parses_without_a_note() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/theme_worm.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let (t, notes) = parse(v.as_object().unwrap(), Source::File);
        assert!(notes.is_empty(), "{notes:?}");
        let e = t.hero.emblem.as_ref().unwrap();
        assert_eq!((e.place, e.size, e.size_phone, e.layers.len()), (Place::AroundTitle, 420, 300, 1));
        assert!(matches!(t.assets[0].1, AssetSrc::InlineSvg(_)));
    }

    #[test]
    fn odd_strings_never_reach_the_output() {
        let odd = ["</style>", "*/", "}", "\\", "javascript:alert(1)", "\u{0}", "a{b}c", "url(http://x)", "\"; x:y", &"x".repeat(1_000_000)];
        let keys = ["accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color", "font", "font_heading", "font_display", "google_fonts_url", "hero_letter_spacing", "hero_graphic", "name"];
        for o in odd {
            for k in keys {
                let mut m = Map::new();
                m.insert(k.into(), json!(o));
                let (t, _) = parse(&m, Source::File);
                let out: String = t.flat.values().filter_map(|v| v.as_str()).collect::<Vec<_>>().join("|");
                // a `name` is plain text shown HTML-escaped; every other key must not carry any of these through
                let bad_list: &[&str] = if k == "name" { &["</style>", "\u{0}", "<", ">", "{", "}", "\\"] } else { &["</style>", "*/", "javascript:", "\\", "\u{0}", "url(", "{", "}"] };
                for bad in bad_list {
                    assert!(!out.contains(bad), "{k}={o:?} leaked {bad}");
                }
                if k != "name" {
                    assert!(t.flat.is_empty(), "{k} accepted {o:?}");
                }
            }
        }
    }

    #[test]
    fn stored_assets_must_point_at_the_theme_folder() {
        let good = json!({"v": 2, "hero": {"emblem": {"layers": [{"asset": "worm"}]}}, "assets": {"worm": {"id": 3, "type": "svg", "url": "/uploads/themes/1/0123456789abcdef0123456789abcdef.svg"}}});
        let (t, notes) = parse(&obj(good), Source::Stored);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.to_stored()["assets"]["worm"]["id"], 3);
        let bad = json!({"hero": {"emblem": {"layers": [{"asset": "worm"}]}}, "assets": {"worm": {"id": 3, "type": "svg", "url": "https://evil.test/x.svg"}}});
        let (t, _) = parse(&obj(bad), Source::Stored);
        assert!(t.hero.emblem.is_none(), "an outside address is never used");
    }

    #[test]
    fn a_newer_version_is_read_as_far_as_known() {
        let (t, notes) = parse_str(json!({"v": 9, "bg": "#101010", "holograms": true}));
        assert!(t.newer && t.flat.len() == 1);
        assert!(notes.iter().any(|n| n.path == "v"));
    }
}
