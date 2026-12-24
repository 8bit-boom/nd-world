//! Moods (TH-22): named looks of a theme that the people who run the session switch during play. A mood holds only its differences from the theme (colours,
//! the emblem, the title, backgrounds, ambience). The mood that is on is laid over the theme before anything is drawn, and every other mood is removed from
//! what a page or a sheet is made of, so a player is never told of a look that has not happened yet.

use super::ambience::{self, Ambience};
use super::background::{self, Backgrounds};
use super::limits::{MOODS_MAX, MOOD_LABEL_MAX_CHARS, MOOD_NAME_MAX_CHARS};
use super::schema::{self, AssetSrc, Emblem, LayerSrc, Level, Note, Source, Theme, P};
use super::title::Title;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};

const COLOUR_KEYS: [&str; 11] = ["accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color"];
/// The key that marks a theme row as having a mood laid over it (never stored).
pub const MOOD_ON: &str = "mood_on";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mood {
    pub name: String,
    pub label: String,
    pub colours: Map<String, Value>,
    pub emblem: Option<Emblem>,
    pub title: Option<Title>,
    pub backgrounds: Backgrounds,
    /// `Some(None)`: no ambience in this mood. `None`: the theme's own.
    pub ambience: Option<Option<Ambience>>,
}

impl Mood {
    fn changes_nothing(&self) -> bool {
        self.colours.is_empty() && self.emblem.is_none() && self.title.is_none() && self.backgrounds.is_empty() && self.ambience.is_none()
    }

    fn asset_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.emblem.iter().flat_map(|e| &e.layers).filter_map(|l| if let LayerSrc::Asset(n) = &l.src { Some(n.as_str()) } else { None }).collect();
        v.extend(self.emblem.iter().flat_map(|e| &e.layers).flat_map(|l| &l.frames).map(String::as_str));
        v.extend(self.backgrounds.asset_names());
        v
    }
}

pub fn name_ok(n: &str) -> bool {
    !n.is_empty() && n != "normal" && n.len() <= MOOD_NAME_MAX_CHARS && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn label_of(v: Option<&Value>, name: &str) -> String {
    let clean: String = v.and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control()).map(|c| if matches!(c, '<' | '>' | '{' | '}' | '\\') { ' ' } else { c }).collect();
    let cut: String = clean.trim().chars().take(MOOD_LABEL_MAX_CHARS).collect();
    if cut.is_empty() {
        name.replace(['_', '-'], " ")
    } else {
        cut
    }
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

pub(super) fn parse(p: &mut P, v: &Value, asset_ok: &dyn Fn(&str) -> bool) -> Vec<Mood> {
    let mut out: Vec<Mood> = vec![];
    let Some(o) = v.as_object() else {
        p.dropped("moods", "`moods` must be an object from a mood's name to what it changes");
        return out;
    };
    for (name, v) in o {
        let shown: String = name.chars().take(40).map(|c| if c.is_control() || matches!(c, '<' | '>' | '{' | '}' | '\\') { '?' } else { c }).collect();
        let path = format!("moods.{shown}");
        if !name_ok(name) {
            p.dropped(&path, format!("a mood's name is 1-{MOOD_NAME_MAX_CHARS} characters of a-z, 0-9, _ and - (and not \"normal\"); it was not used"));
            continue;
        }
        if out.len() >= MOODS_MAX {
            p.dropped(&path, format!("at most {MOODS_MAX} moods, this one and the ones after it were not used"));
            break;
        }
        let Some(o) = v.as_object() else {
            p.dropped(&path, format!("`{path}` must be an object"));
            continue;
        };
        let known: Vec<&str> = COLOUR_KEYS.iter().copied().chain(["label", "hero", "backgrounds", "ambience"]).collect();
        p.unknown_keys(o, &path, &known);
        let present = |k: &str| o.get(k).filter(|v| !v.is_null() && v.as_str() != Some(""));
        let mut mood = Mood { name: name.clone(), label: label_of(o.get("label"), name), ..Mood::default() };
        for k in COLOUR_KEYS {
            if let Some(v) = present(k) {
                if let Some(h) = p.hex(v, &format!("{path}.{k}")) {
                    mood.colours.insert(k.into(), Value::String(h));
                }
            }
        }
        if let Some(v) = present("hero") {
            let mut scratch = Theme::default();
            under(p, &path, |p| {
                if let Some(o) = v.as_object() {
                    p.unknown_keys(o, "hero", &["emblem", "title"]);
                    let own: Map<String, Value> = o.iter().filter(|(k, _)| matches!(k.as_str(), "emblem" | "title")).map(|(k, v)| (k.clone(), v.clone())).collect();
                    schema::parse_hero(p, &mut scratch, &Value::Object(own));
                } else {
                    p.dropped("hero", "`hero` must be an object");
                }
            });
            mood.emblem = scratch.hero.emblem;
            mood.title = scratch.hero.title;
        }
        if let Some(v) = present("backgrounds") {
            mood.backgrounds = under(p, &path, |p| background::parse(p, v, asset_ok));
        }
        match present("ambience") {
            None => {}
            Some(Value::Bool(false)) => mood.ambience = Some(None),
            Some(v) => mood.ambience = under(p, &path, |p| ambience::parse(p, v)).map(Some),
        }
        if mood.changes_nothing() {
            p.dropped(&path, "a mood needs at least one difference: a colour, `hero.emblem`, `hero.title`, `backgrounds` or `ambience`; it was not used");
            continue;
        }
        out.push(mood);
    }
    out
}

/// The `moods` key of the stored row and of an export.
pub(super) fn insert(out: &mut Map<String, Value>, moods: &[Mood]) {
    if moods.is_empty() {
        return;
    }
    let mut all = Map::new();
    for m in moods {
        let mut v = Map::new();
        v.insert("label".into(), json!(m.label));
        for (k, c) in &m.colours {
            v.insert(k.clone(), c.clone());
        }
        if let Some(h) = schema::hero_value(&schema::Hero { emblem: m.emblem.clone(), title: m.title.clone(), ..schema::Hero::default() }) {
            v.insert("hero".into(), h);
        }
        if let Some(b) = background::value(&m.backgrounds) {
            v.insert("backgrounds".into(), b);
        }
        match &m.ambience {
            None => {}
            Some(None) => {
                v.insert("ambience".into(), json!(false));
            }
            Some(Some(a)) => {
                v.insert("ambience".into(), ambience::value(a));
            }
        }
        all.insert(m.name.clone(), Value::Object(v));
    }
    out.insert("moods".into(), Value::Object(all));
}

/// Drops what uses an asset that is not there, and a mood that is left with nothing.
pub(super) fn prune(moods: &mut Vec<Mood>, have: &[String], notes: &mut Vec<Note>) {
    for m in moods.iter_mut() {
        if let Some(e) = &mut m.emblem {
            // as Theme::prune: a frame that is not there is left out, and the layer shows the first one left
            for l in e.layers.iter_mut().filter(|l| !l.frames.is_empty()) {
                let all = l.frames.len();
                l.frames.retain(|f| have.contains(f));
                if l.frames.len() < all {
                    notes.push(Note { path: format!("moods.{}.hero.emblem.layers", m.name), level: Level::Dropped, text: "a `frames` picture is not in `assets` or could not be used; it was left out".into() });
                }
                l.src = LayerSrc::Asset(l.frames.first().cloned().unwrap_or_default());
            }
            let mut missing = |path: String, n: &str| notes.push(Note { path, level: Level::Dropped, text: format!("a mood uses the asset \"{n}\", which is not in `assets` or could not be used; the layer was dropped") });
            e.layers.retain(|l| match &l.src {
                LayerSrc::Asset(n) if !have.contains(n) => {
                    missing(format!("moods.{}.hero.emblem.layers", m.name), n);
                    false
                }
                _ => true,
            });
            if e.layers.is_empty() {
                m.emblem = None;
            }
        }
        let mut missing = |path: String, n: &str| notes.push(Note { path, level: Level::Dropped, text: format!("a mood uses the asset \"{n}\", which is not in `assets` or could not be used; the layer was dropped") });
        for (which, b) in [("hero", &mut m.backgrounds.hero), ("page", &mut m.backgrounds.page)] {
            let Some(bg) = b else { continue };
            bg.layers.retain(|l| match &l.kind {
                background::BgKind::Asset(n) if !have.contains(n) => {
                    missing(format!("moods.{}.backgrounds.{which}.layers", m.name), n);
                    false
                }
                _ => true,
            });
            if bg.layers.is_empty() && bg.overlay.is_none() {
                *b = None;
            }
        }
    }
    moods.retain(|m| !m.changes_nothing());
}

pub(super) fn background_asset_names(moods: &[Mood]) -> Vec<&str> {
    moods.iter().flat_map(|m| m.backgrounds.asset_names()).collect()
}

pub(super) fn used_assets(moods: &[Mood]) -> Vec<&str> {
    moods.iter().flat_map(Mood::asset_names).collect()
}

// ---- laying a mood over the theme ----

/// The theme as it looks with `name` on (or as it is, for `None` or a name it does not have), with no other mood left in it and no asset only they used.
/// The second value: whether a mood was laid over it.
pub fn apply(theme: &Theme, name: Option<&str>) -> (Theme, bool) {
    let mut t = theme.clone();
    let moods = std::mem::take(&mut t.moods);
    let mood = name.and_then(|n| moods.into_iter().find(|m| m.name == n));
    let on = mood.is_some();
    if let Some(m) = mood {
        for (k, v) in &m.colours {
            t.flat.insert(k.clone(), v.clone());
        }
        // a colour the mood sets wins over the light/dark pair's own
        for side in [&mut t.modes.light, &mut t.modes.dark].into_iter().flatten() {
            for k in m.colours.keys() {
                side.colours.shift_remove(k);
            }
            if m.backgrounds.hero.is_some() {
                side.backgrounds.hero = None;
            }
            if m.backgrounds.page.is_some() {
                side.backgrounds.page = None;
            }
        }
        if let Some(e) = m.emblem {
            t.hero.emblem = Some(e);
        }
        if let Some(x) = m.title {
            t.hero.title = Some(x);
        }
        // and a background or ambience of its own over the pages' own ones; a page that is told to stay without ambience stays so
        for (_, look) in &mut t.surfaces {
            if m.backgrounds.hero.is_some() {
                look.backgrounds.hero = None;
            }
            if m.backgrounds.page.is_some() {
                look.backgrounds.page = None;
            }
            if m.ambience.is_some() && look.ambience.as_ref().is_some_and(Option::is_some) {
                look.ambience = None;
            }
        }
        if m.backgrounds.hero.is_some() {
            t.backgrounds.hero = m.backgrounds.hero;
        }
        if m.backgrounds.page.is_some() {
            t.backgrounds.page = m.backgrounds.page;
        }
        if let Some(a) = m.ambience {
            t.ambience = a;
        }
    }
    let used: Vec<String> = t.used_assets().iter().map(|s| s.to_string()).collect();
    t.assets.retain(|(n, _): &(String, AssetSrc)| used.contains(n));
    (t, on)
}

/// [`apply`] on a stored row: the row the page is drawn from, and the accent the mood sets.
pub fn effective(stored: &Map<String, Value>, name: Option<&str>) -> (Map<String, Value>, Option<String>) {
    let (theme, _) = schema::parse(stored, Source::Stored);
    let (t, on) = apply(&theme, name);
    let accent = t.flat.get("accent").and_then(Value::as_str).map(str::to_string);
    let mut out = t.to_stored();
    if on {
        out.insert(MOOD_ON.into(), Value::Bool(true));
    }
    (out, accent)
}

/// Replaces a world row's `theme_json` by what is to be shown (the mood in `theme_mood` laid over it, no other mood), and puts that mood's accent in
/// `theme_accent`. A theme without moods is left exactly as it is.
pub fn apply_to_row(world: &mut Map<String, Value>) {
    let Some(text) = world.get("theme_json").and_then(Value::as_str).filter(|t| t.contains("\"moods\"")) else { return };
    let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(text) else { return };
    if !stored.contains_key("moods") {
        return;
    }
    let (made, accent) = effective(&stored, world.get("theme_mood").and_then(Value::as_str));
    world.insert("theme_json".into(), Value::String(nd_render::py_dumps(&Value::Object(made))));
    if let Some(a) = accent {
        world.insert("theme_accent".into(), Value::String(a));
    }
}

// ---- the world's current mood ----

/// The moods of a stored row, (name, label), in the file's order.
pub fn list(theme_json: &str) -> Vec<(String, String)> {
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(theme_json) else { return vec![] };
    o.get("moods")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(n, _)| name_ok(n))
        .take(MOODS_MAX)
        .map(|(n, v)| (n.clone(), label_of(v.get("label"), n)))
        .collect()
}

fn row(db: &Connection, world: i64) -> (String, Option<String>) {
    db.query_row("SELECT theme_json, theme_mood FROM worlds WHERE id = ?1", [world], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<String>>(1)?))).optional().ok().flatten().unwrap_or_default()
}

/// What the picker of the people who run the session shows: `None` when the theme has no moods.
pub fn picker(db: &Connection, world: i64) -> Option<Value> {
    let (theme, current) = row(db, world);
    let moods = list(&theme);
    if moods.is_empty() {
        return None;
    }
    let current = current.filter(|c| moods.iter().any(|(n, _)| n == c)).unwrap_or_default();
    Some(json!({"world": world, "current": current, "list": moods.iter().map(|(n, l)| json!({"name": n, "label": l})).collect::<Vec<_>>()}))
}

/// Switches the world's mood (`None`: Normal) and tells open pages. The signal says only that something changed. `false`: the theme has no such mood.
pub fn set(db: &Connection, world: i64, name: Option<&str>) -> Option<bool> {
    let (theme, current) = row(db, world);
    if name.is_some_and(|n| !list(&theme).iter().any(|(x, _)| x == n)) {
        return Some(false);
    }
    if current.as_deref() != name {
        db.execute("UPDATE worlds SET theme_mood = ?1 WHERE id = ?2", rusqlite::params![name, world]).ok()?;
        crate::orm::signal(db, world, "mood")?;
    }
    Some(true)
}

/// After the theme changed: a mood it no longer has is switched off, so that a later theme with the same name does not bring it back.
pub fn reconcile(db: &Connection, world: i64) {
    let (theme, current) = row(db, world);
    if current.is_some_and(|c| !list(&theme).iter().any(|(n, _)| *n == c)) {
        let _ = set(db, world, None);
    }
}

// ---- the sheet, the notes ----

/// The page's colours while a mood is on, for the theme sheet: the same variables the page's own `<style>` sets and the same corrections, under selectors one
/// id stronger, so that swapping the sheet alone changes the colours. Never in High contrast (every selector excludes it), never in print.
pub fn colour_css(row: &Map<String, Value>, accent: &str) -> String {
    let t = super::render_for(row, accent, Some(0), &super::View { gm_side: true, ..super::View::default() });
    let mut vars = String::new();
    if super::contrast::parse_hex(accent).is_some() {
        vars.push_str(&format!("--neon:{accent} !important;"));
    }
    for (key, var) in [("bg", "bg"), ("bg2", "bg2"), ("bg3", "bg3"), ("border", "border"), ("neon2", "neon2"), ("neon3", "neon3"), ("yellow", "yellow"), ("text", "text"), ("text_dim", "text-dim"), ("hero_glow_color", "hero-glow")] {
        if let Some(c) = t.get(key).and_then(Value::as_str).and_then(super::contrast::parse_hex) {
            vars.push_str(&format!("--{var}:{} !important;", super::contrast::to_hex(c)));
        }
    }
    let looks = t.get("contrast_css").and_then(Value::as_str).unwrap_or("");
    let body = format!(":root:not([data-theme=\"contrast\"]){{{vars}}}\n{looks}");
    format!("@media screen{{\n{}}}\n", body.replace(":root", ":root:not(#nd-mood)"))
}

/// The theme with each of its moods on, for the checks made at import: (label, theme, accent).
pub fn each(theme: &Theme, accent: &str) -> Vec<(String, Theme, String)> {
    theme
        .moods
        .iter()
        .map(|m| {
            let (t, _) = apply(theme, Some(&m.name));
            let accent = m.colours.get("accent").and_then(Value::as_str).unwrap_or(accent).to_string();
            (m.label.clone(), t, accent)
        })
        .collect()
}

/// What in each mood does not read, as sentences (the same measure as the theme's own report).
pub fn report(theme: &Theme, accent: &str) -> Vec<String> {
    let base = colour_report(theme, accent);
    each(theme, accent).iter().flat_map(|(label, t, a)| colour_report(t, a).into_iter().filter(|s| !base.contains(s)).map(move |s| format!("Mood \u{201c}{label}\u{201d}: {s}")).collect::<Vec<_>>()).collect()
}

fn colour_report(t: &Theme, accent: &str) -> Vec<String> {
    let mut flat = t.flat.clone();
    super::contrast::fill_palette(&mut flat);
    let mut said = super::contrast::report(&flat, accent);
    said.extend(super::areas::report(&t.skin, &t.flat, accent));
    said
}

/// The import's notes about the moods: their colours and the dimming of their backgrounds.
pub fn notes(theme: &Theme, accent: &str) -> Vec<Note> {
    let mut out: Vec<Note> = report(theme, accent).into_iter().map(|text| Note { path: "moods".into(), level: Level::Changed, text }).collect();
    let base = super::background::notes(theme, accent);
    for (label, t, a) in each(theme, accent) {
        for n in super::background::notes(&t, &a) {
            if !base.iter().any(|b| b.text == n.text) {
                out.push(Note { path: format!("moods.{}", n.path), level: n.level, text: format!("Mood \u{201c}{label}\u{201d}: {}", n.text) });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::compile::compile;

    const VILLAIN: &str = "/uploads/themes/1/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.webp";

    fn theme() -> Value {
        json!({"v": 2, "bg": "#101014", "text": "#eeeeee",
            "ambience": "snow",
            "modes": {"light": {"bg": "#f4e9d0"}},
            "surfaces": {"home": {"ambience": "stars"}, "room": {"ambience": false}},
            "moods": {
                "blood_moon": {"label": "Blood Moon", "accent": "#c43a2e", "bg": "#0d0505", "ambience": "embers"},
                "villain": {"backgrounds": {"page": {"layers": [{"asset": "villain"}]}}}
            },
            "assets": {"villain": {"id": 3, "type": "image", "url": VILLAIN, "lum": [0, 1, 1]}}})
    }

    fn read(v: &Value, source: Source) -> (Theme, Vec<Note>) {
        schema::parse(v.as_object().unwrap(), source)
    }

    #[test]
    fn moods_round_trip_and_keep_their_assets() {
        let (t, notes) = read(&theme(), Source::Stored);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.moods.len(), 2);
        assert!(t.used_assets().contains(&"villain") && t.background_asset_names().contains(&"villain"));
        let stored = Value::Object(t.to_stored());
        let (again, more) = read(&stored, Source::Stored);
        assert!(more.is_empty(), "{more:?}");
        assert_eq!(again.moods, t.moods);
        assert_eq!(t.to_file(None, &|_| None)["moods"]["blood_moon"]["label"], "Blood Moon");
        let (only, _) = read(&json!({"moods": {"dusk": {"accent": "#c43a2e"}}}), Source::File);
        assert!(!only.has_nothing(false) && only.has_v2());
    }

    #[test]
    fn the_mood_that_is_on_is_laid_over_and_no_other_is_left() {
        let row = Value::Object(read(&theme(), Source::Stored).0.to_stored());
        let row = row.as_object().unwrap();
        for off in [None, Some("gone")] {
            let (made, accent) = effective(row, off);
            let text = Value::Object(made).to_string();
            assert_eq!(accent, None);
            for secret in ["moods", "Blood", "blood_moon", "villain", "aaaaaaaa", "#c43a2e", MOOD_ON] {
                assert!(!text.contains(secret), "{off:?} {secret}: {text}");
            }
        }
        let (made, accent) = effective(row, Some("blood_moon"));
        assert_eq!(accent.as_deref(), Some("#c43a2e"));
        assert_eq!((&made["bg"], &made[MOOD_ON]), (&json!("#0d0505"), &json!(true)));
        assert_eq!(made["ambience"]["kind"], "embers");
        assert!(made["surfaces"].get("home").and_then(|h| h.get("ambience")).is_none(), "the mood's ambience wins over a page's own: {made:?}");
        assert_eq!(made["surfaces"]["room"]["ambience"], json!(false), "a calm page stays calm");
        assert!(made.get("modes").is_none_or(|m| m["light"].get("bg").is_none()));
        let text = Value::Object(made).to_string();
        assert!(!text.contains("villain") && !text.contains("moods"), "{text}");
        let (made, _) = effective(row, Some("villain"));
        assert!(Value::Object(made).to_string().contains(VILLAIN));
    }

    #[test]
    fn the_sheet_of_a_mood_carries_the_colours_under_a_stronger_selector() {
        let row = Value::Object(read(&theme(), Source::Stored).0.to_stored());
        let (made, _) = effective(row.as_object().unwrap(), Some("blood_moon"));
        let css = colour_css(&made, "#c43a2e");
        assert!(css.starts_with("@media screen{\n:root:not(#nd-mood):not([data-theme=\"contrast\"]){--neon:#c43a2e !important;--bg:#0d0505 !important;"), "{css}");
        for line in css.lines().filter(|l| l.starts_with(":root")) {
            assert!(line.starts_with(":root:not(#nd-mood)"), "{line}");
            assert!(line.contains("data-theme=\"contrast\"") || line.contains("data-theme=\"dim\"") || line.contains("data-theme=\"light\""), "never in High contrast: {line}");
        }
        assert!(!compile(&read(&theme(), Source::Stored).0, "#00f0ff").contains("nd-mood"), "a theme without a mood on has no such block");
    }

    #[test]
    fn a_weak_mood_is_said_and_every_mood_reads_after_correction() {
        let (t, _) = read(&json!({"bg": "#101014", "moods": {"dusk": {"label": "Dusk", "accent": "#201030", "text": "#333333"}}}), Source::File);
        let said = report(&t, "#00f0ff");
        assert!(said.iter().any(|s| s.starts_with("Mood \u{201c}Dusk\u{201d}: Links")) && said.iter().any(|s| s.contains("Body text")), "{said:?}");
    }

    #[test]
    fn names_labels_counts_and_odd_values() {
        let many: Map<String, Value> = (0..9).map(|i| (format!("m{i}"), json!({"accent": "#ffffff"}))).collect();
        let (t, notes) = read(&json!({"moods": many}), Source::File);
        assert_eq!(t.moods.len(), MOODS_MAX);
        assert!(notes.iter().any(|n| n.path == "moods.m6"), "{notes:?}");
        let long = "x".repeat(1_000_000);
        for odd in ["</style>", "}", "\\", "javascript:alert(1)", "\u{0}", long.as_str()] {
            let mut moods = Map::new();
            moods.insert(odd.to_string(), json!({"accent": "#ffffff"}));
            moods.insert("ok".into(), json!({"label": odd, "bg": odd, "hero": {"emblem": odd, "title": odd}, "backgrounds": {"page": odd}, "ambience": odd, odd: 1}));
            moods.insert("kept".into(), json!({"label": odd, "accent": "#ffffff"}));
            for v in [json!({"moods": odd}), json!({"moods": moods})] {
                let (t, notes) = read(&v, Source::File);
                assert!(!notes.is_empty());
                assert!(t.moods.iter().all(|m| name_ok(&m.name) && m.label.chars().count() <= MOOD_LABEL_MAX_CHARS && !m.label.contains(['<', '}', '\\', '\u{0}'])), "{:?}", t.moods);
                let row = Value::Object(t.to_stored()).to_string();
                assert!(!row.contains("</style>") && row.len() < 2000, "{row}");
                assert!(!compile(&t, "#00f0ff").contains("javascript"));
                assert!(notes.iter().all(|n| n.path.len() < 200 && n.text.len() < 600));
            }
        }
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    #[test]
    fn a_mood_layers_missing_frames_are_left_out_like_the_themes_own() {
        let svg = json!({"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'/>"});
        let file = json!({"assets": {"a": svg, "b": svg}, "moods": {"wake": {"hero": {"emblem": {"layers": [{"frames": ["gone", "a", "b"]}, {"frames": ["lost"]}]}}}}});
        let (theme, notes) = schema::parse(file.as_object().unwrap(), Source::File);
        let layers = &theme.moods[0].emblem.as_ref().unwrap().layers;
        assert_eq!(layers.len(), 1, "{notes:?}");
        assert_eq!((layers[0].frames.clone(), &layers[0].src), (vec!["a".to_string(), "b".to_string()], &LayerSrc::Asset("a".into())));
        assert!(notes.iter().any(|n| n.text.contains("`frames` picture")), "{notes:?}");
    }
}
