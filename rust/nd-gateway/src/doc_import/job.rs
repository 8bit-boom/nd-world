//! The detached job (docs/DOCUMENT_IMPORT.md): read the staged files' text part by part, ask the model for entity proposals in each part, keep every part's
//! result as it comes (so a stopped or interrupted job continues from what it has), and when all parts are in, offer the merged list for review.
//!
//! One running job per person and world; it survives closing the page; a restart marks it interrupted (`sweep`); Continue picks up the parts that are not
//! done; Cancel stops it between parts. Nothing in this file writes to the world's entities — that is `apply.rs`, on the GM's click.

use super::chunk::{self, Chunk, Split};
use super::dupes;
use super::proposal::{self, Proposal};
use super::prompt;
use super::text::{self, Segment};
use crate::ai_stats::answer;
use crate::config::Config;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// How long a job's text and results are kept when nobody applies or discards them.
pub const KEEP_SECS: i64 = 7 * 24 * 3600;
/// How long an uploaded file waits for a job to be started with it.
pub const STAGED_SECS: i64 = 24 * 3600;

pub fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS doc_import_files (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL DEFAULT 0,
            job_id INTEGER NOT NULL DEFAULT 0,
            name TEXT NOT NULL DEFAULT '',
            format TEXT NOT NULL DEFAULT '',
            size INTEGER NOT NULL DEFAULT 0,
            pages INTEGER NOT NULL DEFAULT 0,
            chars INTEGER NOT NULL DEFAULT 0,
            notes_json TEXT NOT NULL DEFAULT '[]',
            segments_json TEXT NOT NULL DEFAULT '[]',
            keep INTEGER NOT NULL DEFAULT 0,
            original BLOB,
            created_at INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_doc_import_files_job ON doc_import_files(job_id);
         CREATE TABLE IF NOT EXISTS doc_import_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            created_by INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'running',
            phase TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            error TEXT NOT NULL DEFAULT '',
            options_json TEXT NOT NULL DEFAULT '{}',
            files_json TEXT NOT NULL DEFAULT '[]',
            total INTEGER NOT NULL DEFAULT 0,
            done INTEGER NOT NULL DEFAULT 0,
            failed INTEGER NOT NULL DEFAULT 0,
            applied_json TEXT NOT NULL DEFAULT '{}',
            lang TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_doc_import_jobs_world ON doc_import_jobs(world_id, created_by, status);
         CREATE TABLE IF NOT EXISTS doc_import_parts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id INTEGER NOT NULL,
            idx INTEGER NOT NULL,
            file_idx INTEGER NOT NULL DEFAULT 0,
            label TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'queued',
            proposals_json TEXT NOT NULL DEFAULT '[]',
            note TEXT NOT NULL DEFAULT '',
            attempts_json TEXT NOT NULL DEFAULT '[]',
            cut INTEGER NOT NULL DEFAULT 0,
            left_out INTEGER NOT NULL DEFAULT 0,
            UNIQUE(job_id, idx));",
    )
    .is_ok()
        // a part read by a model ('ai') or without one ('structured', docs/IMPORT_PLAN.md IM-10)
        && crate::archive_import::store::add_column(db, "doc_import_parts", "kind", "TEXT NOT NULL DEFAULT 'ai'")
        // when the model started and finished a part, and which model it was (docs/IMPORT_PLAN.md IM-23)
        && crate::archive_import::store::add_column(db, "doc_import_parts", "started_at", "INTEGER NOT NULL DEFAULT 0")
        && crate::archive_import::store::add_column(db, "doc_import_parts", "finished_at", "INTEGER NOT NULL DEFAULT 0")
        && crate::archive_import::store::add_column(db, "doc_import_parts", "model", "TEXT NOT NULL DEFAULT ''")
}

/// The part times the estimate may use: how many finished parts are looked at, and the bounds of the answer.
pub const TIMING_SAMPLE: i64 = 50;
pub const PART_SECONDS_MIN: i64 = 5;
pub const PART_SECONDS_MAX: i64 = 1800;

/// Seconds one part of AI reading takes, from the last [`TIMING_SAMPLE`] finished AI parts of `model` (any model when `model` is empty):
/// their median, clamped to 5..1800; no history gives `DEFAULT_PART_SECONDS` (120).
pub fn seconds_per_part(db: &Connection, model: &str) -> i64 {
    let mut secs: Vec<i64> = db
        .prepare("SELECT finished_at - started_at FROM doc_import_parts WHERE kind='ai' AND status='done' AND started_at > 0 AND finished_at >= started_at AND (?1 = '' OR model = ?1) ORDER BY finished_at DESC, id DESC LIMIT ?2")
        .and_then(|mut st| st.query_map(params![model, TIMING_SAMPLE], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    if secs.is_empty() {
        return crate::archive_import::inventory::DEFAULT_PART_SECONDS;
    }
    secs.sort_unstable();
    let n = secs.len();
    let median = if n % 2 == 1 { secs[n / 2] } else { (secs[n / 2 - 1] + secs[n / 2]) / 2 };
    median.clamp(PART_SECONDS_MIN, PART_SECONDS_MAX)
}

/// What the GM chose in the dialog (every field capped; unknown ones ignored).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Opts {
    /// the kinds to extract (empty = all of the world's)
    pub kinds: Vec<String>,
    /// "ai", "heading", "list" or "heading_noai" (one entity per heading, no model; docs/IMPORT_PLAN.md IM-18)
    pub split: String,
    /// with "heading_noai": let the AI write a summary and pick a kind for each entry (it never changes a body)
    #[serde(default)]
    pub ai_fill: bool,
    /// with "heading_noai": the heading level that makes an entry (0 = the level the document uses most)
    #[serde(default)]
    pub heading_level: u8,
    /// how alike a near name must be to be offered as "similar": 0.80, 0.85 (default) or 0.90 (docs/IMPORT_PLAN.md IM-19)
    #[serde(default = "default_similar")]
    pub similar_min: f64,
    pub default_kind: String,
    pub tags: Vec<String>,
    pub folder: String,
    /// "gm" (default) or "players"
    pub visibility: String,
    /// "" = follow the document
    pub language: String,
    pub instruction: String,
    /// "update" = merge into an existing entity when the name matches; "create" = always a new one
    pub mode: String,
    pub keep_file: bool,
    /// keep the `visible to players` an nd-world export saved (off: everything imported is GM-only, D-13)
    #[serde(default)]
    pub keep_visibility: bool,
    /// a second import of an nd-world export: "" / "update" = update what changed and add what is new; "new_only" = only add what is new (docs/IMPORT_PLAN.md EX-09)
    #[serde(default)]
    pub merge: String,
    pub think: String,
    pub window: i64,
    /// the model chosen in the dialog ("" = the Import default, then the Assist default, then the system default)
    #[serde(default)]
    pub model: String,
    /// the model the job really used (set by the job when it starts; shown in the job and the report)
    #[serde(default)]
    pub model_used: String,
    /// (LM-17) the largest part, in tokens, fixed when the parts are first cut so that Continue cuts the same ones (0 = the usual 6,000)
    #[serde(default)]
    pub part_cap: i64,
}

fn default_similar() -> f64 {
    dupes::SIMILAR_DEFAULT
}

impl Default for Opts {
    fn default() -> Self {
        Opts { kinds: vec![], split: "ai".into(), ai_fill: false, heading_level: 0, similar_min: dupes::SIMILAR_DEFAULT, default_kind: "note".into(), tags: vec![], folder: String::new(), visibility: "gm".into(), language: String::new(), instruction: String::new(), mode: "update".into(), keep_file: false, keep_visibility: false, merge: String::new(), think: String::new(), window: 0, model: String::new(), model_used: String::new(), part_cap: 0 }
    }
}

/// The kinds of this world: the built-in ones and its own, (id, label, subtypes).
pub fn world_kinds(db: &Connection, wid: i64) -> Vec<(String, String, Vec<String>)> {
    let custom: Option<String> = db.query_row("SELECT custom_kinds_json FROM worlds WHERE id=?1", params![wid], |r| r.get(0)).optional().ok().flatten().flatten();
    let ids = nd_perm::sections::effective_kinds(custom.as_deref()).unwrap_or_default();
    let data = nd_render::app::data();
    let custom_list: Vec<Value> = custom.as_deref().and_then(|c| serde_json::from_str::<Value>(c).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    ids.into_iter()
        .map(|id| {
            let label = match id.as_str() {
                "character" => "Characters / NPCs".to_string(),
                "location" => "Locations".to_string(),
                "organization" => "Organizations".to_string(),
                "creature" => "Creatures".to_string(),
                "event" => "Events".to_string(),
                "item" => "Items".to_string(),
                "feat" => "Feats".to_string(),
                "note" => "Notes (quests, hooks, lore)".to_string(),
                "race" => "Races".to_string(),
                "profession" => "Professions".to_string(),
                other => custom_list.iter().find(|c| c["id"].as_str() == Some(other)).and_then(|c| c["label"].as_str()).unwrap_or(other).to_string(),
            };
            let subs: Vec<String> = data["subtypes"][id.as_str()].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
            (id, label, subs)
        })
        .collect()
}

pub fn opts_from(db: &Connection, wid: i64, input: &Value) -> Opts {
    let take = |k: &str, n: usize| input.get(k).and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control() || *c == '\n').take(n).collect::<String>().trim().to_string();
    let world = world_kinds(db, wid);
    let known = |k: &str| world.iter().any(|w| w.0 == k);
    let kinds: Vec<String> = input.get("kinds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|k| known(k)).map(str::to_string).collect()).unwrap_or_default();
    let default_kind = Some(take("default_kind", 40)).filter(|k| known(k)).unwrap_or_else(|| if known("note") { "note".into() } else { world.first().map(|w| w.0.clone()).unwrap_or_default() });
    let tags: Vec<String> = input.get("tags").map(|t| match t {
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>(),
        Value::String(s) => s.split(',').map(str::to_string).collect(),
        _ => vec![],
    }).unwrap_or_default().into_iter().map(|t| proposal::one_line(&t, 40).to_lowercase()).filter(|t| !t.is_empty()).take(12).collect();
    Opts {
        kinds,
        split: match take("split", 14).as_str() { "heading" => "heading", "list" => "list", "heading_noai" => "heading_noai", _ => "ai" }.to_string(),
        ai_fill: input.get("ai_fill").and_then(Value::as_bool).unwrap_or(false),
        heading_level: input.get("heading_level").and_then(Value::as_u64).unwrap_or(0).min(6) as u8,
        similar_min: dupes::similar_threshold(input.get("similar_min").and_then(Value::as_f64).unwrap_or(dupes::SIMILAR_DEFAULT)),
        default_kind,
        tags,
        folder: take("folder", 200).replace('\\', "/").trim_matches('/').to_string(),
        visibility: if take("visibility", 12) == "players" { "players".into() } else { "gm".into() },
        language: take("language", 40),
        instruction: take("instruction", 1500),
        mode: if take("mode", 12) == "create" { "create".into() } else { "update".into() },
        keep_file: input.get("keep_file").and_then(Value::as_bool).unwrap_or(false),
        keep_visibility: input.get("keep_visibility").and_then(Value::as_bool).unwrap_or(false),
        merge: if take("merge", 12) == "new_only" { "new_only".into() } else { String::new() },
        think: take("think", 24),
        window: input.get("window").and_then(Value::as_i64).unwrap_or(0).clamp(0, 65_536),
        model: input.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string(),
        model_used: String::new(),
        part_cap: 0,
    }
}

/// The model an import uses when the dialog names none, and where that comes from: `{model, source: "import" | "assist" | "system", ready}`.
pub fn model_default(cfg: &Config, db: &Connection) -> Value {
    let imp = crate::ai::surface_default(cfg, "import").unwrap_or_default();
    let assist = crate::ai::surface_default(cfg, "assist").unwrap_or_default();
    let system = crate::ai::backend(db).map(|b| b.model.clone()).unwrap_or_default();
    json!({"model": crate::ai::first_set(&[&imp, &assist, &system]), "source": if !imp.trim().is_empty() { "import" } else if !assist.trim().is_empty() { "assist" } else { "system" }, "ready": !system.is_empty()})
}

/// The longest model id the dialog may send.
pub const MAX_MODEL_ID: usize = 300;

/// The model named in the options: "" (use the default) or an id with no control characters, at most `MAX_MODEL_ID` long. Err is the plain refusal (400).
pub fn check_model(options: &Value) -> Result<String, (u16, String)> {
    match options.get("model") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(m)) => {
            let m = m.trim();
            if m.chars().count() > MAX_MODEL_ID || m.chars().any(|c| c.is_control()) {
                return Err((400, "That model name is not valid. Pick one from the list.".into()));
            }
            Ok(m.to_string())
        }
        Some(_) => Err((400, "That model name is not valid. Pick one from the list.".into())),
    }
}

fn row_status(db: &Connection, jid: i64) -> String {
    db.query_row("SELECT status FROM doc_import_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or_default()
}

fn stopped(db: &Connection, jid: i64) -> bool {
    row_status(db, jid) != "running"
}

fn set_note(db: &Connection, jid: i64, phase: &str, note: &str) {
    let _ = db.execute("UPDATE doc_import_jobs SET phase=?1, note=?2, updated_at=?3 WHERE id=?4", params![phase, note, now_secs(), jid]);
}

/// Old jobs and uploads go: a job's text and results after 7 days, a staged file nobody started a job with after a day. A running job is never touched.
pub fn purge(db: &Connection) {
    let now = now_secs();
    let old: Vec<i64> = db.prepare("SELECT id FROM doc_import_jobs WHERE status<>'running' AND updated_at < ?1").and_then(|mut s| s.query_map(params![now - KEEP_SECS], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
    for id in old {
        scrub(db, id);
        let _ = db.execute("DELETE FROM doc_import_jobs WHERE id=?1", params![id]);
    }
    let _ = db.execute("DELETE FROM doc_import_files WHERE job_id=0 AND created_at < ?1", params![now - STAGED_SECS]);
    // files of a job that is gone
    let _ = db.execute("DELETE FROM doc_import_files WHERE job_id<>0 AND job_id NOT IN (SELECT id FROM doc_import_jobs)", []);
    let _ = db.execute("DELETE FROM doc_import_parts WHERE job_id NOT IN (SELECT id FROM doc_import_jobs)", []);
}

/// The document text, the parts' results and the kept original of a job are deleted (what stays: the job row with its counts and, after an apply, the ids).
pub fn scrub(db: &Connection, jid: i64) {
    let _ = db.execute("DELETE FROM doc_import_parts WHERE job_id=?1", params![jid]);
    let _ = db.execute("DELETE FROM doc_import_files WHERE job_id=?1", params![jid]);
}

/// At start-up: a job that was running when the server stopped did not finish.
pub fn sweep(db: &Connection) -> usize {
    let n = db.execute("UPDATE doc_import_jobs SET status='interrupted', note='The server restarted. Continue to pick up where it stopped.', updated_at=?1 WHERE status='running'", params![now_secs()]).unwrap_or(0);
    purge(db);
    n
}

/// `POST /api/doc-import/jobs`. Err is (status, reason).
pub fn start(cfg: &Config, db: &Connection, wid: i64, user_id: i64, input: &Value, lang: &str) -> Result<i64, (u16, String)> {
    if !ensure_tables(db) {
        return Err((500, "Could not prepare the import tables".into()));
    }
    purge(db);
    if db.query_row("SELECT 1 FROM doc_import_jobs WHERE world_id=?1 AND created_by=?2 AND status='running'", params![wid, user_id], |_| Ok(())).is_ok() {
        return Err((409, "A document import is already running in this world. Wait for it, or stop it first.".into()));
    }
    let heading_only = {
        let o = opts_from(db, wid, input.get("options").unwrap_or(&json!({})));
        o.split == "heading_noai" && !o.ai_fill
    };
    if !heading_only && crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let ids: Vec<i64> = input.get("file_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err((400, "Add at least one document first".into()));
    }
    if ids.len() > text::MAX_FILES {
        return Err((400, format!("At most {} documents at a time", text::MAX_FILES)));
    }
    let mut files: Vec<(i64, String, i64, i64)> = Vec::new();
    for id in &ids {
        let row = db.query_row("SELECT id, name, chars, keep FROM doc_import_files WHERE id=?1 AND world_id=?2 AND user_id=?3 AND job_id=0", params![id, wid, user_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))).optional().ok().flatten();
        match row {
            Some(r) if !files.iter().any(|f| f.0 == r.0) => files.push(r),
            Some(_) => {}
            None => return Err((404, "One of the documents is not there any more (uploads are kept for a day). Add it again.".into())),
        }
    }
    let total_chars: i64 = files.iter().map(|f| f.2).sum();
    if total_chars as usize > text::MAX_JOB_CHARS {
        return Err((413, format!("Together the documents hold {total_chars} characters; the limit for one import is {}. Import them in two goes.", text::MAX_JOB_CHARS)));
    }
    check_model(input.get("options").unwrap_or(&json!({})))?;
    let opts = opts_from(db, wid, input.get("options").unwrap_or(&json!({})));
    if opts.split == "heading_noai" {
        // one entity per heading: read without a model (the AI only fills kind and summary when asked); the batch job does the work
        return start_for_batch(cfg, db, wid, user_id, 0, &files.iter().map(|f| f.0).collect::<Vec<_>>(), vec![], input.get("options").unwrap_or(&json!({})), lang);
    }
    let now = now_secs();
    db.execute(
        "INSERT INTO doc_import_jobs (world_id, created_by, status, phase, note, options_json, files_json, lang, created_at, updated_at) VALUES (?1,?2,'running','prepare','Reading the documents…',?3,?4,?5,?6,?6)",
        params![wid, user_id, serde_json::to_string(&opts).unwrap_or_default(), json!(files.iter().map(|f| json!({"id": f.0, "name": f.1})).collect::<Vec<_>>()).to_string(), lang, now],
    )
    .map_err(|_| (500, "Could not start the import".to_string()))?;
    let jid = db.last_insert_rowid();
    for f in &files {
        let _ = db.execute("UPDATE doc_import_files SET job_id=?1 WHERE id=?2", params![jid, f.0]);
        // the original is only kept when the GM ticked it
        if !opts.keep_file || f.3 == 0 {
            let _ = db.execute("UPDATE doc_import_files SET original=NULL WHERE id=?1", params![f.0]);
        }
    }
    spawn(cfg.clone(), wid, jid);
    Ok(jid)
}

/// A part found without any model (a note with frontmatter, a table row, an nd-world export). One part per source file; the proposals carry their
/// source, folder, custom fields and media (`Proposal`). They are stored as `doc_import_parts` rows of kind `structured`, already done.
pub struct StructuredPart {
    pub label: String,
    /// made by the heading split (IM-18): its entries may be filled in by the AI afterwards
    pub heading: bool,
    /// the archive item the part was read from
    pub file_idx: usize,
    pub proposals: Vec<Proposal>,
}

/// Part numbers of the structured parts start here (the model's parts are numbered from 0, so the two never collide).
pub const STRUCTURED_BASE: i64 = 1_000_000;

/// The job of an archive batch: like `start`, for files the archive import staged (`doc_import_files` with `job_id=0`) and for structured parts. There is
/// no ten-file cap (the character cap of the job stays), the AI is needed only when there are files for it to read (a job of structured parts alone is
/// ready for review at once and never calls a model), and the job remembers its batch in `batch_id`. `options` is the dialog's options object, read by
/// `opts_from`.
#[allow(clippy::too_many_arguments)]
pub fn start_for_batch(cfg: &Config, db: &Connection, wid: i64, user_id: i64, batch_id: i64, file_ids: &[i64], structured: Vec<StructuredPart>, options: &Value, lang: &str) -> Result<i64, (u16, String)> {
    if !ensure_tables(db) {
        return Err((500, "Could not prepare the import tables".into()));
    }
    purge(db);
    if db.query_row("SELECT 1 FROM doc_import_jobs WHERE world_id=?1 AND created_by=?2 AND status='running'", params![wid, user_id], |_| Ok(())).is_ok() {
        return Err((409, "A document import is already running in this world. Wait for it, or stop it first.".into()));
    }
    if file_ids.is_empty() && structured.is_empty() {
        return Err((400, "There are no documents to read".into()));
    }
    let opts = opts_from(db, wid, options);
    let heading = opts.split == "heading_noai";
    if !file_ids.is_empty() && (!heading || opts.ai_fill) && crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let mut files: Vec<(i64, String, i64)> = Vec::new();
    for id in file_ids {
        let row = db.query_row("SELECT id, name, chars FROM doc_import_files WHERE id=?1 AND world_id=?2 AND user_id=?3 AND job_id=0", params![id, wid, user_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).optional().ok().flatten();
        match row {
            Some(r) if !files.iter().any(|f| f.0 == r.0) => files.push(r),
            Some(_) => {}
            None => return Err((404, "The text of one of the files is not there any more (it is kept for a day). Continue the import to read it again.".into())),
        }
    }
    let total_chars: i64 = files.iter().map(|f| f.2).sum();
    if total_chars as usize > text::MAX_JOB_CHARS {
        return Err((413, format!("Together the documents hold {total_chars} characters; the limit for one import is {}. Choose fewer files and import the rest in another go.", text::MAX_JOB_CHARS)));
    }
    check_model(options)?;
    let mut structured = structured;
    let mut heading_notes: Vec<String> = Vec::new();
    if heading && !files.is_empty() {
        // one entity per heading: the documents' own headings are the split, no model involved
        let (parts, notes) = heading_parts(db, &files, &opts);
        if parts.is_empty() && structured.is_empty() {
            return Err((400, format!("No heading with text was found, so nothing can be split by heading. {}", notes.join(" "))));
        }
        heading_notes = notes;
        structured.extend(parts);
    }
    let now = now_secs();
    let mut listed: Vec<Value> = files.iter().map(|f| json!({"id": f.0, "name": f.1})).collect();
    for sp in &structured {
        listed.push(json!({"id": 0, "name": sp.label, "structured": true}));
    }
    let only_structured = files.is_empty() || (heading && !opts.ai_fill);
    let (status, phase, note) = if only_structured { ("done", "review", "Read without the AI. Nothing has been written yet: review the list and import what you want.") } else { ("running", "prepare", "Reading the documents…") };
    db.execute(
        "INSERT INTO doc_import_jobs (world_id, created_by, status, phase, note, options_json, files_json, lang, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",
        params![wid, user_id, status, phase, note, serde_json::to_string(&opts).unwrap_or_default(), json!(listed).to_string(), lang, now],
    )
    .map_err(|_| (500, "Could not start the import".to_string()))?;
    let jid = db.last_insert_rowid();
    let _ = db.execute("UPDATE doc_import_jobs SET batch_id=?1 WHERE id=?2", params![batch_id, jid]);
    for f in &files {
        // the original is only kept when the GM ticked it (and the file was staged with it)
        if opts.keep_file {
            let _ = db.execute("UPDATE doc_import_files SET job_id=?1 WHERE id=?2", params![jid, f.0]);
        } else {
            let _ = db.execute("UPDATE doc_import_files SET job_id=?1, original=NULL WHERE id=?2", params![jid, f.0]);
        }
    }
    for (i, sp) in structured.iter().enumerate() {
        let n = sp.proposals.len();
        let _ = db.execute(
            "INSERT INTO doc_import_parts (job_id, idx, file_idx, label, status, proposals_json, note, kind) VALUES (?1,?2,?3,?4,'done',?5,?6,?7)",
            params![jid, STRUCTURED_BASE + i as i64, sp.file_idx as i64, sp.label, serde_json::to_string(&sp.proposals).unwrap_or_default(), format!("{n} entries, read without the AI"), if sp.heading { "heading" } else { "structured" }],
        );
    }
    if only_structured {
        let n = review(db, wid, jid).map(|r| r.0.len()).unwrap_or(0);
        let extra = if heading_notes.is_empty() { String::new() } else { format!(" {}", heading_notes.join(" ")) };
        let _ = db.execute("UPDATE doc_import_jobs SET note=?1 WHERE id=?2", params![format!("{n} entries read without the AI. Nothing has been written yet: review the list and import what you want.{extra}"), jid]);
    } else {
        spawn(cfg.clone(), wid, jid);
    }
    Ok(jid)
}

/// The heading split of the staged files (IM-18): one part per file that has headings with text, and a note for each file that has none.
fn heading_parts(db: &Connection, files: &[(i64, String, i64)], opts: &Opts) -> (Vec<StructuredPart>, Vec<String>) {
    let mut parts = Vec::new();
    let mut notes = Vec::new();
    for (i, (id, name, _)) in files.iter().enumerate() {
        let segs: Vec<Segment> = db.query_row("SELECT segments_json FROM doc_import_files WHERE id=?1", params![id], |r| r.get::<_, String>(0)).ok().and_then(|b| serde_json::from_str(&b).ok()).unwrap_or_default();
        let (list, used) = super::headings::proposals(name, &segs, opts.heading_level, &opts.default_kind);
        let list: Vec<Proposal> = list.into_iter().filter(|p| opts.kinds.is_empty() || opts.kinds.contains(&p.kind)).collect();
        match used {
            Some(l) if !list.is_empty() => {
                notes.push(format!("“{name}”: {} entries at heading level {l}.", list.len()));
                parts.push(StructuredPart { label: name.clone(), heading: true, file_idx: i, proposals: list });
            }
            _ => notes.push(format!("“{name}” has no heading with text{}.", if opts.heading_level > 0 { format!(" at level {}", opts.heading_level) } else { String::new() })),
        }
    }
    (parts, notes)
}

/// The model and backend of a job, and the model's id recorded in the job's options (`model_used`).
async fn job_model(cfg: &Config, db: &Connection, wid: i64, jid: i64, opts: &Opts) -> Option<(crate::ai::Backend, String)> {
    let b = crate::ai::backend(db)?;
    let asked = crate::ai::import_model_choice(cfg, &opts.model);
    let m = crate::ai::resolve_model(&b, &asked).await.0;
    let mut with_model = opts.clone();
    with_model.model_used = m.clone();
    let _ = db.execute("UPDATE doc_import_jobs SET options_json=?1 WHERE id=?2 AND world_id=?3", params![serde_json::to_string(&with_model).unwrap_or_default(), jid, wid]);
    Some((b, m))
}

/// The optional AI step of "one entity per heading, no AI" (IM-18): kind and summary from each entry's name and first words, [`headings::FILL_BATCH`]
/// entries per request. A model that fails leaves the plain proposals as they are; a stopped job stops between batches.
async fn fill_worker(cfg: &Config, db: &Connection, wid: i64, jid: i64, opts: &Opts) {
    use super::headings as h;
    let finish = |note: String| {
        let _ = db.execute("UPDATE doc_import_jobs SET status='done', phase='review', note=?1, updated_at=?2 WHERE id=?3 AND status='running'", params![note, now_secs(), jid]);
    };
    let mut parts: Vec<(i64, Vec<Proposal>)> = db
        .prepare("SELECT idx, proposals_json FROM doc_import_parts WHERE job_id=?1 AND kind='heading' ORDER BY idx")
        .and_then(|mut st| st.query_map(params![jid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map(|it| it.flatten().map(|(i, b)| (i, serde_json::from_str(&b).unwrap_or_default())).collect()))
        .unwrap_or_default();
    let total_entries: usize = parts.iter().map(|p| p.1.len()).sum();
    let plain = |why: &str| format!("{total_entries} entries found by heading, without the AI ({why}). Nothing has been written yet: review the list and import what you want.");
    let Some((backend, model)) = job_model(cfg, db, wid, jid, opts).await else {
        return finish(plain("the AI is not set up, so kinds and summaries were not filled in"));
    };
    let world = world_kinds(db, wid);
    let wanted: Vec<(String, String, Vec<String>)> = world.iter().filter(|k| opts.kinds.is_empty() || opts.kinds.contains(&k.0)).cloned().collect();
    let allowed: Vec<String> = wanted.iter().map(|k| k.0.clone()).collect();
    let mut default_kind = opts.default_kind.clone();
    if !allowed.contains(&default_kind) {
        default_kind = allowed.first().cloned().unwrap_or_default();
    }
    let window = crate::ai_stats::context::window_for(opts.window);
    let fence = format!("DOC-{:08x}", rand::random::<u32>());
    let order: Vec<(usize, usize)> = parts.iter().enumerate().flat_map(|(pi, p)| (0..p.1.len()).map(move |i| (pi, i))).collect();
    let batches: Vec<&[(usize, usize)]> = order.chunks(h::FILL_BATCH).collect();
    let _ = db.execute("UPDATE doc_import_jobs SET total=?1, done=0, updated_at=?2 WHERE id=?3", params![batches.len() as i64, now_secs(), jid]);
    let (mut filled, mut failed) = (0usize, 0usize);
    let mut last_why = String::new();
    for (bi, batch) in batches.iter().enumerate() {
        if stopped(db, jid) {
            return;
        }
        set_note(db, jid, "reading", &format!("Asking the AI for kinds and summaries: group {} of {}…", bi + 1, batches.len()));
        let items: Vec<(usize, String, String)> = batch.iter().enumerate().map(|(n, (pi, i))| (n + 1, parts[*pi].1[*i].name.clone(), parts[*pi].1[*i].body.clone())).collect();
        let user = h::fill_user_message(&wanted, &default_kind, &opts.language, &items, &fence);
        let prompt_tokens = crate::long_io::est(&user) + crate::long_io::est(h::FILL_SYSTEM) + 60;
        let need = (600 + 140 * batch.len() as i64).clamp(1_500, 16_000);
        let schema = h::fill_schema(&allowed);
        let parse_json = |raw: &str| answer::parse_lenient_with(raw, &h::fill_is_shape).filter(|p| h::fill_is_shape(&p.value));
        let kit = answer::Kit { parse_json: &parse_json, parse_lines: &h::fill_read_lines, normalize: h::fill_normalize, system_lines: h::FILL_SYSTEM_LINES, lines_suffix: h::fill_lines_format(), need };
        let ask = answer::Ask { backend: &backend, model: &model, system: h::FILL_SYSTEM, user: &user, schema: &schema, fields: vec![], think: &opts.think, window, prompt_tokens, temperature: 0.2, start_try: 1, kit: Some(&kit) };
        let ans = answer::ask_build(&ask, &|_, _| !stopped(db, jid)).await;
        if stopped(db, jid) {
            return;
        }
        let hl = hopeless(&ans.attempts);
        match ans.draft {
            Some(d) => {
                // the proposals of this batch, one mutable borrow each (a batch never names the same entry twice)
                let mut flat: Vec<Proposal> = batch.iter().map(|(pi, i)| parts[*pi].1[*i].clone()).collect();
                let n = {
                    let mut refs: Vec<&mut Proposal> = flat.iter_mut().collect();
                    h::apply_fill(&mut refs, &d, &allowed)
                };
                for ((pi, i), p) in batch.iter().zip(flat) {
                    parts[*pi].1[*i] = p;
                }
                filled += n;
                for (pi, (idx, list)) in parts.iter().enumerate() {
                    let _ = pi;
                    let _ = db.execute("UPDATE doc_import_parts SET proposals_json=?1 WHERE job_id=?2 AND idx=?3", params![serde_json::to_string(list).unwrap_or_default(), jid, idx]);
                }
            }
            None => {
                failed += 1;
                last_why = ans.failure.map(|f| f.text).unwrap_or_else(|| "The model did not answer".into());
            }
        }
        let _ = db.execute("UPDATE doc_import_jobs SET done=?1, failed=?2, updated_at=?3 WHERE id=?4", params![(bi + 1 - failed) as i64, failed as i64, now_secs(), jid]);
        if hl {
            break;
        }
    }
    let note = if failed == 0 {
        format!("{total_entries} entries found by heading; the AI filled in a kind or summary for {filled}. Nothing has been written yet: review the list and import what you want.")
    } else {
        format!("{total_entries} entries found by heading; the AI filled in {filled}, and {failed} of {} requests failed ({last_why}), so the rest keep the plain proposal. Nothing has been written yet.", batches.len())
    };
    finish(note);
}

fn spawn(cfg: Config, wid: i64, jid: i64) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(async move { worker(cfg, wid, jid).await });
        }
    });
}

pub fn cancel(db: &Connection, wid: i64, jid: i64) -> bool {
    db.execute("UPDATE doc_import_jobs SET status='cancelled', note='Stopped. What was read so far is kept; Continue picks up the rest.', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status='running'", params![now_secs(), jid, wid]).unwrap_or(0) > 0
}

/// Continue a job that was interrupted, stopped or failed: the parts that are done stay as they are, the others are asked again.
pub fn resume(cfg: &Config, db: &Connection, wid: i64, user_id: i64, jid: i64) -> Result<(), (u16, String)> {
    if db.query_row("SELECT 1 FROM doc_import_jobs WHERE world_id=?1 AND created_by=?2 AND status='running' AND id<>?3", params![wid, user_id, jid], |_| Ok(())).is_ok() {
        return Err((409, "Another document import is running in this world".into()));
    }
    if crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let n = db.execute("UPDATE doc_import_jobs SET status='running', phase='prepare', error='', note='Carrying on…', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('interrupted','cancelled','error','done')", params![now_secs(), jid, wid]).unwrap_or(0);
    if n == 0 {
        return Err((409, "This import cannot be continued (it is running, or already imported or discarded)".into()));
    }
    let _ = db.execute("UPDATE doc_import_parts SET status='queued' WHERE job_id=?1 AND status IN ('running','error')", params![jid]);
    spawn(cfg.clone(), wid, jid);
    Ok(())
}

/// Throw the import away: the text and the results are deleted, nothing was written to the world.
pub fn discard(db: &Connection, wid: i64, jid: i64) -> bool {
    let n = db.execute("UPDATE doc_import_jobs SET status='discarded', note='Discarded', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('done','cancelled','error','interrupted')", params![now_secs(), jid, wid]).unwrap_or(0);
    if n > 0 {
        scrub(db, jid);
    }
    n > 0
}

struct Ctx<'a> {
    backend: &'a crate::ai::Backend,
    model: &'a str,
    window: i64,
    opts: &'a Opts,
    kinds: Vec<(String, String, Vec<String>)>,
    allowed: Vec<String>,
    split: Split,
    fence: String,
    subtypes: std::collections::HashMap<String, Vec<String>>,
    /// the outline of each file, sent with every part of it as context
    outlines: Vec<String>,
}

/// The parts of every file of a job, numbered in order; the same inputs always give the same parts. Each file's outline (docs/IMPORT_PLAN.md IM-21) is
/// paid for out of its part size, and returned for the prompt (it is context, never part of the text a quote is checked against).
fn build_chunks(files: &[(String, Vec<Segment>)], window: i64, think_room: i64, split: Split, part_cap: i64) -> (Vec<Chunk>, Vec<String>) {
    let mut out: Vec<Chunk> = Vec::new();
    let mut outlines: Vec<String> = Vec::new();
    for (fi, (_, segs)) in files.iter().enumerate() {
        let outline = chunk::outline_of(segs);
        let tokens = chunk::part_tokens_for(window, think_room, &outline, part_cap);
        outlines.push(outline);
        let sample: String = segs.iter().take(4).map(|s| s.text.chars().take(1000).collect::<String>()).collect();
        let cpt = crate::ai::chars_per_token(&sample).min(3);
        let max_chars = (tokens * cpt) as usize;
        let overlap = (max_chars / 10).clamp(150, 600);
        let first = out.len();
        out.extend(chunk::chunks_for_file(fi, segs, max_chars, overlap, split, first));
    }
    (out, outlines)
}

struct PartOut {
    proposals: Vec<Proposal>,
    left_out: usize,
    cut: bool,
    attempts: Vec<Value>,
    failure: Option<String>,
    hopeless: bool,
    mode: String,
}

fn hopeless(attempts: &[Value]) -> bool {
    attempts.iter().any(|a| a["outcome"] == "unreachable" || (a["outcome"] == "server" && matches!(a["status"].as_i64(), Some(401 | 403 | 404 | 429))))
}

/// One part, asked for. A part whose answer was cut off is cut in two and each half asked again (twice at most).
async fn ask_part(ctx: &Ctx<'_>, db: &Connection, jid: i64, file_name: &str, chunk: &Chunk) -> PartOut {
    let mut queue: VecDeque<(String, u8)> = VecDeque::from([(chunk.text.clone(), 0u8)]);
    let mut all: Vec<Proposal> = Vec::new();
    let mut attempts: Vec<Value> = Vec::new();
    let mut left_out = 0;
    let mut cut_any = false;
    let mut failure: Option<String> = None;
    let mut mode = String::new();
    let mut asked = 0;
    while let Some((text, depth)) = queue.pop_front() {
        if stopped(db, jid) {
            break;
        }
        asked += 1;
        let od = prompt::Options { kinds: &ctx.kinds, default_kind: &ctx.opts.default_kind, split: ctx.split, language: &ctx.opts.language, instruction: &ctx.opts.instruction };
        let user = prompt::user_message(&od, file_name, &chunk.label, &text, &ctx.fence, ctx.outlines.get(chunk.file).map(String::as_str).unwrap_or(""));
        let prompt_tokens = crate::long_io::est(&user) + crate::long_io::est(prompt::SYSTEM) + 60;
        let need = (1_200 + crate::long_io::est(&text)).clamp(1_500, 16_000);
        let schema = prompt::schema(&ctx.allowed);
        let parse_json = |raw: &str| proposal::read_json(raw);
        let parse_lines = |raw: &str| if raw.trim().eq_ignore_ascii_case("none") { Some(json!({"entities": []})) } else { proposal::read_lines(raw) };
        let kit = answer::Kit { parse_json: &parse_json, parse_lines: &parse_lines, normalize: proposal::normalize, system_lines: prompt::SYSTEM_LINES, lines_suffix: prompt::lines_format(), need };
        let ask = answer::Ask {
            backend: ctx.backend, model: ctx.model, system: prompt::SYSTEM, user: &user, schema: &schema, fields: vec![], think: &ctx.opts.think, window: ctx.window,
            prompt_tokens, temperature: 0.2, start_try: 1, kit: Some(&kit),
        };
        let ans = answer::ask_build(&ask, &|_, words| {
            set_note(db, jid, "reading", &format!("Part {} of {}: {words}", chunk.idx + 1, ctx.total_hint(db, jid)));
            !stopped(db, jid)
        }).await;
        attempts.extend(ans.attempts.iter().cloned());
        let Some(d) = ans.draft else {
            failure = Some(ans.failure.map(|f| if f.hint.is_empty() { f.text } else { format!("{} {}", f.text, f.hint) }).unwrap_or_else(|| "The model did not answer".into()));
            break;
        };
        mode = ans.mode.to_string();
        if ans.cut && depth < 2 && text.chars().count() > 1_600 {
            // cut in two at a paragraph end and ask for each half; what was complete in this answer is dropped, the halves repeat it
            let half = text.chars().count() / 2 + 200;
            let parts = crate::ai::split_chunks(&text, half);
            if parts.len() >= 2 {
                for p in parts.into_iter().rev() {
                    queue.push_front((p, depth + 1));
                }
                continue;
            }
        }
        // where this text starts inside the part (a half of a part that was cut in two does not start at its beginning)
        let base = if text == chunk.text { 0 } else { chunk.text.find(&text.chars().take(60).collect::<String>()).map(|b| chunk.text[..b].chars().count()).unwrap_or(0) };
        let (mut list, lo) = proposal::proposals_from(&d, &text, &ctx.allowed, &ctx.opts.default_kind, &|k| ctx.subtypes.get(k).cloned().unwrap_or_default(), chunk, base);
        left_out += lo;
        if ans.cut {
            cut_any = true;
            if let Some(last) = list.last_mut() {
                last.cut = true;
                last.warnings.push("The model's answer was cut off here: this entry may be incomplete.".into());
            }
        }
        all.extend(list);
    }
    let _ = asked;
    let hl = hopeless(&attempts);
    PartOut { proposals: all, left_out, cut: cut_any, attempts, failure, hopeless: hl, mode }
}

impl Ctx<'_> {
    fn total_hint(&self, db: &Connection, jid: i64) -> i64 {
        db.query_row("SELECT total FROM doc_import_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or(0)
    }
}

fn clip_attempts(attempts: &[Value]) -> Value {
    let keep: Vec<Value> = attempts.iter().rev().take(4).rev().map(|a| {
        let mut a = a.clone();
        if let Some(o) = a.as_object_mut() {
            if let Some(r) = o.get("raw").and_then(Value::as_str) {
                let c: String = r.chars().take(500).collect();
                o.insert("raw".into(), json!(c));
            }
        }
        a
    }).collect();
    json!(keep)
}

/// The proposals of a part, each marked with the document it came from (kept for the batch report and the per-file undo; the model never sees or sets it).
fn with_file(list: &[Proposal], file: &str) -> Vec<Proposal> {
    list.iter().cloned().map(|mut p| {
        if p.source.is_none() {
            p.source = Some(proposal::Source { item_idx: -1, path: file.to_string(), line: 0 });
        }
        p
    }).collect()
}

async fn worker(cfg: Config, wid: i64, jid: i64) {
    let Some(db) = crate::writes::open(&cfg) else { return };
    let Ok((oblob, fblob)) = db.query_row("SELECT options_json, files_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else { return };
    let opts: Opts = serde_json::from_str(&oblob).unwrap_or_default();
    if opts.split == "heading_noai" {
        return fill_worker(&cfg, &db, wid, jid, &opts).await;
    }
    let fail = |why: &str| {
        let _ = db.execute("UPDATE doc_import_jobs SET status='error', error=?1, note=?1, updated_at=?2 WHERE id=?3 AND status='running'", params![why, now_secs(), jid]);
    };
    let ids: Vec<i64> = serde_json::from_str::<Value>(&fblob).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f["id"].as_i64()).filter(|id| *id > 0).collect();
    let mut files: Vec<(String, Vec<Segment>)> = Vec::new();
    for id in &ids {
        let row = db.query_row("SELECT name, segments_json FROM doc_import_files WHERE id=?1 AND job_id=?2", params![id, jid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten();
        match row {
            Some((name, blob)) => files.push((name, serde_json::from_str(&blob).unwrap_or_default())),
            None => return fail("The document text is gone (it is only kept for a short time). Start again with the documents."),
        }
    }
    let (backend, model) = match crate::ai::backend(&db) {
        Some(b) => {
            // the dialog's choice, else the Import default, else the Assist default, else the system default
            let asked = crate::ai::import_model_choice(&cfg, &opts.model);
            let m = crate::ai::resolve_model(&b, &asked).await.0;
            (b, m)
        }
        None => return fail("The AI is not set up: choose a model in Settings first"),
    };
    {
        let mut with_model = opts.clone();
        with_model.model_used = model.clone();
        let _ = db.execute("UPDATE doc_import_jobs SET options_json=?1 WHERE id=?2 AND world_id=?3", params![serde_json::to_string(&with_model).unwrap_or_default(), jid, wid]);
    }
    let window = crate::ai_stats::context::window_for(opts.window);
    let level = answer::level_for(&backend, &model, &opts.think);
    let split = Split::from_str(&opts.split);
    // (LM-17) a Large model with a wide window reads bigger parts; decided once, before the first part exists
    let cut_before: i64 = db.query_row("SELECT COUNT(*) FROM doc_import_parts WHERE job_id=?1", params![jid], |r| r.get(0)).unwrap_or(0);
    let mut part_cap = opts.part_cap;
    if cut_before == 0 {
        crate::world_workbench::refresh_levels(&backend, &model).await;
        part_cap = if crate::world_workbench::light::wide(&backend, &model, None, window) { chunk::wide_cap(answer::think_room(level)) } else { 0 };
        let mut kept = opts.clone();
        kept.model_used = model.clone();
        kept.part_cap = part_cap;
        let _ = db.execute("UPDATE doc_import_jobs SET options_json=?1 WHERE id=?2 AND world_id=?3", params![serde_json::to_string(&kept).unwrap_or_default(), jid, wid]);
    }
    let (chunks, outlines) = build_chunks(&files, window, answer::think_room(level), split, part_cap);
    if chunks.is_empty() {
        return fail("There is no text to read in these documents");
    }
    for c in &chunks {
        let _ = db.execute("INSERT OR IGNORE INTO doc_import_parts (job_id, idx, file_idx, label) VALUES (?1,?2,?3,?4)", params![jid, c.idx as i64, c.file as i64, c.label]);
    }
    let _ = db.execute("UPDATE doc_import_jobs SET total=?1, updated_at=?2 WHERE id=?3", params![chunks.len() as i64, now_secs(), jid]);
    let world = world_kinds(&db, wid);
    let wanted: Vec<(String, String, Vec<String>)> = world.iter().filter(|k| opts.kinds.is_empty() || opts.kinds.contains(&k.0)).cloned().collect();
    let allowed: Vec<String> = wanted.iter().map(|k| k.0.clone()).collect();
    let mut opts2 = opts.clone();
    if !allowed.contains(&opts2.default_kind) {
        opts2.default_kind = allowed.first().cloned().unwrap_or_default();
    }
    let ctx = Ctx {
        backend: &backend, model: &model, window, opts: &opts2, subtypes: world.iter().map(|k| (k.0.clone(), k.2.clone())).collect(), kinds: wanted, allowed, split,
        fence: format!("DOC-{:08x}", rand::random::<u32>()), outlines,
    };
    let total = chunks.len();
    for c in &chunks {
        if stopped(&db, jid) {
            return;
        }
        let st: String = db.query_row("SELECT status FROM doc_import_parts WHERE job_id=?1 AND idx=?2", params![jid, c.idx as i64], |r| r.get(0)).unwrap_or_default();
        if st == "done" {
            continue;
        }
        // (LM-11) a chat turn goes first
        if crate::world_workbench::priority::chat_running(&cfg.db_path) {
            set_note(&db, jid, "reading", &format!("Waiting for the chat, then part {} of {}…", c.idx + 1, total));
            if !crate::world_workbench::priority::wait_for_chat(&cfg.db_path, None, || !stopped(&db, jid)).await {
                return;
            }
        }
        set_note(&db, jid, "reading", &format!("Reading part {} of {}…", c.idx + 1, total));
        let _ = db.execute("UPDATE doc_import_parts SET status='running', started_at=?3, finished_at=0, model=?4 WHERE job_id=?1 AND idx=?2", params![jid, c.idx as i64, now_secs(), model]);
        let out = ask_part(&ctx, &db, jid, &files[c.file].0, c).await;
        if stopped(&db, jid) {
            // the answer of a part that was still being asked when the GM stopped is dropped: Continue asks it again
            let _ = db.execute("UPDATE doc_import_parts SET status='queued' WHERE job_id=?1 AND idx=?2 AND status='running'", params![jid, c.idx as i64]);
            return;
        }
        match out.failure {
            None => {
                let note = format!("{} entries{}{}", out.proposals.len(), if out.left_out > 0 { format!(", {} of other kinds left out", out.left_out) } else { String::new() }, if out.mode.is_empty() { String::new() } else { format!(" ({} mode)", out.mode) });
                let _ = db.execute(
                    "UPDATE doc_import_parts SET status='done', proposals_json=?1, note=?2, attempts_json=?3, cut=?4, left_out=?5, finished_at=?8 WHERE job_id=?6 AND idx=?7",
                    params![serde_json::to_string(&with_file(&out.proposals, &files[c.file].0)).unwrap_or_default(), note, clip_attempts(&out.attempts).to_string(), out.cut as i64, out.left_out as i64, jid, c.idx as i64, now_secs()],
                );
                let _ = db.execute("UPDATE doc_import_jobs SET done=done+1, updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
            }
            Some(why) => {
                let _ = db.execute("UPDATE doc_import_parts SET status='error', note=?1, attempts_json=?2 WHERE job_id=?3 AND idx=?4", params![why, clip_attempts(&out.attempts).to_string(), jid, c.idx as i64]);
                let _ = db.execute("UPDATE doc_import_jobs SET failed=failed+1, updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
                if out.hopeless {
                    return fail(&why);
                }
            }
        }
    }
    // every part is in (some may have failed)
    let (done, failed): (i64, i64) = db.query_row("SELECT COALESCE(SUM(status='done'),0), COALESCE(SUM(status='error'),0) FROM doc_import_parts WHERE job_id=?1 AND kind='ai'", params![jid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, 0));
    let _ = db.execute("UPDATE doc_import_jobs SET done=?1, failed=?2 WHERE id=?3", params![done, failed, jid]);
    let structured_parts: i64 = db.query_row("SELECT COUNT(*) FROM doc_import_parts WHERE job_id=?1 AND kind='structured'", params![jid], |r| r.get(0)).unwrap_or(0);
    if done == 0 && structured_parts == 0 {
        let why: String = db.query_row("SELECT note FROM doc_import_parts WHERE job_id=?1 AND status='error' ORDER BY idx LIMIT 1", params![jid], |r| r.get(0)).unwrap_or_default();
        return fail(&if why.is_empty() { "No part came back usable".to_string() } else { why });
    }
    let n = review(&db, wid, jid).map(|r| r.0.len()).unwrap_or(0);
    let note = if failed > 0 { format!("{n} entries found; {failed} of {total} parts failed. Review what was found, or Continue to ask the failed parts again.") } else { format!("{n} entries found. Nothing has been written yet: review the list and import what you want.") };
    let _ = db.execute("UPDATE doc_import_jobs SET status='done', phase='review', note=?1, updated_at=?2 WHERE id=?3 AND status='running'", params![note, now_secs(), jid]);
}

// ── the review list ────────────────────────────────────────────────────────────────────────────────────────────────

/// The merged proposals of a job (every part that is done), each with what the world already has under that name. (rows, meta)
pub fn review(db: &Connection, wid: i64, jid: i64) -> Option<(Vec<Value>, Value)> {
    let job_opts: Option<Opts> = db.query_row("SELECT options_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| r.get::<_, String>(0)).ok().and_then(|o| serde_json::from_str::<Opts>(&o).ok());
    let mode: String = job_opts.as_ref().map(|o| o.mode.clone()).unwrap_or_else(|| "update".into());
    let new_only = job_opts.as_ref().is_some_and(|o| o.merge == "new_only");
    let parts: Vec<(i64, String, String, i64, String, String)> = db.prepare("SELECT idx, label, proposals_json, cut, status, kind FROM doc_import_parts WHERE job_id=?1 ORDER BY idx").ok()?.query_map(params![jid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).ok()?.flatten().collect();
    let mut all: Vec<Proposal> = Vec::new();
    // what a structured reader found is never merged by name: each note or row is its own entry, with its own source
    let mut structured: Vec<Proposal> = Vec::new();
    let mut cut_parts = 0;
    for (_, _, blob, cut, status, kind) in &parts {
        if status != "done" {
            continue;
        }
        if *cut != 0 {
            cut_parts += 1;
        }
        let list = serde_json::from_str::<Vec<Proposal>>(blob).unwrap_or_default();
        if kind == "ai" { all.extend(list) } else { structured.extend(list) }
    }
    let n_ai = dupes::merge(all);
    let ai_count = n_ai.len();
    let mut merged = n_ai;
    merged.extend(structured);
    let existing = dupes::Index::new(dupes::existing_of(db, wid));
    let similar_min = job_opts.as_ref().map(|o| o.similar_min).unwrap_or(dupes::SIMILAR_DEFAULT);
    // an archive's pictures and clips: what each entry named, and what the matching rules found among the unpacked files
    let batch_id: i64 = db.query_row("SELECT batch_id FROM doc_import_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or(0);
    let media_rows: Vec<Vec<Value>> = if batch_id > 0 {
        let doc_pics = crate::archive_import::media::document_pictures(db, batch_id);
        let keys: Vec<(Vec<String>, String, String, Vec<proposal::MediaRef>)> = merged
            .iter()
            .map(|p| {
                let names = std::iter::once(&p.name).chain(p.aliases.iter()).map(|n| dupes::norm_name(n)).filter(|n| !n.is_empty()).collect();
                let path = p.source.as_ref().map(|s| s.path.clone()).unwrap_or_default();
                let folder = path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
                let stem = path.rsplit('/').next().unwrap_or("").rsplit_once('.').map(|(a, _)| a.to_string()).unwrap_or_default();
                // the pictures that sat in the entry's own section of a Word / OpenDocument file (IM-25)
                let mut media = p.media.clone();
                for m in crate::archive_import::media::document_media(&doc_pics, &p.sections, p.source.as_ref().map(|s| s.path.as_str())) {
                    if !media.iter().any(|x| x.item_idx == m.item_idx) {
                        media.push(m);
                    }
                }
                (names, folder, stem, media)
            })
            .collect();
        crate::archive_import::media::decorate(db, batch_id, &keys)
    } else {
        vec![]
    };
    let rows: Vec<Value> = merged
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let is_structured = i >= ai_count;
            let hits = existing.find(p, similar_min);
            let h = dupes::hint(&hits, mode == "update");
            let low = p.confidence == "low" || (p.body.trim().is_empty() && p.summary.trim().is_empty());
            // an entry the model read (not a structured reader) with no quote that is in the document, or whose wording mostly is not, starts unticked (IM-21)
            let unverified = !is_structured && (p.quote.trim().is_empty() || p.warnings.iter().any(|w| w.starts_with(proposal::WORDING_WARNING)));
            json!({
                "id": format!("r{}", i + 1), "name": p.name, "kind": p.kind, "subtype": p.subtype, "aliases": p.aliases, "summary": p.summary, "body": p.body, "tags": p.tags,
                "relations": p.relations, "pages": p.pages, "sections": p.sections, "quote": p.quote, "confidence": p.confidence, "warnings": p.warnings, "cut": p.cut,
                "body_chars": p.body.chars().count(), "tick": !low && !unverified,
                "structured": is_structured, "folder": p.folder, "source": p.source, "external_id": p.external_id, "fields": p.fields, "media": media_rows.get(i).cloned().unwrap_or_else(|| p.media.iter().map(|m| json!({"item_idx": m.item_idx, "how": m.how})).collect()), "links": p.links,
                "visibility": p.visibility, "content_sha256": p.content_sha256, "template": p.template, "notes": p.notes,
                "decision": {"action": h["decision"], "target_id": h.get("target_id").cloned().unwrap_or(json!(0))}, "candidates": h["candidates"],
            })
        })
        .collect();
    // a second import of the same source: what is new, changed or unchanged since the last time (docs/IMPORT_PLAN.md IM-16)
    let mut rows = rows;
    let mut reimport = json!({"new": 0, "changed": 0, "unchanged": 0});
    if batch_id > 0 {
        crate::archive_import::store::ensure_tables(db);
        let key = crate::archive_import::sources::key_for_batch(db, batch_id);
        for r in rows.iter_mut() {
            let state = crate::archive_import::sources::annotate(db, wid, &key, r);
            // "add new only": an entry that changed since the last import is left as it is (it stays in the list, unticked, so it can still be ticked by hand)
            if new_only && state == "changed" {
                r["tick"] = json!(false);
                r["decision"] = json!({"action": "skip", "target_id": 0});
                if let Some(w) = r["warnings"].as_array_mut() {
                    w.push(json!("Changed since the last import, but “Add new only” is chosen: the entity is left as it is."));
                }
            }
            if !state.is_empty() {
                let n = reimport[state].as_i64().unwrap_or(0) + 1;
                reimport[state] = json!(n);
            }
        }
    }
    let failed_parts: Vec<Value> = parts.iter().filter(|p| p.4 == "error").map(|p| json!({"idx": p.0 + 1, "label": p.1})).collect();
    Some((rows, json!({"parts": parts.len(), "cut_parts": cut_parts, "failed_parts": failed_parts, "batch_id": batch_id, "reimport": reimport})))
}

/// `GET /api/doc-import/jobs/{id}`.
pub fn view(db: &Connection, wid: i64, jid: i64) -> Option<Value> {
    #[allow(clippy::type_complexity)]
    let r: (String, String, String, String, String, i64, i64, i64, String, i64, i64, String) = db
        .query_row(
            "SELECT status, phase, note, error, files_json, total, done, failed, options_json, created_at, updated_at, applied_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2",
            params![jid, wid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?)),
        )
        .ok()?;
    let mut v = json!({
        "ok": true, "id": jid, "status": r.0, "phase": r.1, "note": r.2, "error": r.3, "files": serde_json::from_str::<Value>(&r.4).unwrap_or(json!([])),
        "total": r.5, "done": r.6, "failed": r.7, "options": serde_json::from_str::<Value>(&r.8).unwrap_or(json!({})), "created_at": r.9, "updated_at": r.10,
        "expires_at": r.10 + KEEP_SECS,
        "batch_id": db.query_row("SELECT batch_id FROM doc_import_jobs WHERE id=?1", params![jid], |x| x.get::<_, i64>(0)).unwrap_or(0),
    });
    let applied = serde_json::from_str::<Value>(&r.11).unwrap_or(json!({}));
    if applied.as_object().is_some_and(|o| !o.is_empty()) {
        v["applied"] = applied_public(&applied);
    }
    if matches!(r.0.as_str(), "done" | "cancelled" | "interrupted" | "error") {
        if let Some((rows, meta)) = review(db, wid, jid) {
            v["review"] = json!(rows);
            v["meta"] = meta;
        }
    } else if r.0 == "running" {
        let n: i64 = db.query_row("SELECT COALESCE(SUM(json_array_length(proposals_json)),0) FROM doc_import_parts WHERE job_id=?1 AND status='done'", params![jid], |r| r.get(0)).unwrap_or(0);
        v["found_so_far"] = json!(n);
    }
    // the last answers (to see what the model said when a part failed)
    if let Ok(mut st) = db.prepare("SELECT idx, label, status, note, attempts_json FROM doc_import_parts WHERE job_id=?1 AND (status='error' OR cut=1) ORDER BY idx LIMIT 6") {
        let list: Vec<Value> = st.query_map(params![jid], |r| Ok(json!({"part": r.get::<_, i64>(0)? + 1, "label": r.get::<_, String>(1)?, "status": r.get::<_, String>(2)?, "note": r.get::<_, String>(3)?, "attempts": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(json!([]))}))).map(|it| it.flatten().collect()).unwrap_or_default();
        v["problems"] = json!(list);
    }
    Some(v)
}

/// The apply record without internals the page does not need.
fn applied_public(a: &Value) -> Value {
    json!({
        "created": a["created"], "merged": a["merged"], "skipped": a["skipped"], "failed": a["failed"], "unresolved": a["unresolved"], "relations": a["relations"].as_array().map(|x| x.len()).unwrap_or(0),
        "kept": a["kept"], "undone": a["undone"], "undo": a["undo_result"], "at": a["at"],
    })
}

/// The jobs of this person in this world, newest first, without their lists.
pub fn list(db: &Connection, wid: i64, user_id: i64) -> Value {
    let rows: Vec<Value> = db
        .prepare("SELECT id, status, note, total, done, failed, files_json, created_at, updated_at FROM doc_import_jobs WHERE world_id=?1 AND created_by=?2 ORDER BY id DESC LIMIT 10")
        .and_then(|mut s| {
            s.query_map(params![wid, user_id], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "status": r.get::<_, String>(1)?, "note": r.get::<_, String>(2)?, "total": r.get::<_, i64>(3)?, "done": r.get::<_, i64>(4)?, "failed": r.get::<_, i64>(5)?,
                    "files": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or(json!([])), "created_at": r.get::<_, i64>(7)?, "updated_at": r.get::<_, i64>(8)?}))
            })
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();
    json!({"ok": true, "jobs": rows})
}
