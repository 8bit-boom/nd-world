//! Who may have a file under `uploads/`: a file that belongs to a world goes to the people of that world (the site GM has every
//! world), and a chat attachment is used only by whoever uploaded it, or the GM.
//!
//! Which worlds a file belongs to:
//! * `themes/<world>/` and `session_media/<session>/` say it in their path, a map picture `maps/<slug>` in the map's JSON;
//! * `upload_owners` records the world and the person of every upload made through the app since this table exists;
//! * what the database says: every world whose content names the file. Content only the GM, an assistant or an owner writes (and
//!   addresses the server itself writes) counts first. Text a player can write counts only for a file nothing else owns, so a player
//!   cannot open another world's picture by pasting its address into their own notes.
//!
//! A file with no owner by any of these (an old orphan, a site-wide picture, one only a shared row names) stays as it was: any
//! signed-in person who has the address. A denial is never a guess; a database that cannot be read answers nothing at all.
//!
//! Over all of that stands strict secrecy (`strict_locked`): the picture of a strict map, in every copy, is for those who edit Maps
//! in that map's world. Players get the masked `/maps/schematic/<slug>/bg.webp` instead.
use std::collections::HashSet;
use std::path::Path;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use rusqlite::Connection;
use serde_json::Value;

/// Additive: one new table, made at boot and again before the first write (a database Python still looks after has no boot here).
pub fn ensure_table(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS upload_owners (
            path TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER,
            user_id INTEGER,
            created_at INTEGER NOT NULL DEFAULT 0
        );",
    )
}

/// The name a file and its copies (another picture format, the `_thumb` and `_display` sizes) share: `dir/stem`.
pub(crate) fn family(rel: &str) -> String {
    let (dir, name) = rel.rsplit_once('/').map_or(("", rel), |(d, n)| (d, n));
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let stem = stem.strip_suffix("_thumb").or_else(|| stem.strip_suffix("_display")).unwrap_or(stem);
    if dir.is_empty() { stem.to_string() } else { format!("{dir}/{stem}") }
}

/// Records who uploaded the files a request made, and in which world. Called after the request's own commit, so it never turns a
/// read transaction into a write one. Map pictures are left out (the map's JSON names their world), as are upload scratch files.
pub(crate) fn record(db: &Connection, uploads: &Path, created: &[std::path::PathBuf], world: Option<i64>, user: i64) {
    let mut keys = vec![];
    for p in created {
        let Ok(rel) = p.strip_prefix(uploads) else { continue };
        let Some(rel) = rel.to_str() else { continue };
        let scratch = rel.split('/').any(|seg| seg.starts_with('.') || seg == "_chunks" || seg == "_gateway");
        if !scratch && !rel.starts_with("maps/") {
            keys.push(family(rel));
        }
    }
    if keys.is_empty() {
        return;
    }
    let now = crate::util::now_secs() as i64;
    let written = ensure_table(db).and_then(|_| {
        for k in &keys {
            db.execute("INSERT OR REPLACE INTO upload_owners (path, world_id, user_id, created_at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![k, world, user, now])?;
        }
        Ok(())
    });
    if let Err(e) = written {
        eprintln!("nd-gateway: the owner of an upload could not be recorded ({e})");
    }
}

type Record = (Option<i64>, Option<i64>);

/// The record of a file: Some(None) when there is none (or no table yet), None when the database could not say.
fn recorded(db: &Connection, key: &str) -> Option<Option<Record>> {
    match db.query_row("SELECT world_id, user_id FROM upload_owners WHERE path = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))) {
        Ok(r) => Some(Some(r)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
        Err(e) if e.to_string().contains("no such table") => Some(None),
        Err(_) => None,
    }
}

fn ids(db: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Option<Vec<i64>> {
    let mut st = db.prepare(sql).ok()?;
    let rows = st.query_map(params, |r| r.get::<_, i64>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok();
    rows
}

/// A path inside `uploads/` as compared by `strict_locked`: (folder, file name), in lower case so that a data folder on a disk that
/// ignores case cannot be asked for in another spelling.
fn folded(rel: &str) -> (String, String) {
    let rel = rel.to_lowercase();
    rel.rsplit_once('/').map_or_else(|| (String::new(), rel.clone()), |(d, n)| (d.to_string(), n.to_string()))
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// Whether the file `rel` is the picture at `picture` or a copy of it: the same name under any extension, its `_thumb` or `_display`
/// size, or a half-written side file of one of them.
fn copy_of(rel: &str, picture: &str) -> bool {
    let (dir, name) = folded(rel);
    let (their_dir, their_name) = folded(picture);
    let base = stem(&their_name);
    if dir != their_dir || base.is_empty() {
        return false;
    }
    match name.strip_prefix('.') {
        Some(side) => ["", "_thumb", "_display"].iter().any(|size| side.starts_with(&format!("{base}{size}."))),
        None => ["", "_thumb", "_display"].iter().any(|size| stem(&name) == format!("{base}{size}")),
    }
}

/// The files under `uploads/` that a map's stored picture address can mean: as written, percent-decoded, and with links resolved.
fn pictures_at(uploads: &Path, url: &str) -> Vec<String> {
    let url = url.split(['?', '#']).next().unwrap_or("");
    // read as the masked picture reads it: what follows /uploads/, else the whole address as a path under uploads/
    let rel = url.split_once("/uploads/").map_or(url, |(_, r)| r);
    let rel = rel.strip_prefix("uploads/").unwrap_or(rel);
    if rel.is_empty() || rel.starts_with('/') {
        return vec![];
    }
    let mut out = vec![rel.to_string()];
    if let Ok(decoded) = percent_encoding::percent_decode_str(rel).decode_utf8() {
        out.push(decoded.into_owned());
    }
    if let Ok(root) = uploads.canonicalize() {
        let linked: Vec<String> = out.iter().filter_map(|r| root.join(r).canonicalize().ok()?.strip_prefix(&root).ok()?.to_str().map(str::to_string)).collect();
        out.extend(linked);
    }
    out
}

/// A picture under `maps/` that a world map shows as its own: the map's page gives it to players whole, so it hides nothing.
fn world_map_picture(data_dir: &Path, rel: &str) -> bool {
    rel.strip_prefix("maps/").is_some_and(|name| !name.contains('/') && data_dir.join("maps").join(format!("{}.json", stem(name))).is_file())
}

/// Whether the file at `rel` (inside `uploads/`, links resolved) is the picture of a strict map that `user` does not edit: the
/// picture the map names, or one kept under the map's own name, in any copy. None: the database could not be read.
pub(crate) fn strict_locked(db: &Connection, data_dir: &Path, user: i64, rel: &str) -> Option<bool> {
    if is_gm(db, user) || world_map_picture(data_dir, rel) {
        return Some(false);
    }
    // a strict map's settings say `true` somewhere, which JSON can spell in no other way
    let mut st = match db.prepare_cached("SELECT * FROM schematics WHERE instr(coalesce(fog_json, ''), 'true') > 0") {
        Ok(st) => st,
        Err(e) if e.to_string().contains("no such table") || e.to_string().contains("no such column") => return Some(false),
        Err(_) => return None,
    };
    let maps = st.query_map([], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let uploads = data_dir.join("uploads");
    for sc in maps {
        let text = |k: &str| sc.get(k).and_then(Value::as_str).unwrap_or("");
        let mut pictures = pictures_at(&uploads, text("image_url"));
        if !text("slug").is_empty() {
            pictures.push(format!("schematics/{}", text("slug")));
        }
        if !pictures.iter().any(|p| copy_of(rel, p)) || !crate::edits::map_is_strict(&sc)? {
            continue;
        }
        if !edits_maps(db, user, sc.get("world_id").and_then(Value::as_i64))? {
            return Some(true);
        }
    }
    Some(false)
}

/// Whether `user` (not the GM) may edit Maps in that world (`world_can_edit_section`, by their role there).
fn edits_maps(db: &Connection, user: i64, world: Option<i64>) -> Option<bool> {
    let Some(world) = world else { return Some(false) };
    let found = db.query_row("SELECT m.role, w.section_access_json, w.custom_kinds_json FROM world_memberships m JOIN worlds w ON w.id = m.world_id \
         WHERE m.user_id = ?1 AND m.world_id = ?2", [user, world], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)));
    let (role, access, kinds) = match found {
        Ok(found) => found,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Some(false),
        Err(_) => return None,
    };
    let role = if matches!(role.as_deref(), Some("assistant" | "owner")) { "assistant" } else { "player" };
    Some(nd_perm::sections::section_level(false, Some(role), access.as_deref(), kinds.as_deref(), "maps")? == "edit")
}

/// Whether `user` (not the GM) may be sent the file at `rel`, a path inside `uploads/` with every link already resolved.
/// None: the database could not be read, so the request is not answered.
pub(crate) fn may_view(db: &Connection, data_dir: &Path, user: i64, rel: &str) -> Option<bool> {
    if rel.split('/').next().is_some_and(|f| f.eq_ignore_ascii_case(crate::originals::FOLDER)) {
        return Some(false);
    }
    if strict_locked(db, data_dir, user, rel)? {
        return Some(false);
    }
    let mine: HashSet<i64> = ids(db, "SELECT world_id FROM world_memberships WHERE user_id = ?1", &[&user])?.into_iter().collect();
    // someone who is in every world (every site with one world) may have every file: nothing to work out
    if ids(db, "SELECT id FROM worlds", &[])?.iter().all(|w| mine.contains(w)) {
        return Some(true);
    }
    let key = family(rel);
    let mut owned = false;
    // true: this owner is one of the viewer's worlds
    let mut claim = |w: i64, owned: &mut bool| {
        *owned = true;
        mine.contains(&w)
    };

    let mut parts = rel.split('/');
    let (first, second) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if let Ok(n) = second.parse::<i64>() {
        let world = match first {
            "themes" => Some(n),
            "session_media" => db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [n], |r| r.get(0)).ok(),
            _ => None,
        };
        if world.is_some_and(|w| claim(w, &mut owned)) {
            return Some(true);
        }
    }
    if let Some(slug) = key.strip_prefix("maps/") {
        if let Some(w) = std::fs::read(data_dir.join("maps").join(format!("{slug}.json"))).ok().and_then(|raw| map_world(&raw)) {
            if claim(w, &mut owned) {
                return Some(true);
            }
        }
    }
    let record = recorded(db, &key)?;
    if record.and_then(|r| r.0).is_some_and(|w| claim(w, &mut owned)) {
        return Some(true);
    }

    let needles = needles(&key, rel);
    let tables = tables(db)?;
    // content the GM, assistants, owners and the server write
    let found = references(db, data_dir, &tables, &needles, rel, Writer::Trusted, &mine)?;
    if found.everyone || found.mine {
        return Some(true);
    }
    owned |= found.any;
    // text a player can write
    if owned {
        // ...which still counts for the uploader's own file, in the worlds they are in
        let Some(uploader) = record.and_then(|r| r.1).filter(|u| !is_gm(db, *u)) else { return Some(false) };
        let theirs: HashSet<i64> = ids(db, "SELECT world_id FROM world_memberships WHERE user_id = ?1", &[&uploader])?.into_iter().collect();
        let shared: HashSet<i64> = mine.intersection(&theirs).copied().collect();
        if shared.is_empty() {
            return Some(false);
        }
        return Some(references(db, data_dir, &tables, &needles, rel, Writer::Player, &shared)?.mine);
    }
    let found = references(db, data_dir, &tables, &needles, rel, Writer::Player, &mine)?;
    Some(found.everyone || found.mine || !found.any)
}

fn is_gm(db: &Connection, user: i64) -> bool {
    db.query_row("SELECT is_gm FROM users WHERE id = ?1", [user], |r| r.get::<_, Option<bool>>(0)).ok().flatten().unwrap_or(false)
}

/// The world of a stored map (`data/maps/<slug>.json`); one that names none is the first world's, as the maps page reads it.
fn map_world(raw: &[u8]) -> Option<i64> {
    let data: Value = serde_json::from_slice(raw).ok()?;
    match data.as_object()?.get("world_id") {
        None => Some(1),
        Some(v) => v.as_i64(),
    }
}

/// The ways stored text can spell the address of the file or of one of its copies.
fn needles(key: &str, rel: &str) -> Vec<String> {
    const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'.').remove(b'-').remove(b'_').remove(b'~');
    let mut spellings = vec![key.to_string(), utf8_percent_encode(key, KEEP).to_string()];
    // inside JSON written with ensure_ascii a letter outside ASCII is \uXXXX
    spellings.push(key.encode_utf16().map(|u| if u < 128 { (u as u8 as char).to_string() } else { format!("\\u{u:04x}") }).collect());
    spellings.sort();
    spellings.dedup();
    let mut out = vec![];
    for s in spellings {
        for end in [".", "_thumb.", "_display."] {
            out.push(format!("uploads/{s}{end}"));
        }
        if !rel.rsplit('/').next().unwrap_or("").contains('.') {
            out.push(format!("uploads/{s}"));
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Writer {
    Trusted,
    Player,
}

#[derive(Default)]
struct Found {
    /// one of the asked-for worlds names the file
    mine: bool,
    /// some world names it
    any: bool,
    /// a row that belongs to no world names it (a site-wide setting, a shared library)
    everyone: bool,
}

struct Table {
    name: String,
    columns: Vec<String>,
}

/// Tables that only keep copies of other content (history, search indexes, import work), and this module's own.
fn skipped(name: &str) -> bool {
    name.starts_with("sqlite_") || name.contains("fts") || name.starts_with("archive_") || name.starts_with("import_") || name.starts_with("doc_import")
        || matches!(name, "upload_owners" | "entity_revisions" | "vault_chunks" | "ai_project_source_chunks" | "media_rename_log" | "media_rename_runs" | "starred_images")
}

fn tables(db: &Connection) -> Option<Vec<Table>> {
    let mut st = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name != 'entities', name").ok()?;
    let names = st.query_map([], |r| r.get::<_, String>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let mut out = vec![];
    for name in names.into_iter().filter(|n| !skipped(n) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        let mut st = db.prepare_cached("SELECT name FROM pragma_table_info(?1)").ok()?;
        let columns = st.query_map([&name], |r| r.get::<_, String>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        out.push(Table { name, columns: columns.into_iter().filter(|c| c.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).collect() });
    }
    Some(out)
}

/// The columns of `table` that only trusted people or the server write: None for all of them, an empty list for none.
fn trusted_columns(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "entities" | "entity_notes" | "entity_templates" | "entity_media_meta" | "sheet_templates" | "schematics" | "map_overlays" | "map_props"
        | "map_events" | "audio_clips" | "video_clips" | "page_docs" | "image_albums" | "media_titles" | "world_handouts" | "calendar_day_icons"
        | "world_calendars" | "game_sessions" | "worlds" | "world_theme_history" | "world_theme_drafts" | "invest_boards"
        | "session_room_items" | "campaigns" | "facts" | "private_notes" | "ai_instructions" | "app_settings" => None,
        t if t.starts_with("cartographer_") => None,
        "player_characters" => Some(&["portrait_url"]),
        // the log beside it names combatants as their players named them
        "combat_sessions" => Some(&["combatants_json"]),
        "image_jobs" => Some(&["result_urls_json"]),
        "audio_jobs" => Some(&["attachment_url", "audio_path"]),
        _ => Some(&[]),
    }
}

/// Tables where a row is trusted when its author is (the column that names the author).
fn author_column(table: &str) -> Option<&'static str> {
    match table {
        "quests" | "random_tables" | "calendar_events" => Some("created_by_user_id"),
        "direct_interactions" => Some("from_user_id"),
        _ => None,
    }
}

/// A JSON column in which a player can type a `name` or a `label` (a dropped item, a character's token): an address there does not count.
fn typed_json(table: &str, column: &str) -> bool {
    matches!((table, column), ("schematics", "elements_json") | ("combat_sessions", "combatants_json"))
}

fn json_names(v: &Value, needles: &[String]) -> bool {
    match v {
        Value::String(s) => needles.iter().any(|n| s.contains(n.as_str())),
        Value::Array(a) => a.iter().any(|v| json_names(v, needles)),
        Value::Object(o) => o.iter().any(|(k, v)| !matches!(k.as_str(), "name" | "label") && json_names(v, needles)),
        _ => false,
    }
}

/// Which worlds' content names the file, looking only at what `writer` writes. Stops at the first of the `mine` worlds.
fn references(db: &Connection, data_dir: &Path, tables: &[Table], needles: &[String], rel: &str, writer: Writer, mine: &HashSet<i64>) -> Option<Found> {
    let mut found = Found::default();
    let note = |world: Option<i64>, found: &mut Found| match world {
        None => found.everyone = true,
        Some(w) => {
            found.any = true;
            found.mine |= mine.contains(&w);
        }
    };
    for t in tables {
        let has = |c: &str| t.columns.iter().any(|x| x == c);
        // the world of a row, as SQL over `t`
        let world = match t.name.as_str() {
            "worlds" => "t.id",
            "entity_notes" => "(SELECT e.world_id FROM entities e WHERE e.id = t.entity_id)",
            "app_settings" => "NULL",
            _ if has("world_id") => "t.world_id",
            _ => continue,
        };
        let author = author_column(&t.name).filter(|c| has(c));
        let (columns, filter): (Vec<&String>, String) = if let Some(by) = author {
            let trusted = format!(
                "(t.{by} IS NULL OR EXISTS (SELECT 1 FROM users u WHERE u.id = t.{by} AND u.is_gm = 1) OR EXISTS (SELECT 1 FROM world_memberships m \
                 WHERE m.user_id = t.{by} AND m.world_id = t.world_id AND m.role IN ('assistant', 'owner')))");
            let filter = if writer == Writer::Trusted { trusted } else { format!("NOT {trusted}") };
            (t.columns.iter().collect(), filter)
        } else {
            let trusted = trusted_columns(&t.name);
            let wanted = |c: &&String| match trusted {
                None => writer == Writer::Trusted,
                Some(list) => list.contains(&c.as_str()) == (writer == Writer::Trusted),
            };
            // a note whose entity is gone belongs to no world and says nothing
            let filter = if t.name == "entity_notes" { "EXISTS (SELECT 1 FROM entities e WHERE e.id = t.entity_id)" } else { "1" };
            (t.columns.iter().filter(wanted).collect(), filter.into())
        };
        if columns.is_empty() {
            continue;
        }
        let plain: Vec<&&String> = columns.iter().filter(|c| !typed_json(&t.name, c)).collect();
        let matching = |c: &str| (1..=needles.len()).map(|i| format!("instr(t.\"{c}\", ?{i}) > 0")).collect::<Vec<_>>().join(" OR ");
        if !plain.is_empty() {
            let any = plain.iter().map(|c| matching(c)).collect::<Vec<_>>().join(" OR ");
            let sql = format!("SELECT DISTINCT CAST({world} AS INTEGER) FROM \"{}\" t WHERE ({any}) AND {filter}", t.name);
            let mut st = db.prepare_cached(&sql).ok()?;
            let worlds = st.query_map(rusqlite::params_from_iter(needles), |r| r.get::<_, Option<i64>>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
            worlds.into_iter().for_each(|w| note(w, &mut found));
        }
        for c in columns.iter().filter(|c| typed_json(&t.name, c)) {
            let sql = format!("SELECT CAST({world} AS INTEGER), CAST(t.\"{c}\" AS TEXT) FROM \"{}\" t WHERE {}", t.name, matching(c));
            let mut st = db.prepare_cached(&sql).ok()?;
            let rows = st.query_map(rusqlite::params_from_iter(needles), |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))).ok()?
                .collect::<Result<Vec<_>, _>>().ok()?;
            for (w, text) in rows {
                if serde_json::from_str::<Value>(&text).map_or(true, |v| json_names(&v, needles)) {
                    note(w, &mut found);
                }
            }
        }
        if found.mine || found.everyone {
            return Some(found);
        }
    }
    if writer == Writer::Trusted {
        // an HTML map is stored by its bare file name
        if let Some(name) = rel.strip_prefix("schematics/") {
            if tables.iter().any(|t| t.name == "schematics" && t.columns.iter().any(|c| c == "html_file")) {
                ids(db, "SELECT world_id FROM schematics WHERE html_file = ?1", &[&name])?.into_iter().for_each(|w| note(Some(w), &mut found));
            }
        }
        // what a world's second screen is showing
        if tables_has_shared_state(db) {
            let any = (1..=needles.len()).map(|i| format!("instr(value, ?{i}) > 0")).collect::<Vec<_>>().join(" OR ");
            let mut st = db.prepare_cached(&format!("SELECT key FROM shared_state WHERE key LIKE 'stage:%' AND ({any})")).ok()?;
            let keys = st.query_map(rusqlite::params_from_iter(needles), |r| r.get::<_, String>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
            for k in keys {
                if let Some(w) = k.strip_prefix("stage:").and_then(|w| w.parse().ok()) {
                    note(Some(w), &mut found);
                }
            }
        }
        // the stored maps (marker pictures and notes)
        for entry in std::fs::read_dir(data_dir.join("maps")).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json") {
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                if needles.iter().any(|n| text.contains(n.as_str())) {
                    if let Some(w) = map_world(text.as_bytes()) {
                        note(Some(w), &mut found);
                    }
                }
            }
        }
    }
    Some(found)
}

fn tables_has_shared_state(db: &Connection) -> bool {
    db.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'shared_state'", [], |_| Ok(())).is_ok()
}

/// Whether `user` (not the GM) may have the server read the chat upload `uploads/ai_attachments/<name>` for them. `name` is the file's
/// own name (links resolved). The uploader is the recorded one, else who started the transcription job for it; an older upload that
/// neither names stays usable by whoever may see it.
pub(crate) fn may_use_attachment(db: &Connection, data_dir: &Path, user: i64, name: &str) -> bool {
    let rel = format!("ai_attachments/{name}");
    let Some(record) = recorded(db, &family(&rel)) else { return false };
    let uploader = record.and_then(|r| r.1).or_else(|| {
        db.query_row("SELECT created_by_user_id FROM audio_jobs WHERE attachment_url = ?1 AND created_by_user_id IS NOT NULL ORDER BY id LIMIT 1",
            [format!("/uploads/{rel}")], |r| r.get(0)).ok()
    });
    match uploader {
        Some(u) => u == user,
        None => may_view(db, data_dir, user, &rel) == Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_and_its_copies_share_one_name() {
        for rel in ["gallery/ab-x.png", "gallery/ab-x.webp", "gallery/ab-x_thumb.avif", "gallery/ab-x_display.webp"] {
            assert_eq!(family(rel), "gallery/ab-x", "{rel}");
        }
        assert_eq!(family("root.png"), "root");
    }

    #[test]
    fn every_copy_of_a_picture_counts_and_a_neighbour_does_not() {
        let picture = "schematics/keep.png";
        for rel in ["schematics/keep.png", "schematics/Keep.WEBP", "Schematics/keep.avif", "schematics/keep_thumb.avif", "schematics/keep_display.webp",
                    "schematics/.keep.png.gw-12", "schematics/.keep_thumb.webp.tmp12"] {
            assert!(copy_of(rel, picture), "{rel}");
        }
        for rel in ["schematics/keep-2.png", "schematics/keeper.png", "gallery/keep.png", "keep.png", "schematics/embeds/keep.png", "schematics/.keeper.png.gw-1"] {
            assert!(!copy_of(rel, picture), "{rel}");
        }
    }

    #[test]
    fn an_address_is_found_however_it_was_stored() {
        let n = needles("gallery/a b-é", "gallery/a b-é.png");
        for stored in ["/uploads/gallery/a b-é.png", "/uploads/gallery/a%20b-%C3%A9.png", "/uploads/gallery/a b-\\u00e9_thumb.webp"] {
            assert!(n.iter().any(|x| stored.contains(x.as_str())), "{stored}");
        }
        assert!(!n.iter().any(|x| "/uploads/gallery/a b-é2.png".contains(x.as_str())));
    }
}
