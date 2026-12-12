//! Files the Workbench model makes (`create_file`) and the GM downloads: stored as rows in `ai_made_files` (so there is no path to traverse, a backup
//! carries them, deleting the project deletes them), shown in Reports as a `file` artifact, served only to the GM under `/api/ai/projects/<id>/files/...`.
//! Nothing here touches world data. Caps: [`MAX_FILE`] per file, [`MAX_PROJECT`] and [`MAX_COUNT`] per project, and the free-space guard (`ND_MIN_FREE_MB`).
use super::docs::{self, Sheet};
use super::{clean, detail, now_secs, reply};
use crate::config::Config;
use axum::body::Body;
use axum::http::{header, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const MAX_FILE: usize = 8 * 1024 * 1024;
pub const MAX_PROJECT: i64 = 200 * 1024 * 1024;
pub const MAX_COUNT: i64 = 400;
pub const MAX_CONTENT: usize = 1_500_000;
pub const FORMATS: [&str; 10] = ["md", "txt", "csv", "json", "html", "pdf", "docx", "xlsx", "zip", "svg"];

pub fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_made_files (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            artifact_id INTEGER NOT NULL DEFAULT 0,
            name TEXT NOT NULL,
            format TEXT NOT NULL,
            mime TEXT NOT NULL,
            size INTEGER NOT NULL DEFAULT 0,
            data BLOB NOT NULL,
            source TEXT NOT NULL DEFAULT '',
            job_id INTEGER NOT NULL DEFAULT 0,
            replaces_id INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_made_files_project ON ai_made_files(project_id, id);",
    )
    .is_ok()
}

pub fn mime_of(format: &str) -> &'static str {
    match format {
        "md" => "text/markdown; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "json" => "application/json",
        "html" => "text/html; charset=utf-8",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "zip" => "application/zip",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// A file name that is safe to store and to put in a header: no folders, no control characters, no leading dots, the extension of its format.
pub fn safe_name(raw: &str, format: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut s: String = base.chars().filter(|c| !c.is_control() && !"<>:\"|?*\u{202e}\u{202d}".contains(*c)).collect();
    s = s.trim().trim_start_matches('.').trim().to_string();
    let lower = s.to_lowercase();
    for f in FORMATS.iter().chain(["htm", "markdown"].iter()) {
        if lower.ends_with(&format!(".{f}")) {
            s.truncate(s.len() - f.len() - 1);
            break;
        }
    }
    let mut s: String = s.trim().trim_end_matches('.').chars().take(80).collect();
    if s.is_empty() {
        s = "file".into();
    }
    format!("{s}.{format}")
}

fn str_of<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).unwrap_or("")
}

fn rows_of(v: &Value) -> Option<Vec<Vec<Value>>> {
    let a = v.as_array()?;
    Some(a.iter().take(20_000).map(|r| match r {
        Value::Array(c) => c.iter().take(200).cloned().collect(),
        Value::Object(o) => o.values().take(200).cloned().collect(),
        other => vec![other.clone()],
    }).collect())
}

/// What a project's made file holds by id or latest by name: (name, format, bytes)
fn made_file(db: &Connection, wid: i64, pid: i64, key: &Value) -> Option<(String, String, Vec<u8>)> {
    let q = "SELECT name, format, data FROM ai_made_files WHERE world_id=?1 AND project_id=?2 AND ";
    let map = |r: &rusqlite::Row| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?));
    if let Some(id) = key.as_i64().or_else(|| key.as_str().and_then(|s| s.trim().parse().ok())) {
        return db.query_row(&format!("{q}id=?3"), params![wid, pid, id], map).optional().ok().flatten();
    }
    let name = key.as_str()?.trim().to_lowercase();
    db.query_row(&format!("{q}lower(name)=?3 ORDER BY id DESC LIMIT 1"), params![wid, pid, name], map).optional().ok().flatten()
}

/// Make and store one file. `spec`: name, format (or the extension of name), title, content (Markdown for md/html/pdf/docx; text for txt; CSV text for csv/xlsx),
/// rows / sheets (csv, xlsx), data (json), include + entries (zip), replaces (the id of an earlier file this one revises).
pub fn create_file(cfg: &Config, db: &Connection, wid: i64, pid: i64, spec: &Value, source: &str, job_id: i64) -> Result<Value, String> {
    ensure_table(db);
    let name_in = str_of(spec, &["name", "filename", "file_name"]);
    let mut format = str_of(spec, &["format", "type"]).trim().trim_start_matches('.').to_lowercase();
    if format.is_empty() {
        format = name_in.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    }
    if format == "markdown" { format = "md".into(); }
    if format == "htm" { format = "html".into(); }
    if format == "text" { format = "txt".into(); }
    if !FORMATS.contains(&format.as_str()) {
        return Err(format!("Unknown format \"{}\": use one of {}", clean(&format, 20), FORMATS.join(", ")));
    }
    let name = safe_name(if name_in.is_empty() { str_of(spec, &["title"]) } else { name_in }, &format);
    let title = { let t = str_of(spec, &["title"]); if t.is_empty() { name.trim_end_matches(&format!(".{format}")).to_string() } else { clean(t, 200) } };
    let content = str_of(spec, &["content", "text", "body", "markdown"]);
    if content.len() > MAX_CONTENT {
        return Err(format!("The content is longer than {} characters", MAX_CONTENT));
    }
    // the rows a table format may take: sheets > rows > the CSV text in content
    let sheets_in = || -> Vec<Sheet> {
        let mut taken: Vec<String> = Vec::new();
        let mut out = Vec::new();
        if let Some(list) = spec.get("sheets").and_then(Value::as_array) {
            for (i, s) in list.iter().take(30).enumerate() {
                let rows = s.get("rows").and_then(rows_of).unwrap_or_default();
                let nm = docs::sheet_name(s.get("name").and_then(Value::as_str).unwrap_or(&format!("Sheet {}", i + 1)), &taken);
                taken.push(nm.clone());
                out.push(Sheet { name: nm, rows, header: s.get("header").and_then(Value::as_bool).unwrap_or(true) });
            }
        }
        if out.is_empty() {
            let rows = spec.get("rows").and_then(rows_of).unwrap_or_else(|| docs::parse_csv(content));
            out.push(Sheet { name: docs::sheet_name(&title, &[]), rows, header: spec.get("header").and_then(Value::as_bool).unwrap_or(true) });
        }
        out
    };
    let bytes: Vec<u8> = match format.as_str() {
        "md" | "txt" => content.as_bytes().to_vec(),
        "html" => docs::to_html(&title, content).into_bytes(),
        "pdf" => super::pdfdoc::render(&title, &docs::parse(content)),
        "docx" => docs::to_docx(&title, content),
        "csv" => {
            let s = sheets_in();
            docs::to_csv(&s[0].rows).into_bytes()
        }
        "xlsx" => {
            let s = sheets_in();
            if s.iter().all(|x| x.rows.is_empty()) {
                return Err("An xlsx needs rows: send \"rows\" (an array of arrays) or \"sheets\": [{name, rows}]".into());
            }
            docs::to_xlsx(&s)
        }
        "svg" => svg_bytes(spec, content)?,
        "json" => {
            let v = match spec.get("data") {
                Some(d) if !d.is_null() => d.clone(),
                _ => serde_json::from_str::<Value>(content).map_err(|e| format!("The content is not valid JSON ({e}); send it in \"data\" or fix it"))?,
            };
            serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?
        }
        "zip" => {
            let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
            let add = |n: &str, d: Vec<u8>, entries: &mut Vec<(String, Vec<u8>)>| {
                let (stem, ext) = n.rsplit_once('.').map(|(a, b)| (a.to_string(), format!(".{b}"))).unwrap_or((n.to_string(), String::new()));
                let mut cand = n.to_string();
                let mut k = 2;
                while entries.iter().any(|(e, _)| *e == cand) { cand = format!("{stem}-{k}{ext}"); k += 1; }
                entries.push((cand, d));
            };
            for key in spec.get("include").and_then(Value::as_array).cloned().unwrap_or_default().iter().take(60) {
                let (n, _, d) = made_file(db, wid, pid, key).ok_or_else(|| format!("No file {} in this project to put in the zip", clean(&key.to_string(), 60)))?;
                add(&n, d, &mut entries);
            }
            for e in spec.get("entries").and_then(Value::as_array).cloned().unwrap_or_default().iter().take(60) {
                let nm = entry_name(str_of(e, &["name"]));
                add(&nm, str_of(e, &["content", "text"]).as_bytes().to_vec(), &mut entries);
            }
            if entries.is_empty() {
                return Err("A zip needs \"include\" (names or ids of files made earlier) or \"entries\": [{name, content}]".into());
            }
            docs::make_zip(&entries)
        }
        _ => unreachable!(),
    };
    let mut f = store(cfg, db, wid, pid, &name, &format, bytes, source, job_id, spec.get("replaces").and_then(Value::as_i64).unwrap_or(0), &title)?;
    // add_to_project: the file's text joins the project's sources in the same step. A refusal keeps the file and says why.
    if wants_source(spec) {
        let fid = f["id"].as_i64().unwrap_or(0);
        if let Err((_, why)) = use_as_source(db, wid, pid, fid) {
            f["source_error"] = json!(why);
        }
    }
    mark_in_project(db, wid, pid, &mut f);
    Ok(f)
}

/// The bytes of an `svg` file: a chart spec (`chart` / `spec` / `data` as an object, or JSON text in `content`) drawn by [`super::chart`], or an SVG the model wrote,
/// cleaned with the prop library's allow-list (no script, no event handler, no external reference, no embedded HTML).
fn svg_bytes(spec: &Value, content: &str) -> Result<Vec<u8>, String> {
    let given = ["chart", "spec", "data"].iter().find_map(|k| spec.get(*k).filter(|v| v.is_object()).cloned());
    let t = content.trim_start();
    if let Some(s) = given {
        return super::chart::render_svg(&s).map(String::into_bytes);
    }
    if t.starts_with('{') {
        return super::chart::render_svg(&super::chart::parse_spec(content)?).map(String::into_bytes);
    }
    if t.starts_with('<') {
        return crate::props::sanitize_svg_text(content).map(String::into_bytes);
    }
    Err("An svg needs a chart spec (JSON: {\"type\":\"bar\",\"labels\":[...],\"series\":[{\"values\":[...]}]}) or SVG markup in \"content\"".into())
}

/// `add_to_project` (or `add_to_sources`, `use_as_source`): true / "true" / "yes" / "source" / 1.
pub fn wants_source(spec: &Value) -> bool {
    ["add_to_project", "add_to_sources", "use_as_source", "source_flag"].iter().filter_map(|k| spec.get(*k)).any(|v| match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64() == Some(1),
        Value::String(s) => matches!(s.trim().to_lowercase().as_str(), "true" | "yes" | "1" | "source" | "+source"),
        _ => false,
    })
}

/// Whether the file is now one of the project's sources (`in_project`), for the chip.
fn mark_in_project(db: &Connection, wid: i64, pid: i64, f: &mut Value) {
    let fid = f["id"].as_i64().unwrap_or(0);
    f["in_project"] = json!(source_of_file(db, wid, pid, fid).is_some());
}

/// Take the file out of the project's sources again (the file stays).
pub fn remove_as_source(db: &Connection, wid: i64, pid: i64, fid: i64) -> bool {
    let known: bool = db.query_row("SELECT 1 FROM ai_made_files WHERE id=?1 AND world_id=?2 AND project_id=?3", params![fid, wid, pid], |_| Ok(())).is_ok();
    if known { drop_source(db, wid, pid, fid); }
    known
}

#[allow(clippy::too_many_arguments)]
pub fn store(cfg: &Config, db: &Connection, wid: i64, pid: i64, name: &str, format: &str, bytes: Vec<u8>, source: &str, job_id: i64, replaces: i64, title: &str) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("The file would be empty".into());
    }
    if bytes.len() > MAX_FILE {
        return Err(format!("The file would be {} MB; the limit is {} MB", crate::disk::mb(bytes.len() as u64), MAX_FILE / 1024 / 1024));
    }
    let (count, total): (i64, i64) = db.query_row("SELECT COUNT(*), COALESCE(SUM(size),0) FROM ai_made_files WHERE world_id=?1 AND project_id=?2", params![wid, pid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, 0));
    if count >= MAX_COUNT || total + bytes.len() as i64 > MAX_PROJECT {
        return Err(format!("This project already holds {count} files ({} MB): delete some in Reports first", crate::disk::mb(total as u64)));
    }
    let dir = cfg.db_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| ".".into());
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&dir)) {
        if free < (bytes.len() as u64).saturating_mul(2).saturating_add(crate::disk::reserve_bytes()) {
            return Err(format!("Not enough free disk space for this file ({} MB free; {} MB are kept in reserve)", free / 1024 / 1024, crate::disk::reserve_bytes() / 1024 / 1024));
        }
    }
    let replaces = if replaces > 0 && db.query_row("SELECT 1 FROM ai_made_files WHERE id=?1 AND world_id=?2 AND project_id=?3", params![replaces, wid, pid], |_| Ok(())).is_ok() { replaces } else { 0 };
    let now = now_secs();
    let text_for_source = if replaces > 0 && source_of_file(db, wid, pid, replaces).is_some() { Some(text_of(name, format, &bytes)) } else { None };
    let size = bytes.len() as i64;
    let mime = mime_of(format);
    let body = format!("{name} ({format}, {} KB) made by the Workbench. Download it from Reports.", (size + 1023) / 1024);
    db.execute(
        "INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,'file',?3,?4,'[]','review',?5,?5)",
        params![wid, pid, clean(title, 256), body, now],
    ).map_err(|e| e.to_string())?;
    let aid = db.last_insert_rowid();
    db.execute(
        "INSERT INTO ai_made_files (world_id,project_id,artifact_id,name,format,mime,size,data,source,job_id,replaces_id,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![wid, pid, aid, name, format, mime, size, bytes, source, job_id, replaces, now],
    ).map_err(|e| e.to_string())?;
    let fid = db.last_insert_rowid();
    // a revision of a file that is a project source: the source follows the new revision and its text is refreshed (its old chunks are dropped)
    if let (Some(text), Some(sid)) = (text_for_source, if replaces > 0 { source_of_file(db, wid, pid, replaces) } else { None }) {
        if source_text_ok(&text) {
            let _ = db.execute("UPDATE ai_project_sources SET ref=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4", params![fid.to_string(), sid, pid, wid]);
            refresh_source(db, wid, pid, sid, fid, name, &text, now);
        } else {
            let _ = db.execute("UPDATE ai_project_sources SET ref=?1, status='missing', updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5", params![fid.to_string(), now, sid, pid, wid]);
        }
    }
    Ok(file_json(pid, fid, aid, name, format, size, replaces, now))
}

/// The kind of project source a made file becomes (ref = the file's id).
pub const SOURCE_KIND: &str = "made_file";
/// The most of a made file's text a source keeps (the evidence search chunks it; the prompt stays bounded by the pieces kept per source)
const SOURCE_CHARS: usize = 400_000;

fn source_text_ok(text: &str) -> bool {
    !text.trim().is_empty() && !text.starts_with("(could not read") && !text.starts_with("A zip with: ")
}

fn source_of_file(db: &Connection, wid: i64, pid: i64, fid: i64) -> Option<i64> {
    db.query_row("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND kind='made_file' AND ref=?3", params![pid, wid, fid.to_string()], |r| r.get(0)).optional().ok().flatten()
}

fn refresh_source(db: &Connection, wid: i64, pid: i64, sid: i64, fid: i64, name: &str, text: &str, now: i64) {
    let excerpt: String = text.trim().chars().take(1200).collect();
    let snapshot = json!({"kind": SOURCE_KIND, "ref": fid.to_string(), "title": name, "excerpt": excerpt, "captured_at": now});
    let full: String = text.chars().take(SOURCE_CHARS).collect();
    super::store_source_text(db, wid, pid, sid, name, &excerpt, &snapshot, &full, now);
}

/// Title, excerpt and full text of a made file for the generic source refresh (`resolve_source` / `full_text_for`): by id, in this world.
pub fn source_text(db: &Connection, wid: i64, fid: i64) -> Option<(String, String)> {
    let (name, format, data): (String, String, Vec<u8>) = db.query_row("SELECT name, format, data FROM ai_made_files WHERE id=?1 AND world_id=?2", params![fid, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten()?;
    let text = text_of(&name, &format, &data);
    source_text_ok(&text).then(|| (name, text.chars().take(SOURCE_CHARS).collect()))
}

/// "Use as source": the made file becomes a project source (its text extracted like `read_file` does), searched and cited like any source. GM only (the route is);
/// the player preview never reads project sources. The source policy "world only" leaves project files out, so it refuses too.
pub fn use_as_source(db: &Connection, wid: i64, pid: i64, fid: i64) -> Result<(), (StatusCode, String)> {
    ensure_table(db);
    let Some((name, format, data)) = db.query_row("SELECT name, format, data FROM ai_made_files WHERE id=?1 AND world_id=?2 AND project_id=?3", params![fid, wid, pid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?))).optional().ok().flatten() else {
        return Err((StatusCode::NOT_FOUND, "No such file in this project".into()));
    };
    if !super::made_file_policy_allows(db, wid, pid) {
        return Err((StatusCode::CONFLICT, "This project's source policy leaves project files out, so a made file is not used as a source for it".into()));
    }
    let text = text_of(&name, &format, &data);
    if !source_text_ok(&text) {
        return Err((StatusCode::BAD_REQUEST, if format == "zip" { "A zip has no text of its own to search".into() } else { "No readable text in this file".into() }));
    }
    let now = now_secs();
    if let Some(sid) = source_of_file(db, wid, pid, fid) {
        let _ = db.execute("UPDATE ai_project_sources SET included=1 WHERE id=?1", params![sid]);
        refresh_source(db, wid, pid, sid, fid, &name, &text, now);
        return Ok(());
    }
    let sort: i64 = db.query_row("SELECT COALESCE(MAX(sort),0)+1 FROM ai_project_sources WHERE project_id=?1 AND kind<>'world'", [pid], |r| r.get(0)).unwrap_or(1);
    db.execute(
        "INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at)
         VALUES (?1,?2,'made_file',?3,?4,'','{}',1,0,'live',?5,?6,'','',?6)",
        params![wid, pid, fid.to_string(), name, sort, now],
    ).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let sid = db.last_insert_rowid();
    refresh_source(db, wid, pid, sid, fid, &name, &text, now);
    Ok(())
}

/// A made file that is deleted is no longer a source (its chunks go too).
fn drop_source(db: &Connection, wid: i64, pid: i64, fid: i64) {
    if let Some(sid) = source_of_file(db, wid, pid, fid) {
        let _ = db.execute("DELETE FROM ai_project_source_chunks WHERE source_id=?1 AND project_id=?2 AND world_id=?3", params![sid, pid, wid]);
        let _ = db.execute("DELETE FROM ai_project_sources WHERE id=?1 AND project_id=?2 AND world_id=?3", params![sid, pid, wid]);
    }
}

#[allow(clippy::too_many_arguments)]
fn file_json(pid: i64, fid: i64, aid: i64, name: &str, format: &str, size: i64, replaces: i64, created: i64) -> Value {
    let previewable = matches!(format, "pdf" | "html" | "txt" | "md" | "csv" | "json" | "svg");
    json!({"id": fid, "artifact_id": aid, "name": name, "format": format, "mime": mime_of(format), "size": size, "replaces": replaces, "created_at": created,
        "download_url": format!("/api/ai/projects/{pid}/files/{fid}/download"),
        "view_url": if previewable { json!(format!("/api/ai/projects/{pid}/files/{fid}/view")) } else { Value::Null }})
}

pub fn list(db: &Connection, wid: i64, pid: i64) -> Value {
    ensure_table(db);
    let mut out = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id,artifact_id,name,format,size,replaces_id,created_at,source FROM ai_made_files WHERE world_id=?1 AND project_id=?2 ORDER BY id DESC LIMIT 400") {
        if let Ok(rows) = st.query_map(params![wid, pid], |r| {
            let mut v = file_json(pid, r.get(0)?, r.get(1)?, &r.get::<_, String>(2)?, &r.get::<_, String>(3)?, r.get(4)?, r.get(5)?, r.get(6)?);
            v["source"] = json!(r.get::<_, String>(7)?);
            Ok(v)
        }) {
            out = rows.flatten().collect();
            for v in out.iter_mut() { mark_in_project(db, wid, pid, v); }
        }
    }
    json!({"ok": true, "files": out})
}

/// The file entry of a `file` artifact (for the Reports list), by artifact id.
pub fn for_artifact(db: &Connection, pid: i64, aid: i64) -> Option<Value> {
    let mut v = for_artifact_row(db, pid, aid)?;
    let wid: i64 = db.query_row("SELECT world_id FROM ai_made_files WHERE id=?1", params![v["id"].as_i64().unwrap_or(0)], |r| r.get(0)).unwrap_or(0);
    mark_in_project(db, wid, pid, &mut v);
    Some(v)
}

fn for_artifact_row(db: &Connection, pid: i64, aid: i64) -> Option<Value> {
    db.query_row("SELECT id,artifact_id,name,format,size,replaces_id,created_at FROM ai_made_files WHERE project_id=?1 AND artifact_id=?2", params![pid, aid],
        |r| Ok(file_json(pid, r.get(0)?, r.get(1)?, &r.get::<_, String>(2)?, &r.get::<_, String>(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).optional().ok().flatten()
}

pub fn delete_for_artifact(db: &Connection, pid: i64, aid: i64) {
    let fids: Vec<(i64, i64)> = db.prepare("SELECT id, world_id FROM ai_made_files WHERE project_id=?1 AND artifact_id=?2").and_then(|mut st| st.query_map(params![pid, aid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    for (fid, wid) in fids { drop_source(db, wid, pid, fid); }
    let _ = db.execute("DELETE FROM ai_made_files WHERE project_id=?1 AND artifact_id=?2", params![pid, aid]);
}

fn ascii_name(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { if c == '"' || c == '\\' || c == ';' { '_' } else { c } } else { '_' }).collect()
}

/// `inline`: show in the browser (pdf, html, text) instead of saving. Every response is `nosniff`, and html is sandboxed with a CSP that allows no script,
/// no network and no framing by another origin.
pub fn serve(db: &Connection, wid: i64, pid: i64, fid: i64, inline: bool) -> Response<Body> {
    ensure_table(db);
    let Some((name, format, mime, data)) = db.query_row("SELECT name,format,mime,data FROM ai_made_files WHERE id=?1 AND world_id=?2 AND project_id=?3", params![fid, wid, pid, ],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Vec<u8>>(3)?))).optional().ok().flatten() else {
        return detail(StatusCode::NOT_FOUND, "No such file in this project");
    };
    let can_inline = inline && matches!(format.as_str(), "pdf" | "html" | "txt" | "md" | "csv" | "json" | "svg");
    // text shown inline is served as plain text so a browser never runs it
    let ctype = if can_inline && matches!(format.as_str(), "md" | "csv" | "json") { "text/plain; charset=utf-8".to_string() } else { mime };
    let enc: String = percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC).to_string();
    let disp = format!("{}; filename=\"{}\"; filename*=UTF-8''{}", if can_inline { "inline" } else { "attachment" }, ascii_name(&name), enc);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, ctype)
        .header(header::CONTENT_DISPOSITION, disp)
        .header(header::CONTENT_LENGTH, data.len())
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox")
        .header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::from(data))
        .unwrap()
}

pub fn delete(db: &Connection, wid: i64, pid: i64, fid: i64) -> Response<Body> {
    ensure_table(db);
    let aid: Option<i64> = db.query_row("SELECT artifact_id FROM ai_made_files WHERE id=?1 AND world_id=?2 AND project_id=?3", params![fid, wid, pid], |r| r.get(0)).optional().ok().flatten();
    let Some(aid) = aid else { return detail(StatusCode::NOT_FOUND, "No such file in this project") };
    drop_source(db, wid, pid, fid);
    let _ = db.execute("DELETE FROM ai_made_files WHERE id=?1", params![fid]);
    let _ = db.execute("DELETE FROM ai_project_artifacts WHERE id=?1 AND project_id=?2 AND world_id=?3 AND kind='file'", params![aid, pid, wid]);
    reply(StatusCode::OK, &list(db, wid, pid))
}

// ── reading (the model builds on what exists) ───────────────────────────────────────────────────────────────────────

fn xlsx_text(bytes: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let mut names: Vec<String> = z.file_names().filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml")).map(String::from).collect();
    names.sort();
    let mut shared: Vec<String> = Vec::new();
    if let Ok(mut f) = z.by_name("xl/sharedStrings.xml") {
        let mut s = String::new();
        f.read_to_string(&mut s).ok()?;
        if let Ok(doc) = roxmltree::Document::parse(&s) {
            shared = doc.descendants().filter(|n| n.has_tag_name("si")).map(|si| si.descendants().filter(|t| t.has_tag_name("t")).filter_map(|t| t.text()).collect::<String>()).collect();
        }
    }
    let mut out = String::new();
    for (i, n) in names.iter().enumerate() {
        let mut s = String::new();
        z.by_name(n).ok()?.read_to_string(&mut s).ok()?;
        let doc = roxmltree::Document::parse(&s).ok()?;
        out.push_str(&format!("## Sheet {}\n", i + 1));
        for row in doc.descendants().filter(|n| n.has_tag_name("row")) {
            let cells: Vec<String> = row.children().filter(|c| c.has_tag_name("c")).map(|c| {
                let t = c.attribute("t").unwrap_or("");
                if t == "inlineStr" { c.descendants().filter(|x| x.has_tag_name("t")).filter_map(|x| x.text()).collect::<String>() }
                else {
                    let v = c.children().find(|x| x.has_tag_name("v")).and_then(|x| x.text()).unwrap_or("");
                    if t == "s" { v.parse::<usize>().ok().and_then(|i| shared.get(i).cloned()).unwrap_or_default() } else if let Some(f) = c.children().find(|x| x.has_tag_name("f")).and_then(|x| x.text()) { format!("={f}") } else { v.to_string() }
                }
            }).collect();
            out.push_str(&cells.join("\t"));
            out.push('\n');
        }
    }
    Some(out)
}

/// What an svg says: its title, description and text, one per line (so `read_file` can show the model what a chart contained).
fn svg_text(data: &[u8]) -> String {
    let s = String::from_utf8_lossy(data);
    let Ok(doc) = roxmltree::Document::parse(&s) else { return "(could not read the SVG)".into() };
    doc.descendants().filter(|n| n.is_element() && matches!(n.tag_name().name(), "title" | "desc" | "text")).filter_map(|n| n.text().map(str::trim).filter(|t| !t.is_empty()).map(String::from)).collect::<Vec<_>>().join("\n")
}

pub fn text_of(name: &str, format: &str, data: &[u8]) -> String {
    match format {
        "xlsx" => xlsx_text(data).unwrap_or_else(|| "(could not read the spreadsheet)".into()),
        "zip" => {
            let z = zip::ZipArchive::new(std::io::Cursor::new(data));
            match z { Ok(z) => format!("A zip with: {}", z.file_names().collect::<Vec<_>>().join(", ")), Err(_) => "(could not read the zip)".into() }
        }
        "pdf" | "docx" => crate::project_files::extract(name, data).unwrap_or_else(|e| e),
        "html" => crate::project_files::html_to_text(&String::from_utf8_lossy(data)),
        "svg" => svg_text(data),
        _ => String::from_utf8_lossy(data).to_string(),
    }
}

/// `read_file`: a made file (`id` or `name`), a project's attached file (`project_file_id`) or a report (`artifact_id`); `offset` / `limit` page through long text.
pub fn read(db: &Connection, wid: i64, pid: i64, input: &Value) -> Value {
    ensure_table(db);
    let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(12_000).clamp(500, 40_000) as usize;
    let page = |label: Value, text: String| -> Value {
        let total = text.chars().count();
        let slice: String = text.chars().skip(offset).take(limit).collect();
        json!({"ok": true, "file": label, "text": slice, "total_chars": total, "next_offset": if offset + limit < total { json!(offset + limit) } else { Value::Null }})
    };
    if let Some(id) = input.get("project_file_id").and_then(Value::as_i64) {
        return match db.query_row("SELECT name, COALESCE(text,'') FROM ai_project_files WHERE id=?1 AND project_id=?2 AND world_id=?3", params![id, pid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() {
            Some((n, t)) => page(json!({"kind": "project_file", "id": id, "name": n}), t),
            None => json!({"ok": false, "detail": "No such attached file in this project"}),
        };
    }
    if let Some(id) = input.get("artifact_id").and_then(Value::as_i64) {
        return match db.query_row("SELECT title, body, kind FROM ai_project_artifacts WHERE id=?1 AND project_id=?2 AND world_id=?3", params![id, pid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten() {
            Some((t, b, k)) => page(json!({"kind": "artifact", "artifact_kind": k, "id": id, "title": t}), b),
            None => json!({"ok": false, "detail": "No such report in this project"}),
        };
    }
    let key = input.get("id").or_else(|| input.get("file_id")).or_else(|| input.get("name")).cloned().unwrap_or(Value::Null);
    if key.is_null() {
        return json!({"ok": false, "detail": "Say which file: id (a file made earlier), name, project_file_id or artifact_id. list_artifacts shows them."});
    }
    if let Some((n, f, d)) = made_file(db, wid, pid, &key) {
        return page(json!({"kind": "made_file", "name": n, "format": f, "bytes": d.len()}), text_of(&n, &f, &d));
    }
    if let Some(name) = key.as_str() {
        if let Some((id, n, t)) = db.query_row("SELECT id, name, COALESCE(text,'') FROM ai_project_files WHERE project_id=?1 AND world_id=?2 AND lower(name)=lower(?3)", params![pid, wid, name.trim()], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten() {
            return page(json!({"kind": "project_file", "id": id, "name": n}), t);
        }
    }
    json!({"ok": false, "detail": "No such file in this project. list_artifacts shows what exists."})
}

/// `list_artifacts`: the files the model made, the project's attached files and the reports.
pub fn list_all(db: &Connection, wid: i64, pid: i64) -> Value {
    let made = list(db, wid, pid)["files"].clone();
    let mut attached = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id, name, size FROM ai_project_files WHERE project_id=?1 AND world_id=?2 ORDER BY id DESC LIMIT 100") {
        if let Ok(rows) = st.query_map(params![pid, wid], |r| Ok(json!({"project_file_id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "size": r.get::<_, i64>(2)?}))) {
            attached = rows.flatten().collect();
        }
    }
    let mut reports = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id, kind, title, length(body) FROM ai_project_artifacts WHERE project_id=?1 AND world_id=?2 AND kind<>'file' ORDER BY id DESC LIMIT 60") {
        if let Ok(rows) = st.query_map(params![pid, wid], |r| Ok(json!({"artifact_id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "title": r.get::<_, String>(2)?, "chars": r.get::<_, i64>(3)?}))) {
            reports = rows.flatten().collect();
        }
    }
    json!({"ok": true, "made_files": made, "attached_files": attached, "reports": reports})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("../../etc/passwd", "txt"), "passwd.txt");
        assert_eq!(safe_name("C:\\x\\Loot Table.pdf", "pdf"), "Loot Table.pdf");
        assert_eq!(safe_name("..hidden", "md"), "hidden.md");
        assert_eq!(safe_name("", "csv"), "file.csv");
        assert_eq!(safe_name("a\u{0}b<c>|d.md", "md"), "abcd.md");
        assert_eq!(safe_name("Отчёт", "docx"), "Отчёт.docx");
        assert_eq!(safe_name(&"x".repeat(300), "md").len(), 83);
    }
}

/// A name inside a zip: no folders, no control characters, a name kept as given (default `file.txt`).
pub fn entry_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let s: String = base.chars().filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c)).take(80).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "file.txt".into() } else { s }
}
