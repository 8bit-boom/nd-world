//! Export a finished fine-tune to GGUF through Unsloth Studio: load the checkpoint, export it, and keep the state of that operation for the page.
//! GM only (the route table in studio.rs). One export at a time here; Studio runs it in its own worker and does not unload the chat model or stop
//! training, so a GPU that is too full fails the export with Studio's message instead of tearing something else down. The state is kept in the database
//! (`studio_ops`): after an nd-world restart a finished export is still listed, and one that was running shows as "interrupted" (Studio may well have
//! finished it: its own `/export/status` and the output folder say) instead of vanishing or being started again.
use crate::ai::Backend;
use crate::studio::send_for;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use crate::Config;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// exports this process is running right now (a row that says "running" but is not in here was cut off by a restart)
static ACTIVE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

pub(crate) fn db(cfg: &Config) -> Option<crate::writes::Pooled> {
    let d = crate::writes::open(cfg)?;
    let _ = d.execute("CREATE TABLE IF NOT EXISTS studio_ops (id TEXT PRIMARY KEY, kind TEXT NOT NULL DEFAULT 'export', state TEXT NOT NULL, json TEXT NOT NULL, updated_at INTEGER NOT NULL)", []);
    Some(d)
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub(crate) fn persist(cfg: &Config, v: &Value) {
    if let Some(d) = db(cfg) {
        let _ = d.execute("INSERT INTO studio_ops (id, state, json, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(id) DO UPDATE SET state=?2, json=?3, updated_at=?4",
            rusqlite::params![v["id"].as_str().unwrap_or(""), v["state"].as_str().unwrap_or(""), v.to_string(), now()]);
    }
}

pub(crate) fn load(cfg: &Config, id: &str) -> Option<Value> {
    let d = db(cfg)?;
    d.query_row("SELECT json FROM studio_ops WHERE id=?1", [id], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok())
}

pub(crate) fn is_running(v: &Value) -> bool {
    matches!(v["state"].as_str(), Some("loading_checkpoint") | Some("exporting") | Some("running"))
}

pub(crate) fn in_process(id: &str) -> bool {
    ACTIVE.lock().ok().and_then(|a| a.as_ref().map(|s| s.contains(id))).unwrap_or(false)
}

pub(crate) fn mark(id: &str, on: bool) {
    if let Ok(mut a) = ACTIVE.lock() {
        let s = a.get_or_insert_with(HashSet::new);
        if on { s.insert(id.to_string()); } else { s.remove(id); }
    }
}

pub(crate) fn set(cfg: &Config, id: &str, patch: Value) {
    if let Some(mut v) = load(cfg, id) {
        if let (Some(o), Some(p)) = (v.as_object_mut(), patch.as_object()) {
            for (k, x) in p { o.insert(k.clone(), x.clone()); }
        }
        persist(cfg, &v);
    }
}

/// a stored state as the page should see it: a row left "running" by a process that is gone is "interrupted"
pub(crate) fn seen(cfg: &Config, mut v: Value) -> Value {
    if is_running(&v) && !in_process(v["id"].as_str().unwrap_or("")) {
        v["state"] = json!("interrupted");
        v["message"] = json!(match v["kind"].as_str() {
            Some("audio") => "nd-world restarted while Studio was making this audio. Start it again from the Audio page.",
            Some("chat_load") => "nd-world restarted while Studio was loading the model. \"Show what Studio runs\" in Settings tells whether it finished.",
            _ => "nd-world restarted while this export was running. Studio may have finished it: check Studio's export status and the output folder before starting it again.",
        });
        persist(cfg, &v);
    }
    v
}

/// the stored operations of the last 24 hours (and any still running) as `/api/live-jobs` rows, for the Background Jobs page (read-only)
pub(crate) fn job_rows(cfg: &Config) -> Vec<Value> {
    let t = now();
    let stored: Vec<(String, i64)> = db(cfg).and_then(|d| {
        let mut st = d.prepare("SELECT json, updated_at FROM studio_ops WHERE updated_at > ?1 OR state IN ('running','loading_checkpoint','exporting') ORDER BY updated_at DESC LIMIT 20").ok()?;
        let v: Vec<(String, i64)> = st.query_map([t - 86400], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).ok()?.filter_map(Result::ok).collect();
        Some(v)
    }).unwrap_or_default();
    stored.iter().filter_map(|(j, u)| serde_json::from_str::<Value>(j).ok().map(|v| (v, *u))).map(|(v, u)| (seen(cfg, v), u)).map(|(v, updated)| {
        let status = match v["state"].as_str().unwrap_or("") {
            "running" | "loading_checkpoint" | "exporting" => "running",
            "done" => "done",
            "failed" => "error",
            "cancelled" => "cancelled",
            "interrupted" => "interrupted",
            _ => "error",
        };
        let (label, detail) = match v["kind"].as_str() {
            Some("audio") => (format!("Studio: audio ({})", v["workflow"].as_str().unwrap_or("")), String::new()),
            Some("chat_load") => ("Studio: load chat model".to_string(), v["model"].as_str().unwrap_or("").to_string()),
            _ => ("Studio: export to GGUF".to_string(), v["checkpoint_path"].as_str().unwrap_or("").rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or("").to_string()),
        };
        let started = v["started_at"].as_f64().unwrap_or(0.0);
        let end = if status == "running" { t as f64 } else { updated as f64 };
        let msg = v["message"].as_str().unwrap_or("");
        json!({"key": format!("s:{}", v["id"].as_str().unwrap_or("")), "source": "studio", "label": label, "detail": detail, "status": status,
            "error": if matches!(status, "error" | "interrupted") { msg } else { "" }, "started": started, "elapsed": (end - started).max(0.0) as i64,
            "position": 0, "progress": if status == "running" { msg } else { "" }, "can_cancel": false, "can_restart": false, "can_remove": false})
    }).collect()
}

fn active(cfg: &Config) -> Option<String> {
    let d = db(cfg)?;
    let mut st = d.prepare("SELECT json FROM studio_ops WHERE state IN ('loading_checkpoint','exporting')").ok()?;
    let rows: Vec<String> = st.query_map([], |r| r.get::<_, String>(0)).ok()?.filter_map(Result::ok).collect();
    rows.iter().filter_map(|j| serde_json::from_str::<Value>(j).ok()).find(|v| in_process(v["id"].as_str().unwrap_or(""))).and_then(|v| v["id"].as_str().map(str::to_string))
}

/// the state of one export (`id`), or the latest few
pub fn op_state(cfg: &Config, id: Option<&str>) -> Value {
    match id {
        Some(id) => load(cfg, id).map(|v| seen(cfg, v)).unwrap_or_else(|| json!({"id": id, "state": "unknown", "message": "nd-world has no record of this export — check Studio's export status."})),
        None => {
            let rows: Vec<Value> = db(cfg).and_then(|d| {
                let mut st = d.prepare("SELECT json FROM studio_ops ORDER BY updated_at DESC LIMIT 10").ok()?;
                let v: Vec<String> = st.query_map([], |r| r.get::<_, String>(0)).ok()?.filter_map(Result::ok).collect();
                Some(v)
            }).unwrap_or_default().iter().filter_map(|j| serde_json::from_str::<Value>(j).ok()).map(|v| seen(cfg, v)).collect();
            json!({"ops": rows})
        }
    }
}
fn path_text(v: Option<&Value>, what: &str) -> Result<String, String> {
    let t = v.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if t.is_empty() || t.len() > 4096 || t.chars().any(|c| c.is_control()) { return Err(format!("{what} is required (a folder on the Studio machine)")); }
    Ok(t.to_string())
}

fn quant_list(v: Option<&Value>) -> Result<Vec<String>, String> {
    let raw: Vec<String> = match v {
        None | Some(Value::Null) => vec!["Q4_K_M".into()],
        Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).collect(),
        _ => return Err("quantization_method must be text like Q4_K_M or a list".into()),
    };
    if raw.is_empty() || raw.len() > 4 || raw.iter().any(|q| q.len() > 12 || q.is_empty() || !q.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        return Err("quantization_method: up to 4 names such as Q4_K_M, Q8_0, F16".into());
    }
    Ok(raw)
}

/// POST export/start: {checkpoint_path, save_directory, quantization_method?, max_seq_length?, load_in_4bit?}: returns the export's id at once; follow it with GET export/op?id=
pub fn start(cfg: &Arc<Config>, b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let ck = match path_text(obj.get("checkpoint_path"), "checkpoint_path") { Ok(v) => v, Err(e) => return bad(&e) };
    let save = match path_text(obj.get("save_directory"), "save_directory") { Ok(v) => v, Err(e) => return bad(&e) };
    let quants = match quant_list(obj.get("quantization_method")) { Ok(v) => v, Err(e) => return bad(&e) };
    let msl = obj.get("max_seq_length").and_then(Value::as_i64).unwrap_or(2048);
    if !(128..=32768).contains(&msl) { return bad("max_seq_length must be 128..32768"); }
    let four = obj.get("load_in_4bit").and_then(Value::as_bool);
    if let Some(a) = active(cfg) {
        return Some(crate::ai_more::detail(StatusCode::CONFLICT, &format!("Export {a} is still running here: wait for it or cancel it first.")));
    }
    let id = { let r: [u8; 6] = rand::random(); format!("ndx-{}", r.iter().map(|x| format!("{x:02x}")).collect::<String>()) };
    let state = json!({"id": id, "state": "loading_checkpoint", "checkpoint_path": ck, "save_directory": save, "quantization_method": quants, "message": "Loading the checkpoint in Studio's export worker…", "started_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)});
    persist(cfg, &state);
    mark(&id, true);
    let (b2, id2, c2) = (b.clone(), id.clone(), cfg.clone());
    tokio::spawn(async move {
        let (id3, c3) = (id2.clone(), c2.clone());
        let _ = async {
        let mut load = json!({"checkpoint_path": ck, "max_seq_length": msl, "op_id": format!("{id2}-load")});
        if let Some(f) = four { load["load_in_4bit"] = json!(f); }
        set(&c2, &id2, json!({"current_op": format!("{id2}-load")}));
        if let Err(f) = send_for(&b2, "POST", "/api/export/load-checkpoint", Some(&load), 1800).await {
            if cancelled(&c2, &id2) { return; }
            set(&c2, &id2, json!({"state": "failed", "message": format!("Loading the checkpoint failed: {}", f.msg)}));
            return;
        }
        if cancelled(&c2, &id2) { return; }
        set(&c2, &id2, json!({"state": "exporting", "message": "Exporting to GGUF (this can take a long while; the GPU and disk are busy)…", "current_op": format!("{id2}-gguf")}));
        let body = json!({"save_directory": save, "quantization_method": if quants.len() == 1 { json!(quants[0]) } else { json!(quants) }, "expected_checkpoint": ck, "op_id": format!("{id2}-gguf")});
        match send_for(&b2, "POST", "/api/export/export/gguf", Some(&body), 7200).await {
            Ok(v) => set(&c2, &id2, json!({"state": "done", "message": v.get("message").and_then(Value::as_str).unwrap_or("Exported."), "details": v.get("details").cloned().unwrap_or(Value::Null),
                "next": "Load the exported .gguf from Studio's Models tab (or point nd-world at it in Settings), then try it on a few held-out questions before making it the default."})),
            Err(f) => if !cancelled(&c2, &id2) { set(&c2, &id2, json!({"state": "failed", "message": format!("The export failed: {}", f.msg)})) },
        }
        }.await;
        mark(&id3, false);
        let _ = c3;
    });
    crate::edits::json_response(&state)
}

fn cancelled(cfg: &Config, id: &str) -> bool {
    load(cfg, id).map(|v| v["state"] == "cancelled").unwrap_or(false)
}

/// POST export/cancel: {id}: stops only that export's current Studio operation
pub async fn cancel(cfg: &Arc<Config>, b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let cur = load(cfg, &id).filter(is_running).and_then(|v| v["current_op"].as_str().map(str::to_string));
    let Some(op) = cur else { return bad("That export is not running here.") };
    set(cfg, &id, json!({"state": "cancelled", "message": "Cancelled."}));
    match send_for(b, "POST", "/api/export/cancel", Some(&json!({"expected_op_id": op})), 60).await {
        Ok(_) => crate::edits::json_response(&op_state(cfg, Some(&id))),
        Err(f) => Some(crate::ai_more::detail(StatusCode::BAD_GATEWAY, &format!("Studio did not accept the cancel: {}", f.msg))),
    }
}
