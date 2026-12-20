//! The report of a batch (docs/IMPORT_PLAN.md IM-17): for every file what became of it — imported (and as which entities), skipped (and why), failed (and
//! why), still waiting for the review — plus the totals of what an Apply wrote. Built on the fly from the batch's files and the job's apply record, so it is
//! always as true as those are.

use super::inventory::{self, Item};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Why a file was not imported, in words.
fn skipped_why(it: &Item, ai_ready: bool) -> String {
    if !it.reason.is_empty() {
        return it.reason.clone();
    }
    let note = inventory::default_note(it, ai_ready);
    if !note.is_empty() {
        return note;
    }
    if it.choice == "skip" || inventory::effective(it, ai_ready) == "skip" {
        return "Skipped".to_string();
    }
    "Not used: nothing in the import matched it".to_string()
}

pub fn build(db: &Connection, wid: i64, bid: i64) -> Value {
    let items = super::load_items(db, bid);
    let ai_ready = crate::ai::backend(db).is_some();
    let jid: i64 = db.query_row("SELECT doc_job_id FROM archive_imports WHERE id=?1 AND world_id=?2", params![bid, wid], |r| r.get(0)).unwrap_or(0);
    let (jstatus, rec): (String, Value) = db
        .query_row("SELECT status, applied_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .optional()
        .ok()
        .flatten()
        .map(|(s, a)| (s, serde_json::from_str(&a).unwrap_or(json!({}))))
        .unwrap_or_default();
    let applied = !rec.is_null() && rec["created"].is_array();
    let entries: Vec<&Value> = rec["created"].as_array().into_iter().flatten().chain(rec["merged"].as_array().into_iter().flatten()).collect();
    let (mut imported, mut skipped, mut failed, mut waiting) = (0, 0, 0, 0);
    let mut files: Vec<Value> = Vec::new();
    for it in &items {
        let eff = inventory::effective(it, ai_ready);
        let mine: Vec<Value> = entries
            .iter()
            .filter(|e| e["source_path"].as_str() == Some(it.path.as_str()) && e["changed"] != json!(false))
            .map(|e| json!({"id": e["id"], "name": e["name"], "kind": e["kind"], "action": if e["rev"].is_null() { "created" } else { "merged" }, "undone": e["undone"] == json!(true)}))
            .collect();
        let maps: Vec<Value> = rec["maps"].as_array().into_iter().flatten().filter(|m| m["path"].as_str() == Some(it.path.as_str())).map(|m| json!({"id": m["schematic_id"], "slug": m["slug"], "name": m["name"], "undone": m["undone"] == json!(true)})).collect();
        let (status, why) = if it.status == "failed" {
            ("failed", it.note.clone())
        } else if !mine.is_empty() {
            if mine.iter().all(|m| m["undone"] == json!(true)) { ("undone", "Taken back".to_string()) } else { ("imported", String::new()) }
        } else if it.class == "map" && eff == "map" {
            // a battle map is a schematic of its own (GM-only), not part of an entry
            if !maps.is_empty() {
                if maps.iter().all(|m| m["undone"] == json!(true)) { ("undone", "Taken back".to_string()) } else { ("imported", String::new()) }
            } else if applied {
                match rec["media_report"]["skipped"].as_array().into_iter().flatten().find(|k| k["path"].as_str() == Some(it.path.as_str())) {
                    Some(k) => ("failed", k["why"].as_str().unwrap_or("the map could not be imported").to_string()),
                    None => ("skipped", "No map was made from it".to_string()),
                }
            } else if it.status == "extracted" {
                ("waiting", "Waiting for the review".into())
            } else {
                ("skipped", "Not unpacked".into())
            }
        } else if matches!(eff.as_str(), "skip") || it.class == "ignored" || it.class == "unsupported" {
            ("skipped", skipped_why(it, ai_ready))
        } else if matches!(eff.as_str(), "picture" | "clip") {
            // pictures and clips are reported by what was attached, below
            if applied && it.status == "extracted" { ("attached", String::new()) } else if it.status == "extracted" { ("waiting", "Waiting for the review".into()) } else { ("skipped", "No entry of this import matched it, so it stays in the archive".into()) }
        } else if applied {
            ("skipped", if it.status == "read" || it.status == "extracted" { "No entry from it was imported (unticked or unchanged)".into() } else { skipped_why(it, ai_ready) })
        } else if matches!(it.status.as_str(), "read" | "extracted") {
            ("waiting", "Waiting for the review".into())
        } else {
            ("skipped", skipped_why(it, ai_ready))
        };
        match status {
            "imported" | "undone" | "attached" => imported += 1,
            "failed" => failed += 1,
            "waiting" => waiting += 1,
            _ => skipped += 1,
        }
        files.push(json!({"idx": it.idx, "path": it.path, "class": it.class, "status": status, "why": why, "entities": mine, "maps": maps, "note": if status == "imported" { it.note.clone() } else { String::new() }}));
    }
    let n = |v: &Value| v.as_array().map(|a| a.len()).unwrap_or(0);
    // the model that read the documents (set by the job when it started; empty when no file went to the AI)
    let model: String = db
        .query_row("SELECT options_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|o| serde_json::from_str::<Value>(&o).ok())
        .and_then(|o| o["model_used"].as_str().map(str::to_string))
        .unwrap_or_default();
    json!({
        "model": model,
        "applied": applied, "undone": rec["undone"] == json!(true), "job_status": jstatus,
        "totals": {
            "files": items.len(), "imported": imported, "skipped": skipped, "failed": failed, "waiting": waiting,
            "created": n(&rec["created"]), "merged": rec["merged"].as_array().map(|a| a.iter().filter(|m| m["changed"] != json!(false)).count()).unwrap_or(0),
            "relations": n(&rec["relations"]), "links_resolved": rec["links_resolved"], "media": rec["media_report"],
        },
        "files": files,
    })
}
