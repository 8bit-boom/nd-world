//! Starting an import (docs/IMPORT_PLAN.md IM-09): unpack the files the GM chose into the batch's private folder, read each one into text, and hand the
//! text to a document-import job that is linked to the batch (`doc_import_jobs.batch_id`), so there is one review list, one Apply and one Undo.
//!
//! The work is a detached thread (it survives closing the page); a restart marks the batch interrupted, Continue unpacks what is not done, Cancel is a
//! flag the copy loop polls. A file that cannot be read (a scanned PDF, an old .doc, a password) fails alone and the rest goes on. Archives inside the
//! archive are opened one level deep: choosing "open" lists the inner archive into more files and returns the batch to the listing for the GM's choices.
//! Nothing is written to the world here; that is `doc_import::apply` on the GM's click.

use super::inventory::{self, Item};
use super::safety::{self, Budget, Limits};
use super::{detect, store};
use crate::config::Config;
use crate::doc_import::{job, text};
use crate::writes;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// How many batches unpack at the same time, server-wide.
pub const MAX_PARALLEL: usize = 2;

/// Item numbers of the pictures found inside an nd-world export's JSON start here (far above any archive's own numbers).
pub const EMBEDDED_BASE: i64 = 4_000_000_000_000;

/// Item numbers of the pictures found inside a .docx / .odt start here: `DOC_PICTURE_BASE + the document's item number * 100 + the picture's number`.
pub const DOC_PICTURE_BASE: i64 = 8_000_000_000_000;

/// Item numbers of the files of an inner archive start here: `(parent idx + 1) * 1,000,000 + the file's number inside it`.
pub fn base_of(parent_idx: i64) -> i64 {
    (parent_idx + 1) * 1_000_000
}

static CANCELS: OnceLock<Mutex<HashMap<i64, Arc<AtomicBool>>>> = OnceLock::new();
static SLOTS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn flags() -> &'static Mutex<HashMap<i64, Arc<AtomicBool>>> {
    CANCELS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register(bid: i64) -> Arc<AtomicBool> {
    let f = Arc::new(AtomicBool::new(false));
    if let Ok(mut m) = flags().lock() {
        m.insert(bid, f.clone());
    }
    f
}

fn unregister(bid: i64) {
    if let Ok(mut m) = flags().lock() {
        m.remove(&bid);
    }
}

/// Wait for one of the `MAX_PARALLEL` places. False when the batch was cancelled while waiting.
fn acquire(cancel: &AtomicBool) -> bool {
    let (lock, cv) = &SLOTS;
    let Ok(mut n) = lock.lock() else { return true };
    while *n >= MAX_PARALLEL {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        n = match cv.wait_timeout(n, Duration::from_millis(500)) {
            Ok((g, _)) => g,
            Err(_) => return true,
        };
    }
    *n += 1;
    true
}

fn release() {
    let (lock, cv) = &SLOTS;
    if let Ok(mut n) = lock.lock() {
        *n = n.saturating_sub(1);
    }
    cv.notify_one();
}

/// Holds one of the places until it is dropped. The tests use it to keep a batch waiting (and so to cancel it before it unpacks anything).
pub struct SlotGuard;

pub fn occupy_slot() -> SlotGuard {
    if let Ok(mut n) = SLOTS.0.lock() {
        *n += 1;
    }
    SlotGuard
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        release();
    }
}

fn format_of(word: &str) -> detect::Format {
    match word {
        "7z" => detect::Format::SevenZ,
        "rar" => detect::Format::Rar,
        _ => detect::Format::Zip,
    }
}

struct BatchRow {
    status: String,
    format: String,
    options: Value,
}

fn batch_row(db: &Connection, wid: i64, bid: i64) -> Option<BatchRow> {
    db.query_row("SELECT status, format, options_json FROM archive_imports WHERE id=?1 AND world_id=?2", params![bid, wid], |r| {
        Ok(BatchRow { status: r.get(0)?, format: r.get(1)?, options: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(json!({})) })
    })
    .optional()
    .ok()
    .flatten()
}

/// `POST batches/{id}/start {options}`. Err is (status, reason).
pub fn start(cfg: &Config, db: &Connection, wid: i64, user_id: i64, bid: i64, input: &Value, lang: &str) -> Result<Value, (u16, String)> {
    let Some(b) = batch_row(db, wid, bid) else { return Err((404, "No such archive import in this world".into())) };
    if b.status != "listed" {
        return Err((409, "This import has been started already (or is finished). Use Continue to pick it up.".into()));
    }
    let mut options = input.get("options").cloned().unwrap_or(json!({}));
    // the folder mapping the GM confirmed: cleaned, kept in the options (a Continue reuses it) and remembered as the world's profile (IM-24)
    if options.get("folder_map").is_some() {
        let rows = super::profile::clean(&options["folder_map"]);
        options["folder_map"] = Value::Array(rows.iter().map(super::profile::MapRow::to_json).collect());
        super::profile::ensure_table(db);
        super::profile::save(db, wid, super::profile::DEFAULT_NAME, &rows, store::now());
    }
    launch(cfg, db, wid, user_id, bid, options, lang)
}

/// `POST batches/{id}/continue`: unpack what is not done yet, with the options chosen at the start.
pub fn resume(cfg: &Config, db: &Connection, wid: i64, user_id: i64, bid: i64, lang: &str) -> Result<Value, (u16, String)> {
    let Some(b) = batch_row(db, wid, bid) else { return Err((404, "No such archive import in this world".into())) };
    if !matches!(b.status.as_str(), "interrupted" | "error") {
        return Err((409, "This import cannot be continued (it is running, or finished)".into()));
    }
    launch(cfg, db, wid, user_id, bid, b.options, lang)
}

fn launch(cfg: &Config, db: &Connection, wid: i64, user_id: i64, bid: i64, options: Value, lang: &str) -> Result<Value, (u16, String)> {
    crate::doc_import::job::check_model(&options)?;
    let items = super::load_items(db, bid);
    let ai_ready = crate::ai::backend(db).is_some();
    let opens: Vec<&Item> = items.iter().filter(|i| inventory::effective(i, ai_ready) == "open" && i.status != "opened").collect();
    let ais: Vec<&Item> = items.iter().filter(|i| inventory::effective(i, ai_ready) == "ai" && i.status != "extracted").collect();
    let already = items.iter().filter(|i| inventory::effective(i, ai_ready) == "ai" && i.status == "extracted").count();
    let structs: Vec<&Item> = items.iter().filter(|i| inventory::effective(i, ai_ready) == "structured" && i.status != "read").collect();
    if opens.is_empty() && ais.is_empty() && already == 0 && structs.is_empty() {
        return Err((400, "Choose at least one file to import".into()));
    }
    if opens.is_empty() && !ai_ready && (!ais.is_empty() || already > 0) {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    if db.query_row("SELECT 1 FROM archive_imports WHERE world_id=?1 AND status='extracting' AND id<>?2 AND created_by=?3", params![wid, bid, user_id], |_| Ok(())).is_ok() {
        return Err((409, "Another archive import of yours is unpacking right now. Wait for it.".into()));
    }
    // the disk guard: what will be written, plus a tenth, plus the reserve
    let need: u64 = opens.iter().chain(ais.iter()).chain(structs.iter()).map(|i| i.size.max(0) as u64).sum();
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&store::data_dir(cfg))) {
        if free < need.saturating_add(need / 10).saturating_add(crate::disk::reserve_bytes()) {
            return Err((507, format!("Not enough free disk space to unpack these files ({} MB free; they need about {} MB and {} MB are kept in reserve)", free / safety::MIB, need / safety::MIB, crate::disk::reserve_bytes() / safety::MIB)));
        }
    }
    let now = store::now();
    let n = db
        .execute("UPDATE archive_imports SET status='extracting', phase='extract', note='Unpacking the chosen files…', error='', options_json=?1, updated_at=?2 WHERE id=?3 AND world_id=?4 AND status IN ('listed','interrupted','error')", params![options.to_string(), now, bid, wid])
        .unwrap_or(0);
    if n == 0 {
        return Err((409, "This import cannot be started now".into()));
    }
    for i in opens.iter().chain(ais.iter()).chain(structs.iter()) {
        let _ = db.execute("UPDATE archive_import_items SET status='queued', note='' WHERE batch_id=?1 AND idx=?2", params![bid, i.idx]);
    }
    let (cfg2, lang2) = (cfg.clone(), lang.to_string());
    std::thread::spawn(move || run_batch(cfg2, wid, user_id, bid, lang2));
    Ok(json!({"ok": true}))
}

/// `POST batches/{id}/cancel`: the copy loop notices the flag; a batch whose worker is gone is marked interrupted at once.
pub fn cancel(db: &Connection, wid: i64, bid: i64) -> bool {
    let Some(b) = batch_row(db, wid, bid) else { return false };
    if b.status != "extracting" {
        return false;
    }
    let live = flags().lock().ok().and_then(|m| m.get(&bid).cloned());
    match live {
        Some(f) => f.store(true, Ordering::Relaxed),
        None => {
            let _ = db.execute("UPDATE archive_imports SET status='interrupted', note='Stopped. Continue picks up the files not unpacked yet.', updated_at=?1 WHERE id=?2", params![store::now(), bid]);
        }
    }
    true
}

enum Outcome {
    Review(i64),
    Reopened(usize),
    Stopped,
}

fn run_batch(cfg: Config, wid: i64, user_id: i64, bid: i64, lang: String) {
    let cancel = register(bid);
    let got = acquire(&cancel);
    let result = match writes::open(&cfg) {
        Some(db) if got => work(&cfg, &db, wid, user_id, bid, &lang, &cancel),
        Some(_) => Ok(Outcome::Stopped),
        None => Err("The database is not available".to_string()),
    };
    if got {
        release();
    }
    unregister(bid);
    let Some(db) = writes::open(&cfg) else { return };
    let now = store::now();
    match result {
        Ok(Outcome::Review(jid)) => {
            let _ = db.execute("UPDATE archive_imports SET status='review', phase='review', note='Review what was found, then import it.', doc_job_id=?1, updated_at=?2 WHERE id=?3", params![jid, now, bid]);
        }
        Ok(Outcome::Reopened(n)) => {
            let _ = db.execute("UPDATE archive_imports SET status='listed', phase='listed', note=?1, updated_at=?2 WHERE id=?3", params![format!("Opened {n} inner archive(s). Choose what to import from them."), now, bid]);
        }
        Ok(Outcome::Stopped) => {
            let _ = db.execute("UPDATE archive_imports SET status='interrupted', phase='', note='Stopped. Continue picks up the files not unpacked yet.', updated_at=?1 WHERE id=?2", params![now, bid]);
        }
        Err(msg) => {
            let _ = db.execute("UPDATE archive_imports SET status='error', phase='', note=?1, error=?1, updated_at=?2 WHERE id=?3", params![msg, now, bid]);
        }
    }
}

fn set_note(db: &Connection, bid: i64, note: &str) {
    let _ = db.execute("UPDATE archive_imports SET note=?1, updated_at=?2 WHERE id=?3", params![note, store::now(), bid]);
}

fn set_item(db: &Connection, bid: i64, idx: i64, status: &str, note: &str) {
    let _ = db.execute("UPDATE archive_import_items SET status=?1, note=?2 WHERE batch_id=?3 AND idx=?4", params![status, note, bid, idx]);
}

fn work(cfg: &Config, db: &Connection, wid: i64, user_id: i64, bid: i64, lang: &str, cancel: &Arc<AtomicBool>) -> Result<Outcome, String> {
    let limits = Limits::from_env();
    let tmp = store::tmp_dir(cfg, bid);
    let main = tmp.join("archive.bin");
    if !main.exists() {
        return Err("The uploaded archive is gone (it is kept for a day). Upload it again.".into());
    }
    let row = batch_row(db, wid, bid).ok_or("The import was lost")?;
    let main_format = format_of(&row.format);
    let ai_ready = crate::ai::backend(db).is_some();
    let items = super::load_items(db, bid);
    let chosen = |i: &&Item, what: &str| inventory::effective(i, ai_ready) == what;

    // 1. inner archives the GM chose to open: list them into more files and go back to the listing
    let opens: Vec<&Item> = items.iter().filter(|i| chosen(i, "open") && i.status != "opened").collect();
    if !opens.is_empty() {
        let mut opened = 0usize;
        let already_opened = items.iter().filter(|i| i.status == "opened").count();
        for it in opens {
            if cancel.load(Ordering::Relaxed) {
                return Ok(Outcome::Stopped);
            }
            if already_opened + opened >= limits.max_nested {
                set_item(db, bid, it.idx, "failed", &format!("At most {} inner archives are opened in one import", limits.max_nested));
                continue;
            }
            match open_nested(cfg, db, bid, &limits, &main, main_format, &tmp, it, cancel) {
                Ok(n) => {
                    set_item(db, bid, it.idx, "opened", &format!("Opened: {n} files"));
                    opened += 1;
                }
                Err(msg) => set_item(db, bid, it.idx, "failed", &msg),
            }
        }
        return Ok(Outcome::Reopened(opened));
    }

    // 2. the documents for the AI and the notes: one pass per archive, each file read into text as soon as it is unpacked
    let ais: Vec<&Item> = items.iter().filter(|i| (chosen(i, "ai") && i.status != "extracted") || (chosen(i, "structured") && i.status != "read" && i.status != "extracted")).collect();
    let structured_idx: std::collections::HashSet<i64> = items.iter().filter(|i| chosen(i, "structured")).map(|i| i.idx).collect();
    let mut written_so_far = 0u64;
    let pass = Pass { cfg, db, wid, user_id, bid, tmp: &tmp, main: &main, main_format, limits: &limits, cancel, all: &items };
    if pass.run(&ais, &structured_idx, &mut written_so_far) {
        return Ok(Outcome::Stopped);
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Stopped);
    }

    // 3. the job: every file that has its text, and the entries read without the AI
    let now_items = super::load_items(db, bid);
    let file_ids: Vec<i64> = now_items.iter().filter(|i| inventory::effective(i, ai_ready) == "ai" && i.status == "extracted").filter_map(|i| doc_file_of(db, bid, i.idx)).collect();
    let to_read: Vec<&Item> = now_items.iter().filter(|i| inventory::effective(i, ai_ready) == "structured" && i.status == "extracted").collect();
    let member_file = |it: &Item| -> std::path::PathBuf {
        if it.parent_idx < 0 {
            safety::member_path(&tmp, (it.idx - base_of(-1)) as usize)
        } else {
            safety::member_path(&tmp.join(format!("n{}", it.parent_idx)), (it.idx - base_of(it.parent_idx)) as usize)
        }
    };
    let read = super::structured::build(db, wid, &to_read, &now_items, &row.options, &|it| std::fs::read(member_file(it)).ok());
    for (idx, status, note) in &read.results {
        if status == "failed" {
            set_item(db, bid, *idx, "failed", note);
        }
    }
    let notes: HashMap<i64, String> = read.results.iter().map(|(i, _, n)| (*i, n.clone())).collect();
    if file_ids.is_empty() && read.parts.is_empty() {
        let why = now_items.iter().find(|i| i.status == "failed" && !i.note.is_empty()).map(|i| format!(" First problem: {} — {}", i.path, i.note)).unwrap_or_default();
        return Err(format!("None of the chosen files could be read.{why}"));
    }
    // the pictures and clips that belong to an entry read above are unpacked now (the rest of them stay in the archive); their matching is `media::auto_match`
    {
        let keys: Vec<super::media::RowKey> = read
            .parts
            .iter()
            .flat_map(|p| p.proposals.iter())
            .map(|p| super::media::RowKey {
                names: std::iter::once(&p.name).chain(p.aliases.iter()).map(|n| crate::doc_import::dupes::norm_name(n)).filter(|n| !n.is_empty()).collect(),
                src_folder: p.source.as_ref().map(|s| s.path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default()).unwrap_or_default(),
                src_stem: p.source.as_ref().map(|s| s.path.rsplit('/').next().unwrap_or("").rsplit_once('.').map(|(a, _)| a.to_string()).unwrap_or_default()).unwrap_or_default(),
            })
            .collect();
        let explicit: Vec<Vec<crate::doc_import::proposal::MediaRef>> = read.parts.iter().flat_map(|p| p.proposals.iter()).map(|p| p.media.clone()).collect();
        let cands: Vec<super::media::Cand> = now_items.iter().filter(|i| matches!(i.class.as_str(), "image" | "audio" | "video") && i.status != "extracted" && matches!(inventory::effective(i, ai_ready).as_str(), "picture" | "clip")).map(|i| super::media::Cand { idx: i.idx, path: i.path.clone(), class: i.class.clone() }).collect();
        let matched: std::collections::HashSet<i64> = super::media::auto_match(&cands, &keys, &explicit).into_iter().flatten().map(|m| m.item_idx).collect();
        // a battle map belongs to no entity, so it is unpacked whenever it is to be imported
        let wanted: Vec<&Item> = now_items.iter().filter(|i| (cands.iter().any(|c| c.idx == i.idx) && (matched.contains(&i.idx) || !i.choice.is_empty())) || (i.class == "map" && i.status != "extracted" && inventory::effective(i, ai_ready) == "map")).collect();
        if !wanted.is_empty() {
            set_note(db, bid, "Unpacking the pictures, clips and maps…");
            let keep: std::collections::HashSet<i64> = wanted.iter().map(|i| i.idx).collect();
            let pass = Pass { cfg, db, wid, user_id, bid, tmp: &tmp, main: &main, main_format, limits: &limits, cancel, all: &now_items };
            if pass.run(&wanted, &keep, &mut written_so_far) || cancel.load(Ordering::Relaxed) {
                return Ok(Outcome::Stopped);
            }
        }
    }
    // pictures an nd-world export carried inside its JSON become files of the batch (items of their own) and media of the entry they belong to
    let mut parts = read.parts;
    let mut embedded = 0i64;
    for (part, which, ext, bytes) in read.pictures {
        let idx = EMBEDDED_BASE + db.query_row("SELECT COUNT(*) FROM archive_import_items WHERE batch_id=?1 AND idx>=?2", params![bid, EMBEDDED_BASE], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let Some(p) = parts.get_mut(part).and_then(|p| p.proposals.get_mut(which)) else { continue };
        let Ok(mut f) = safety::create_member(&tmp, idx as usize) else { continue };
        if std::io::Write::write_all(&mut f, &bytes).is_err() {
            continue;
        }
        let name = format!("{}/{} ({}).{ext}", p.source.as_ref().map(|s| s.path.as_str()).unwrap_or("export"), p.name, idx - EMBEDDED_BASE + 1);
        let _ = db.execute(
            "INSERT INTO archive_import_items (batch_id, idx, parent_idx, path, folder, size, packed, class, format, status, choice) VALUES (?1,?2,-1,?3,'',?4,?4,'image',?5,'extracted','')",
            params![bid, idx, name, bytes.len() as i64, ext],
        );
        p.media.push(crate::doc_import::proposal::MediaRef { item_idx: idx, how: "explicit".into() });
        embedded += 1;
    }
    let _ = embedded;
    if let Some(m) = &read.manifest {
        // the root manifest.json kept at listing time (EX-09) is the export's own word; an entity file's is only the fallback
        let _ = db.execute("UPDATE archive_imports SET manifest_json=?1 WHERE id=?2 AND manifest_json IN ('', '{}')", params![m.to_string(), bid]);
    }
    set_note(db, bid, if file_ids.is_empty() { "Reading the notes…" } else { "Starting the AI…" });
    let jid = job::start_for_batch(cfg, db, wid, user_id, bid, &file_ids, parts, &row.options, lang).map_err(|(_, m)| m)?;
    // the entries are in the job now; the unpacked notes are not needed any more
    for (idx, status, _) in &read.results {
        if status == "read" {
            set_item(db, bid, *idx, "read", notes.get(idx).map(String::as_str).unwrap_or(""));
            if let Some(it) = now_items.iter().find(|i| i.idx == *idx) {
                let _ = std::fs::remove_file(member_file(it));
            }
        }
    }
    Ok(Outcome::Review(jid))
}

/// One extraction pass over the chosen files of a batch, archive by archive. A file in `keep` stays on disk (a note, a picture, a clip); any other is read
/// into text at once and its unpacked file deleted.
struct Pass<'a> {
    cfg: &'a Config,
    db: &'a Connection,
    wid: i64,
    user_id: i64,
    bid: i64,
    tmp: &'a PathBuf,
    main: &'a PathBuf,
    main_format: detect::Format,
    limits: &'a Limits,
    cancel: &'a Arc<AtomicBool>,
    all: &'a [Item],
}

impl Pass<'_> {
    /// True when the batch was stopped.
    fn run(&self, wanted: &[&Item], keep: &std::collections::HashSet<i64>, written_so_far: &mut u64) -> bool {
        let (cfg, db, wid, user_id, bid, tmp, main) = (self.cfg, self.db, self.wid, self.user_id, self.bid, self.tmp, self.main);
        let total = wanted.len();
        let done = Arc::new(Mutex::new(0usize));
        let mut groups: BTreeMap<i64, Vec<&Item>> = BTreeMap::new();
        for it in wanted {
            groups.entry(it.parent_idx).or_default().push(it);
        }
        for (parent, members) in groups {
            if self.cancel.load(Ordering::Relaxed) {
                return true;
            }
            let (path, format, target) = if parent < 0 {
                (main.clone(), self.main_format, tmp.clone())
            } else {
                let p = self.all.iter().find(|i| i.idx == parent);
                (safety::member_path(tmp, parent as usize), format_of(p.map(|p| p.format.as_str()).unwrap_or("zip")), tmp.join(format!("n{parent}")))
            };
            let fail_all = |why: &str| {
                for m in &members {
                    set_item(db, bid, m.idx, "failed", why);
                }
            };
            if !path.exists() {
                fail_all("The inner archive is not there any more: open it again");
                continue;
            }
            if parent >= 0 && store::make_private_dir(&target).is_err() {
                fail_all("A folder for the inner archive could not be made");
                continue;
            }
            let mut reader = match super::open_reader(format, &path, None) {
                Ok(r) => r,
                Err(r) => {
                    fail_all(&r.message);
                    continue;
                }
            };
            let base = base_of(parent);
            let info: HashMap<i64, String> = members.iter().map(|m| (m.idx, m.path.clone())).collect();
            let mut budget = Budget::new(self.limits.clone(), self.limits.extract_secs, self.cancel.clone()).with_disk(&store::data_dir(cfg));
            budget.written = *written_so_far;
            let (cfg2, target2, done2, keep2) = (cfg.clone(), target.clone(), done.clone(), keep.clone());
            budget.on_member = Some(Box::new(move |inner, res| {
                let idx = base + inner as i64;
                let Some(db) = writes::open(&cfg2) else { return };
                let path = info.get(&idx).cloned().unwrap_or_default();
                let (status, note) = match res {
                    // a file read without the AI (or attached as it is) stays on disk until Apply
                    Ok(_) if keep2.contains(&idx) => ("extracted".to_string(), String::new()),
                    Ok(_) => member_to_text(&db, wid, user_id, bid, idx, &path, &safety::member_path(&target2, inner), &store::tmp_dir(&cfg2, bid)),
                    Err(m) if m == "Stopped" => ("queued".to_string(), String::new()),
                    Err(m) => ("failed".to_string(), m.clone()),
                };
                set_item(&db, bid, idx, &status, &note);
                if status != "queued" {
                    if let Ok(mut d) = done2.lock() {
                        *d += 1;
                        set_note(&db, bid, &format!("Unpacked {} of {total}: {path}", *d));
                    }
                }
            }));
            let wanted_inner: Vec<usize> = members.iter().map(|m| (m.idx - base) as usize).collect();
            if let Err(r) = reader.extract(&wanted_inner, &target, &mut budget) {
                fail_all(&r.message);
            }
            *written_so_far = budget.written;
        }
        false
    }
}

fn doc_file_of(db: &Connection, bid: i64, idx: i64) -> Option<i64> {
    let id: i64 = db.query_row("SELECT doc_file_id FROM archive_import_items WHERE batch_id=?1 AND idx=?2", params![bid, idx], |r| r.get(0)).ok()?;
    // still staged (unclaimed text is kept for a day)
    db.query_row("SELECT id FROM doc_import_files WHERE id=?1 AND job_id=0", params![id], |r| r.get(0)).ok()
}

/// One unpacked member: read it into text, stage the text for the job, delete the member file. Returns the item's new status and note.
fn member_to_text(db: &Connection, wid: i64, user_id: i64, bid: i64, idx: i64, path: &str, file: &Path, tmp_root: &Path) -> (String, String) {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(_) => return ("failed".into(), "The unpacked file could not be read back".into()),
    };
    let _ = std::fs::remove_file(file);
    let sha: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let name = text::safe_name(path.rsplit('/').next().unwrap_or(path));
    let ex = match text::extract(&name, &bytes) {
        Ok(e) => e,
        Err(r) => return ("failed".into(), r.message),
    };
    let stored: String = path.chars().take(200).collect();
    let ok = db.execute(
        "INSERT INTO doc_import_files (world_id, user_id, name, format, size, pages, chars, notes_json, segments_json, keep, original, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,0,NULL,?10)",
        params![wid, user_id, stored, ex.format, bytes.len() as i64, ex.pages as i64, ex.chars as i64, json!(ex.notes).to_string(), serde_json::to_string(&ex.segments).unwrap_or_default(), job::now_secs()],
    );
    if ok.is_err() {
        return ("failed".into(), "The text could not be stored".into());
    }
    let fid = db.last_insert_rowid();
    let _ = db.execute("UPDATE archive_import_items SET sha256=?1, doc_file_id=?2, format=?3 WHERE batch_id=?4 AND idx=?5", params![sha, fid, ex.format, bid, idx]);
    let mut notes = ex.notes.clone();
    notes.extend(keep_document_pictures(db, bid, idx, path, &name, &bytes, tmp_root));
    ("extracted".into(), notes.join(" "))
}

/// The pictures inside a .docx / .odt become items of the batch of their own (class `image`, found under a heading, never matched by name), kept on disk until
/// Apply attaches them to the entry of their section (IM-25). Returns the notes for the document (what was left out).
fn keep_document_pictures(db: &Connection, bid: i64, idx: i64, path: &str, name: &str, bytes: &[u8], tmp_root: &Path) -> Vec<String> {
    let found = text::pictures(name, bytes);
    let mut notes = vec![];
    let mut under_no_heading = 0;
    for (n, pic) in found.kept.iter().enumerate() {
        if pic.path.is_empty() {
            under_no_heading += 1;
            continue;
        }
        let item_idx = DOC_PICTURE_BASE + idx * 100 + n as i64;
        let Ok(mut f) = safety::create_member(tmp_root, item_idx as usize) else { continue };
        if std::io::Write::write_all(&mut f, &pic.bytes).is_err() {
            continue;
        }
        let result = json!({"doc_idx": idx, "doc_path": path, "heading": pic.path.join(" > ")}).to_string();
        let _ = db.execute(
            "INSERT OR IGNORE INTO archive_import_items (batch_id, idx, parent_idx, path, folder, size, packed, class, format, status, choice, note, result_json) VALUES (?1,?2,-1,?3,'',?4,?4,'image',?5,'extracted','',?6,?7)",
            params![bid, item_idx, format!("{path}/{}", pic.name), pic.bytes.len() as i64, pic.ext, format!("Picture inside {name}, under “{}”", pic.path.join(" > ")), result],
        );
    }
    if under_no_heading > 0 {
        notes.push(format!("{under_no_heading} {} before the first heading {} not attached to anything.", if under_no_heading == 1 { "picture" } else { "pictures" }, if under_no_heading == 1 { "was" } else { "were" }));
    }
    if found.over_cap > 0 {
        notes.push(format!("{} {} past the first {} {} not kept.", found.over_cap, if found.over_cap == 1 { "picture" } else { "pictures" }, text::MAX_PICTURES, if found.over_cap == 1 { "was" } else { "were" }));
    }
    if found.unusable > 0 {
        notes.push(format!("{} embedded {} too large or not a picture and {} left out.", found.unusable, if found.unusable == 1 { "file was" } else { "files were" }, if found.unusable == 1 { "was" } else { "were" }));
    }
    notes
}

/// Open an archive found inside the upload: unpack it (as `m<idx>.bin`), list it, and add its files as items under it. Returns the number of files.
#[allow(clippy::too_many_arguments)]
fn open_nested(cfg: &Config, db: &Connection, bid: i64, limits: &Limits, main: &Path, main_format: detect::Format, tmp: &PathBuf, it: &Item, cancel: &Arc<AtomicBool>) -> Result<usize, String> {
    let file = safety::member_path(tmp, it.idx as usize);
    if !file.exists() {
        let mut reader = super::open_reader(main_format, main, None).map_err(|r| r.message)?;
        let mut budget = Budget::new(limits.clone(), limits.extract_secs, cancel.clone()).with_disk(&store::data_dir(cfg));
        let res = reader.extract(&[it.idx as usize], tmp, &mut budget).map_err(|r| r.message)?;
        match res.into_iter().next() {
            Some((_, Ok(_))) => {}
            Some((_, Err(m))) => return Err(m),
            None => return Err("It was not found in the archive".into()),
        }
    }
    let mut head = vec![0u8; 512];
    {
        use std::io::Read;
        let n = std::fs::File::open(&file).and_then(|mut f| f.read(&mut head)).map_err(|_| "The inner archive could not be read".to_string())?;
        head.truncate(n);
    }
    let format = detect::sniff(&head, &it.path);
    if !detect::supported(format) {
        let _ = std::fs::remove_file(&file);
        return Err(detect::refusal(format).1.to_string());
    }
    // the totals count the inner archive's files on top of what is listed already
    let all = super::load_items(db, bid);
    let mut budget = Budget::new(limits.clone(), limits.list_secs, cancel.clone());
    budget.files = all.len();
    budget.entries = all.len();
    budget.declared = all.iter().filter(|i| i.class != "archive").map(|i| i.size.max(0) as u64).sum();
    let mut reader = super::open_reader(format, &file, None).map_err(|r| r.message)?;
    let (entries, mut classified) = super::read_and_classify(reader.as_mut(), &mut budget, limits).map_err(|r| {
        let _ = std::fs::remove_file(&file);
        r.message
    })?;
    let tx = db.unchecked_transaction().map_err(|_| "Could not record the files".to_string())?;
    let _ = tx.execute("DELETE FROM archive_import_items WHERE batch_id=?1 AND parent_idx=?2", params![bid, it.idx]);
    let f = super::insert_entries(&tx, bid, &entries, &mut classified, limits, it.idx, base_of(it.idx)).map_err(|r| r.message)?;
    let _ = tx.execute("UPDATE archive_import_items SET format=?1 WHERE batch_id=?2 AND idx=?3", params![format.word(), bid, it.idx]);
    tx.commit().map_err(|_| "Could not record the files".to_string())?;
    Ok(f.files as usize)
}
