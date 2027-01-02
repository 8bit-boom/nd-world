//! Reviewable audit findings and the audit job that makes them (scheduled, started by the GM, or at session start). Findings are rows the GM
//! dismisses or marks resolved; nothing here ever changes world content. The checks are rules (no model). The model reading is a separate,
//! opt-in phase (`use_model`). GM only: findings quote GM text and are never reachable by a player.
use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use super::agent::{insert_artifact, insert_job, job_finish, job_progress, job_status, still_running};

pub(crate) const PLAYBOOK: &str = "scheduled_audit";

/// The rule checks in the order they run, with the finding kinds each one owns (a finding of an owned kind that is not found again is closed).
const STEPS: [(&str, &str, &[&str]); 5] = [
    ("entries", "Check entries for duplicates, gaps, unclosed hidden blocks and wiki links", &["duplicate_name", "missing_summary", "incomplete_quest", "visibility_boundary", "wiki_link"]),
    ("links", "Check entry connections, session and quest lists", &["dangling_reference", "self_link", "cross_world_link", "doubled_link"]),
    ("sources", "Check this project's sources and the records answers cite", &["missing_source", "stale_source", "missing_citation"]),
    ("facts", "Check for facts older than the entries they name", &["stale_fact"]),
    ("claims", "Check saved answers for claims without a source", &["unsupported_claim"]),
];
/// Jobs whose model reading is still under way here: a paused one needs a moment to end its call, and must not be read twice at once
static READING: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

struct Reading(String, i64);

impl Drop for Reading {
    fn drop(&mut self) {
        READING.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| !(r.0 == self.0 && r.1 == self.1));
    }
}

fn still_reading(cfg: &Config, jid: i64) -> bool {
    let db = cfg.db_path.to_string_lossy();
    READING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|r| r.0 == db && r.1 == jid)
}

/// How many saved answers the claims check reads
const ANSWERS_READ: i64 = 60;
const PER_CHECK: usize = 200;

pub(crate) fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_audit_findings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            fingerprint TEXT NOT NULL,
            kind TEXT NOT NULL,
            severity TEXT NOT NULL DEFAULT 'low',
            source TEXT NOT NULL DEFAULT 'rules',
            title TEXT NOT NULL DEFAULT '',
            data_json TEXT NOT NULL DEFAULT '{}',
            status TEXT NOT NULL DEFAULT 'open',
            first_seen INTEGER NOT NULL DEFAULT 0,
            last_seen INTEGER NOT NULL DEFAULT 0,
            decided_at INTEGER NOT NULL DEFAULT 0,
            UNIQUE(world_id, project_id, fingerprint)
        );
        CREATE INDEX IF NOT EXISTS ix_ai_audit_findings_open ON ai_audit_findings(world_id, project_id, status);",
    )
    .is_ok()
}

/// What makes two findings the same one from run to run
fn fingerprint(f: &Value) -> String {
    let mut out = f["kind"].as_str().unwrap_or("").to_string();
    for key in ["entity_id", "entity_ids", "quest_id", "session_id", "fact_id", "source_id", "chat_id", "turn_id", "missing_entity_id", "ref", "version"] {
        if let Some(v) = f.get(key).filter(|v| !v.is_null()) {
            out.push_str(&format!("|{key}={}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())));
        }
    }
    if let Some(quotes) = f["quotes"].as_array() {
        let mut q: Vec<String> = quotes.iter().filter_map(Value::as_str).map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()).collect();
        q.sort();
        out.push_str(&format!("|{}", q.join("|")));
    }
    out
}

/// The pages a finding is about, each with its stable source id: `[{source, title, url}]`
fn links_of(db: &Connection, wid: i64, pid: i64, f: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut add = |source: String, title: String, url: String| {
        if !out.iter().any(|l| l["url"] == url.as_str()) {
            out.push(json!({"source": source, "title": title, "url": url}));
        }
    };
    let name = |sql: &str, id: i64| -> Option<String> { db.query_row(sql, params![id, wid], |r| r.get::<_, String>(0)).ok() };
    let mut entities: Vec<i64> = f["entity_id"].as_i64().into_iter().collect();
    entities.extend(f["entity_ids"].as_str().unwrap_or("").split(',').filter_map(|s| s.trim().parse::<i64>().ok()));
    for id in entities.into_iter().take(6) {
        if let Some(n) = name("SELECT name FROM entities WHERE id=?1 AND world_id=?2", id) {
            add(crate::sources::source_key("entity", &id.to_string(), None), n, format!("/entity/{id}"));
        }
    }
    if let Some((id, t)) = f["quest_id"].as_i64().and_then(|id| name("SELECT title FROM quests WHERE id=?1 AND world_id=?2", id).map(|t| (id, t))) {
        add(format!("quest:{id}"), t, format!("/quests/{id}"));
    }
    if let Some((id, t)) = f["session_id"].as_i64().and_then(|id| name("SELECT title FROM game_sessions WHERE id=?1 AND world_id=?2", id).map(|t| (id, t))) {
        add(format!("session:{id}"), t, format!("/sessions/{id}"));
    }
    if let Some(id) = f["fact_id"].as_i64() {
        add(format!("fact:{id}"), format!("Fact #{id}"), "/facts".into());
    }
    if f["source_id"].as_i64().is_some() {
        add(crate::sources::source_key("project_source", "", f["source_id"].as_i64()), "Project sources".into(), format!("/workbench?project={pid}#sources"));
    }
    if let Some(chat) = f["chat_id"].as_i64().filter(|c| *c > 0) {
        add(format!("chat:{chat}"), "The chat with this answer".into(), format!("/workbench?project={pid}&chat={chat}#chat"));
    }
    out
}

fn rank(severity: &str) -> i64 {
    match severity {
        "high" => 3,
        "medium" => 2,
        _ => 1,
    }
}

/// Keep `found` as findings. A dismissed one stays dismissed; a resolved or vanished one that is found again is open again.
/// Returns how many are new (or open again).
pub(crate) fn record(db: &Connection, wid: i64, pid: i64, found: &[Value]) -> usize {
    ensure_tables(db);
    let now = now_secs();
    let mut new = 0;
    for f in found {
        let mut f = f.clone();
        let fp = fingerprint(&f);
        let links = links_of(db, wid, pid, &f);
        f["links"] = json!(links);
        let severity = match f["severity"].as_str() { Some("high") => "high", Some("medium") => "medium", _ => "low" };
        let kind = f["kind"].as_str().unwrap_or("finding");
        let source = if f["source"] == "model" { "model" } else { "rules" };
        let title = clean(f["title"].as_str().unwrap_or("Finding"), 256);
        let data = nd_render::py_dumps_compact(&f);
        let old: Option<String> = db.query_row("SELECT status FROM ai_audit_findings WHERE world_id=?1 AND project_id=?2 AND fingerprint=?3", params![wid, pid, fp], |r| r.get(0)).ok();
        match old.as_deref() {
            None => {
                new += 1;
                let _ = db.execute("INSERT INTO ai_audit_findings (world_id,project_id,fingerprint,kind,severity,source,title,data_json,status,first_seen,last_seen) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'open',?9,?9)",
                    params![wid, pid, fp, kind, severity, source, title, data, now]);
            }
            Some(status) => {
                let reopened = matches!(status, "resolved" | "gone");
                new += usize::from(reopened);
                let _ = db.execute("UPDATE ai_audit_findings SET severity=?1,title=?2,data_json=?3,last_seen=?4,status=CASE WHEN ?5 THEN 'open' ELSE status END WHERE world_id=?6 AND project_id=?7 AND fingerprint=?8",
                    params![severity, title, data, now, reopened, wid, pid, fp]);
            }
        }
    }
    new
}

/// Open rule findings of these kinds that a check did not find again are closed (`gone`): the GM fixed what they were about.
pub(crate) fn close_unfound(db: &Connection, wid: i64, pid: i64, kinds: &[&str], found: &[Value]) {
    let seen: HashSet<String> = found.iter().map(fingerprint).collect();
    let open: Vec<(i64, String, String)> = db.prepare("SELECT id, kind, fingerprint FROM ai_audit_findings WHERE world_id=?1 AND project_id=?2 AND status='open' AND source='rules'")
        .and_then(|mut st| st.query_map(params![wid, pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, kind, fp) in open {
        if kinds.contains(&kind.as_str()) && !seen.contains(&fp) {
            let _ = db.execute("UPDATE ai_audit_findings SET status='gone',decided_at=?1 WHERE id=?2", params![now_secs(), id]);
        }
    }
}

fn row_json(id: i64, kind: &str, severity: &str, source: &str, title: &str, data: &str, status: &str, first: i64, last: i64) -> Value {
    let mut v: Value = serde_json::from_str(data).unwrap_or(json!({}));
    for (k, x) in [("id", json!(id)), ("kind", json!(kind)), ("severity", json!(severity)), ("source", json!(source)), ("title", json!(title)), ("status", json!(status)), ("first_seen", json!(first)), ("last_seen", json!(last))] {
        v[k] = x;
    }
    v
}

/// Findings of one status (`open` unless asked), most severe first, with the counts of each
pub(crate) fn list(db: &Connection, wid: i64, pid: i64, status: &str) -> Value {
    ensure_tables(db);
    let status = if ["open", "dismissed", "resolved", "gone"].contains(&status) { status } else { "open" };
    let mut rows: Vec<Value> = db.prepare("SELECT id,kind,severity,source,title,data_json,status,first_seen,last_seen FROM ai_audit_findings WHERE world_id=?1 AND project_id=?2 AND status=?3 ORDER BY id DESC LIMIT 500")
        .and_then(|mut st| st.query_map(params![wid, pid, status], |r| {
            Ok(row_json(r.get(0)?, &r.get::<_, String>(1)?, &r.get::<_, String>(2)?, &r.get::<_, String>(3)?, &r.get::<_, String>(4)?, &r.get::<_, String>(5)?, &r.get::<_, String>(6)?, r.get(7)?, r.get(8)?))
        }).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    rows.sort_by_key(|r| -rank(r["severity"].as_str().unwrap_or("")));
    let mut counts = Map::new();
    for s in ["open", "dismissed", "resolved", "gone"] {
        let n: i64 = db.query_row("SELECT COUNT(*) FROM ai_audit_findings WHERE world_id=?1 AND project_id=?2 AND status=?3", params![wid, pid, s], |r| r.get(0)).unwrap_or(0);
        counts.insert(s.into(), json!(n));
    }
    json!({"ok": true, "findings": rows, "counts": counts, "status": status})
}

/// The GM's decision on one finding. False: no such finding in this project.
pub(crate) fn decide(db: &Connection, wid: i64, pid: i64, id: i64, status: &str) -> bool {
    ensure_tables(db);
    db.execute("UPDATE ai_audit_findings SET status=?1,decided_at=?2 WHERE id=?3 AND world_id=?4 AND project_id=?5", params![status, now_secs(), id, wid, pid]).unwrap_or(0) == 1
}

// ── the checks ──────────────────────────────────────────────────────────────────────────────────────────────────────

fn finding(severity: &str, kind: &str, title: String, detail: &str, repair: &str) -> Value {
    json!({"severity": severity, "kind": kind, "source": "rules", "title": title, "detail": detail, "suggested_repair": repair})
}

fn rows<T>(db: &Connection, sql: &str, p: impl rusqlite::Params, f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>) -> Vec<T> {
    db.prepare(sql).and_then(|mut st| st.query_map(p, f).map(|it| it.flatten().collect())).unwrap_or_default()
}

/// `[[Name]]` in a text that names no entry, by name or alias
fn wiki_links(db: &Connection, wid: i64) -> Vec<Value> {
    let mut known: HashSet<String> = HashSet::new();
    for (name, aliases) in rows(db, "SELECT name, COALESCE(aliases,'') FROM entities WHERE world_id=?1", params![wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
        known.insert(name.trim().to_lowercase());
        known.extend(aliases.split([',', ';', '\n', '[', ']', '"']).map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()));
    }
    known.extend(rows(db, "SELECT title FROM quests WHERE world_id=?1", params![wid], |r| r.get::<_, String>(0)).into_iter().map(|t| t.trim().to_lowercase()));
    let mut out = Vec::new();
    let texts = rows(db, "SELECT 'entity_id', id, name, COALESCE(summary,'') || char(10) || COALESCE(body,'') FROM entities WHERE world_id=?1 AND (body LIKE '%[[%' OR summary LIKE '%[[%')
        UNION ALL SELECT 'quest_id', id, title, COALESCE(summary,'') || char(10) || COALESCE(body,'') FROM quests WHERE world_id=?1 AND (body LIKE '%[[%' OR summary LIKE '%[[%')",
        params![wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)));
    for (key, id, name, text) in texts {
        for target in crate::knowledge::extract_wikilinks(&text) {
            let last = target.rsplit('/').next().unwrap_or("").trim().to_lowercase();
            if known.contains(&target.trim().to_lowercase()) || known.contains(&last) || out.len() >= PER_CHECK {
                continue;
            }
            let mut f = finding("low", "wiki_link", format!("{name} links to \"{}\", which has no page", clean(&target, 80)), "The text has a wiki link whose target no entry or quest is named after.", "Create the missing page, or change the link");
            f[key.as_str()] = json!(id);
            f["ref"] = json!(clean(&target, 120));
            out.push(f);
        }
    }
    out
}

/// Connections between entries that cannot be right: to itself, into another world, or the same pair stored twice
fn link_shapes(db: &Connection, wid: i64) -> Vec<Value> {
    let mut out = Vec::new();
    let links = rows(db, "SELECT l.source_id, l.target_id, s.name, t.name, s.world_id, t.world_id,
            EXISTS (SELECT 1 FROM entity_links b WHERE b.source_id=l.target_id AND b.target_id=l.source_id)
         FROM entity_links l JOIN entities s ON s.id=l.source_id JOIN entities t ON t.id=l.target_id WHERE s.world_id=?1 OR t.world_id=?1",
        params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, bool>(6)?)));
    for (a, b, an, bn, aw, bw, back) in links {
        let mut f = if a == b {
            finding("medium", "self_link", format!("{an} is connected to itself"), "An entry's connections name the entry itself.", "Remove the connection")
        } else if aw != bw {
            finding("medium", "cross_world_link", format!("{an} is connected to {bn}, an entry of another world"), "A connection crosses two worlds, so one side shows a page that is not part of it.", "Remove the connection")
        } else if back && a < b {
            finding("low", "doubled_link", format!("{an} and {bn} are connected twice"), "The same pair is stored in both directions.", "Remove one of the two")
        } else {
            continue;
        };
        let own = if aw == wid { a } else { b };
        if f["kind"] == "doubled_link" {
            f["entity_ids"] = json!(format!("{a},{b}"));
        } else {
            f["entity_id"] = json!(own);
            f["ref"] = json!(format!("{a}-{b}"));
        }
        out.push(f);
        if out.len() >= PER_CHECK {
            break;
        }
    }
    out
}

/// Does a record a citation names still exist? None: not a kind that can be checked.
fn record_exists(db: &Connection, wid: i64, kind: &str, reference: &str) -> Option<bool> {
    let table = match kind {
        "entity" => "entities",
        "quest" => "quests",
        "fact" => "facts",
        "session" => "game_sessions",
        _ => return None,
    };
    let id: i64 = reference.parse().ok()?;
    Some(db.query_row(&format!("SELECT 1 FROM {table} WHERE id=?1 AND world_id=?2"), params![id, wid], |_| Ok(())).is_ok())
}

/// Sources of this project that are gone or whose copy is out of date, and saved answers citing records that were deleted
fn source_checks(db: &Connection, wid: i64, pid: i64) -> Vec<Value> {
    let mut out = Vec::new();
    let sources = rows(db, "SELECT id, kind, ref, title, COALESCE(full_text,''), status FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND included=1 AND kind NOT IN ('world','web') ORDER BY id LIMIT 500",
        params![pid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)));
    for (sid, kind, reference, title, stored, status) in sources {
        let mut f = if status == "missing" || (kind != "made_file" && resolve_source(db, wid, &kind, &reference).is_none()) {
            finding("medium", "missing_source", format!("A project source no longer exists: {title}"), "Answers cannot read what this source points at.", "Remove the source, or restore what it pointed at")
        } else if !stored.is_empty() && full_text_for(db, wid, &kind, &reference).is_some_and(|now| now != stored) {
            finding("low", "stale_source", format!("A project source changed since it was read: {title}"), "Answers still search the older copy.", "Press \"Refresh all sources\" on the Sources tab")
        } else {
            continue;
        };
        f["source_id"] = json!(sid);
        out.push(f);
    }
    // records cited by saved answers and agent reports that have been deleted since
    let mut cited: Vec<(i64, String)> = rows(db, "SELECT chat_id, citations_json FROM ai_chat_turns WHERE project_id=?1 AND world_id=?2 AND status='done' ORDER BY id DESC LIMIT ?3",
        params![pid, wid, ANSWERS_READ], |r| Ok((r.get(0)?, r.get(1)?)));
    cited.extend(rows(db, "SELECT 0, citations_json FROM ai_project_artifacts WHERE project_id=?1 AND world_id=?2 AND kind='agent_report' ORDER BY id DESC LIMIT ?3",
        params![pid, wid, ANSWERS_READ], |r| Ok((r.get(0)?, r.get(1)?))));
    let mut done: HashSet<String> = HashSet::new();
    for (chat, blob) in cited {
        for c in serde_json::from_str::<Vec<Value>>(&blob).unwrap_or_default() {
            let (kind, reference) = (c["kind"].as_str().unwrap_or(""), c["ref"].as_str().unwrap_or(""));
            if record_exists(db, wid, kind, reference) != Some(false) || !done.insert(format!("{kind}:{reference}")) || done.len() > PER_CHECK {
                continue;
            }
            let mut f = finding("low", "missing_citation", format!("A saved answer cites a deleted record: {}", clean(c["title"].as_str().unwrap_or(reference), 120)),
                "What the answer relied on can no longer be opened or checked.", "Check the answer again, or restore the record");
            f["ref"] = json!(format!("{kind}:{reference}"));
            if chat > 0 {
                f["chat_id"] = json!(chat);
            }
            out.push(f);
        }
    }
    out
}

/// Facts that name an entry which was changed more than a day after the fact was last written
fn stale_facts(db: &Connection, wid: i64) -> Vec<Value> {
    let words = super::paste::words;
    let mut names: HashMap<String, Vec<(Vec<String>, i64, String, String)>> = HashMap::new();
    for (id, name, updated) in rows(db, "SELECT id, name, COALESCE(updated_at,'') FROM entities WHERE world_id=?1", params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
        let w = words(&name);
        if name.trim().chars().count() >= 4 && !w.is_empty() {
            names.entry(w[0].clone()).or_default().push((w, id, name, updated));
        }
    }
    let mut out = Vec::new();
    let facts = rows(db, "SELECT id, content, COALESCE(updated_at, created_at, '') FROM facts WHERE world_id=?1 ORDER BY id LIMIT 2000", params![wid],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)));
    for (fid, content, written) in facts {
        let text = words(&content);
        let newer = (0..text.len()).flat_map(|at| names.get(&text[at]).into_iter().flatten().filter(move |n| n.1 > 0).map(move |n| (at, n)))
            .filter(|(at, (w, ..))| text[*at..].starts_with(w))
            .find(|(_, (_, _, _, updated))| db.query_row("SELECT julianday(?1) - julianday(?2) > 1.0", params![updated, written], |r| r.get::<_, Option<bool>>(0)).ok().flatten() == Some(true));
        let Some((_, (_, eid, name, updated))) = newer else { continue };
        let mut f = finding("low", "stale_fact", format!("A fact may be out of date: {name} changed after it was written"), &clean(&content, 300), "Check the fact against the entry, then edit it or dismiss this");
        f["fact_id"] = json!(fid);
        f["entity_id"] = json!(eid);
        // an entry changed again raises it again, even after a dismissal
        f["version"] = json!(updated);
        out.push(f);
        if out.len() >= PER_CHECK {
            break;
        }
    }
    out
}

/// Saved chat answers that name what they read without citing it, or cite labels that name nothing
fn unsupported_claims(db: &Connection, wid: i64, pid: i64) -> Vec<Value> {
    let turns = rows(db, "SELECT id, chat_id, text, citations_json, COALESCE(req_json,'') FROM ai_chat_turns WHERE project_id=?1 AND world_id=?2 AND status='done' AND kind='answer' ORDER BY id DESC LIMIT ?3",
        params![pid, wid, ANSWERS_READ], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)));
    let mut out = Vec::new();
    for (tid, chat, text, blob, req) in turns {
        // an answer asked to make something new invents on purpose
        if serde_json::from_str::<Value>(&req).is_ok_and(|v| v["create"] == json!(true)) {
            continue;
        }
        let cites: Vec<Value> = serde_json::from_str(&blob).unwrap_or_default();
        let check = crate::sources::check_answer(&text, &cites);
        let unknown = check["unknown"].as_array().map_or(0, Vec::len);
        let uncited = check["uncited_count"].as_u64().unwrap_or(0);
        if unknown == 0 && uncited == 0 && check["cites_none"] != json!(true) {
            continue;
        }
        let detail = match check["uncited"].as_array().filter(|a| !a.is_empty()) {
            Some(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" / "),
            None => clean(&text, 200),
        };
        let mut f = finding("low", "unsupported_claim", "A saved answer claims things without naming a source".into(), &detail, "Check the claims before using them as canon");
        f["turn_id"] = json!(tid);
        f["chat_id"] = json!(chat);
        out.push(f);
    }
    out
}

fn run_check(db: &Connection, wid: i64, pid: i64, step: usize) -> Vec<Value> {
    match STEPS[step].0 {
        "entries" => {
            let mut f = super::audit_findings(db, wid);
            f.extend(wiki_links(db, wid));
            f
        }
        "links" => {
            let mut f = super::audit::dangling_references(db, wid);
            f.extend(link_shapes(db, wid));
            f
        }
        "sources" => source_checks(db, wid, pid),
        "facts" => stale_facts(db, wid),
        _ => unsupported_claims(db, wid, pid),
    }
}

// ── the job ─────────────────────────────────────────────────────────────────────────────────────────────────────────

fn plan(model: bool) -> Value {
    let mut steps: Vec<Value> = STEPS.iter().map(|s| json!({"step": s.0, "detail": s.1})).collect();
    if model {
        steps.push(json!({"step": "model", "detail": "The model reads the world for contradictions"}));
    }
    json!(steps)
}

fn load(db: &Connection, jid: i64) -> Value {
    db.query_row("SELECT result_json FROM ai_project_jobs WHERE id=?1", params![jid], |r| r.get::<_, String>(0)).ok()
        .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}))
}

/// One audit job at a time in a project: a running or paused one stands for the next
pub(crate) fn open_job(db: &Connection, wid: i64, pid: i64) -> Option<i64> {
    db.query_row("SELECT id FROM ai_project_jobs WHERE world_id=?1 AND project_id=?2 AND playbook=?3 AND status IN ('running','paused') ORDER BY id DESC LIMIT 1",
        params![wid, pid, PLAYBOOK], |r| r.get(0)).ok()
}

/// Make the job and run it: the rule checks now, then (only when `model`) the model's reading in the background.
/// `trigger`: "manual", "schedule" or "live". `Err(id)`: that job is already under way.
pub(crate) fn start(cfg: &Config, db: &Connection, wid: i64, pid: i64, model: bool, trigger: &str) -> Result<i64, Option<i64>> {
    ensure_tables(db);
    if let Some(id) = open_job(db, wid, pid) {
        return Err(Some(id));
    }
    let total = STEPS.len() + usize::from(model);
    let jid = insert_job(db, wid, pid, PLAYBOOK, &plan(model), &json!({"phase": STEPS[0].0, "done": 0, "total": total, "next": 0, "model": model, "trigger": trigger, "new_findings": 0})).ok_or(None)?;
    advance(cfg, db, wid, pid, jid);
    Ok(jid)
}

/// Run the job from where it stopped.
fn advance(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64) {
    let mut state = load(db, jid);
    let model = state["model"] == json!(true);
    let total = STEPS.len() + usize::from(model);
    let from = state["next"].as_u64().unwrap_or(0) as usize;
    for step in from.min(STEPS.len())..STEPS.len() {
        if job_status(db, jid) != "running" {
            return;
        }
        let found = run_check(db, wid, pid, step);
        let new = record(db, wid, pid, &found);
        close_unfound(db, wid, pid, STEPS[step].2, &found);
        state["next"] = json!(step + 1);
        state["done"] = json!(step + 1);
        state["total"] = json!(total);
        state["phase"] = json!(STEPS.get(step + 1).map_or(if model { "model" } else { "done" }, |s| s.0));
        state["new_findings"] = json!(state["new_findings"].as_u64().unwrap_or(0) as usize + new);
        job_progress(db, jid, &state);
    }
    if !model {
        finish(db, wid, pid, jid, state);
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        state["model_note"] = json!("Model reading skipped: nothing here can run it.");
        finish(db, wid, pid, jid, state);
        return;
    };
    let cfg = cfg.clone();
    let path = cfg.db_path.to_string_lossy().into_owned();
    READING.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), jid));
    let reading = Reading(path, jid);
    let think = Think::for_project(db, wid, pid, &Map::new());
    let lang = language::of_flow(db, wid, pid, None, "", "en").tail();
    handle.spawn(async move {
        let _reading = reading;
        crate::ai::call::in_job(still_running(&cfg, jid), model_phase(cfg.clone(), wid, pid, jid, lang, think)).await
    });
}

/// The quick reading by the model: its place and what it has found are kept on the job, so a paused run goes on from there.
async fn model_phase(cfg: Config, wid: i64, pid: i64, jid: i64, lang: String, think: Think) {
    let mut state = {
        let Some(db) = writes::open(&cfg) else { return };
        load(&db, jid)
    };
    let from = state["piece"].as_u64().unwrap_or(0) as usize;
    let prior: Vec<Value> = state["model_found"].as_array().cloned().unwrap_or_default();
    let checkpoint = |db: &Connection, phase: &str, done: usize, total: usize, found: &[Value], _pieces: usize| {
        // only the reading of pieces is picked up again; a later phase starts over from the pieces' findings
        if phase == "scan" {
            state["piece"] = json!(done);
            state["pieces"] = json!(total);
        } else {
            state["piece"] = state["pieces"].clone();
        }
        state["model_found"] = json!(found);
        job_progress(db, jid, &state);
    };
    let Some(out) = super::audit::read_by_model(&cfg, wid, pid, jid, &lang, &think, false, from, prior, checkpoint).await else {
        return; // paused or cancelled
    };
    let Some(db) = writes::open(&cfg) else { return };
    if job_status(&db, jid) != "running" {
        return;
    }
    let mut state = load(&db, jid);
    let new = record(&db, wid, pid, &out.found);
    state["new_findings"] = json!(state["new_findings"].as_u64().unwrap_or(0) as usize + new);
    state["model_note"] = json!(out.note);
    state["done"] = state["total"].clone();
    state.as_object_mut().map(|o| o.remove("model_found"));
    finish(&db, wid, pid, jid, state);
}

fn finish(db: &Connection, wid: i64, pid: i64, jid: i64, mut state: Value) {
    if job_status(db, jid) != "running" {
        return;
    }
    let open = list(db, wid, pid, "open");
    let rows = open["findings"].as_array().cloned().unwrap_or_default();
    let first = db.query_row("SELECT 1 FROM ai_project_jobs WHERE world_id=?1 AND project_id=?2 AND playbook=?3 AND status='completed' LIMIT 1", params![wid, pid, PLAYBOOK], |_| Ok(())).is_err();
    // a report only when there is something new to read: a schedule does not fill Reports with copies
    if first || state["new_findings"].as_u64().unwrap_or(0) > 0 {
        state["artifact_id"] = json!(insert_artifact(db, wid, pid, "audit", "Audit findings", &nd_render::py_dumps_compact(&Value::Array(rows.clone())), &json!([])));
    }
    state["ok"] = json!(true);
    state["phase"] = json!("done");
    state["findings"] = json!(rows.len());
    state["applied"] = json!(false);
    job_finish(db, jid, "completed", &state, "");
}

/// Pause a running audit job: it stops where it is, keeping what it found. False: it is not running.
pub(crate) fn pause(db: &Connection, wid: i64, pid: i64, jid: i64) -> bool {
    db.execute("UPDATE ai_project_jobs SET status='paused',updated_at=?1 WHERE id=?2 AND world_id=?3 AND project_id=?4 AND playbook=?5 AND status='running'",
        params![now_secs(), jid, wid, pid, PLAYBOOK]).unwrap_or(0) == 1
}

/// Go on with a paused (or restart-stopped) audit job. False: there is nothing to continue.
pub(crate) fn resume(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64) -> bool {
    if still_reading(cfg, jid) || open_job(db, wid, pid).is_some_and(|other| other != jid) {
        return false;
    }
    let claimed = db.execute("UPDATE ai_project_jobs SET status='running',error='',updated_at=?1 WHERE id=?2 AND world_id=?3 AND project_id=?4 AND playbook=?5 AND status IN ('paused','interrupted')",
        params![now_secs(), jid, wid, pid, PLAYBOOK]).unwrap_or(0) == 1;
    if claimed {
        advance(cfg, db, wid, pid, jid);
    }
    claimed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finding_is_the_same_one_from_run_to_run() {
        let a = json!({"kind": "stale_fact", "fact_id": 3, "entity_id": 7, "version": "2027-01-01", "title": "one"});
        let mut b = a.clone();
        b["title"] = json!("other words");
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b["version"] = json!("2027-02-01");
        assert_ne!(fingerprint(&a), fingerprint(&b), "the entry changed again");
        let q = |x: &str, y: &str| fingerprint(&json!({"kind": "contradiction_faction", "quotes": [x, y]}));
        assert_eq!(q("A  b", "c"), q("C", "a B"));
    }
}
