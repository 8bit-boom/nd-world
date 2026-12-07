//! Export a finished fine-tune to GGUF through Unsloth Studio: load the checkpoint, export it, and keep the state of that operation for the page.
//! GM only (the route table in studio.rs). One export at a time here; Studio runs it in its own worker and does not unload the chat model or stop
//! training, so a GPU that is too full fails the export with Studio's message instead of tearing something else down. The state lives in memory: after an
//! nd-world restart a running export shows as "unknown" until Studio's own status (`/export/status`) is read.
use crate::ai::Backend;
use crate::studio::send_for;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

static OPS: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

fn set(id: &str, patch: Value) {
    if let Ok(mut ops) = OPS.lock() {
        if let Some(e) = ops.iter_mut().find(|e| e.0 == id) {
            if let (Some(o), Some(p)) = (e.1.as_object_mut(), patch.as_object()) {
                for (k, v) in p { o.insert(k.clone(), v.clone()); }
            }
        }
    }
}

fn active() -> Option<String> {
    OPS.lock().ok()?.iter().find(|e| matches!(e.1["state"].as_str(), Some("loading_checkpoint") | Some("exporting"))).map(|e| e.0.clone())
}

/// the state of one export (`id`), or the latest few
pub fn op_state(id: Option<&str>) -> Value {
    let ops = OPS.lock().map(|o| o.clone()).unwrap_or_default();
    match id {
        Some(id) => ops.iter().find(|e| e.0 == id).map(|e| e.1.clone()).unwrap_or_else(|| json!({"id": id, "state": "unknown", "message": "nd-world has no record of this export (it restarted?) — check Studio's export status."})),
        None => json!({"ops": ops.iter().rev().take(5).map(|e| e.1.clone()).collect::<Vec<_>>()}),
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
pub fn start(b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let ck = match path_text(obj.get("checkpoint_path"), "checkpoint_path") { Ok(v) => v, Err(e) => return bad(&e) };
    let save = match path_text(obj.get("save_directory"), "save_directory") { Ok(v) => v, Err(e) => return bad(&e) };
    let quants = match quant_list(obj.get("quantization_method")) { Ok(v) => v, Err(e) => return bad(&e) };
    let msl = obj.get("max_seq_length").and_then(Value::as_i64).unwrap_or(2048);
    if !(128..=32768).contains(&msl) { return bad("max_seq_length must be 128..32768"); }
    let four = obj.get("load_in_4bit").and_then(Value::as_bool);
    if let Some(a) = active() {
        return Some(crate::ai_more::detail(StatusCode::CONFLICT, &format!("Export {a} is still running here: wait for it or cancel it first.")));
    }
    let id = { let r: [u8; 6] = rand::random(); format!("ndx-{}", r.iter().map(|x| format!("{x:02x}")).collect::<String>()) };
    let state = json!({"id": id, "state": "loading_checkpoint", "checkpoint_path": ck, "save_directory": save, "quantization_method": quants, "message": "Loading the checkpoint in Studio's export worker…", "started_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)});
    if let Ok(mut ops) = OPS.lock() { ops.push((id.clone(), state.clone())); if ops.len() > 20 { ops.remove(0); } }
    let (b2, id2) = (b.clone(), id.clone());
    tokio::spawn(async move {
        let mut load = json!({"checkpoint_path": ck, "max_seq_length": msl, "op_id": format!("{id2}-load")});
        if let Some(f) = four { load["load_in_4bit"] = json!(f); }
        set(&id2, json!({"current_op": format!("{id2}-load")}));
        if let Err(f) = send_for(&b2, "POST", "/api/export/load-checkpoint", Some(&load), 1800).await {
            if cancelled(&id2) { return; }
            set(&id2, json!({"state": "failed", "message": format!("Loading the checkpoint failed: {}", f.msg)}));
            return;
        }
        if cancelled(&id2) { return; }
        set(&id2, json!({"state": "exporting", "message": "Exporting to GGUF (this can take a long while; the GPU and disk are busy)…", "current_op": format!("{id2}-gguf")}));
        let body = json!({"save_directory": save, "quantization_method": if quants.len() == 1 { json!(quants[0]) } else { json!(quants) }, "expected_checkpoint": ck, "op_id": format!("{id2}-gguf")});
        match send_for(&b2, "POST", "/api/export/export/gguf", Some(&body), 7200).await {
            Ok(v) => set(&id2, json!({"state": "done", "message": v.get("message").and_then(Value::as_str).unwrap_or("Exported."), "details": v.get("details").cloned().unwrap_or(Value::Null),
                "next": "Load the exported .gguf from Studio's Models tab (or point nd-world at it in Settings), then try it on a few held-out questions before making it the default."})),
            Err(f) => if !cancelled(&id2) { set(&id2, json!({"state": "failed", "message": format!("The export failed: {}", f.msg)})) },
        }
    });
    crate::edits::json_response(&state)
}

fn cancelled(id: &str) -> bool {
    OPS.lock().ok().and_then(|o| o.iter().find(|e| e.0 == id).map(|e| e.1["state"] == "cancelled")).unwrap_or(false)
}

/// POST export/cancel: {id}: stops only that export's current Studio operation
pub async fn cancel(b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let cur = OPS.lock().ok().and_then(|o| o.iter().find(|e| e.0 == id && matches!(e.1["state"].as_str(), Some("loading_checkpoint") | Some("exporting"))).and_then(|e| e.1["current_op"].as_str().map(str::to_string)));
    let Some(op) = cur else { return bad("That export is not running here.") };
    set(&id, json!({"state": "cancelled", "message": "Cancelled."}));
    match send_for(b, "POST", "/api/export/cancel", Some(&json!({"expected_op_id": op})), 60).await {
        Ok(_) => crate::edits::json_response(&op_state(Some(&id))),
        Err(f) => Some(crate::ai_more::detail(StatusCode::BAD_GATEWAY, &format!("Studio did not accept the cancel: {}", f.msg))),
    }
}
