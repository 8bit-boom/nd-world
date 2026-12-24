//! The server side of the theme editor (TH-25): the document it starts from (the person's draft, or the live theme) in the file form, with stored files
//! named and not inlined; what it can choose from; and the files the draft has used (its "shelf"), so that undo can bring one back.

use super::limits::*;
use super::schema::{self, AssetSrc};
use super::{ambience, areas, assets, draft, fonts, title};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::path::Path;

/// How many files a draft's shelf remembers.
const SHELF_MAX: usize = THEME_ASSETS_MAX * 2;

fn stored_of(text: Option<String>) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(&text?).ok()? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

fn live(db: &Connection, world: i64) -> (Option<Map<String, Value>>, Option<String>) {
    let row: Option<(Option<String>, Option<String>)> = db.query_row("SELECT theme_json, accent FROM worlds WHERE id = ?1", [world], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    let (text, accent) = row.unwrap_or_default();
    (stored_of(text), accent)
}

fn shelf(db: &Connection, world: i64, user: i64) -> Option<Map<String, Value>> {
    stored_of(db.query_row("SELECT shelf_json FROM world_theme_drafts WHERE world_id = ?1 AND user_id = ?2", [world, user], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten())
}

/// The `assets` entries of this world this person may name: of their draft, its shelf and the live theme, in that order of preference.
fn known(db: &Connection, world: i64, user: i64) -> Map<String, Value> {
    let mine = draft::load(db, world, user).and_then(|d| stored_of(Some(d.theme_json)));
    let mut out = Map::new();
    for source in [mine, shelf(db, world, user), live(db, world).0].into_iter().flatten() {
        if let Some(Value::Object(a)) = source.get("assets") {
            for (name, entry) in a {
                out.entry(name.clone()).or_insert_with(|| entry.clone());
            }
        }
    }
    out
}

/// The stored files the document names with `"stored": true`, typed; a picture that became a background is measured here (TH-06).
pub fn kept(db: &Connection, root: &Path, world: i64, user: i64, document: &Map<String, Value>) -> Vec<(String, AssetSrc)> {
    let Some(Value::Object(wanted)) = document.get("assets") else { return vec![] };
    let have = known(db, world, user);
    let mut entries = Map::new();
    for (name, v) in wanted {
        if v.get("stored").and_then(Value::as_bool) == Some(true) {
            if let Some(e) = have.get(name) {
                entries.insert(name.clone(), e.clone());
            }
        }
    }
    let typed = schema::parse_with(&document_of(&entries), schema::Source::Stored, &[]).0;
    // the stored parser prunes what no layer uses, so each entry is read on its own
    let mut out = typed.assets;
    for (name, entry) in &entries {
        if out.iter().any(|(n, _)| n == name) {
            continue;
        }
        let text = |k: &str| entry.get(k).and_then(Value::as_str);
        let (Some(id), Some(kind), Some(url)) = (entry.get("id").and_then(Value::as_i64), text("type"), text("url").filter(|u| schema::is_stored_url(u))) else { continue };
        out.push((name.clone(), AssetSrc::Stored { id, kind: kind.to_string(), url: url.to_string(), ends: None, cyrillic: entry.get("cyrillic").and_then(Value::as_bool).unwrap_or(false) }));
    }
    for (_, src) in &mut out {
        if let AssetSrc::Stored { kind, url, ends, .. } = src {
            if ends.is_none() && kind != "font" {
                let bytes = url.strip_prefix("/uploads/").and_then(|r| std::fs::read(root.join(r)).ok());
                *ends = bytes.and_then(|b| assets::measure(kind, &b));
            }
        }
    }
    out
}

fn document_of(entries: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("assets".into(), Value::Object(entries.clone()));
    m
}

/// A stored theme as the editor's document.
fn document(stored: &Map<String, Value>, accent: Option<&str>) -> Value {
    let theme = schema::parse(stored, schema::Source::Stored).0;
    let named = |src: &AssetSrc| match src {
        AssetSrc::Stored { kind, .. } => Some(json!({"type": kind, "stored": true})),
        _ => None,
    };
    Value::Object(theme.to_file(accent, &named))
}

/// What the page needs to know about each file: enough for a thumbnail.
fn shown_assets(known: &Map<String, Value>) -> Value {
    let one = |v: &Value| json!({"type": v.get("type"), "url": v.get("url")});
    Value::Object(known.iter().map(|(n, v)| (n.clone(), one(v))).collect())
}

/// Updates the shelf after a save and says what the draft is now.
pub fn saved(db: &Connection, world: i64, user: i64) -> Option<Value> {
    let d = draft::load(db, world, user)?;
    let stored = stored_of(Some(d.theme_json.clone()))?;
    // newest last; what was not used for longest is forgotten first
    let mut next = shelf(db, world, user).and_then(|s| s.get("assets").and_then(Value::as_object).cloned()).unwrap_or_default();
    if let Some(Value::Object(a)) = stored.get("assets") {
        for (name, entry) in a {
            next.shift_remove(name);
            next.insert(name.clone(), entry.clone());
        }
    }
    while next.len() > SHELF_MAX {
        let oldest = next.keys().next().cloned()?;
        next.shift_remove(&oldest);
    }
    db.execute("UPDATE world_theme_drafts SET shelf_json = ?3 WHERE world_id = ?1 AND user_id = ?2", rusqlite::params![world, user, Value::Object(document_of(&next)).to_string()]).ok()?;
    let accent = d.accent.clone().or_else(|| live(db, world).1).unwrap_or_default();
    Some(json!({
        "ok": true,
        "version": d.updated_at,
        "name": stored.get("name"),
        "stale": d.base_hash != draft::base_hash(db, world),
        "contrast": crate::idpages::unreadable(&d.theme_json, &accent),
        "assets": shown_assets(&known(db, world, user)),
    }))
}

fn choices(cfg: &crate::Config, db: &Connection, world: i64) -> Value {
    let patterns: Vec<Value> = PATTERNS.iter().map(|(n, _, _)| json!({"name": n, "url": super::background::pattern_url(n)})).collect();
    let kinds: Vec<Value> = ambience::KINDS.iter().map(|k| json!({"name": k.name, "color": if k.color.starts_with('#') { k.color } else { "#c8c8d8" }})).collect();
    let animations: Map<String, Value> = ["rotate", "pulse", "float", "flicker", "drift", "sway", "breathe", "tick", "orbit", "fade"]
        .iter()
        .filter_map(|w| {
            let a = schema::parse(json!({"hero": {"emblem": {"layers": [{"builtin": "moon", "animate": {"name": w}}]}}}).as_object()?, schema::Source::File).0;
            let (def, lo, hi) = a.hero.emblem?.layers.first()?.animate.first()?.name.seconds();
            Some((w.to_string(), json!([def, lo, hi])))
        })
        .collect();
    let families: Vec<Value> = fonts::manifest()
        .families
        .iter()
        .map(|f| {
            let files: Vec<Value> = f.files.iter().filter(|x| x.style == "normal").map(|x| json!({"file": x.file, "weight": x.weight, "script": x.script})).collect();
            json!({"family": f.family, "category": f.category, "cyrillic": f.cyrillic_fallback.is_none(), "files": files})
        })
        .collect();
    let data = nd_render::app::data();
    let presets: Vec<Value> = data
        .get("theme_presets_clean")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pair| {
            let keys: Map<String, Value> = pair.get(1)?.as_array()?.iter().filter_map(|kv| Some((kv.get(0)?.as_str()?.to_string(), kv.get(1)?.clone()))).filter(|(k, _)| k != "google_fonts_url").collect();
            Some(json!({"key": pair.get(0)?, "keys": keys}))
        })
        .collect();
    let pictures: Vec<Value> = crate::gallery::discover(db, world)
        .unwrap_or_default()
        .iter()
        .filter_map(|i| i.get("url").and_then(Value::as_str))
        .filter(|u| {
            let ext = u.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            u.starts_with("/uploads/") && ["png", "jpg", "jpeg", "webp", "gif", "avif", "svg"].contains(&ext.as_str())
        })
        .take(120)
        .map(|u| json!(u))
        .collect();
    json!({
        "emblems": BUILTIN_EMBLEMS, "frames": BUILTIN_FRAMES, "dividers": BUILTIN_DIVIDERS, "patterns": patterns, "ambience": kinds,
        "animations": animations, "title_styles": title::STYLES, "blends": schema::BLENDS, "fits": super::background::FITS, "fades": super::background::FADES,
        "gradients": super::background::GRADIENTS, "sets": areas::SETS, "corners": areas::CORNERS, "lines": areas::LINES, "depths": areas::DEPTHS,
        "areas": areas::AREA_SELECTORS.iter().map(|(n, _)| *n).collect::<Vec<_>>(), "border_styles": areas::BORDER_STYLES,
        "kinds": super::contrast::KINDS.iter().map(|(n, c)| json!({"name": n, "color": c})).collect::<Vec<_>>(),
        "fonts": families, "presets": presets, "gallery": super::gallery::list(cfg), "pictures": pictures,
        "limits": {"layers": THEME_EMBLEM_LAYERS_MAX, "bg_layers": THEME_BG_LAYERS_MAX, "moods": MOODS_MAX, "size": EMBLEM_SIZE_RANGE, "size_phone": EMBLEM_SIZE_PHONE_RANGE, "min_height": HERO_MIN_HEIGHT_MAX},
    })
}

/// `GET /worlds/{id}/theme/editor.json`.
pub fn data(cfg: &crate::Config, db: &Connection, world: i64, user: i64) -> Option<Value> {
    db.query_row("SELECT 1 FROM worlds WHERE id = ?1", [world], |_| Ok(())).ok()?;
    let _ = crate::startup::ensure_theme_tables(db);
    let (live_theme, live_accent) = live(db, world);
    let mine = draft::load(db, world, user);
    // the live look this page starts from: the first save keeps it, so Apply notices a look applied while the page was open
    let base = mine.as_ref().map_or_else(|| draft::base_hash(db, world), |d| d.base_hash.clone());
    let (theme, version) = match &mine {
        Some(d) => (stored_of(Some(d.theme_json.clone())).map(|t| document(&t, d.accent.as_deref().or(live_accent.as_deref()))), d.updated_at),
        None => (live_theme.map(|t| document(&t, live_accent.as_deref())), 0),
    };
    Some(json!({
        "ok": true,
        "theme": theme.unwrap_or_else(|| json!({})),
        "draft": mine.is_some(),
        "version": version,
        "base": base,
        "accent": live_accent,
        "assets": shown_assets(&known(db, world, user)),
        "choices": choices(cfg, db, world),
    }))
}
