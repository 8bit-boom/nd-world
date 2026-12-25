//! A world snapshot as a **new** world. Every row gets a new id and every reference is moved with it; a reference that cannot be moved is cleared, so nothing
//! in the new world points into another one. Existing rows and files are never changed: a file that is already there with other contents keeps its place and
//! the restored one takes another name. People are matched by their e-mail address (ids differ between servers); nobody is made a member.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::types::Value as Sql;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value};

use super::settings::data_dir;
use super::stage;
use crate::config::Config;

/// What a column points at. `!` in the spec below: a row whose value cannot be moved is left out.
#[derive(Clone, Copy)]
enum To {
    Row(&'static str),
    Person,
}

struct Table {
    name: &'static str,
    refs: &'static [(&'static str, To, bool)],
}

use To::{Person, Row};

macro_rules! table {
    ($name:literal $(, $col:literal => $to:expr $(, $req:ident)?)* ) => {
        Table { name: $name, refs: &[$( ($col, $to, table!(@req $($req)?)) ),*] }
    };
    (@req) => { false };
    (@req required) => { true };
}

/// What a new world is given, referenced tables first.
const TABLES: &[Table] = &[
    table!("entity_templates"),
    table!("sheet_templates"),
    table!("player_groups"),
    table!("entities", "template_id" => Row("entity_templates")),
    table!("entity_notes", "entity_id" => Row("entities"), required, "author_id" => Person),
    table!("entity_links", "source_id" => Row("entities"), required, "target_id" => Row("entities"), required),
    table!("entity_relations", "source_id" => Row("entities"), required, "target_id" => Row("entities"), required),
    table!("entity_player_access", "entity_id" => Row("entities"), required, "user_id" => Person, required),
    table!("entity_media_meta", "entity_id" => Row("entities"), required),
    table!("entity_voice_hints", "entity_id" => Row("entities"), required),
    table!("player_characters", "group_id" => Row("player_groups"), "owner_user_id" => Person, "sheet_template_id" => Row("sheet_templates")),
    table!("parties", "group_id" => Row("player_groups")),
    table!("game_sessions", "group_id" => Row("player_groups"), "party_id" => Row("parties")),
    table!("facts", "group_id" => Row("player_groups"), "game_session_id" => Row("game_sessions"), "author_id" => Person),
    table!("quests", "group_id" => Row("player_groups"), "parent_id" => Row("quests"), "assigned_party_id" => Row("parties"), "created_by_user_id" => Person),
    table!("random_tables", "created_by_user_id" => Person),
    table!("invest_boards", "group_id" => Row("player_groups")),
    table!("calendar_events", "group_id" => Row("player_groups"), "entity_id" => Row("entities"), "session_id" => Row("game_sessions"), "character_id" => Row("player_characters"), "party_id" => Row("parties"), "created_by_user_id" => Person),
    table!("world_calendars"),
    table!("calendar_day_icons"),
    table!("ai_instructions"),
    table!("prompt_presets"),
    table!("page_albums", "parent_id" => Row("page_albums")),
    table!("page_docs", "album_id" => Row("page_albums")),
    table!("character_sheets", "template_id" => Row("page_docs"), required, "owner_user_id" => Person, required, "player_character_id" => Row("player_characters")),
    table!("audio_albums", "parent_id" => Row("audio_albums")),
    table!("audio_clips", "album_id" => Row("audio_albums"), "entity_id" => Row("entities")),
    table!("video_albums", "parent_id" => Row("video_albums")),
    table!("video_clips", "album_id" => Row("video_albums"), "entity_id" => Row("entities")),
    table!("image_albums", "parent_id" => Row("image_albums")),
    table!("media_titles"),
    table!("map_props"),
    table!("combat_sessions", "group_id" => Row("player_groups"), "game_session_id" => Row("game_sessions"), "party_id" => Row("parties")),
    table!("schematics", "group_id" => Row("player_groups"), "combat_session_id" => Row("combat_sessions")),
    table!("schematic_floors", "schematic_id" => Row("schematics"), required),
    table!("map_events", "schematic_id" => Row("schematics"), required),
    table!("entity_map_links", "entity_id" => Row("entities"), required),
    table!("world_handouts", "group_id" => Row("player_groups")),
    table!("private_notes", "player_user_id" => Person, required, "author_id" => Person),
    table!("character_companions", "character_id" => Row("player_characters"), required),
    table!("character_journal_entries", "character_id" => Row("player_characters"), required, "session_id" => Row("game_sessions")),
    table!("character_keepsakes", "character_id" => Row("player_characters"), required),
    table!("character_log", "character_id" => Row("player_characters"), required),
    table!("character_prefs", "character_id" => Row("player_characters"), required),
    table!("world_theme_assets"),
    table!("campaigns", "session_id" => Row("game_sessions")),
    table!("campaign_summary_links", "campaign_id" => Row("campaigns"), required, "entity_id" => Row("entities"), required),
];

type Ids = HashMap<&'static str, HashMap<i64, i64>>;
type Rows = Vec<BTreeMap<String, Sql>>;

struct Plan {
    ids: Ids,
    people: HashMap<i64, i64>,
    /// old text -> new text, applied to every text value
    renames: Vec<(String, String)>,
    /// old map / schematic slug -> new
    slugs: HashMap<String, String>,
}

impl Plan {
    fn row(&self, table: &str, old: i64) -> Option<i64> {
        self.ids.get(table).and_then(|m| m.get(&old)).copied()
    }

    /// Links written in text, and the paths of files that moved.
    fn text(&self, s: &str) -> String {
        static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = LINK.get_or_init(|| regex::Regex::new(r"(/entity/|/characters/|/quests/|/sessions/|/parties/|/maps/schematic/)([A-Za-z0-9_-]+)").expect("pattern"));
        let linked = re.replace_all(s, |c: &regex::Captures| {
            let table = match &c[1] {
                "/entity/" => "entities",
                "/characters/" => "player_characters",
                "/quests/" => "quests",
                "/sessions/" => "game_sessions",
                "/parties/" => "parties",
                _ => "",
            };
            let new = if table.is_empty() {
                self.slugs.get(&c[2]).cloned()
            } else {
                c[2].parse().ok().and_then(|n| self.row(table, n)).map(|n: i64| n.to_string())
            };
            format!("{}{}", &c[1], new.as_deref().unwrap_or(&c[2]))
        });
        self.renames.iter().fold(linked.into_owned(), |acc, (from, to)| acc.replace(from.as_str(), to))
    }

    /// Ids inside a JSON value. `list`: what a bare number in this place means.
    fn json(&self, v: &Value, list: Option<&str>) -> Value {
        match v {
            Value::Array(a) => Value::Array(
                a.iter()
                    .filter_map(|x| match (x.as_i64(), list) {
                        (Some(n), Some(t)) => self.row(t, n).map(|n| json!(n)),
                        _ => Some(self.json(x, list)),
                    })
                    .collect(),
            ),
            Value::Object(o) => {
                let is_pc = o.get("kind").and_then(Value::as_str) == Some("player_character");
                Value::Object(
                    o.iter()
                        .map(|(k, x)| {
                            let table = match k.as_str() {
                                "entity_id" if is_pc => Some("player_characters"),
                                "entity_id" => Some("entities"),
                                "pc_id" | "character_id" => Some("player_characters"),
                                "party_id" => Some("parties"),
                                "quest_id" => Some("quests"),
                                "game_session_id" => Some("game_sessions"),
                                "schematic_id" => Some("schematics"),
                                "id" if list == Some("entities") => Some("entities"),
                                _ => None,
                            };
                            let new = match (table, x.as_i64()) {
                                (Some(t), Some(n)) => self.row(t, n).map_or(Value::Null, |n| json!(n)),
                                _ => self.json(x, None),
                            };
                            (k.clone(), new)
                        })
                        .collect(),
                )
            }
            Value::String(s) => Value::String(self.text(s)),
            other => other.clone(),
        }
    }

    fn value(&self, column: &str, v: &Sql) -> Sql {
        let Sql::Text(s) = v else { return v.clone() };
        if column.ends_with("_json") {
            if let Ok(parsed @ (Value::Array(_) | Value::Object(_))) = serde_json::from_str::<Value>(s) {
                let list = match column {
                    "member_pc_ids_json" => Some("player_characters"),
                    "member_entity_ids_json" | "linked_entities_json" => Some("entities"),
                    "group_ids_json" => Some("player_groups"),
                    _ => None,
                };
                let new = self.json(&parsed, list);
                return if new == parsed { v.clone() } else { Sql::Text(new.to_string()) };
            }
        }
        Sql::Text(self.text(s))
    }
}

fn columns(db: &Connection, table: &str) -> Vec<String> {
    let Ok(mut st) = db.prepare("SELECT name FROM pragma_table_info(?1)") else { return vec![] };
    st.query_map([table], |r| r.get(0)).map(|r| r.flatten().collect()).unwrap_or_default()
}

fn rows(db: &Connection, table: &str) -> Result<Rows, String> {
    let cols = columns(db, table);
    if cols.is_empty() {
        return Ok(vec![]);
    }
    let mut st = db.prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid")).or_else(|_| db.prepare(&format!("SELECT * FROM \"{table}\""))).map_err(|e| e.to_string())?;
    let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let out = st
        .query_map([], |r| names.iter().enumerate().map(|(i, n)| Ok((n.clone(), r.get::<_, Sql>(i)?))).collect::<Result<BTreeMap<_, _>, rusqlite::Error>>())
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn int(row: &BTreeMap<String, Sql>, column: &str) -> Option<i64> {
    match row.get(column) {
        Some(Sql::Integer(n)) => Some(*n),
        _ => None,
    }
}

fn text<'a>(row: &'a BTreeMap<String, Sql>, column: &str) -> &'a str {
    match row.get(column) {
        Some(Sql::Text(s)) => s,
        _ => "",
    }
}

/// `base`, `base-2`, ... : the first that no row has and that was not just handed out.
fn free_slug(db: &Connection, table: &str, base: &str, used: &mut BTreeSet<String>, taken: &dyn Fn(&str) -> bool) -> String {
    let mut n = 1;
    loop {
        let slug = if n == 1 { base.to_string() } else { format!("{base}-{n}") };
        let there: i64 = db.query_row(&format!("SELECT COUNT(*) FROM \"{table}\" WHERE slug = ?1"), [&slug], |r| r.get(0)).unwrap_or(0);
        if there == 0 && !taken(&slug) && used.insert(format!("{table}/{slug}")) {
            return slug;
        }
        n += 1;
    }
}

fn email_hash(email: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(email.trim().to_lowercase().as_bytes()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    size(a) == size(b) && matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

/// Where each file of the snapshot goes under `uploads/`: (from, to as a relative path, already there).
fn place_files(unpacked: &Path, uploads: &Path, plan: &mut Plan, old_world: i64, new_world: i64) -> Vec<(PathBuf, String, bool)> {
    let from = unpacked.join("uploads");
    let (all, families) = stage::index_uploads(&from);
    let mut moves: BTreeMap<String, String> = BTreeMap::new();
    let mut family_names: Vec<&String> = families.keys().collect();
    family_names.sort();
    for family in family_names {
        let files = &families[family];
        let mut parts = family.splitn(3, '/');
        let (first, second, rest) = (parts.next().unwrap_or(""), parts.next(), parts.next());
        let moved = match (first, second, rest) {
            ("themes", Some(w), Some(rest)) if w == old_world.to_string() => Some(format!("themes/{new_world}/{rest}")),
            ("session_media" | "live", Some(sid), Some(rest)) => sid.parse().ok().and_then(|n| plan.row("game_sessions", n)).map(|n| format!("{first}/{n}/{rest}")),
            ("maps" | "schematics", Some(name), None) => plan.slugs.get(name).map(|new| format!("{first}/{new}")),
            _ => None,
        };
        let mut target = moved.unwrap_or_else(|| family.clone());
        // a file of that name with other contents stays as it is
        let tail = |file: &str| {
            let name = file.rsplit('/').next().unwrap_or("");
            let stem = family.rsplit('/').next().unwrap_or("");
            name.strip_prefix(stem).unwrap_or(name).to_string()
        };
        let base = target.clone();
        let mut n = 1;
        while files.iter().any(|f| {
            let to = uploads.join(format!("{target}{}", tail(f)));
            to.exists() && !same_file(&from.join(f), &to)
        }) {
            n += 1;
            target = format!("{base}-restored{n}");
        }
        for f in files {
            moves.insert(f.clone(), format!("{target}{}", tail(f)));
        }
    }
    let mut out = vec![];
    for f in &all {
        let Some(to) = moves.get(f) else { continue };
        if to != f {
            plan.renames.push((format!("uploads/{f}"), format!("uploads/{to}")));
        }
        out.push((from.join(f), to.clone(), uploads.join(to).exists()));
    }
    // the longest first, so that no rename catches the start of another's name
    plan.renames.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    out
}

pub fn import(cfg: &Config, unpacked: &Path, old_world: i64, date: &str) -> Result<Value, String> {
    let src = stage::read_only(&unpacked.join("world.db"))?;
    let manifest: Value = std::fs::read(unpacked.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("The snapshot has no manifest")?;
    let db = crate::writes::open(cfg).ok_or("The database is unavailable")?;
    let fail = |e: rusqlite::Error| format!("The new world could not be written: {e}");
    let data = data_dir(cfg);
    let (uploads, maps) = (data.join("uploads"), data.join("maps"));
    let mut created: Vec<PathBuf> = vec![];
    db.execute_batch("BEGIN IMMEDIATE").map_err(fail)?;
    let result = (|| -> Result<Value, String> {
        let world = rows(&src, "worlds")?.into_iter().next().ok_or("The snapshot has no world")?;
        let new_world: i64 = db.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM worlds", [], |r| r.get(0)).map_err(fail)?;
        let mut plan = Plan { ids: HashMap::new(), people: HashMap::new(), renames: vec![], slugs: HashMap::new() };

        // people, by e-mail
        let live: HashMap<String, i64> = {
            let mut st = db.prepare("SELECT id, email FROM users").map_err(fail)?;
            let out = st.query_map([], |r| Ok((email_hash(&r.get::<_, String>(1)?), r.get(0)?))).map_err(fail)?.flatten().collect();
            out
        };
        for (old, hash) in manifest["people"].as_object().into_iter().flatten() {
            if let (Ok(old), Some(new)) = (old.parse::<i64>(), hash.as_str().and_then(|h| live.get(h))) {
                plan.people.insert(old, *new);
            }
        }

        // every row's new id before anything is written, so that references forward and to itself work
        let mut staged: Vec<(&Table, Rows)> = vec![];
        for t in TABLES {
            if columns(&db, t.name).is_empty() {
                continue;
            }
            let mut list = rows(&src, t.name)?;
            if list.iter().any(|r| r.contains_key("id")) {
                let mut next: i64 = db.query_row(&format!("SELECT COALESCE(MAX(id), 0) + 1 FROM \"{}\"", t.name), [], |r| r.get(0)).map_err(fail)?;
                let map = plan.ids.entry(t.name).or_default();
                list.retain(|r| {
                    let Some(old) = int(r, "id") else { return true };
                    // the app's own templates are on this server already
                    if matches!(t.name, "entity_templates" | "sheet_templates") && matches!(r.get("world_id"), Some(Sql::Null)) {
                        if let Ok(here) = db.query_row(&format!("SELECT id FROM \"{}\" WHERE slug = ?1 AND world_id IS NULL", t.name), [text(r, "slug")], |x| x.get::<_, i64>(0)) {
                            map.insert(old, here);
                            return false;
                        }
                    }
                    map.insert(old, next);
                    next += 1;
                    true
                });
            }
            staged.push((t, list));
        }

        // slugs that must be new: maps and schematics share the addresses their pictures and links use
        let mut used = BTreeSet::new();
        let map_slugs = stage::world_map_slugs(&unpacked.join("maps"), old_world);
        for slug in &map_slugs {
            let mut n = 1;
            let new = loop {
                let candidate = if n == 1 { slug.clone() } else { format!("{slug}-{n}") };
                // a map's name is free when neither a file nor markings left over from an earlier map use it
                let marked: i64 = db.query_row("SELECT COUNT(*) FROM map_overlays WHERE slug = ?1", [&candidate], |r| r.get(0)).unwrap_or(0);
                if marked == 0 && !maps.join(format!("{candidate}.json")).exists() && used.insert(format!("maps/{candidate}")) {
                    break candidate;
                }
                n += 1;
            };
            plan.slugs.insert(slug.clone(), new);
        }
        let mut own_slugs: HashMap<(&str, i64), String> = HashMap::new();
        for (t, list) in &staged {
            if !matches!(t.name, "entity_templates" | "sheet_templates" | "random_tables" | "invest_boards" | "schematics") {
                continue;
            }
            for r in list {
                let (Some(old), slug) = (int(r, "id"), text(r, "slug")) else { continue };
                let slug = slug.to_string();
                let new = free_slug(&db, t.name, &slug, &mut used, &|_| false);
                if t.name == "schematics" {
                    plan.slugs.insert(slug, new.clone());
                }
                own_slugs.insert((t.name, old), new);
            }
        }

        let files = place_files(unpacked, &uploads, &mut plan, old_world, new_world);
        plan.renames.push((format!("themes/{old_world}/"), format!("themes/{new_world}/")));
        plan.renames.push((format!("/worlds/{old_world}/"), format!("/worlds/{new_world}/")));

        // the world itself
        let mut world_slugs = BTreeSet::new();
        let slug = free_slug(&db, "worlds", &format!("{}-restored", text(&world, "slug")), &mut world_slugs, &|_| false);
        let name = format!("{} (restored {date})", text(&world, "name"));
        let insert = |table: &str, live: &[String], values: &BTreeMap<String, Sql>| -> Result<(), String> {
            let cols: Vec<&String> = values.keys().filter(|c| live.contains(c)).collect();
            let names = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
            let marks = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
            db.execute(&format!("INSERT INTO \"{table}\" ({names}) VALUES ({marks})"), params_from_iter(cols.iter().map(|c| &values[*c]))).map(|_| ()).map_err(fail)
        };
        let mut row: BTreeMap<String, Sql> = world.iter().map(|(c, v)| (c.clone(), plan.value(c, v))).collect();
        row.insert("id".into(), Sql::Integer(new_world));
        row.insert("slug".into(), Sql::Text(slug.clone()));
        row.insert("name".into(), Sql::Text(name.clone()));
        insert("worlds", &columns(&db, "worlds"), &row)?;

        let mut imported: BTreeMap<String, i64> = BTreeMap::new();
        let mut left_out: i64 = 0;
        for (t, list) in &staged {
            let live = columns(&db, t.name);
            'rows: for r in list {
                let mut out: BTreeMap<String, Sql> = r.iter().map(|(c, v)| (c.clone(), plan.value(c, v))).collect();
                for (column, to, required) in t.refs {
                    if !out.contains_key(*column) {
                        continue;
                    }
                    let new = int(r, column).and_then(|old| match to {
                        To::Row(table) => plan.row(table, old),
                        To::Person => plan.people.get(&old).copied(),
                    });
                    if new.is_none() && *required {
                        left_out += 1;
                        continue 'rows;
                    }
                    out.insert(column.to_string(), new.map_or(Sql::Null, Sql::Integer));
                }
                if let Some(old) = int(r, "id") {
                    if let Some(new) = plan.row(t.name, old) {
                        out.insert("id".into(), Sql::Integer(new));
                    }
                    if let Some(s) = own_slugs.get(&(t.name, old)) {
                        out.insert("slug".into(), Sql::Text(s.clone()));
                    }
                }
                if out.contains_key("world_id") {
                    out.insert("world_id".into(), Sql::Integer(new_world));
                }
                if t.name == "entity_map_links" {
                    if let Some(s) = plan.slugs.get(text(r, "ref")) {
                        out.insert("ref".into(), Sql::Text(s.clone()));
                    }
                }
                insert(t.name, &live, &out)?;
                *imported.entry(t.name.to_string()).or_default() += 1;
            }
        }

        // files: new names only, nothing is written over
        let (mut written, mut kept) = (vec![], 0);
        for (from, to, there) in &files {
            if *there {
                kept += 1;
                continue;
            }
            let target = uploads.join(to);
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::copy(from, &target).map_err(|e| format!("A file could not be restored: {e}"))?;
            created.push(target.clone());
            written.push(target);
        }
        for slug in &map_slugs {
            let new = &plan.slugs[slug];
            let raw = std::fs::read(unpacked.join("maps").join(format!("{slug}.json"))).map_err(|e| e.to_string())?;
            let mut v: Value = serde_json::from_slice(&raw).map_err(|e| format!("A map of the snapshot is damaged: {e}"))?;
            v = plan.json(&v, None);
            v["world_id"] = json!(new_world);
            if v.get("slug").is_some() {
                v["slug"] = json!(new);
            }
            std::fs::create_dir_all(&maps).map_err(|e| e.to_string())?;
            let target = maps.join(format!("{new}.json"));
            std::fs::write(&target, v.to_string()).map_err(|e| e.to_string())?;
            created.push(target);
            for r in rows(&src, "map_overlays")?.iter().filter(|r| text(r, "slug") == slug) {
                let mut out: BTreeMap<String, Sql> = r.iter().filter(|(c, _)| c.as_str() != "id").map(|(c, v)| (c.clone(), plan.value(c, v))).collect();
                out.insert("slug".into(), Sql::Text(new.clone()));
                insert("map_overlays", &columns(&db, "map_overlays"), &out)?;
            }
        }
        crate::upload_access::record(&db, &uploads, &written, Some(new_world), 0);

        let mut not_imported = stage::counts(&src);
        not_imported.retain(|t, _| !TABLES.iter().any(|x| x.name == t) && !matches!(t.as_str(), "worlds" | "map_overlays" | "upload_owners"));
        if unpacked.join("cartographer").is_dir() {
            not_imported.entry("cartographer files".into()).or_insert(1);
        }
        Ok(json!({"world": {"id": new_world, "slug": slug, "name": name}, "imported": imported, "not_imported": not_imported,
            "rows_left_out": left_out, "files_written": written.len(), "files_already_there": kept, "maps": map_slugs.len()}))
    })();
    let done = match &result {
        Ok(_) => db.execute_batch("COMMIT").map_err(fail),
        Err(_) => db.execute_batch("ROLLBACK").map_err(fail),
    };
    if result.is_err() || done.is_err() {
        if done.is_err() {
            let _ = db.execute_batch("ROLLBACK");
        }
        for p in &created {
            let _ = std::fs::remove_file(p);
        }
    }
    done.and(result)
}
