//! the Session Log recap (POST /api/session-log/<id>/recap, app/routers/sessions.py; the job: audio_jobs purpose="session_log_recap")
use super::*;

// ── the Session Log recap (POST /api/session-log/<id>/recap, app/routers/sessions.py; the job: audio_jobs purpose="session_log_recap") ──

pub(super) const RECAP_ERROR_BACKOFF_SECS: i64 = 60;
pub(super) const DEFAULT_RAG_ENTITY_LIMIT: i64 = 15;
pub(super) const DEFAULT_RAG_NOTES_LIMIT: i64 = 5;

pub(crate) fn recap_text(k: &str) -> String {
    nd_render::app::data()["recap_texts"][k].as_str().unwrap_or("").to_string()
}

/// `int(raw)` for a body field the way the route's parsers take it: None for absent / null / "", the number, or Err (Python's 400 or
/// a conversion it alone knows)
pub(super) fn body_int(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => {
            let t = s.trim();
            if !t.is_empty() && t.trim_start_matches(['+', '-']).bytes().all(|b| b.is_ascii_digit()) && t.matches(['+', '-']).count() <= 1 {
                t.parse::<i64>().map(Some).map_err(|_| ())
            } else {
                Err(())
            }
        }
        Some(Value::Bool(b)) => Ok(Some(*b as i64)),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => Ok(Some(i)),
            None => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.0e15).map(|f| Some(f.trunc() as i64)).ok_or(()),
        },
        _ => Err(()),
    }
}

/// A DateTime column's text as SQLAlchemy binds it ("YYYY-MM-DD HH:MM:SS.ffffff")
pub(super) fn sql_stamp(t: &str) -> String {
    if t.len() == 19 { format!("{t}.000000") } else { t.to_string() }
}

pub(super) enum LogRecap {
    Answer(Value),
    TooSoon,
    Create(i64),
}

pub(super) fn session_log_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<LogRecap> {
    let sid: i64 = uri.path().strip_prefix("/api/session-log/")?.strip_suffix("/recap")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let wid: i64 = db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).ok()?;
    let recap_touch: Option<String> = db.query_row("SELECT recap_content_touch FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    if !p.is_gm && db.query_row("SELECT 1 FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, p.user_id], |_| Ok(())).is_err() {
        return None; // the 404 is Python's
    }
    let gm = p.is_gm;
    let audience = if gm { "gm" } else { "players" };
    let b = if body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None }
    };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let model = if gm { text("model")? } else { String::new() };
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    let mut use_rag = crate::edits::py_truthy_pub(b.get("use_rag"));
    let (mut rag_e, mut rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
        return None;
    }
    let strictness = match b.get("strictness") {
        None | Some(Value::Null) => "guideline".to_string(),
        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(_) => return None,
    };
    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) {
        return None;
    }
    let extra = text("extra_instructions")?;
    if !gm && use_rag {
        (use_rag, rag_e, rag_n) = (false, None, None);
    }
    let requested = if model.is_empty() { surface_default(cfg, "recap")? } else { model.clone() };
    let force = crate::edits::py_truthy_pub(b.get("force")) && gm;
    let newest: Option<String> = db.query_row("SELECT max(coalesce(updated_at, created_at)) FROM facts WHERE game_session_id = ?1", [sid], |r| r.get(0)).ok().flatten();
    let min_stamp = "0001-01-01 00:00:00.000000".to_string();
    let cutoff = [newest.map(|t| sql_stamp(&t)), recap_touch.map(|t| sql_stamp(&t))].into_iter().flatten().fold(min_stamp, |a, t| if t > a { t } else { a });
    let filter = "purpose = 'session_log_recap' AND game_session_id = ?1 AND audience = ?2 AND created_at >= ?3 AND coalesce(model, '') = ?4 \
        AND coalesce(think, 1) = ?5 AND coalesce(use_rag, 0) = ?12 AND coalesce(rag_entity_limit, 15) = ?6 AND coalesce(rag_notes_limit, 5) = ?7 \
        AND coalesce(extra_instructions, '') = ?8 AND coalesce(min_tokens, 0) = ?9 AND coalesce(max_tokens, 0) = ?10 AND coalesce(condense_strictness, 'guideline') = ?11";
    let params = rusqlite::params![sid, audience, cutoff, requested, think as i64, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT),
        extra, min_t.unwrap_or(0), max_t.unwrap_or(0), strictness, use_rag as i64];
    let one = |status_sql: &str| -> Option<(i64, Option<String>, Option<String>)> {
        db.query_row(&format!("SELECT id, result_json, error FROM audio_jobs WHERE {status_sql} AND {filter} ORDER BY created_at DESC, id DESC LIMIT 1"), params,
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()
    };
    if !force {
        if let Some((_, result, _)) = one("status = 'done'") {
            if let Ok(v) = serde_json::from_str::<Value>(result.as_deref().unwrap_or("")) {
                return Some(LogRecap::Answer(v));
            }
        }
    }
    if let Some((id, _, _)) = one("status IN ('pending', 'transcribing', 'summarizing')") {
        return Some(LogRecap::Answer(json!({"pending": true, "job_id": id})));
    }
    backend(&db)?;
    if !force {
        let since = crate::orm::stamp_after(-RECAP_ERROR_BACKOFF_SECS);
        let recent = db.query_row(&format!("SELECT error FROM audio_jobs WHERE status = 'error' AND {filter} AND created_at >= ?13 ORDER BY created_at DESC, id DESC LIMIT 1"),
            rusqlite::params![sid, audience, cutoff, requested, think as i64, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT),
                extra, min_t.unwrap_or(0), max_t.unwrap_or(0), strictness, use_rag as i64, since], |r| r.get::<_, Option<String>>(0)).ok();
        if let Some(error) = recent {
            let error = error.filter(|e| !e.is_empty()).unwrap_or_else(|| "Recap generation failed.".into());
            return Some(LogRecap::Answer(json!({"failed": true, "error": error})));
        }
    }
    if !gm {
        let mut cd = cooldowns().lock().ok()?;
        if cd.get(&p.user_id).is_some_and(|t| t.elapsed() < COOLDOWN) {
            return Some(LogRecap::TooSoon);
        }
        cd.insert(p.user_id, Instant::now());
    }
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    let id = crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_log_recap".into())),
        ("filename", Sql::Text("Session Log recap".into())), ("status", Sql::Text("pending".into())), ("game_session_id", Sql::Integer(sid)),
        ("created_by_user_id", Sql::Integer(p.user_id)), ("audience", Sql::Text(audience.into())), ("model", Sql::Text(requested)),
        ("think", Sql::Integer(think as i64)), ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("min_tokens", opt_int(min_t)), ("max_tokens", opt_int(max_t)),
        ("condense_strictness", Sql::Text(strictness)), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])?;
    Some(LogRecap::Create(id))
}

/// `POST /api/session-log/<id>/recap`: a fresh recap, the running job, a recent failure, or a new job run here
pub async fn session_log_recap(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let plan = tokio::task::spawn_blocking(move || session_log_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    match plan {
        LogRecap::Answer(v) => crate::edits::json_response(&v),
        LogRecap::TooSoon => Response::builder().status(StatusCode::TOO_MANY_REQUESTS).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
            .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": "Please wait a few seconds before asking again."})))).ok(),
        LogRecap::Create(id) => {
            start_log_recap_job(id);
            crate::edits::json_response(&json!({"pending": true, "job_id": id}))
        }
    }
}

pub(super) fn start_log_recap_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_log_recap_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_recap_degeneration_ratio`: the share of repeated lines (whitespace-normalised, lowercased) once there are 4 or more
pub(super) fn degeneration_ratio(recap: &str) -> f64 {
    let lines: Vec<String> = recap.split('\n').map(crate::edits::py_strip_pub).filter(|l| !l.is_empty()).collect();
    if lines.len() < 4 {
        return 0.0;
    }
    let mut seen = std::collections::HashSet::new();
    let mut dupes = 0;
    for l in &lines {
        let key = l.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        if !seen.insert(key) {
            dupes += 1;
        }
    }
    dupes as f64 / lines.len() as f64
}

pub(crate) fn chars_per_token(text: &str) -> i64 {
    let sample: Vec<char> = text.chars().take(4000).collect();
    if sample.is_empty() { return 4 }
    if (sample.iter().filter(|c| (**c as u32) > 127).count() as f64) / (sample.len() as f64) > 0.3 { 2 } else { 4 }
}

/// `_length_target_addendum`
pub(super) fn length_addendum(min_t: Option<i64>, max_t: Option<i64>, strictness: &str, cpt: i64, noun: &str, source: &str) -> String {
    let mut notes = vec![];
    if let Some(m) = min_t.filter(|v| *v != 0) {
        notes.push(if strictness == "guideline" {
            format!("at least ~{m} tokens (~{} characters) — don't cut it any shorter than that even if you could say it in fewer words", m * cpt)
        } else {
            format!("REQUIRED: the {noun} MUST be at least ~{m} tokens (~{} characters) — a shorter output is a failed request; expand with specific detail (scene beats, names, consequences) from the {source} to reach it", m * cpt)
        });
    }
    if let Some(m) = max_t.filter(|v| *v != 0) {
        notes.push(if strictness == "guideline" {
            format!("no more than ~{m} tokens (~{} characters)", m * cpt)
        } else {
            format!("REQUIRED: stay at or below ~{m} tokens (~{} characters); trim detail rather than exceeding it", m * cpt)
        });
    }
    if notes.is_empty() {
        return String::new();
    }
    format!("\n\n{} for the {noun}: {}.", if strictness == "guideline" { "Length target" } else { "Length requirements" }, notes.join(" and "))
}

/// `summarize_session_from_facts`
pub(super) async fn summarize_facts(b: &Backend, facts: &[String], model: &str, extra: &str, think: bool, min_t: Option<i64>, max_t: Option<i64>, strictness: &str, lore: &str) -> String {
    if facts.is_empty() {
        return String::new();
    }
    let bullets = facts.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n");
    let mut system = recap_text("_SUMMARIZE_FACTS_SYSTEM");
    if (strictness == "firm" || strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
        system.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
    }
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    system = with_world_context(&system, lore);
    system.push_str(&length_addendum(min_t, max_t, strictness, chars_per_token(&bullets), "session recap", "facts"));
    let mut opts = Map::new();
    if let Some(m) = max_t.filter(|m| *m != 0 && !think) {
        opts.insert("num_predict".into(), json!(m));
    }
    opts.extend(b.thinking_predict_if(think));
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    let msgs = [json!({"role": "user", "content": bullets})];
    let (mut recap, mut truncated) = clean_degenerate_t(&generate_chat(b, model, &system, &msgs, think, &opts).await);
    if (truncated || degeneration_ratio(&recap) > 0.4) && !opts.contains_key("repeat_penalty") {
        let mut retry_opts = opts.clone();
        retry_opts.insert("repeat_penalty".into(), json!(1.2));
        let (retry, retry_trunc) = clean_degenerate_t(&generate_chat(b, model, &system, &msgs, think, &retry_opts).await);
        let (rr, or) = (degeneration_ratio(&retry), degeneration_ratio(&recap));
        if rr < or || (rr == or && !retry_trunc && truncated) {
            (recap, truncated) = (retry, retry_trunc);
        }
    }
    let _ = truncated;
    recap
}

/// `_format_session_rewards`: the deterministic Rewards footer
pub(super) fn session_rewards(xp: i64, loot: &[Value]) -> String {
    let show = |v: Option<&Value>, d: &str| match v {
        None => d.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(t)) => if *t { "True".into() } else { "False".into() },
        Some(Value::Null) => "None".into(),
        Some(other) => other.to_string(),
    };
    let mut lines = vec![];
    if xp != 0 {
        lines.push(format!("- **XP awarded:** {xp}"));
    }
    if !loot.is_empty() {
        let items: Vec<String> = loot.iter().map(|it| format!("{} ×{}", show(it.get("name"), "?"), show(it.get("qty"), "1"))).collect();
        lines.push(format!("- **Loot given:** {}", items.join(", ")));
    }
    if lines.is_empty() { String::new() } else { format!("## Rewards\n{}", lines.join("\n")) }
}

/// `_run_job` for purpose="session_log_recap"
pub(super) async fn run_log_recap_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    type Prep = (Backend, String, bool, Vec<String>, String, Option<i64>, Option<i64>, String, i64, Vec<Value>, String);
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Prep, String>> {
        let db = crate::writes::open(&c)?;
        let (model, think, gsid, audience, extra, min_t, max_t, strictness): (Option<String>, Option<i64>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>) =
            db.query_row("SELECT model, think, game_session_id, audience, extra_instructions, min_tokens, max_tokens, condense_strictness FROM audio_jobs WHERE id = ?1", [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).ok()?;
        let (use_rag, rag_e, rag_n, job_world): (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = db.query_row("SELECT use_rag, rag_entity_limit, rag_notes_limit, world_id FROM audio_jobs WHERE id = ?1", [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let gs: Option<(i64, Option<i64>, Option<String>)> = gsid.and_then(|g| db.query_row("SELECT world_id, xp_awarded, loot_json FROM game_sessions WHERE id = ?1", [g],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok());
        let Some((wid, xp, loot)) = gs else { return Some(Err("This session no longer exists.".into())) };
        let audience = audience.unwrap_or_else(|| "players".into());
        let mut st = db.prepare_cached(&format!("SELECT content FROM facts WHERE game_session_id = ?1{} ORDER BY created_at",
            if audience == "gm" { "" } else { " AND visible_to_players IS NOT 0" })).ok()?;
        let mut facts: Vec<String> = st.query_map([gsid], |r| r.get::<_, Option<String>>(0)).ok()?.filter_map(Result::ok).map(|f| f.unwrap_or_default()).collect();
        if audience != "gm" {
            facts = facts.iter().map(|f| crate::audience::text_for(f, crate::audience::Viewer::Table)).collect::<Option<Vec<_>>>()?;
        }
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let mut loot: Vec<Value> = serde_json::from_str::<Value>(loot.as_deref().filter(|l| !l.is_empty()).unwrap_or("[]")).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
        if audience != "gm" {
            // the session's loot may still be the GM's plan: players are told of it once the GM has published this session's recap
            let published: bool = db.query_row("SELECT coalesce(player_summary_published, 0) != 0 FROM game_sessions WHERE id = ?1", [gsid], |r| r.get(0)).unwrap_or(false);
            if !published {
                loot.clear();
            }
            loot = loot.iter().map(|i| crate::audience::value_text_for(i, crate::audience::Viewer::Table)).collect();
        }
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = if model.is_empty() { backend.model.clone() } else { model };
        let lore = match (use_rag.unwrap_or(0) != 0, job_world.filter(|w| *w != 0), facts.is_empty()) {
            (true, Some(w), false) => {
                let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
                crate::retrieval::build_rag_context_pcs(&db, w, &facts.join("\n"), rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
            }
            _ => String::new(),
        };
        Some(Ok((backend, model, think.map_or(true, |t| t != 0), facts, instructions, min_t, max_t, strictness.unwrap_or_else(|| "guideline".into()), xp.unwrap_or(0), loot, lore)))
    }).await.ok().flatten();
    let finish = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(db) = crate::writes::open(&c) {
                let mut f = fields;
                f.push(("finished_at", Sql::Text(crate::orm::now_stamp())));
                f.push(("checkpoint_json", Sql::Text(String::new())));
                crate::orm::update(&db, "audio_jobs", id, &f);
            }
        })
    };
    let (backend, model, think, facts, instructions, min_t, max_t, strictness, xp, loot, lore) = match prep {
        None => return,
        Some(Err(e)) => {
            let _ = finish(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))]).await;
            return;
        }
        Some(Ok(p)) => p,
    };
    if facts.is_empty() {
        let _ = finish(vec![("status", Sql::Text("done".into())), ("result_json", Sql::Text(nd_render::py_dumps(&json!({"recap": "", "empty": true}))))]).await;
        return;
    }
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let mut recap = summarize_facts(&backend, &facts, &model, &instructions, think, min_t, max_t, &strictness, &lore).await;
    if failed(&recap) || starved(&recap) {
        let _ = finish(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap))]).await;
        return;
    }
    if strictness == "strict" && (min_t.is_some_and(|v| v != 0) || max_t.is_some_and(|v| v != 0)) {
        let cpt = chars_per_token(&recap);
        let est = (recap.chars().count() as i64 + cpt - 1) / cpt;
        let below = min_t.is_some_and(|m| m != 0 && (est as f64) < m as f64 * 0.85);
        let above = max_t.is_some_and(|m| m != 0 && (est as f64) > m as f64 * 1.15);
        if below || above {
            let note = if below {
                format!("Your previous draft was ~{est} tokens; the requirement is at least ~{} tokens. Expand it with more specific detail from the facts.", min_t.unwrap_or(0))
            } else {
                format!("Your previous draft was ~{est} tokens; the requirement is at most ~{} tokens. Trim it to fit.", max_t.unwrap_or(0))
            };
            let combined = [crate::edits::py_strip_pub(&instructions), crate::edits::py_strip_pub(&note)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
            let retry = summarize_facts(&backend, &facts, &model, &combined, think, min_t, max_t, &strictness, &lore).await;
            if !failed(&retry) && !starved(&retry) {
                recap = retry;
            }
        }
    }
    let rewards = session_rewards(xp, &loot);
    if !rewards.is_empty() {
        recap = format!("{recap}\n\n{rewards}");
    }
    let _ = finish(vec![("status", Sql::Text("done".into())), ("result_json", Sql::Text(nd_render::py_dumps(&json!({"recap": recap}))))]).await;
}


/// `_with_world_context(system, lore)`: retrieved lore ahead of the system prompt, for accuracy only
pub(super) fn with_world_context(system: &str, lore: &str) -> String {
    if lore.is_empty() {
        return system.to_string();
    }
    format!("Relevant world lore and notes (for accuracy only — don't invent beyond what's here). If the input text refers to a character or place differently than this list — a different spelling, transliteration, or translation, e.g. because the input is in another language — use the exact name from this list instead; don't invent your own translation or transliteration of it:\n{lore}\n\n{system}")
}

// ── the dashboard's world summary (POST /api/ai/world-summary; the job: audio_jobs purpose="world_summary") ──

pub(super) fn world_summary_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let (p, wid) = assist_caller(&db, cfg, uri, headers)?;
    let b = if body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None }
    };
    let model = match b.get("model") { None => String::new(), Some(Value::String(m)) => m.clone(), _ => return None };
    let flag = |k: &str, d: bool| match b.get(k) { None => Some(d), Some(Value::Bool(t)) => Some(*t), _ => None };
    let (think, use_rag) = (flag("think", true)?, flag("use_rag", false)?);
    let mut rag = [None, None];
    for (i, k) in ["rag_entity_limit", "rag_notes_limit"].iter().enumerate() {
        match b.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::Number(n)) if n.is_i64() => rag[i] = n.as_i64(),
            Some(_) => return None,
        }
    }
    backend(&db)?;
    let model = if model.is_empty() { surface_default(cfg, "assist")? } else { model };
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("world_summary".into())),
        ("filename", Sql::Text("World summary".into())), ("status", Sql::Text("pending".into())), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("use_rag", Sql::Integer((use_rag && p.is_gm) as i64)), ("rag_entity_limit", opt_int(rag[0])), ("rag_notes_limit", opt_int(rag[1])),
        ("audience", Sql::Text(if p.is_gm { "gm" } else { "players" }.into())), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/ai/world-summary`: {job_id, pending}, the job run here
pub async fn world_summary_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || world_summary_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_world_summary_job(id);
    crate::edits::json_response(&json!({"job_id": id, "pending": true}))
}

pub(super) fn start_world_summary_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_world_summary_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_world_summary_state_text(world, audience)`: the campaign digest the summary is written from ("" when there is nothing)
pub(super) fn world_state_text(db: &rusqlite::Connection, wid: i64, audience: &str) -> Option<String> {
    let (name, description): (Option<String>, Option<String>) = match db.query_row("SELECT name, description FROM worlds WHERE id = ?1", [wid], |r| Ok((r.get(0)?, r.get(1)?))) {
        Ok(v) => v,
        Err(_) => return Some(String::new()),
    };
    let vis = if audience == "gm" { "" } else { " AND visible_to_players IS NOT 0" };
    let rows = |sql: String| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(&sql).ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok();
        r
    };
    let entities = rows(format!("SELECT kind, name, subtype, summary FROM entities WHERE world_id = ?1{vis} ORDER BY updated_at DESC LIMIT 120"))?;
    let quests = rows(format!("SELECT status, title, summary FROM quests WHERE world_id = ?1{vis} ORDER BY updated_at DESC LIMIT 30"))?;
    let facts = rows(format!("SELECT content FROM facts WHERE world_id = ?1{vis} ORDER BY created_at DESC LIMIT 40"))?;
    let sessions = rows("SELECT session_num, title, session_date, summary FROM game_sessions WHERE world_id = ?1 ORDER BY session_num DESC LIMIT 10".into())?;
    let (mut entities, mut quests, mut facts, mut sessions, mut description) = (entities, quests, facts, sessions, description.unwrap_or_default());
    if audience != "gm" {
        // the digest is shared by every reader, so it is written as the table would see it: no [gmonly], [for=], unrevealed or redacted text
        let table = crate::audience::Viewer::Table;
        for m in entities.iter_mut().chain(quests.iter_mut()).chain(facts.iter_mut()).chain(sessions.iter_mut()) {
            crate::audience::clean_row(m, table, &["name", "subtype", "summary", "title", "content"]);
        }
        description = crate::audience::text_for(&description, table)?;
    }
    if entities.is_empty() && quests.is_empty() && facts.is_empty() && sessions.is_empty() {
        return Some(String::new());
    }
    let t = |m: &Map<String, Value>, k: &str| -> String {
        match m.get(k) { Some(Value::String(s)) => s.clone(), Some(Value::Null) | None => String::new(), Some(v) => v.to_string() }
    };
    let some = |m: &Map<String, Value>, k: &str| crate::edits::py_truthy_pub(m.get(k));
    let mut lines = vec![format!("# {}", name.unwrap_or_else(|| "None".into())), description, String::new()];
    if !entities.is_empty() {
        lines.push(format!("## Recent entities ({})", entities.len()));
        for e in &entities {
            let mut line = format!("- [{}] {}", t(e, "kind"), t(e, "name"));
            if some(e, "subtype") { line.push_str(&format!(" ({})", t(e, "subtype"))); }
            if some(e, "summary") { line.push_str(&format!(": {}", t(e, "summary"))); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    if !quests.is_empty() {
        lines.push(format!("## Quests ({})", quests.len()));
        for q in &quests {
            let status = if some(q, "status") { t(q, "status") } else { "active".into() };
            let mut line = format!("- [{status}] {}", t(q, "title"));
            if some(q, "summary") { line.push_str(&format!(": {}", t(q, "summary"))); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    if !facts.is_empty() {
        lines.push(format!("## Recent facts ({}, newest first)", facts.len()));
        for f in &facts {
            lines.push(format!("- {}", match f.get("content") { Some(Value::String(s)) => s.clone(), _ => "None".into() }));
        }
        lines.push(String::new());
    }
    if !sessions.is_empty() {
        lines.push(format!("## Recent sessions ({})", sessions.len()));
        for s in &sessions {
            let num = if some(s, "session_num") { t(s, "session_num") } else { "?".into() };
            let mut line = format!("- #{num} {}", t(s, "title"));
            if some(s, "session_date") { line.push_str(&format!(" ({})", t(s, "session_date"))); }
            if some(s, "summary") { line.push_str(&format!(": {}", t(s, "summary").chars().take(300).collect::<String>())); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    Some(lines.join("\n"))
}

/// `_run_job` for purpose="world_summary": the digest built now, one world_summary run_assist call, the text to `recap`
pub(super) async fn run_world_summary_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Backend, String, bool, (String, String), Map<String, Value>), String>> {
        let db = crate::writes::open(&c)?;
        let (wid, model, think, use_rag, rag_e, rag_n, audience): (i64, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<String>) =
            db.query_row("SELECT world_id, model, think, use_rag, rag_entity_limit, rag_notes_limit, audience FROM audio_jobs WHERE id = ?1", [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).ok()?;
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let audience = audience.filter(|a| !a.is_empty()).unwrap_or_else(|| "players".into());
        let state = world_state_text(&db, wid, &audience)?;
        if crate::edits::py_strip_pub(&state).is_empty() {
            return Some(Err("This world has no content to summarize yet.".into()));
        }
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            crate::retrieval::build_rag_context(&db, wid, &state, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[]).unwrap_or_default()
        } else { String::new() };
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { backend.model.clone() } else { model };
        let think = think.map_or(true, |t| t != 0);
        let (system, user) = assist_prompt("world_summary", &state, "", "", "").ok()?;
        let extra = assist_options(&backend, think);
        Some(Ok((backend, model, think, (with_world_context(&system, &lore), user), extra)))
    }).await.ok().flatten();
    let fields = match prep {
        None => return,
        Some(Err(e)) => vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))],
        Some(Ok((backend, model, think, (system, user), extra))) => {
            let text = clean_degenerate(&generate_chat(&backend, &model, &system, &[json!({"role": "user", "content": user})], think, &extra).await);
            if text.starts_with("[AI ") || text.starts_with("[empty response") {
                vec![("status", Sql::Text("error".into())), ("error", Sql::Text(text))]
            } else {
                vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(text))]
            }
        }
    };
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(db) = crate::writes::open(&cfg) {
            let mut f = fields;
            f.push(("finished_at", Sql::Text(crate::orm::now_stamp())));
            f.push(("checkpoint_json", Sql::Text(String::new())));
            crate::orm::update(&db, "audio_jobs", id, &f);
        }
    }).await;
}


// ── Condense (POST /api/sessions/ai/condense-job; the job: audio_jobs purpose="condense") ──

pub(super) fn condense_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let recap = text("recap")?;
    if recap.is_empty() {
        return None;
    }
    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
        return None;
    }
    let strictness = match b.get("strictness") {
        None | Some(Value::Null) => "guideline".to_string(),
        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(_) => return None,
    };
    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) {
        return None;
    }
    let extra = text("extra_instructions")?;
    // _reject_if_too_long_to_condense: Python's 400
    let all = format!("{recap}{extra}");
    let cpt = chars_per_token(&all);
    let max_auto = max_auto_ctx();
    if (all.chars().count() as i64 + cpt - 1) / cpt > max_auto - 512 {
        return None;
    }
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let gs_id = match b.get("game_session_id") {
        v if !crate::edits::py_truthy_pub(v) => None,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
        _ => return None,
    };
    let model = text("model")?;
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("condense".into())), ("filename", Sql::Text("Condense".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("fit_context", Sql::Integer(crate::edits::py_truthy_pub(b.get("fit_context")) as i64)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("min_tokens", opt_int(min_t)), ("max_tokens", opt_int(max_t)),
        ("condense_strictness", Sql::Text(strictness)), ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)),
        ("rag_notes_limit", opt_int(rag_n)), ("transcript", Sql::Text(recap)), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/sessions/ai/condense-job`: {job_id}, the job run here
pub async fn condense_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || condense_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_condense_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(super) fn start_condense_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_condense_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `condense_recap` (with `condense_call_options`' num_ctx left out: Unsloth fixes the context at load)
pub(super) async fn condense(b: &Backend, recap: &str, model: &str, think: bool, extra: &str, min_t: Option<i64>, max_t: Option<i64>, lore: &str, expanded: bool, strictness: &str) -> String {
    let mut system = recap_text("_CONDENSE_RECAP_SYSTEM");
    if (strictness == "firm" || strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
        system.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
    }
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    system = with_world_context(&system, lore);
    system.push_str(&length_addendum(min_t, max_t, strictness, chars_per_token(recap), "condensed recap", "recap"));
    let mut opts = Map::new();
    if let Some(m) = max_t.filter(|m| *m != 0 && !think) {
        opts.insert("num_predict".into(), json!(m));
    }
    if expanded {
        let configured = b.options.get("num_predict").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
        let headroom = std::env::var("THINKING_HEADROOM_TOKENS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(4096).max(0);
        let expanded_headroom = std::env::var("THINKING_EXPANDED_HEADROOM_TOKENS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(12288).max(headroom);
        opts.insert("num_predict".into(), json!(configured + expanded_headroom));
        opts.insert("_roomed".into(), json!(true));
    } else {
        opts.extend(b.thinking_predict_if(think));
    }
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    generate_chat(b, model, &system, &[json!({"role": "user", "content": recap})], think, &opts).await
}

/// `_run_job` for purpose="condense": lore, the Thinking ladder for a starved answer, the strict-length retry, the done / error row
pub(super) async fn run_condense_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    struct Job { b: Backend, model: String, think: bool, text: String, instructions: String, min_t: Option<i64>, max_t: Option<i64>, strictness: String, lore: String }
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Job, String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, min_tokens, max_tokens, condense_strictness, use_rag, rag_entity_limit, rag_notes_limit, game_session_id FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?))).ok()?;
        let (wid, model, think, text, extra, min_t, max_t, strictness, use_rag, rag_e, rag_n, gsid) = row;
        let text = text.unwrap_or_default();
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok(Job { b, model, think: think.map_or(true, |t| t != 0), text, instructions, min_t, max_t, strictness: strictness.unwrap_or_else(|| "guideline".into()), lore }))
    }).await.ok().flatten();
    let set = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        tokio::task::spawn_blocking(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } })
    };
    let j = match prep {
        None => return,
        Some(Err(e)) => {
            let _ = set(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e)), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]).await;
            return;
        }
        Some(Ok(j)) => j,
    };
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let plans: Vec<(bool, bool)> = if j.think { vec![(true, false), (true, true), (false, true)] } else { vec![(false, false), (false, true)] };
    let (mut recap, mut last) = (String::new(), (j.think, false));
    for (i, (t, x)) in plans.iter().enumerate() {
        last = (*t, *x);
        recap = condense(&j.b, &j.text, &j.model, *t, &j.instructions, j.min_t, j.max_t, &j.lore, *x, &j.strictness).await;
        if !starved(&recap) || i == plans.len() - 1 {
            break;
        }
        let (nt, nx) = plans[i + 1];
        let _ = if nt != *t {
            set(vec![("think", Sql::Integer(0)), ("think_fallback", Sql::Integer(1)), ("expanded_thinking", Sql::Integer(nx as i64))]).await
        } else {
            set(vec![("expanded_thinking", Sql::Integer(nx as i64))]).await
        };
    }
    if j.strictness == "strict" && (j.min_t.is_some_and(|v| v != 0) || j.max_t.is_some_and(|v| v != 0)) && !failed(&recap) && !starved(&recap) {
        let cpt = chars_per_token(&recap);
        let est = (recap.chars().count() as i64 + cpt - 1) / cpt;
        let below = j.min_t.is_some_and(|m| m != 0 && (est as f64) < m as f64 * 0.85);
        let above = j.max_t.is_some_and(|m| m != 0 && (est as f64) > m as f64 * 1.15);
        if below || above {
            let note = if below {
                format!("Your previous draft was ~{est} tokens; the requirement is at least ~{} tokens. Expand it with more specific detail from the recap.", j.min_t.unwrap_or(0))
            } else {
                format!("Your previous draft was ~{est} tokens; the requirement is at most ~{} tokens. Trim it to fit.", j.max_t.unwrap_or(0))
            };
            let combined = [crate::edits::py_strip_pub(&j.instructions), crate::edits::py_strip_pub(&note)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
            let retry = condense(&j.b, &j.text, &j.model, last.0, &combined, j.min_t, j.max_t, &j.lore, last.1, &j.strictness).await;
            if !failed(&retry) && !starved(&retry) {
                recap = retry;
            }
        }
    }
    let now = Sql::Text(crate::orm::now_stamp());
    let fields = if failed(&recap) {
        vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap)), ("finished_at", now)]
    } else {
        let (rejected, via_token) = thinking_rejected(&j.model);
        let mut f = vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(recap)), ("finished_at", now)];
        if j.think && rejected {
            f.push(("think_rejected", Sql::Integer(1)));
            if via_token { f.push(("think_token_fallback", Sql::Integer(1))) } else { f.push(("think", Sql::Integer(0))) }
        }
        f
    };
    let _ = set(fields).await;
}

// ── parsing facts out of a recap (POST /api/facts/parse-job; the job: audio_jobs purpose="facts_parse") ──

pub(crate) fn env_i64(k: &str, d: i64) -> i64 {
    std::env::var(k).ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(d)
}

/// the context window Unsloth Studio says the loaded chat model runs with (0 = not known); kept fresh by `world_workbench::refresh_levels`
pub(super) static STUDIO_WINDOW: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub(crate) fn set_studio_window(n: i64) {
    STUDIO_WINDOW.store(n.max(0), std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn studio_window() -> i64 {
    STUDIO_WINDOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// The ceiling for sizing prompts and chunks: MAX_AUTO_NUM_CTX when the environment sets it, else the window Studio reports for the loaded model, else 32768.
/// (A fixed 32768 wasted half of a 64k window: long recaps were refused or cut into too many parts.)
pub(crate) fn max_auto_ctx() -> i64 {
    match std::env::var("MAX_AUTO_NUM_CTX").ok().and_then(|v| v.trim().parse::<i64>().ok()) {
        Some(n) => n.max(8192),
        None => match studio_window() { w if w > 0 => w.max(8192), _ => 32768 },
    }
}

/// `_facts_parse_chunk_plan`: (chunk characters, reserved tokens)
pub(super) fn facts_chunk_plan(raw: &str, think: bool, lore_tokens: i64, system: &str) -> (usize, i64) {
    let headroom = env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0);
    let reserve_for = |extra: i64| 1200 + (system.chars().count() as i64) / chars_per_token(system) + if think { headroom } else { 0 } + extra.max(0);
    let mut reserve = reserve_for(lore_tokens + 512);
    if reserve >= max_auto_ctx() {
        reserve = reserve_for(512);
    }
    let target = env_i64("FACTS_PARSE_TARGET_INPUT_TOKENS", if think { 3072 } else { 4096 }).max(1024);
    let input = target.min(max_auto_ctx() - reserve).max(1024);
    ((input * chars_per_token(raw)) as usize, reserve)
}

/// `_split_transcript_into_chunks`: pieces of at most `size` characters, broken at a paragraph, a line or a sentence end past halfway
pub(crate) fn split_chunks(text: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= size {
        return vec![text.to_string()];
    }
    let rfind = |w: &[char], pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (0..=w.len().saturating_sub(p.len())).rev().find(|i| w.len() >= p.len() && w[*i..*i + p.len()] == p[..])
    };
    let (mut out, mut pos, n, min_break) = (vec![], 0usize, chars.len(), (size / 2) as i64);
    while pos < n {
        let mut end = (pos + size).min(n);
        if end < n {
            let w = &chars[pos..end];
            let mut brk: i64 = rfind(w, "\n\n").map_or(-1, |i| i as i64);
            if brk < min_break {
                if let Some(i) = rfind(w, "\n").map(|i| i as i64) {
                    if i > brk { brk = i; }
                }
            }
            if brk < min_break {
                for sep in [". ", "! ", "? "] {
                    if let Some(i) = rfind(w, sep).map(|i| i as i64) {
                        if i > brk { brk = i + sep.chars().count() as i64 - 1; }
                    }
                }
            }
            if brk >= min_break {
                end = pos + brk as usize + 1;
            }
        }
        let chunk = crate::edits::py_strip_pub(&chars[pos..end].iter().collect::<String>());
        if !chunk.is_empty() {
            out.push(chunk);
        }
        pos = end;
    }
    out
}

/// One `client.chat(..., format=schema)` call (not streamed): the reply's content, or `_parse_facts_chat_call`'s ValueError text
pub(crate) async fn chat_with_schema(b: &Backend, model: &str, messages: &[Value], think: bool, schema: &Value) -> Result<String, String> {
    let send = |messages: Vec<Value>, think: bool| {
        let think = crate::ai::task_think(b, model, think, &Map::new(), true);
        let mut opts = b.call_options(model, think, &Map::new());
        let mut body = Map::new();
        body.insert("model".into(), json!(model));
        body.insert("messages".into(), Value::Array(messages));
        body.insert("stream".into(), json!(false));
        opts.remove("num_ctx");
        body.extend(translate_options(&opts));
        let (kwargs, effort) = thinking_params(b, model, think, &Map::new());
        body.insert("chat_template_kwargs".into(), kwargs);
        if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
        body.insert("response_format".into(), json!({"type": "json_schema", "json_schema": {"name": "response", "schema": schema}}));
        backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body)))
    };
    async fn call(req: Option<hyper::Request<http_body_util::Full<bytes::Bytes>>>) -> Result<(u16, bytes::Bytes), String> {
        let req = req.ok_or_else(|| "AI unavailable: request".to_string())?;
        let resp = client().request(req).await.map_err(|e| format!("AI unavailable: ConnectError: {e}"))?;
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.map_err(|e| format!("AI unavailable: ReadError: {e}"))?.to_bytes();
        Ok((status, bytes))
    }
    let error_text = |bytes: &[u8], status: u16| -> String {
        let m = match serde_json::from_slice::<Value>(bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => String::from_utf8_lossy(bytes).chars().take(500).collect(),
        };
        if m.is_empty() { format!("HTTP {status}") } else { m }
    };
    let content = |bytes: &[u8]| -> Result<String, String> {
        let v: Value = serde_json::from_slice(bytes).map_err(|_| "AI unavailable: JSONDecodeError: the backend's answer is not JSON".to_string())?;
        let text = v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("");
        // a reasoning block the server did not split off must not reach the JSON that is parsed and saved
        Ok(if crate::ai::strip_leaked_reasoning(text).1 { crate::ai::strip_leaked_reasoning_logged(text, model, "a structured answer") } else { text.to_string() })
    };
    let (status, bytes) = call(send(messages.to_vec(), think)).await?;
    if status < 400 {
        record_thinking(model, think, false, false);
        return content(&bytes);
    }
    let message = error_text(&bytes, status);
    if !(think && thinking_rejection(status as i64, &message)) {
        return Err(format!("Ollama error {status}: {message}"));
    }
    let thinks = model == "unsloth/gemma-4-26B-A4B-it-GGUF" || crate::edits::py_truthy_pub(b.per_model.get(model).and_then(|m| m.get("thinking")));
    record_thinking(model, true, true, thinks);
    let mut retry = messages.to_vec();
    if thinks {
        match retry.first_mut() {
            Some(Value::Object(first)) if first.get("role") == Some(&json!("system")) => {
                let c = match first.get("content") { Some(Value::String(c)) => c.clone(), _ => String::new() };
                first.insert("content".into(), json!(format!("<|think|>{c}")));
            }
            _ => retry.insert(0, json!({"role": "system", "content": "<|think|>"})),
        }
    }
    let (status, bytes) = call(send(retry, false)).await?;
    if status >= 400 {
        return Err(format!("Ollama error {status}: {}", error_text(&bytes, status)));
    }
    content(&bytes)
}


/// `benchmark_model`'s one call: (completion tokens, prompt tokens, wall-clock nanoseconds) of a non-streamed chat, or the ValueError text Python raises
pub(crate) async fn chat_timed(b: &Backend, model: &str, messages: &[Value], extra: &Map<String, Value>) -> Result<(i64, i64, i64), String> {
    let mut opts = b.options_for(model);
    for (k, v) in extra {
        opts.insert(k.clone(), v.clone());
    }
    opts.remove("num_ctx");
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(messages.to_vec()));
    body.insert("stream".into(), json!(false));
    body.extend(translate_options(&opts));
    body.insert("chat_template_kwargs".into(), json!({"enable_thinking": false}));
    let req = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body))).ok_or_else(|| "AI unavailable: request".to_string())?;
    let started = std::time::Instant::now();
    let resp = client().request(req).await.map_err(|e| format!("AI unavailable: ConnectError: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.map_err(|e| format!("AI unavailable: ReadError: {e}"))?.to_bytes();
    if status >= 400 {
        let m = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => String::from_utf8_lossy(&bytes).chars().take(500).collect(),
        };
        return Err(format!("Ollama error {status}: {}", if m.is_empty() { format!("HTTP {status}") } else { m }));
    }
    let elapsed = started.elapsed().as_nanos() as i64;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "AI unavailable: JSONDecodeError: the backend's answer is not JSON".to_string())?;
    let n = |k: &str| v.pointer(&format!("/usage/{k}")).and_then(|x| x.as_i64()).unwrap_or(0);
    Ok((n("completion_tokens"), n("prompt_tokens"), elapsed))
}

/// `_normalized_fact_key`
pub(super) fn fact_key(content: &str) -> String {
    crate::edits::py_strip_pub(content).to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
        .trim_end_matches(['.', '!', '?', '…']).to_string()
}

/// `parse_facts_from_recap`: the facts of each chunk merged (a repeat dropped); Err when every chunk failed (the first failure)
pub(super) async fn parse_facts(b: &Backend, raw: &str, model: &str, think: bool, lore: &str, extra: &str, progress: impl Fn(usize, usize)) -> Result<Vec<Value>, String> {
    let mut system = recap_text("_RECAP_SYSTEM");
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    let lore_tokens = if lore.is_empty() { 0 } else { lore.chars().count() as i64 / chars_per_token(lore) };
    let (size, _) = facts_chunk_plan(raw, think, lore_tokens, &system);
    let chunks = split_chunks(raw, size);
    let schema = nd_render::app::data()["recap_texts"]["_RECAP_FACTS_SCHEMA"].clone();
    let (mut merged, mut seen, mut errors) = (vec![], std::collections::HashSet::new(), vec![]);
    for (i, chunk) in chunks.iter().enumerate() {
        progress(i + 1, chunks.len());
        let messages = [json!({"role": "system", "content": system}), json!({"role": "user", "content": with_world_context(chunk, lore)})];
        let reply = match chat_with_schema(b, model, &messages, think, &schema).await {
            Ok(r) => r,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let parsed = (|| -> Option<Vec<Value>> {
            let v: Value = serde_json::from_str(&reply).ok()?;
            let facts = v.get("facts")?.as_array()?.clone();
            let mut items = vec![];
            for f in facts {
                let tags = match f.get("tags") {
                    Some(Value::Array(t)) => t.iter().filter_map(|x| x.as_str()).map(crate::edits::py_strip_pub).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                };
                let content = match f.get("content")? { Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), Value::Bool(t) => if *t { "True".into() } else { "False".into() }, _ => return None };
                let visible = crate::edits::py_truthy_pub(Some(f.get("visible_to_players")?));
                items.push(json!({"content": content, "visible_to_players": visible, "tags": tags}));
            }
            Some(items)
        })();
        let Some(items) = parsed else {
            errors.push("Could not parse facts from that recap — try rephrasing it.".into());
            continue;
        };
        for item in items {
            if seen.insert(fact_key(item["content"].as_str().unwrap_or(""))) {
                merged.push(item);
            }
        }
    }
    if !errors.is_empty() && errors.len() == chunks.len() {
        return Err(errors.swap_remove(0));
    }
    Ok(merged)
}

pub(super) fn facts_parse_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if p.user_id <= 0 || crate::pages::edit_level(&p, w, "facts") != Some(true) {
        return None;
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let raw = text("text")?;
    if raw.is_empty() {
        return None;
    }
    let gs_id = match b.get("game_session_id") {
        v if !crate::edits::py_truthy_pub(v) => None,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::String(s)) if s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
        _ => return None,
    };
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (model, extra) = (text("model")?, text("extra_instructions")?);
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("facts_parse".into())), ("filename", Sql::Text("Facts".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(crate::edits::py_truthy_pub(b.get("think")) as i64)),
        ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("transcript", Sql::Text(raw)),
        ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/facts/parse-job`: {job_id}, the job run here
pub async fn facts_parse_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || facts_parse_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_facts_parse_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(super) fn start_facts_parse_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_facts_parse_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for purpose="facts_parse"
pub(super) async fn run_facts_parse_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Backend, String, bool, String, String, String), String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, use_rag, rag_entity_limit, rag_notes_limit, game_session_id FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))).ok()?;
        let (wid, model, think, text, extra, use_rag, rag_e, rag_n, gsid) = row;
        let text = text.unwrap_or_default();
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok((b, model, think.map_or(true, |t| t != 0), text, extra.unwrap_or_default(), lore)))
    }).await.ok().flatten();
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok()
    };
    let end = |status: &str, field: (&'static str, String)| vec![("status", Sql::Text(status.into())), (field.0, Sql::Text(field.1)), ("chunk_current", Sql::Null),
        ("chunk_total", Sql::Null), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))];
    let (b, model, think, text, extra, lore) = match prep {
        None => return,
        Some(Err(e)) => { write(end("error", ("error", e))); return; }
        Some(Ok(p)) => p,
    };
    let progress = |cur: usize, total: usize| { write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]); };
    match parse_facts(&b, &text, &model, think, &lore, &extra, progress).await {
        Ok(facts) => { write(end("done", ("result_json", nd_render::py_dumps(&Value::Array(facts))))); }
        Err(e) => { write(end("error", ("error", e))); }
    }
}


// ── a transcript's recap (summarize_transcript), and the live-transcript recap job (audio_jobs purpose="session_recap") ──

/// The generation options summarize_transcript sends with every part (`expanded_thinking_options()` or the Thinking widening, capped)
pub(super) fn transcript_options(b: &Backend, think: bool, expanded: bool) -> Map<String, Value> {
    let mut opts = Map::new();
    if expanded {
        let configured = b.options.get("num_predict").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
        let headroom = env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0);
        opts.insert("num_predict".into(), json!(configured + env_i64("THINKING_EXPANDED_HEADROOM_TOKENS", 12288).max(headroom)));
        // the room for the thought is in that number: it is not added again when the request is built
        opts.insert("_roomed".into(), json!(true));
        return opts;
    }
    opts.extend(b.thinking_predict_if(think));
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    opts
}

/// The length settings of a session recap (AudioJob.min_tokens / max_tokens / condense_strictness): none set = the prompt exactly as it always was
#[derive(Clone, Default)]
pub(super) struct RecapLength {
    pub(super) min: Option<i64>,
    pub(super) max: Option<i64>,
    pub(super) strictness: String,
}

impl RecapLength {
    pub(super) fn none() -> Self {
        RecapLength { min: None, max: None, strictness: "guideline".into() }
    }
    /// `strictness if strictness in (...) else "guideline"` (a NULL column reads as guideline)
    pub(super) fn from_row(min: Option<i64>, max: Option<i64>, strictness: Option<String>) -> Self {
        let st = strictness.filter(|t| matches!(t.as_str(), "guideline" | "firm" | "strict")).unwrap_or_else(|| "guideline".into());
        RecapLength { min, max, strictness: st }
    }
}

/// `summarize_transcript`: one call for a transcript that fits, else a summary per part (checkpointed after each), joined in order
pub(super) async fn summarize_transcript(b: &Backend, transcript: &str, model: &str, extra: &str, think: bool, lore: &str, expanded: bool, len: &RecapLength,
                              resume: Option<&Value>, progress: &(dyn Fn(usize, usize) + Sync), checkpoint: &(dyn Fn(Value) + Sync)) -> String {
    let transcript = crate::edits::py_strip_pub(transcript);
    if transcript.is_empty() {
        return String::new();
    }
    let with_instr = |base: String| if extra.is_empty() { base } else { format!("{base}\n\nAdditional instructions from the GM (follow these too): {extra}") };
    // _strictness_base_system: a firm / strict run tells the model the extra instructions are binding
    let binding = |mut base: String| {
        if (len.strictness == "firm" || len.strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
            base.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
        }
        base
    };
    // the min / max tokens aimed at the whole recap: each part gets its share (total / parts)
    let share = |n: Option<i64>, parts: usize| n.filter(|n| *n != 0).map(|n| ((n + parts as i64 - 1) / parts as i64).max(1));
    let length_note = |parts: usize| length_addendum(share(len.min, parts), share(len.max, parts), &len.strictness, chars_per_token(&transcript), if parts == 1 { "session recap" } else { "part of a session recap" }, "transcript");
    let part_system = with_world_context(&with_instr(binding(recap_text("_SUMMARIZE_TRANSCRIPT_PART_SYSTEM"))), lore);
    // _transcript_chunk_char_budget
    let ctx = max_auto_ctx().min(b.context_tokens);
    let reserved = 1200 + (part_system.chars().count() as i64) / chars_per_token(&part_system) + if think { env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0) } else { 0 };
    let chunk_chars = ((ctx - reserved).max(500) * chars_per_token(&transcript)) as usize;
    let opts = transcript_options(b, think, expanded);
    // with Thinking off, max_tokens is also the model's hard output cap (with it on, the thinking widening stays in charge of the budget)
    let capped = |parts: usize| {
        let mut o = opts.clone();
        if let Some(m) = share(len.max, parts).filter(|_| !think && !expanded) {
            o.insert("num_predict".into(), json!(m));
        }
        o
    };
    let chunks = split_chunks(&transcript, chunk_chars);
    if chunks.len() <= 1 {
        let system = format!("{}{}", with_world_context(&with_instr(binding(recap_text("_SUMMARIZE_TRANSCRIPT_SYSTEM"))), lore), length_note(1));
        return generate_chat(b, model, &system, &[json!({"role": "user", "content": transcript})], think, &capped(1)).await;
    }
    let part_system = format!("{part_system}{}", length_note(chunks.len()));
    let opts = capped(chunks.len());
    let (mut start, mut parts) = (0usize, vec![]);
    if let Some(r) = resume {
        if r.get("phase").and_then(|v| v.as_str()) == Some("summarize") && r.get("chunk_total").and_then(|v| v.as_u64()) == Some(chunks.len() as u64)
            && r.get("chunk_chars").and_then(|v| v.as_u64()) == Some(chunk_chars as u64) {
            start = r.get("parts_done").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            parts.push(r.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string());
        }
    }
    for i in start..chunks.len() {
        progress(i + 1, chunks.len());
        let part = generate_chat(b, model, &part_system, &[json!({"role": "user", "content": chunks[i]})], think, &opts).await;
        if part.starts_with("[AI ") || part.starts_with("[empty response") {
            return part;
        }
        let part = crate::edits::py_strip_pub(&part);
        if part.is_empty() {
            return format!("[empty response from part {} of {} — the model returned no usable text for this part]", i + 1, chunks.len());
        }
        parts.push(part);
        checkpoint(json!({"phase": "summarize", "parts_done": i + 1, "chunk_total": chunks.len(), "chunk_chars": chunk_chars, "text": parts.join("\n\n")}));
    }
    parts.join("\n\n")
}

pub(super) fn text_recap_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let sid: i64 = uri.path().strip_prefix("/api/sessions/")?.strip_suffix("/ai/summarize-live-transcript-job")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let (wid, transcript): (i64, Option<String>) = db.query_row("SELECT world_id, live_transcript FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    // the section check reads the session's own world: answered here only when that is the active one
    if p.user_id <= 0 || w.get("id")?.as_i64()? != wid || crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let transcript = transcript.unwrap_or_default();
    if crate::edits::py_strip_pub(&transcript).is_empty() {
        return None;
    }
    let b = if body.is_empty() { Map::new() } else { match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None } };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (model, extra) = (text("model")?, text("extra_instructions")?);
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_recap".into())), ("filename", Sql::Text("Live Transcript".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", Sql::Integer(sid)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("use_rag", Sql::Integer(use_rag as i64)),
        ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)), ("transcript", Sql::Text(transcript)),
        ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/sessions/<id>/ai/summarize-live-transcript-job`: {job_id}, the job run here
pub async fn text_recap_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || text_recap_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_text_recap_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

/// The post-session pipeline's recap: the same `audio_jobs` row `text_recap_plan` makes (purpose `session_recap`, the transcript on the row), so the durable
/// recap job (checkpoints, retry ladder, the Thinking ladder) writes the summary. None when no AI model is set up. Not started here: see `start_session_recap`.
pub(crate) fn queue_session_recap(db: &rusqlite::Connection, wid: i64, sid: i64, user_id: i64, transcript: &str, model: &str) -> Option<i64> {
    backend(db)?;
    use rusqlite::types::Value as Sql;
    crate::orm::insert(db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_recap".into())), ("filename", Sql::Text("Live Transcript".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", Sql::Integer(sid)), ("created_by_user_id", Sql::Integer(user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model.into()) }), ("think", Sql::Integer(1)), ("use_rag", Sql::Integer(0)),
        ("transcript", Sql::Text(transcript.into())), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

pub(crate) fn start_session_recap(id: i64) {
    start_text_recap_job(id)
}

pub(super) fn start_text_recap_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_text_recap_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for purpose="session_recap" with the transcript already on the row: lore, summarize_transcript under the Thinking ladder
/// (resuming from the row's checkpoint), the pending facts drafted from the transcript, the done / error row
pub(super) async fn run_text_recap_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    text_recap_body(id).await;
}

/// The recap half of a session_recap job (the transcript already on the row), run inside the AI slot
pub(crate) async fn text_recap_body(id: i64) {
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    struct Job { b: Backend, model: String, think: bool, text: String, instructions: String, lore: String, resume: Option<Value>, len: RecapLength }
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Job, String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<String>, RecapLength) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, use_rag, rag_entity_limit, rag_notes_limit, game_session_id, checkpoint_json, min_tokens, max_tokens, condense_strictness FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?,
                    RecapLength::from_row(r.get(10)?, r.get(11)?, r.get(12)?)))).ok()?;
        let (wid, model, think, text, extra, use_rag, rag_e, rag_n, gsid, checkpoint, len) = row;
        let text = text.unwrap_or_default();
        let resume = checkpoint.filter(|c| !c.is_empty()).and_then(|c| serde_json::from_str::<Value>(&c).ok()).filter(|c| c.get("phase").and_then(|p| p.as_str()) == Some("summarize"));
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok(Job { b, model, think: think.map_or(true, |t| t != 0), text, instructions, lore, resume, len }))
    }).await.ok().flatten();
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok();
    };
    let j = match prep {
        None => return,
        Some(Err(e)) => {
            write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
                ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]);
            return;
        }
        Some(Ok(j)) => j,
    };
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let plans: Vec<(bool, bool)> = if j.think { vec![(true, false), (true, true), (false, true)] } else { vec![(false, false), (false, true)] };
    let latest: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(j.resume.clone());
    let progress = |cur: usize, total: usize| write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]);
    let checkpoint = |state: Value| {
        if let Ok(mut l) = latest.lock() { *l = Some(state.clone()); }
        write(vec![("checkpoint_json", Sql::Text(nd_render::py_dumps(&state)))]);
    };
    let mut recap = String::new();
    for (i, (t, x)) in plans.iter().enumerate() {
        let resume = if *t == j.think { latest.lock().ok().and_then(|l| l.clone()) } else { None };
        recap = summarize_transcript(&j.b, &j.text, &j.model, &j.instructions, *t, &j.lore, *x, &j.len, resume.as_ref(), &progress, &checkpoint).await;
        if !starved(&recap) || i == plans.len() - 1 {
            break;
        }
        let (nt, nx) = plans[i + 1];
        if nt != *t {
            write(vec![("think", Sql::Integer(0)), ("think_fallback", Sql::Integer(1)), ("expanded_thinking", Sql::Integer(nx as i64))]);
        } else {
            write(vec![("expanded_thinking", Sql::Integer(nx as i64))]);
        }
    }
    let now = Sql::Text(crate::orm::now_stamp());
    if recap.starts_with("[AI ") || recap.starts_with("[empty response") {
        write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
            ("finished_at", now), ("checkpoint_json", Sql::Text(String::new()))]);
        return;
    }
    // _auto_extract_pending_facts: "[]" on any failure
    let pending = match parse_facts(&j.b, &j.text, &j.model, false, "", "", |_, _| {}).await {
        Ok(f) => nd_render::py_dumps(&Value::Array(f)),
        Err(_) => "[]".into(),
    };
    let (rejected, via_token) = thinking_rejected(&j.model);
    let mut f = vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(recap)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
        ("finished_at", now), ("checkpoint_json", Sql::Text(String::new())), ("pending_facts_json", Sql::Text(pending))];
    if j.think && rejected {
        f.push(("think_rejected", Sql::Integer(1)));
        if via_token { f.push(("think_token_fallback", Sql::Integer(1))) } else { f.push(("think", Sql::Integer(0))) }
    }
    write(f);
}

// ── session recordings: the audio recap job (POST /api/sessions/ai/audio-jobs/from-clip and /complete; audio_jobs purpose="session_recap") ──

/// `request.form()` for a form without files (urlencoded or multipart)
pub(crate) fn small_form(headers: &HeaderMap, body: &[u8]) -> Option<crate::form::Form> {
    match crate::form::content_type(headers).as_str() {
        "multipart/form-data" => {
            let (f, files) = crate::form::parse_multipart(headers, body)?;
            files.is_empty().then_some(f)
        }
        "application/x-www-form-urlencoded" => crate::form::Form::parse(body),
        "" if body.is_empty() => Some(crate::form::Form(vec![])),
        _ => None,
    }
}

/// A `bool = Form(default)` field as Pydantic reads it (None: a 422, Python's)
pub(crate) fn form_bool(f: &crate::form::Form, k: &str, default: bool) -> Option<bool> {
    match f.get(k) {
        None => Some(default),
        Some(v) => match v.trim().to_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
            _ => None,
        },
    }
}

/// The recap options every audio-job form carries: (session id, model, instructions, think, use_rag, entity limit, notes limit)
pub(super) fn audio_job_fields(f: &crate::form::Form, gm: bool) -> Option<(Option<i64>, String, String, bool, bool, Option<i64>, Option<i64>)> {
    let digits = |k: &str| { let t = f.get(k).unwrap_or("").trim(); (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse::<i64>().ok()).flatten() };
    Some((digits("game_session_id"), f.get("model").unwrap_or("").trim().to_string(), crate::edits::py_strip_pub(f.get("extra_instructions").unwrap_or("")),
        form_bool(f, "think", true)?, form_bool(f, "use_rag", false)? && gm, digits("rag_entity_limit"), digits("rag_notes_limit")))
}

pub(super) const SESSION_AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

pub(super) fn audio_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if p.user_id <= 0 || crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let f = small_form(headers, body)?;
    let (gs_id, model, extra, think, use_rag, rag_e, rag_n) = audio_job_fields(&f, p.is_gm)?;
    let review = form_bool(&f, "review_before_summary", false)?;
    backend(&db)?;
    let uploads = cfg.db_path.parent()?.join("uploads");
    let (filename, path, delete_after) = if uri.path().ends_with("/from-clip") {
        let clip_id = crate::form::py_int(f.get("clip_id")?)?;
        let (name, url): (Option<String>, Option<String>) = db.query_row("SELECT name, file_url FROM audio_clips WHERE id = ?1 AND world_id = ?2", [clip_id, wid],
            |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        // _audio_clip_disk_path: a file under uploads/ (else Python's 404)
        let rel = url.as_deref()?.strip_prefix("/uploads/")?;
        let root = uploads.canonicalize().ok()?;
        let path = root.join(rel).canonicalize().ok().filter(|p| p.starts_with(&root) && p.is_file())?;
        let fname = path.file_name()?.to_string_lossy().to_string();
        (name.filter(|n| !n.is_empty()).unwrap_or(fname), path, false)
    } else {
        // /complete: the parts /chunk saved, reassembled into the jobs folder
        let (upload_id, filename, total) = (f.get("upload_id")?, f.get("filename")?.to_string(), crate::form::py_int(f.get("total_chunks")?)?);
        let ext = std::path::Path::new(&filename).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        if !SESSION_AUDIO_EXTS.contains(&ext.as_str()) || upload_id.is_empty() || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || upload_id.len() > 64 || !(1..=2001).contains(&total) {
            return None;
        }
        let dir = uploads.join("session_audio").join("_chunks").join(upload_id);
        let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
        let mut size = 0u64;
        for part in &parts {
            size += std::fs::metadata(part).ok().filter(|m| m.is_file())?.len();
        }
        let cap = std::env::var("MAX_SESSION_AUDIO_BYTES").ok().or_else(|| std::env::var("MAX_AUDIO_UPLOAD_BYTES").ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(3 * 1024 * 1024 * 1024);
        if size > cap {
            return None;
        }
        let jobs = uploads.join("session_audio").join("_jobs");
        std::fs::create_dir_all(&jobs).ok()?;
        let dest = jobs.join(format!("{:032x}{ext}", rand::random::<u128>()));
        let mut out = std::fs::File::create(&dest).ok()?;
        for part in &parts {
            if std::io::copy(&mut std::fs::File::open(part).ok()?, &mut out).is_err() {
                let _ = std::fs::remove_file(&dest);
                return None;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        (filename, dest, true)
    };
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_recap".into())), ("filename", Sql::Text(filename)),
        ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)), ("attachment_url", Sql::Text(String::new())),
        ("status", Sql::Text("pending".into())), ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("think", Sql::Integer(think as i64)),
        ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("review_before_summary", Sql::Integer(review as i64)),
        ("audio_path", Sql::Text(path.to_string_lossy().to_string())), ("delete_after", Sql::Integer(delete_after as i64))])
}

/// `POST /api/sessions/ai/audio-jobs/from-clip` and `/complete`: {job_id}, the recording transcribed and recapped here
pub async fn audio_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || audio_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_audio_job_pub(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(crate) fn start_audio_job_pub(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_audio_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for a session_recap with a recording: the transcribe phase (checkpointed, resumed), then the recap; the recording deleted
/// afterwards when the row says so
pub(super) async fn run_audio_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let row = tokio::task::spawn_blocking(move || -> Option<_> {
        let db = crate::writes::open(&c)?;
        db.query_row("SELECT audio_path, delete_after, transcript, checkpoint_json, purpose, review_before_summary FROM audio_jobs WHERE id = ?1", [id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?))).ok()
    }).await.ok().flatten();
    let Some((audio, delete_after, transcript, checkpoint, purpose, review)) = row else { return };
    // "choose the model and summary settings after transcribing": stop at "transcribed" once the speech-to-text is done
    let review_first = review.unwrap_or(0) != 0 && purpose.as_deref() == Some("session_recap");
    let audio = audio.filter(|a| !a.is_empty()).map(std::path::PathBuf::from);
    let checkpoint = checkpoint.filter(|c| !c.is_empty()).and_then(|c| serde_json::from_str::<Value>(&c).ok());
    let in_transcribe = checkpoint.as_ref().and_then(|c| c.get("phase")).and_then(|p| p.as_str()) == Some("transcribe");
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok();
    };
    let remove_audio = || if delete_after.unwrap_or(0) != 0 { if let Some(a) = &audio { let _ = std::fs::remove_file(a); } };
    if transcript.as_deref().unwrap_or("").is_empty() || in_transcribe {
        write(vec![("status", Sql::Text("transcribing".into())), ("run_started_at", Sql::Text(crate::orm::now_stamp())), ("finished_at", Sql::Null)]);
        let c = cfg.clone();
        // the backend, and the language/vocabulary options of the job's world (sent only where the Studio probe showed they are accepted)
        let model = crate::stt::stt_model(&cfg);
        let m2 = model.clone();
        let got = tokio::task::spawn_blocking(move || crate::writes::open(&c).and_then(|db| {
            let b = backend(&db)?;
            let wid: i64 = db.query_row("SELECT COALESCE(world_id, 0) FROM audio_jobs WHERE id = ?1", [id], |r| r.get(0)).unwrap_or(0);
            let mut opts = crate::mic::options_for(&db, wid, &m2, None);
            opts.verbose = false;
            Some((b, opts))
        })).await.ok().flatten();
        let b = got.as_ref().map(|g| g.0.clone());
        let stt_opts = got.map(|g| g.1).unwrap_or_default();
        let Some(b) = b else {
            write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text("STT backend is set to Unsloth but no UNSLOTH_API_KEY is configured (Settings → System).".into())),
                ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]);
            remove_audio();
            return;
        };
        let path = audio.clone().unwrap_or_default();
        let progress = |cur: usize, total: usize| write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]);
        let save = |state: Value| {
            let text = state.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
            write(vec![("checkpoint_json", Sql::Text(nd_render::py_dumps(&state))), ("transcript", Sql::Text(text))]);
        };
        let resume = checkpoint.as_ref().filter(|_| in_transcribe);
        match crate::stt::transcribe_with(&b, &path, &model, resume, &progress, &save, &stt_opts).await {
            Err(e) => {
                let mut f = vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e.message)), ("finished_at", Sql::Text(crate::orm::now_stamp())),
                    ("checkpoint_json", Sql::Text(String::new()))];
                if !e.partial.is_empty() {
                    f.push(("transcript", Sql::Text(e.partial)));
                }
                write(f);
                remove_audio();
                return;
            }
            Ok(t) if t.is_empty() => {
                write(vec![("status", Sql::Text("error".into())), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new())),
                    ("error", Sql::Text("Speech-to-text finished this clip but found no speech in it — check the recording actually captured audio.".into()))]);
                remove_audio();
                return;
            }
            Ok(t) => write(vec![("transcript", Sql::Text(t)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null), ("checkpoint_json", Sql::Text(String::new()))]),
        }
        if review_first {
            write(vec![("status", Sql::Text("transcribed".into())), ("finished_at", Sql::Text(crate::orm::now_stamp()))]);
            remove_audio();
            return;
        }
    }
    if purpose.as_deref() == Some("attachment") {
        // purpose="attachment" only transcribes: done now, no summarization afterwards
        write(vec![("status", Sql::Text("done".into())), ("finished_at", Sql::Text(crate::orm::now_stamp()))]);
        remove_audio();
        return;
    }
    text_recap_body(id).await;
    remove_audio();
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn an_expanded_recap_budget_counts_its_own_room_and_the_first_try_does_not() {
        let mut b = Backend { scheme: "http", host: "127.0.0.1:1".into(), base_path: String::new(), key: "k".into(), model: "qwen-test".into(), options: Map::new(),
                              per_model: Map::new(), thinking_effort: String::new(), context_tokens: 131_072 };
        b.options.insert("num_predict".into(), json!(1000));
        let expanded = transcript_options(&b, true, true);
        assert_eq!((expanded["num_predict"].as_i64(), expanded.get("_roomed")), (Some(1000 + 12288), Some(&json!(true))));
        let first = transcript_options(&b, true, false);
        assert_eq!((first["num_predict"].as_i64(), first.get("_roomed")), (Some(1000), None));
    }

    #[tokio::test]
    async fn an_expanded_condense_request_carries_the_budget_once() {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let s2 = seen.clone();
        let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let s = s2.clone();
            async move {
                s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                json!({"choices": [{"message": {"content": "short"}, "finish_reason": "stop"}]}).to_string()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut b = Backend { scheme: "http", host: format!("127.0.0.1:{}", listener.local_addr().unwrap().port()), base_path: String::new(), key: "k".into(), model: "qwen-test".into(),
                              options: Map::new(), per_model: Map::new(), thinking_effort: String::new(), context_tokens: 131_072 };
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        b.options.insert("num_predict".into(), json!(1000));
        condense(&b, "A long recap.", "qwen-test", true, "", None, None, "", true, "guideline").await;
        assert_eq!(seen.lock().unwrap()[0]["max_tokens"].as_i64(), Some(1000 + 12288));
    }
}
