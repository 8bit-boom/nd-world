//! What a backup is made of.
//!
//! **Whole instance:** a verified `VACUUM INTO` snapshot and a manifest in `stage/full/`, and hard links to every upload, map and Cartographer file in
//! `stage/files/`, taken right after it: a file deleted while the backup runs (or before a second destination's turn) is still there to be read. Where a
//! link cannot be made (another disk) the live folder is read instead.
//!
//! **One world:** `stage/worlds/<id>/` with `world.db` (only that world's rows: no accounts, invite codes or share links) and hard links to the files the
//! world uses, under `uploads/`, `maps/` and `cartographer/`. A hard link costs no space and keeps the file's time.
//!
//! Nothing staged carries a time of its own and everything is written in a fixed order, so data that did not change is byte for byte the same and restic
//! stores nothing new for it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};

use super::content::{self, Content, Omitted};
use super::settings::{base, data_dir, make_dir};
use crate::config::Config;

/// The whole instance as one content choice sends it.
pub struct Chosen {
    pub paths: Vec<PathBuf>,
    pub omitted: Omitted,
}

pub struct Full {
    /// the folders restic reads
    pub paths: Vec<PathBuf>,
    /// the snapshot the world slices are cut from
    pub snapshot: PathBuf,
    /// the folders as staged: (name, where they are read from)
    pub roots: Vec<(&'static str, PathBuf)>,
    tables: Map<String, Value>,
}

pub struct World {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub dir: PathBuf,
}

/// What is never taken from `uploads/`: folders of half-made files, and uploaded AI model files (`content::MODELS`).
pub fn excludes(cfg: &Config) -> Vec<String> {
    let up = data_dir(cfg).join("uploads");
    let up = up.to_string_lossy().replace('\\', "\\\\").replace('*', "\\*").replace('?', "\\?").replace('[', "\\[");
    let mut out: Vec<String> = ["_chunks", "_gateway", ".*"].iter().flat_map(|n| [format!("{up}/{n}"), format!("{up}/**/{n}")]).collect();
    // only the folder at the top: a world's own folder that happens to have this name is its own
    out.push(format!("{up}/{}", content::MODELS));
    out
}

pub fn full_dir(cfg: &Config) -> PathBuf {
    base(cfg).join("stage").join("full")
}

pub(crate) fn roots(cfg: &Config) -> [(&'static str, PathBuf); 3] {
    let data = data_dir(cfg);
    let accel = std::path::absolute(&cfg.accel_root).unwrap_or_else(|_| cfg.accel_root.clone());
    [("uploads", data.join("uploads")), ("maps", data.join("maps")), ("cartographer", accel.join("cartographer"))]
}

pub fn full(cfg: &Config) -> Result<Full, String> {
    let dir = full_dir(cfg);
    let _ = std::fs::remove_dir_all(&dir);
    make_dir(&dir).map_err(|e| format!("The staging folder could not be made: {e}"))?;
    if !crate::disk::snapshot_fits(&cfg.db_path, &dir) {
        return Err("Not enough free disk space for the database snapshot".into());
    }
    let snapshot = dir.join("world.db");
    crate::startup::verified_snapshot(&cfg.db_path, &snapshot)?;
    let db = read_only(&snapshot)?;
    let mut tables = Map::new();
    for t in ["worlds", "entities", "users", "player_characters", "game_sessions", "quests", "parties", "schematics"] {
        if let Ok(n) = db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0)) {
            tables.insert(t.into(), json!(n));
        }
    }
    let mut roots_read = vec![];
    let files = files_dir(cfg);
    let _ = std::fs::remove_dir_all(&files);
    for (name, root) in roots(cfg) {
        if root.is_dir() {
            let linked = files.join(name);
            let from = match link_tree(&root, &linked, name == "uploads") {
                Ok(()) => linked,
                Err(e) => {
                    eprintln!("nd-gateway: automatic backup: {name} is read where it is ({e})");
                    let _ = std::fs::remove_dir_all(&linked);
                    root
                }
            };
            roots_read.push((name, from));
        }
    }
    let mut paths = vec![dir];
    paths.extend(roots_read.iter().map(|(_, from)| from.clone()));
    Ok(Full { paths, snapshot, roots: roots_read, tables })
}

impl Full {
    /// The manifest of the next snapshot (every choice shares the database copy, so it is written just before each).
    pub fn write_manifest(&self, cfg: &Config, content: Content, omitted: &Omitted, previews: &BTreeSet<PathBuf>, roots: &[(&str, PathBuf)]) -> Result<(), String> {
        let where_: Map<String, Value> = roots.iter().map(|(name, from)| (name.to_string(), json!(from.to_string_lossy()))).collect();
        let mut manifest = json!({"app": "nd-world", "kind": "full", "format": 1, "tables": self.tables, "roots": where_});
        content::manifest_fields(&mut manifest, content, omitted);
        content::note_previews(&mut manifest, previews);
        std::fs::write(full_dir(cfg).join("manifest.json"), format!("{manifest:#}\n")).map_err(|e| e.to_string())
    }

    /// The paths to back up for `content`. A reduced choice, or leaving previews out, gets folders of its own that hold only the files that are sent.
    pub fn chosen(&self, cfg: &Config, content: Content, skip_previews: bool) -> Result<Chosen, String> {
        let mut omitted = Omitted::new();
        let mut roots = self.roots.clone();
        let mut previews = BTreeSet::new();
        // the hard-linked staging folder is thrown away after the run: its links to model files go, the files themselves stay
        if let Some((_, from)) = roots.iter().find(|(name, from)| *name == "uploads" && from.starts_with(files_dir(cfg))) {
            match std::fs::remove_dir_all(from.join(content::MODELS)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("The model files could not be left out: {e}")),
                _ => {}
            }
        }
        if let Some((_, from)) = roots.iter().find(|(name, _)| *name == "uploads").filter(|_| skip_previews) {
            // with everything chosen and no hard links to filter, the previews go along rather than every upload being copied
            if content != Content::All || from.starts_with(files_dir(cfg)) {
                previews = content::previews(from, &content::files(from, true));
            }
        }
        if content != Content::All || !previews.is_empty() {
            let base_dir = base(cfg).join("stage").join(format!("files-{}", content.key()));
            let _ = std::fs::remove_dir_all(&base_dir);
            for (name, from) in &mut roots {
                let none = BTreeSet::new();
                let skip = if *name == "uploads" { &previews } else { &none };
                if content == Content::All && skip.is_empty() {
                    continue;
                }
                let to = base_dir.join(*name);
                content::filtered_tree(content, name, from, &to, skip, &mut omitted).map_err(|e| format!("The files for a partial backup could not be staged: {e}"))?;
                *from = to;
            }
        }
        self.write_manifest(cfg, content, &omitted, &previews, &roots)?;
        let mut paths = vec![full_dir(cfg)];
        paths.extend(roots.into_iter().map(|(_, from)| from));
        Ok(Chosen { paths, omitted })
    }
}

/// The world's folder as `content` sends it: the database, the map files, and those of its files the choice keeps.
pub fn world_for(cfg: &Config, world: &World, content: Content, skip_previews: bool) -> Result<PathBuf, String> {
    let uploads = world.dir.join("uploads");
    let previews = if skip_previews { content::previews(&uploads, &content::files(&uploads, true)) } else { BTreeSet::new() };
    if content == Content::All && previews.is_empty() {
        return Ok(world.dir.clone());
    }
    // still below stage/worlds/, which is how a restore knows a world
    let dir = worlds_dir(cfg).join(format!("_{}", content.key())).join(world.id.to_string());
    let fail = |e: std::io::Error| format!("The world's partial copy could not be made: {e}");
    let _ = std::fs::remove_dir_all(&dir);
    make_dir(&dir).map_err(fail)?;
    let mut omitted = Omitted::new();
    for name in ["uploads", "maps", "cartographer"] {
        let from = world.dir.join(name);
        if from.is_dir() {
            let none = BTreeSet::new();
            content::filtered_tree(content, name, &from, &dir.join(name), if name == "uploads" { &previews } else { &none }, &mut omitted).map_err(fail)?;
        }
    }
    place(&world.dir.join("world.db"), &dir.join("world.db")).map_err(fail)?;
    let mut manifest: Value = std::fs::read(world.dir.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("The world's copy has no manifest")?;
    content::manifest_fields(&mut manifest, content, &omitted);
    content::note_previews(&mut manifest, &previews);
    std::fs::write(dir.join("manifest.json"), format!("{manifest:#}\n")).map_err(fail)?;
    Ok(dir)
}

/// The links and unreadable folders of the server's files, which no copy holds (`uploads/...`).
pub fn skipped(cfg: &Config) -> Vec<String> {
    roots(cfg).into_iter().flat_map(|(name, root)| content::skipped(&root, name == "uploads").into_iter().map(move |rel| format!("{name}/{rel}"))).collect()
}

/// What each choice holds now, in bytes before compression: the database and the files it would send.
pub fn estimate(cfg: &Config, skip_previews: bool) -> Value {
    let database = std::fs::metadata(&cfg.db_path).map_or(0, |m| m.len());
    let choices = [Content::All, Content::NoAv, Content::Av, Content::Data];
    let mut sum = [database; 4];
    for (name, root) in roots(cfg) {
        let list = content::files(&root, name == "uploads");
        let previews = if skip_previews && name == "uploads" { content::previews(&root, &list) } else { BTreeSet::new() };
        for (rel, size) in list.into_iter().filter(|(rel, _)| !previews.contains(rel) && !content::model_file(name, rel)) {
            for (total, c) in sum.iter_mut().zip(choices) {
                if c.keeps(name, &rel, size) {
                    *total += size;
                }
            }
        }
    }
    json!({"ok": true, "all": sum[0], "no_av": sum[1], "av": sum[2], "data": sum[3]})
}

/// The size of the uploaded model files, which no automatic backup takes (the cold storage archive does).
pub fn models_bytes(cfg: &Config) -> u64 {
    content::files(&data_dir(cfg).join("uploads").join(content::MODELS), true).iter().map(|(_, size)| size).sum()
}

pub fn files_dir(cfg: &Config) -> PathBuf {
    base(cfg).join("stage").join("files")
}

/// Hard links (never copies) of every plain file below `from`. A file that disappears meanwhile is left out.
fn link_tree(from: &Path, to: &Path, skip_work: bool) -> std::io::Result<()> {
    make_dir(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        let text = name.to_string_lossy();
        if skip_work && (text.starts_with('.') || text == "_chunks" || text == "_gateway") {
            continue;
        }
        let Ok(kind) = e.file_type() else { continue };
        let done = if kind.is_dir() {
            link_tree(&e.path(), &to.join(&name), skip_work)
        } else if kind.is_file() {
            std::fs::hard_link(e.path(), to.join(&name))
        } else {
            continue;
        };
        match done {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

pub fn read_only(path: &Path) -> Result<Connection, String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
    crate::textfold::install_unicode_sql(&db);
    Ok(db)
}

/// Tables that never go into a world slice: they hold links that let a stranger in.
const LEFT_OUT: [&str; 2] = ["invite_codes", "character_shares"];

pub(crate) fn ident(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Which rows of `table` belong to the world (`?1`), over the attached snapshot `src`.
fn row_filter(table: &str, columns: &[String]) -> Option<&'static str> {
    let has = |c: &str| columns.iter().any(|x| x == c);
    Some(match table {
        t if LEFT_OUT.contains(&t) => return None,
        "worlds" => "id = ?1",
        "entity_templates" => "world_id = ?1 OR id IN (SELECT template_id FROM src.entities WHERE world_id = ?1)",
        "sheet_templates" => "world_id = ?1 OR id IN (SELECT sheet_template_id FROM src.player_characters WHERE world_id = ?1)",
        _ if has("world_id") => "world_id = ?1",
        "entity_notes" | "entity_player_access" | "entity_media_meta" => "entity_id IN (SELECT id FROM src.entities WHERE world_id = ?1)",
        "entity_links" => "source_id IN (SELECT id FROM src.entities WHERE world_id = ?1)",
        _ => return None,
    })
}

/// `world.db` for one world, from the whole snapshot.
fn slice(snapshot: &Path, out: &Path, world: i64) -> Result<(), String> {
    let fail = |e: rusqlite::Error| format!("The world's copy could not be made: {e}");
    let db = Connection::open(out).map_err(fail)?;
    db.execute_batch("PRAGMA foreign_keys = OFF").map_err(fail)?;
    db.execute("ATTACH DATABASE ?1 AS src", [snapshot.to_string_lossy().to_string()]).map_err(fail)?;
    let tables: Vec<(String, String)> = {
        let mut st = db.prepare("SELECT name, sql FROM src.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY name").map_err(fail)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
        rows
    };
    let virtual_tables: Vec<String> = tables.iter().filter(|(_, sql)| sql.to_uppercase().starts_with("CREATE VIRTUAL")).map(|(n, _)| n.clone()).collect();
    db.execute_batch("BEGIN").map_err(fail)?;
    for (name, sql) in &tables {
        if !ident(name) || virtual_tables.iter().any(|v| name == v || name.starts_with(&format!("{v}_"))) {
            continue;
        }
        let columns: Vec<String> = {
            let mut st = db.prepare("SELECT name FROM pragma_table_info(?1, 'src')").map_err(fail)?;
            let rows = st.query_map([name], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
            rows
        };
        let Some(filter) = row_filter(name, &columns) else { continue };
        db.execute_batch(sql).map_err(fail)?;
        let order = if sql.to_uppercase().contains("WITHOUT ROWID") { "1, 2" } else { "rowid" };
        db.execute(&format!("INSERT INTO main.\"{name}\" SELECT * FROM src.\"{name}\" WHERE {filter} ORDER BY {order}"), [world]).map_err(fail)?;
    }
    db.execute_batch("COMMIT").map_err(fail)?;
    Ok(())
}

/// Every file under `uploads/` by the name it shares with its copies (`upload_access::family`).
pub fn index_uploads(uploads: &Path) -> (BTreeSet<String>, HashMap<String, Vec<String>>) {
    let mut all = BTreeSet::new();
    let mut families: HashMap<String, Vec<String>> = HashMap::new();
    let mut stack = vec![uploads.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "_chunks" || name == "_gateway" {
                continue;
            }
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                stack.push(e.path());
            } else if kind.is_file() {
                if let Some(rel) = e.path().strip_prefix(uploads).ok().and_then(|p| p.to_str()) {
                    all.insert(rel.to_string());
                    families.entry(crate::upload_access::family(rel)).or_default().push(rel.to_string());
                }
            }
        }
    }
    for v in families.values_mut() {
        v.sort();
    }
    (all, families)
}

/// The longest name at the start of `rest` that is a known file, plain or percent-encoded: (length in `rest`, name). File names may hold spaces and
/// brackets, so no character says where one ends; the files that exist do.
pub fn longest_file(rest: &str, known: &dyn Fn(&str) -> bool) -> Option<(usize, String)> {
    let mut best = None;
    for (i, c) in rest.char_indices() {
        if i > 600 || matches!(c, '\n' | '\r' | '"' | '<' | '>') {
            break;
        }
        let end = i + c.len_utf8();
        // the name does not stop in the middle of a word
        if rest[end..].chars().next().is_some_and(|n| n.is_alphanumeric() || n == '_') {
            continue;
        }
        let cand = &rest[..end];
        if known(cand) {
            best = Some((end, cand.to_string()));
        } else if cand.contains('%') {
            if let Ok(d) = percent_encoding::percent_decode_str(cand).decode_utf8() {
                if known(&d) {
                    best = Some((end, d.into_owned()));
                }
            }
        }
    }
    best
}

/// The files a piece of text names: what follows `uploads/`, and the whole text when a column holds a bare file path.
pub(crate) fn names_in(text: &str, all: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    for (at, m) in text.match_indices("uploads/") {
        if let Some((_, name)) = longest_file(&text[at + m.len()..], &|n| all.contains(n)) {
            out.insert(name);
        }
    }
    for bare in [text.to_string(), format!("schematics/{text}")] {
        if all.contains(&bare) {
            out.insert(bare);
        }
    }
}

/// The text of every column of every row.
pub(crate) fn all_text(db: &Connection, all: &BTreeSet<String>, out: &mut BTreeSet<String>) -> Result<(), String> {
    let fail = |e: rusqlite::Error| e.to_string();
    let mut st = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").map_err(fail)?;
    let tables: Vec<String> = st.query_map([], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    for t in tables.iter().filter(|t| ident(t)) {
        let mut st = db.prepare(&format!("SELECT * FROM \"{t}\"")).map_err(fail)?;
        let n = st.column_count();
        let mut rows = st.query([]).map_err(fail)?;
        while let Some(row) = rows.next().map_err(fail)? {
            for i in 0..n {
                if let Ok(rusqlite::types::ValueRef::Text(b)) = row.get_ref(i) {
                    names_in(&String::from_utf8_lossy(b), all, out);
                }
            }
        }
    }
    Ok(())
}

/// The slugs of the file maps (`maps/<slug>.json`) of a world.
pub fn world_map_slugs(maps: &Path, world: i64) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(maps)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()?.to_str()? != "json" {
                return None;
            }
            let v: Value = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
            (v.get("world_id")?.as_i64()? == world).then(|| p.file_stem()?.to_str().map(str::to_string))?
        })
        .collect();
    out.sort();
    out
}

fn column_strings(db: &Connection, sql: &str, world: i64) -> Vec<String> {
    let Ok(mut st) = db.prepare(sql) else { return vec![] };
    st.query_map([world], |r| r.get::<_, rusqlite::types::Value>(0))
        .map(|rows| {
            rows.flatten()
                .filter_map(|v| match v {
                    rusqlite::types::Value::Text(t) => Some(t),
                    rusqlite::types::Value::Integer(i) => Some(i.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A hard link, or a copy that keeps the file's time where a link is not possible (another disk).
/// A file may be asked for twice (referenced, and in a folder of the world). The second time `to` is already there, often as the same
/// file as `from`, so it must never be opened for writing: that would empty the live file.
fn place(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        make_dir(dir)?;
    }
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => copy_new(from, to),
    }
}

/// Copies `from` into a file that does not exist yet; an existing `to` is left as it is.
fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(from)?;
    let time = source.metadata()?.modified()?;
    let mut target = match std::fs::OpenOptions::new().write(true).create_new(true).open(to) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    std::io::copy(&mut source, &mut target)?;
    target.set_modified(time)
}

/// Every file below `from`, placed below `to`. A file that disappears while it is read is left out.
fn place_tree(from: &Path, to: &Path, skip_work: bool) -> Result<(), String> {
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if skip_work && (name.starts_with('.') || name == "_chunks" || name == "_gateway") {
            continue;
        }
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            place_tree(&e.path(), &to.join(e.file_name()), skip_work)?;
        } else if kind.is_file() {
            match place(&e.path(), &to.join(e.file_name())) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(format!("A file of the world could not be staged: {err}")),
                _ => {}
            }
        }
    }
    Ok(())
}

pub fn worlds_dir(cfg: &Config) -> PathBuf {
    base(cfg).join("stage").join("worlds")
}

/// Who the ids in the slice were, as a hash of the e-mail address: that is how they are found again, on this server or another.
fn people(src: &Connection, world: i64) -> Result<BTreeMap<String, String>, String> {
    use sha2::{Digest, Sha256};
    let mut st = src.prepare("SELECT id, email FROM users WHERE is_gm = 1 OR id IN (SELECT user_id FROM world_memberships WHERE world_id = ?1)").map_err(|e| e.to_string())?;
    let rows = st
        .query_map([world], |r| Ok((r.get::<_, i64>(0)?.to_string(), format!("{:x}", Sha256::digest(r.get::<_, String>(1)?.trim().to_lowercase().as_bytes())))))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

/// The overlays of the world's file maps (they are filed by map name, not by world).
fn overlays(snapshot: &Path, slice: &Path, slugs: &[String]) -> Result<(), String> {
    let fail = |e: rusqlite::Error| format!("The world's copy could not be made: {e}");
    let db = Connection::open(slice).map_err(fail)?;
    db.execute_batch("PRAGMA foreign_keys = OFF").map_err(fail)?;
    db.execute("ATTACH DATABASE ?1 AS src", [snapshot.to_string_lossy().to_string()]).map_err(fail)?;
    let sql: Option<String> = db.query_row("SELECT sql FROM src.sqlite_master WHERE type = 'table' AND name = 'map_overlays'", [], |r| r.get(0)).ok();
    let Some(sql) = sql else { return Ok(()) };
    db.execute_batch(&sql).map_err(fail)?;
    for s in slugs {
        db.execute("INSERT INTO main.map_overlays SELECT * FROM src.map_overlays WHERE slug = ?1 ORDER BY rowid", [s]).map_err(fail)?;
    }
    Ok(())
}

/// Whose a file under `uploads/` is, where something says so: the folder it is in, the map or schematic it is named after, or who uploaded it.
struct Owners {
    uploads: HashMap<String, i64>,
    sessions: HashMap<String, i64>,
    named: HashMap<String, i64>,
}

impl Owners {
    fn read(src: &Connection, maps: &Path) -> Owners {
        let pairs = |sql: &str| -> HashMap<String, i64> {
            let Ok(mut st) = src.prepare(sql) else { return HashMap::new() };
            st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map(|r| r.flatten().collect()).unwrap_or_default()
        };
        let mut named = pairs("SELECT 'schematics/' || slug, world_id FROM schematics WHERE world_id IS NOT NULL");
        for e in std::fs::read_dir(maps).into_iter().flatten().flatten() {
            let v: Option<Value> = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice(&b).ok());
            if let (Some(world), Some(slug)) = (v.and_then(|v| v["world_id"].as_i64()), e.path().file_stem().and_then(|s| s.to_str())) {
                named.insert(format!("maps/{slug}"), world);
            }
        }
        Owners {
            uploads: pairs("SELECT path, world_id FROM upload_owners WHERE world_id IS NOT NULL"),
            sessions: pairs("SELECT CAST(id AS TEXT), world_id FROM game_sessions WHERE world_id IS NOT NULL"),
            named,
        }
    }

    fn of(&self, rel: &str) -> Option<i64> {
        let mut parts = rel.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("themes"), Some(world), Some(_)) => world.parse().ok(),
            (Some("session_media" | "live"), Some(session), Some(_)) => self.sessions.get(session).copied(),
            _ => {
                let family = crate::upload_access::family(rel);
                self.named.get(&family).or_else(|| self.uploads.get(&family)).copied()
            }
        }
    }
}

/// What every world's copy is cut from.
struct Source {
    snapshot: PathBuf,
    db: Connection,
    uploads: PathBuf,
    maps: PathBuf,
    cartographer: PathBuf,
    all: BTreeSet<String>,
    families: HashMap<String, Vec<String>>,
    owners: Owners,
}

fn one_world(from: &Source, dir: &Path, id: i64, slug: &str, name: &str) -> Result<(), String> {
    let Source { snapshot, db: src, uploads, maps, cartographer, all, families, owners } = from;
    make_dir(dir).map_err(|e| e.to_string())?;
    slice(snapshot, &dir.join("world.db"), id)?;
    let slugs = world_map_slugs(maps, id);
    overlays(snapshot, &dir.join("world.db"), &slugs)?;
    let db = read_only(&dir.join("world.db"))?;
    let mut names = BTreeSet::new();
    all_text(&db, all, &mut names)?;
    let mut files: BTreeSet<String> = BTreeSet::new();
    // uploads the app recorded for this world
    for key in column_strings(src, "SELECT path FROM upload_owners WHERE world_id = ?1", id) {
        files.extend(families.get(&key).into_iter().flatten().cloned());
    }
    // the pictures of its maps go by the map's name
    for s in &slugs {
        files.extend(families.get(&format!("maps/{s}")).into_iter().flatten().cloned());
        let json = maps.join(format!("{s}.json"));
        if let Ok(text) = std::fs::read_to_string(&json) {
            names_in(&text, all, &mut names);
            place(&json, &dir.join("maps").join(format!("{s}.json"))).map_err(|e| e.to_string())?;
        }
    }
    for s in column_strings(&db, "SELECT slug FROM schematics WHERE world_id = ?1", id) {
        files.extend(families.get(&format!("schematics/{s}")).into_iter().flatten().cloned());
    }
    // what its text names, except another world's: naming a file does not make it this world's
    for n in &names {
        files.extend(families.get(&crate::upload_access::family(n)).into_iter().flatten().filter(|f| owners.of(f).is_none_or(|w| w == id)).cloned());
    }
    for rel in &files {
        match place(&uploads.join(rel), &dir.join("uploads").join(rel)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(format!("A file of the world could not be staged: {err}")),
            _ => {}
        }
    }
    // whole folders that say whose they are
    place_tree(&uploads.join("themes").join(id.to_string()), &dir.join("uploads").join("themes").join(id.to_string()), true)?;
    for sid in column_strings(&db, "SELECT id FROM game_sessions WHERE world_id = ?1", id) {
        for folder in ["session_media", "live"] {
            place_tree(&uploads.join(folder).join(&sid), &dir.join("uploads").join(folder).join(&sid), true)?;
        }
    }
    for project in column_strings(&db, "SELECT project_id FROM cartographer_links WHERE world_id = ?1", id) {
        if ident(&project.replace('-', "_")) {
            place_tree(&cartographer.join(&project), &dir.join("cartographer").join(&project), false)?;
        }
    }
    let manifest = json!({"app": "nd-world", "kind": "world", "format": 1, "world": {"id": id, "slug": slug, "name": name}, "maps": slugs, "people": people(src, id)?});
    std::fs::write(dir.join("manifest.json"), format!("{manifest:#}\n")).map_err(|e| e.to_string())
}

/// Stages every world of the snapshot: the copies made, and why any could not be.
pub fn worlds(cfg: &Config, snapshot: &Path) -> Result<(Vec<World>, Vec<String>), String> {
    let root = worlds_dir(cfg);
    let _ = std::fs::remove_dir_all(&root);
    let db = read_only(snapshot)?;
    let list: Vec<(i64, String, String)> = {
        let mut st = db.prepare("SELECT id, slug, name FROM worlds ORDER BY id").map_err(|e| e.to_string())?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        rows
    };
    // the linked copies where they were made, so that the worlds hold the same moment as the whole server
    let [uploads, maps, cartographer] = roots(cfg).map(|(name, live)| Some(files_dir(cfg).join(name)).filter(|p| p.is_dir()).unwrap_or(live));
    let (all, families) = index_uploads(&uploads);
    let owners = Owners::read(&db, &maps);
    let from = Source { snapshot: snapshot.to_path_buf(), db, uploads, maps, cartographer, all, families, owners };
    let (mut out, mut failed) = (vec![], vec![]);
    for (id, slug, name) in list {
        let dir = root.join(id.to_string());
        match one_world(&from, &dir, id, &slug, &name) {
            Ok(()) => out.push(World { id, slug, name, dir }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                failed.push(format!("World \"{name}\": {e}"));
            }
        }
    }
    Ok((out, failed))
}

/// The staged copies are only needed while restic reads them.
pub fn clean(cfg: &Config) {
    let _ = std::fs::remove_dir_all(worlds_dir(cfg));
    let _ = std::fs::remove_dir_all(files_dir(cfg));
    for c in [Content::All, Content::NoAv, Content::Av, Content::Data] {
        let _ = std::fs::remove_dir_all(base(cfg).join("stage").join(format!("files-{}", c.key())));
    }
    let _ = std::fs::remove_file(full_dir(cfg).join("world.db"));
}

/// The size and number of rows of a slice, for a report.
pub fn counts(db: &Connection) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    let Ok(mut st) = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'") else { return out };
    let Ok(names) = st.query_map([], |r| r.get::<_, String>(0)) else { return out };
    for t in names.flatten().filter(|t| ident(t) && !t.starts_with("sqlite_")) {
        if let Ok(n) = db.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get::<_, i64>(0)) {
            if n > 0 {
                out.insert(t, n);
            }
        }
    }
    out
}

#[cfg(test)]
mod place_tests {
    use super::{copy_new, place};

    #[test]
    fn placing_a_file_again_never_empties_the_source() {
        let dir = std::env::temp_dir().join(format!("nd-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (live, staged) = (dir.join("live.png"), dir.join("stage").join("live.png"));
        std::fs::write(&live, b"picture bytes").unwrap();
        place(&live, &staged).unwrap();
        place(&live, &staged).unwrap();
        copy_new(&live, &staged).unwrap();
        assert_eq!(std::fs::read(&live).unwrap(), b"picture bytes");
        assert_eq!(std::fs::read(&staged).unwrap(), b"picture bytes");
        let copied = dir.join("copy.png");
        copy_new(&live, &copied).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), b"picture bytes");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
