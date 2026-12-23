//! Other names for the theme's settings, as a model (or a person who knows CSS) writes them (TH-18 d): `background`, `textColor`, `colors.*`, `palette.*`,
//! `fonts.heading`, `hero.emblem.svg`. Each is moved to the setting it means and said in a note; a setting the file already has wins.

use super::schema::{Level, Note};
use serde_json::{json, Map, Value};

/// (other name in lower case without `_` and `-`, the setting)
const ALIASES: &[(&str, &str)] = &[
    ("background", "bg"), ("backgroundcolor", "bg"), ("bgcolor", "bg"), ("background2", "bg2"), ("bgsecondary", "bg2"), ("surface", "bg2"),
    ("background3", "bg3"), ("bgtertiary", "bg3"), ("surface2", "bg3"), ("bordercolor", "border"),
    ("textcolor", "text"), ("foreground", "text"), ("textdim", "text_dim"), ("dimtext", "text_dim"), ("muted", "text_dim"), ("textmuted", "text_dim"),
    ("textdimcolor", "text_dim"), ("accentcolor", "accent"), ("primary", "accent"), ("primarycolor", "accent"), ("secondary", "neon2"),
    ("secondarycolor", "neon2"), ("accent2", "neon2"), ("tertiary", "neon3"), ("accent3", "neon3"),
    ("fontfamily", "font"), ("bodyfont", "font"), ("fontbody", "font"), ("headingfont", "font_heading"), ("fontheading", "font_heading"),
    ("displayfont", "font_display"), ("fontdisplay", "font_display"), ("googlefontsurl", "google_fonts_url"), ("googlefonts", "google_fonts_url"),
    ("letterspacing", "hero_letter_spacing"), ("heroletterspacing", "hero_letter_spacing"), ("herographic", "hero_graphic"),
    ("heroglowcolor", "hero_glow_color"), ("themename", "name"), ("title", "name"),
];

/// Objects whose keys are settings, lifted to the top level.
const GROUPS: [&str; 4] = ["colors", "colours", "palette", "fonts"];

fn squash(k: &str) -> String {
    k.chars().filter(|c| *c != '_' && *c != '-').collect::<String>().to_ascii_lowercase()
}

/// The setting a key means, when it is not already one. `group` is the object the key was found in.
fn meaning(key: &str, group: Option<&str>, known: &[&str]) -> Option<String> {
    let flat = squash(key);
    if group == Some("fonts") {
        let to = match flat.as_str() {
            "heading" | "headings" => "font_heading",
            "body" | "text" | "main" => "font",
            "display" | "title" => "font_display",
            _ => return meaning(key, None, known),
        };
        return Some(to.into());
    }
    if let Some(k) = known.iter().find(|k| squash(k) == flat) {
        return Some((*k).to_string());
    }
    ALIASES.iter().find(|(a, _)| *a == flat).map(|(_, to)| (*to).to_string())
}

fn note(notes: &mut Vec<Note>, path: &str, level: Level, text: String) {
    notes.push(Note { path: path.to_string(), level, text });
}

/// Printable form of a key taken from a file.
fn shown(k: &str) -> String {
    k.chars().take(40).collect::<String>().replace(['<', '>', '{', '}', '\\'], "?")
}

/// Moves `o[from]` to `o[to]` unless `to` is there already.
fn rename(o: &mut Map<String, Value>, from: &str, to: &str, path: &str, notes: &mut Vec<Note>) {
    let Some(v) = o.shift_remove(from) else { return };
    let from_path = format!("{path}{}", shown(from));
    if o.contains_key(to) {
        note(notes, &from_path, Level::Dropped, format!("`{from_path}` means `{path}{to}`, which the file also has; it was ignored"));
    } else {
        note(notes, &from_path, Level::Changed, format!("`{from_path}` was read as `{path}{to}`"));
        o.insert(to.to_string(), v);
    }
}

fn camel(o: &mut Map<String, Value>, path: &str, known: &[&str], notes: &mut Vec<Note>) {
    for k in o.keys().cloned().collect::<Vec<_>>() {
        if known.contains(&k.as_str()) {
            continue;
        }
        if let Some(to) = known.iter().find(|x| squash(x) == squash(&k)) {
            rename(o, &k, to, path, notes);
        }
    }
}

/// An emblem (or one of its layers) that carries its drawing itself: the drawing becomes an asset and the layer uses it.
fn inline_drawing(o: &mut Map<String, Value>, assets: &mut Map<String, Value>, path: &str, notes: &mut Vec<Note>) -> Option<String> {
    if !o.get("svg").is_some_and(Value::is_string) || o.contains_key("asset") {
        return None;
    }
    let svg = o.shift_remove("svg")?;
    let mut name = "emblem".to_string();
    let mut i = 2;
    while assets.contains_key(&name) {
        name = format!("emblem{i}");
        i += 1;
    }
    assets.insert(name.clone(), json!({"type": "svg", "svg": svg}));
    note(notes, path, Level::Changed, format!("`{path}.svg` was read as the asset `{name}` used by a layer"));
    Some(name)
}

/// Rewrites a theme file's other names into the theme's own. `known`: the top-level settings.
pub fn apply(data: &mut Map<String, Value>, known: &[&str], notes: &mut Vec<Note>) {
    for g in GROUPS {
        if !data.get(g).is_some_and(Value::is_object) {
            continue;
        }
        let Some(Value::Object(inner)) = data.shift_remove(g) else { continue };
        for (k, v) in inner {
            let from = format!("{g}.{}", shown(&k));
            let group = (g == "fonts").then_some("fonts");
            match meaning(&k, group, known) {
                Some(to) if !data.contains_key(&to) => {
                    note(notes, &from, Level::Changed, format!("`{from}` was read as `{to}`"));
                    data.insert(to, v);
                }
                Some(to) => note(notes, &from, Level::Dropped, format!("`{from}` means `{to}`, which the file also has; it was ignored")),
                None => note(notes, &from, Level::Dropped, format!("`{from}` is not a theme setting, it was ignored")),
            }
        }
    }
    for k in data.keys().cloned().collect::<Vec<_>>() {
        if known.contains(&k.as_str()) || k == "extends" {
            continue;
        }
        if let Some(to) = meaning(&k, None, known) {
            rename(data, &k, &to, "", notes);
        }
    }
    if data.contains_key("emblem") {
        let hero = data.entry("hero").or_insert_with(|| json!({}));
        if let Some(h) = hero.as_object_mut() {
            if !h.contains_key("emblem") {
                if let Some(e) = data.shift_remove("emblem") {
                    note(notes, "emblem", Level::Changed, "`emblem` was read as `hero.emblem`".into());
                    if let Some(h) = data.get_mut("hero").and_then(Value::as_object_mut) {
                        h.insert("emblem".into(), e);
                    }
                }
            }
        }
    }
    let mut assets = data.get("assets").and_then(Value::as_object).cloned().unwrap_or_default();
    let before = assets.len();
    if let Some(h) = data.get_mut("hero").and_then(Value::as_object_mut) {
        camel(h, "hero.", &["min_height", "emblem"], notes);
        if let Some(e) = h.get_mut("emblem").and_then(Value::as_object_mut) {
            camel(e, "hero.emblem.", &["place", "size", "size_phone", "glow", "layers"], notes);
            if let Some(name) = inline_drawing(e, &mut assets, "hero.emblem", notes) {
                let layers = e.entry("layers").or_insert_with(|| json!([]));
                if let Some(l) = layers.as_array_mut() {
                    l.insert(0, json!({"asset": name}));
                }
            }
            if let Some(layers) = e.get_mut("layers").and_then(Value::as_array_mut) {
                for (i, l) in layers.iter_mut().enumerate() {
                    if let Some(l) = l.as_object_mut() {
                        if let Some(name) = inline_drawing(l, &mut assets, &format!("hero.emblem.layers[{i}]"), notes) {
                            l.insert("asset".into(), json!(name));
                        }
                    }
                }
            }
        }
    }
    if assets.len() > before {
        data.insert("assets".into(), Value::Object(assets));
    }
}

/// The known name closest to `key`, when it is close enough to be a slip of the pen.
pub fn did_you_mean<'a>(key: &str, known: &[&'a str]) -> Option<&'a str> {
    let a = squash(key);
    if a.len() < 3 || a.len() > 40 {
        return None;
    }
    known.iter().map(|k| (distance(&a, &squash(k)), *k)).filter(|(d, k)| *d <= 2 && *d < k.len() / 2).min_by_key(|(d, _)| *d).map(|(_, k)| k)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + usize::from(ca != *cb)).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slip_is_guessed_and_a_stranger_is_not() {
        let known = ["text", "text_dim", "bg", "accent", "border"];
        assert_eq!(did_you_mean("text_dimm", &known), Some("text_dim"));
        assert_eq!(did_you_mean("acent", &known), Some("accent"));
        assert_eq!(did_you_mean("boarder", &known), Some("border"));
        assert_eq!(did_you_mean("mystery", &known), None);
        assert_eq!(did_you_mean("zz", &known), None);
    }
}
