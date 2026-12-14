//! Bulk statistics (plan D10): a detached job per world that drafts stats for many entities, one at a time,
//! and stages every draft — it never applies one. A question does not stop the run: that item is marked as
//! needing an answer and the rest carry on. Resumable, cancellable between items, swept on a restart.

use super::context::Opts;
use super::run;
use crate::config::Config;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// At most this many entities per bulk (plan OD-5).
const MAX_ITEMS: i64 = 50;
const DEFAULT_ITEMS: i64 = 25;

pub fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_stat_bulk (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL DEFAULT 0,
            client_key TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            phase TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            options_json TEXT NOT NULL DEFAULT '{}',
            source_json TEXT NOT NULL DEFAULT '{}',
            total INTEGER NOT NULL DEFAULT 0,
            done INTEGER NOT NULL DEFAULT 0,
            staged INTEGER NOT NULL DEFAULT 0,
            needs_answer INTEGER NOT NULL DEFAULT 0,
            errors INTEGER NOT NULL DEFAULT 0,
            created_by INTEGER NOT NULL DEFAULT 0,
            lang TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS ai_stat_bulk_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            bulk_id INTEGER NOT NULL,
            world_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'queued',
            run_id INTEGER NOT NULL DEFAULT 0,
            change_id INTEGER NOT NULL DEFAULT 0,
            note TEXT NOT NULL DEFAULT '',
            sort INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_ai_stat_bulk_items ON ai_stat_bulk_items(bulk_id, sort);
         CREATE INDEX IF NOT EXISTS ix_ai_stat_bulk_world ON ai_stat_bulk(world_id, status);",
    )
    .is_ok()
}

/// The entities this bulk will draft for, in order. Sources: an explicit id list, a Campaign Room's pinned
/// entities, or whole kinds. `only_missing` skips anything that already has statistics.
fn pick(db: &Connection, wid: i64, input: &Value, only_missing: bool, limit: i64) -> Vec<(i64, String)> {
    let mut ids: Vec<i64> = Vec::new();
    if let Some(list) = input.get("entity_ids").and_then(Value::as_array) {
        ids.extend(list.iter().filter_map(Value::as_i64).filter(|n| *n > 0));
    }
    if let Some(cid) = input.get("campaign_id").and_then(Value::as_i64).filter(|n| *n > 0) {
        for it in crate::session_room::items_of(db, cid) {
            if it.kind == "entity" {
                if let Ok(id) = it.reference.parse::<i64>() {
                    ids.push(id);
                }
            }
        }
    }
    let kinds: Vec<String> = input.get("kinds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    if !kinds.is_empty() {
        let marks = vec!["?"; kinds.len()].join(",");
        if let Ok(mut st) = db.prepare(&format!("SELECT id FROM entities WHERE world_id=?1 AND kind IN ({marks}) ORDER BY id LIMIT 400")) {
            let mut ps: Vec<&dyn rusqlite::ToSql> = vec![&wid];
            for k in &kinds {
                ps.push(k);
            }
            for id in st.query_map(rusqlite::params_from_iter(ps), |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                ids.push(id);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<(i64, String)> = Vec::new();
    for id in ids {
        if !seen.insert(id) || out.len() as i64 >= limit {
            continue;
        }
        let row = db.query_row("SELECT name, kind, COALESCE(body,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?))).ok();
        let Some((name, _kind, body, tpl, cf)) = row else { continue };
        if only_missing {
            let mut m = serde_json::Map::new();
            m.insert("body".into(), json!(body));
            m.insert("template_id".into(), json!(tpl));
            m.insert("custom_fields_json".into(), json!(cf));
            if super::format::has_stats(db, &m) {
                continue;
            }
        }
        out.push((id, name));
        if out.len() as i64 >= limit {
            break;
        }
    }
    out
}

/// `POST /api/ai-stats/bulk`. Err is (status, reason). One running bulk per world.
pub fn start(cfg: &Config, db: &Connection, wid: i64, user_id: i64, input: &Value, lang: &str) -> Result<i64, (u16, String)> {
    if !ensure_tables(db) {
        return Err((500, "Could not prepare the bulk tables".into()));
    }
    if db.query_row("SELECT 1 FROM ai_stat_bulk WHERE world_id=?1 AND status='running'", params![wid], |_| Ok(())).is_ok() {
        return Err((409, "A bulk run is already going in this world".into()));
    }
    if crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(DEFAULT_ITEMS).clamp(1, MAX_ITEMS);
    let only_missing = input.get("only_missing").and_then(Value::as_bool).unwrap_or(true);
    let picked = pick(db, wid, input, only_missing, limit);
    if picked.is_empty() {
        return Err((400, "Nothing to draft for: those entities all have statistics already, or none matched".into()));
    }
    let opts: Opts = serde_json::from_value(json!({
        "tier": input.get("tier").cloned().unwrap_or(json!("")),
        "power": input.get("power").cloned().unwrap_or(json!("")),
        "role": input.get("role").cloned().unwrap_or(json!("")),
        "party_size": input.get("party_size").cloned().unwrap_or(json!(0)),
        "instruction": input.get("instruction").cloned().unwrap_or(json!("")),
        "variants": 1,
        "read_media": input.get("read_media").cloned().unwrap_or(json!(false)),
        "think": input.get("think").cloned().unwrap_or(json!("")),
        "window": input.get("window").cloned().unwrap_or(json!(0)),
    })).unwrap_or_default();
    let project = crate::world_workbench::stats_project(db, wid).unwrap_or(0);
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_stat_bulk (world_id, project_id, client_key, status, phase, note, options_json, source_json, total, created_by, lang, created_at, updated_at) VALUES (?1,?2,?3,'running','draft','Drafting statistics…',?4,?5,?6,?7,?8,?9,?9)",
        params![wid, project, input.get("client_key").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>(), serde_json::to_string(&opts).unwrap_or_default(), json!({"only_missing": only_missing, "limit": limit, "kinds": input.get("kinds").cloned().unwrap_or(json!([])), "campaign_id": input.get("campaign_id").cloned().unwrap_or(Value::Null)}).to_string(), picked.len() as i64, user_id, lang, now],
    ).map_err(|_| (500, "Could not start the bulk run".to_string()))?;
    let bid = db.last_insert_rowid();
    for (i, (eid, name)) in picked.iter().enumerate() {
        let _ = db.execute("INSERT INTO ai_stat_bulk_items (bulk_id, world_id, entity_id, status, sort, note) VALUES (?1,?2,?3,'queued',?4,?5)", params![bid, wid, eid, i as i64, name]);
    }
    spawn(cfg.clone(), wid, bid);
    Ok(bid)
}

fn spawn(cfg: Config, wid: i64, bid: i64) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(async move { worker(cfg, wid, bid).await });
        }
    });
}

/// The items, one after another. Each one is a full stats run that is staged as soon as it is ready.
async fn worker(cfg: Config, wid: i64, bid: i64) {
    let Some(db) = crate::writes::open(&cfg) else { return };
    let (opts_blob, project) = match db.query_row("SELECT options_json, project_id FROM ai_stat_bulk WHERE id=?1 AND world_id=?2", params![bid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
        Ok(v) => v,
        Err(_) => return,
    };
    let opts: Opts = serde_json::from_str(&opts_blob).unwrap_or_default();
    let items: Vec<(i64, i64, String)> = db.prepare("SELECT id, entity_id, COALESCE(note,'') FROM ai_stat_bulk_items WHERE bulk_id=?1 ORDER BY sort").and_then(|mut s| s.query_map(params![bid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    let total = items.len();
    for (i, (item_id, entity_id, name)) in items.iter().enumerate() {
        {
            let status: String = db.query_row("SELECT status FROM ai_stat_bulk WHERE id=?1", params![bid], |r| r.get(0)).unwrap_or_default();
            if status != "running" {
                return;
            }
            let item_status: String = db.query_row("SELECT status FROM ai_stat_bulk_items WHERE id=?1", params![item_id], |r| r.get(0)).unwrap_or_default();
            if item_status == "staged" {
                continue; // a resume does not redo what is already drafted
            }
        }
        let _ = db.execute("UPDATE ai_stat_bulk SET phase='draft', note=?1, updated_at=?2 WHERE id=?3", params![format!("Drafting {} ({}/{})", name, i + 1, total), now_secs(), bid]);
        let _ = db.execute("UPDATE ai_stat_bulk_items SET status='running' WHERE id=?1", params![item_id]);
        match run::build_and_stage(&cfg, wid, project, *entity_id, &serde_json::to_value(&opts).unwrap_or(json!({}))).await {
            Ok((cid, label)) => {
                let _ = db.execute("UPDATE ai_stat_bulk_items SET status='staged', change_id=?1, note=?2 WHERE id=?3", params![cid, label, item_id]);
                let _ = db.execute("UPDATE ai_stat_bulk SET done=done+1, staged=staged+1, updated_at=?1 WHERE id=?2", params![now_secs(), bid]);
            }
            Err((e, rid)) if e.contains("GM must choose") => {
                let _ = db.execute("UPDATE ai_stat_bulk_items SET status='needs_answer', run_id=?1, note=?2 WHERE id=?3", params![rid, clean(&e, 200), item_id]);
                let _ = db.execute("UPDATE ai_stat_bulk SET done=done+1, needs_answer=needs_answer+1, updated_at=?1 WHERE id=?2", params![now_secs(), bid]);
            }
            Err((e, rid)) => {
                let _ = db.execute("UPDATE ai_stat_bulk_items SET status='error', run_id=?1, note=?2 WHERE id=?3", params![rid, clean(&e, 200), item_id]);
                let _ = db.execute("UPDATE ai_stat_bulk SET done=done+1, errors=errors+1, updated_at=?1 WHERE id=?2", params![now_secs(), bid]);
            }
        }
    }
    let _ = db.execute("UPDATE ai_stat_bulk SET status='done', phase='done', note='Every entity has a draft', updated_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), bid]);
}

fn clean(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `GET /api/ai-stats/bulk/{bid}` (or `?latest=1`): the counters and the per-entity items.
pub fn view(db: &Connection, wid: i64, bid: Option<i64>) -> Option<Value> {
    type Row = (i64, i64, String, String, i64, i64, i64, i64, i64);
    const COLS: &str = "SELECT id, project_id, status, note, total, done, staged, needs_answer, errors FROM ai_stat_bulk";
    let row: Row = match bid {
        Some(b) => db.query_row(&format!("{COLS} WHERE id=?1 AND world_id=?2"), params![b, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))).ok()?,
        None => db.query_row(&format!("{COLS} WHERE world_id=?1 ORDER BY created_at DESC LIMIT 1"), params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))).ok()?,
    };
    let id = row.0;
    let items: Vec<Value> = db.prepare("SELECT entity_id, status, change_id, run_id, COALESCE(note,'') FROM ai_stat_bulk_items WHERE bulk_id=?1 ORDER BY sort").and_then(|mut s| s.query_map(params![id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?))).map(|it| it.flatten().collect::<Vec<_>>())).unwrap_or_default()
        .into_iter()
        .map(|(eid, status, cid, rid, note)| {
            let name: String = db.query_row("SELECT name FROM entities WHERE id=?1", params![eid], |r| r.get(0)).unwrap_or_else(|_| format!("entity {eid}"));
            // a staged draft that was since applied or discarded (in the Workbench or in this list) says so, instead of offering to apply it again
            let status = if status == "staged" {
                match db.query_row("SELECT status FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get::<_, String>(0)).ok().as_deref() {
                    Some("applied") => "applied".to_string(),
                    Some("discarded") => "discarded".to_string(),
                    _ => status,
                }
            } else {
                status
            };
            json!({"entity_id": eid, "name": name, "status": status, "change_id": cid, "run_id": rid, "note": note, "url": format!("/entity/{eid}#ai-stats={rid}")})
        })
        .collect();
    Some(json!({
        "ok": true, "id": id, "project_id": row.1, "status": row.2, "note": row.3,
        "total": row.4, "done": row.5, "staged": row.6, "needs_answer": row.7, "errors": row.8, "items": items,
    }))
}

pub fn cancel(db: &Connection, wid: i64, bid: i64) -> bool {
    db.execute("UPDATE ai_stat_bulk SET status='cancelled', note='Stopped', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('running','waiting')", params![now_secs(), bid, wid]).unwrap_or(0) > 0
}

/// Continue a bulk that was interrupted or stopped: the queued items are picked up again, staged ones skipped.
pub fn resume(cfg: &Config, db: &Connection, wid: i64, bid: i64) -> bool {
    let n = db.execute("UPDATE ai_stat_bulk SET status='running', note='Carrying on…', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('interrupted','cancelled','error','done')", params![now_secs(), bid, wid]).unwrap_or(0);
    if n == 0 {
        return false;
    }
    db.execute("UPDATE ai_stat_bulk_items SET status='queued' WHERE bulk_id=?1 AND status IN ('running','error')", params![bid]).ok();
    spawn(cfg.clone(), wid, bid);
    true
}

/// At start-up: a bulk that was drafting when the server stopped did not finish.
pub fn sweep(db: &Connection) -> usize {
    db.execute("UPDATE ai_stat_bulk SET status='interrupted', note='The server restarted. Continue to pick up where it stopped.', updated_at=?1 WHERE status='running'", params![now_secs()]).unwrap_or(0)
}
