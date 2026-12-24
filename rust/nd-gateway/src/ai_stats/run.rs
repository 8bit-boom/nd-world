//! One entity's stats run (plan D6, D8): a detached task that reads the entity, asks the model for a draft,
//! checks it, and leaves it as a draft that nothing has applied. Closing the page does not lose it; a restart
//! marks it interrupted so the GM can start it again.

use super::check::{self, WorldStats};
use super::context::{self, Opts};
use super::{format, prompt};
use crate::config::Config;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// How many runs are kept per entity (the oldest finished ones go first).
const KEEP: i64 = 120;

pub fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_stat_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            bulk_id INTEGER NOT NULL DEFAULT 0,
            client_key TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            phase TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            options_json TEXT NOT NULL DEFAULT '{}',
            target_json TEXT NOT NULL DEFAULT '{}',
            evidence_json TEXT NOT NULL DEFAULT '[]',
            messages_json TEXT NOT NULL DEFAULT '[]',
            drafts_json TEXT NOT NULL DEFAULT '[]',
            ask_id INTEGER NOT NULL DEFAULT 0,
            asks INTEGER NOT NULL DEFAULT 0,
            media_note TEXT NOT NULL DEFAULT '',
            error TEXT NOT NULL DEFAULT '',
            created_by INTEGER NOT NULL DEFAULT 0,
            lang TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_ai_stat_runs_entity ON ai_stat_runs(entity_id, status);
         CREATE UNIQUE INDEX IF NOT EXISTS ux_ai_stat_runs_key ON ai_stat_runs(entity_id, client_key) WHERE client_key <> '';",
    )
    .is_ok()
        && add_column(db, "attempts_json", "TEXT NOT NULL DEFAULT '{}'")
        && add_column(db, "staged_change_id", "INTEGER NOT NULL DEFAULT 0")
}

/// A column added after the table first shipped (what each try of a build got back; the change a draft was staged as).
fn add_column(db: &Connection, name: &str, decl: &str) -> bool {
    let has = db.prepare("PRAGMA table_info(ai_stat_runs)").ok().and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1)).ok().map(|rows| rows.flatten().any(|c| c == name))).unwrap_or(false);
    has || db.execute(&format!("ALTER TABLE ai_stat_runs ADD COLUMN {name} {decl}"), []).is_ok()
}

fn opts_from(input: &Value) -> Opts {
    let take = |k: &str, n: usize| input.get(k).and_then(Value::as_str).unwrap_or("").chars().take(n).collect::<String>();
    Opts {
        tier: take("tier", 60),
        power: take("power", 60),
        role: take("role", 60),
        party_size: input.get("party_size").and_then(Value::as_i64).unwrap_or(0).clamp(0, 12),
        instruction: take("instruction", 1500),
        variants: input.get("variants").and_then(Value::as_i64).unwrap_or(1).clamp(1, 3) as usize,
        hints: input.get("hints").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|h| h.chars().take(40).collect()).take(3).collect()).unwrap_or_default(),
        read_media: input.get("read_media").and_then(Value::as_bool).unwrap_or(false),
        use_template: input.get("use_template").and_then(Value::as_i64).filter(|t| *t > 0),
        think: take("think", 24),
        window: input.get("window").and_then(Value::as_i64).unwrap_or(0).clamp(0, 65_536),
    }
}

fn row_status(db: &Connection, rid: i64) -> String {
    db.query_row("SELECT status FROM ai_stat_runs WHERE id=?1", params![rid], |r| r.get(0)).unwrap_or_default()
}

/// Has the GM stopped it (or has the server moved on without it)? The task checks this between its steps,
/// because a model call in flight cannot be cut from here.
fn stopped(db: &Connection, rid: i64) -> bool {
    !matches!(row_status(db, rid).as_str(), "running" | "waiting")
}

fn set(db: &Connection, rid: i64, phase: &str, note: &str, drafts: Option<&Value>) {
    let _ = db.execute(
        "UPDATE ai_stat_runs SET phase=?1, note=?2, drafts_json=COALESCE(?3, drafts_json), updated_at=?4 WHERE id=?5",
        params![phase, note, drafts.map(|d| d.to_string()), now_secs(), rid],
    );
}

/// Stage one draft of a run as a change. `pid` 0 means the world's "AI stats (drafts)" project; the agent
/// stages into its own project so the GM reviews it where the rest of the job's drafts are. `edits` re-merges
/// the GM's own changes to a build before it is staged (the same checks run again on it).
pub fn stage(db: &Connection, wid: i64, pid: i64, rid: i64, n: i64, edits: Option<&Value>) -> Result<Value, (u16, String)> {
    let Some((entity_id, drafts)) = db.query_row("SELECT entity_id, drafts_json FROM ai_stat_runs WHERE id=?1 AND world_id=?2", params![rid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).ok() else {
        return Err((404, "No such run in this world".into()));
    };
    let all: Vec<Value> = serde_json::from_str::<Value>(&drafts).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let Some(draft) = all.iter().find(|d| d.get("n").and_then(Value::as_i64) == Some(n)).cloned() else {
        return Err((400, "No such build in this run".into()));
    };
    if draft["state"] != json!("ready") {
        return Err((400, "That build did not come back usable".into()));
    }
    let entity = entity_row(db, wid, entity_id).ok_or((404, "No such entity in this world".to_string()))?;
    let target = format::target_for(db, wid, &entity, draft["built"]["template_id"].as_i64().filter(|t| *t > 0));
    let mut draft = draft;
    if let Some(e) = edits {
        if let Some(o) = draft.as_object_mut() {
            if let Some(f) = e.get("fields") {
                o.insert("fields".into(), f.clone());
            }
            if let Some(s) = e.get("section_md") {
                o.insert("sections".into(), json!([{"title": "Statistics", "markdown": s}]));
            }
        }
    }
    let built = format::build(&target, &entity, &draft);
    let title = format!("Stats: {} ({})", entity.get("name").and_then(Value::as_str).unwrap_or(""), draft["label"].as_str().unwrap_or(""));
    let input = json!({
        "kind": "entity_stats", "action": "update", "ref": entity_id.to_string(), "title": title,
        "operation_id": format!("stats-{rid}-{n}"),
        "payload": {"body": built.body, "custom_fields": Value::Object(built.custom_fields), "template_id": built.template_id, "section_md": built.section_md, "flags": draft.get("flags").cloned().unwrap_or(json!([]))},
        "checks": draft.get("checks").cloned().unwrap_or(json!([]))
    });
    let pid = if pid > 0 { pid } else { crate::world_workbench::stats_project(db, wid).ok_or((500, "Could not prepare the drafts project".to_string()))? };
    let out = crate::world_workbench::stage_change_in(db, wid, pid, &input).map_err(|(s, m)| (s.as_u16(), m))?;
    let changes = out.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    let want = format!("stats-{rid}-{n}");
    let cid = changes.iter().find(|c| c["operation_id"].as_str() == Some(want.as_str())).or_else(|| changes.last()).and_then(|c| c["id"].as_i64()).ok_or((500, "The draft was staged but not listed".to_string()))?;
    let _ = db.execute("UPDATE ai_stat_runs SET staged_change_id=?1, updated_at=?2 WHERE id=?3", params![cid, now_secs(), rid]);
    Ok(json!({"ok": true, "change_id": cid, "project_id": pid, "run_id": rid, "staged": out}))
}

/// Run one build for one entity, wait for it, and stage it in `pid` (0 = the world's drafts project). This is
/// what the agent's `make_stats` action uses: it needs the draft inside its own loop, so the waiting happens
/// here rather than in a second task. Err carries the run id too, so a run that stopped to ask the GM can
/// still be opened from the list that called it.
pub async fn build_and_stage(cfg: &Config, wid: i64, pid: i64, entity_id: i64, args: &Value) -> Result<(i64, String), (String, i64)> {
    let db = crate::writes::open(cfg).ok_or_else(|| ("The database is unavailable".to_string(), 0))?;
    let mut input = args.clone();
    input["variants"] = json!(1);
    input["read_media"] = json!(input.get("read_media").and_then(Value::as_bool).unwrap_or(false));
    let rid = start(cfg, &db, wid, 0, entity_id, &input, "").map_err(|(_, m)| (m, 0))?;
    for _ in 0..240 {
        let (status, drafts) = db.query_row("SELECT status, drafts_json FROM ai_stat_runs WHERE id=?1", params![rid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap_or_default();
        match status.as_str() {
            "done" => {
                let first = serde_json::from_str::<Value>(&drafts).ok().and_then(|v| v.as_array().and_then(|a| a.first().cloned())).unwrap_or(json!({}));
                let n = first.get("n").and_then(Value::as_i64).unwrap_or(1);
                let label = first.get("label").and_then(Value::as_str).unwrap_or("stats").to_string();
                let out = stage(&db, wid, pid, rid, n, None).map_err(|(_, m)| (m, rid))?;
                return Ok((out["change_id"].as_i64().unwrap_or(0), label));
            }
            "waiting" => return Err(("The GM must choose first".into(), rid)),
            "error" | "cancelled" | "interrupted" => {
                let why: String = db.query_row("SELECT error FROM ai_stat_runs WHERE id=?1", params![rid], |r| r.get(0)).unwrap_or_default();
                return Err((if why.is_empty() { format!("The draft run ended ({status})") } else { format!("The draft run ended ({status}): {why}") }, rid));
            }
            _ => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
        }
    }
    Err(("The draft did not finish in time".into(), rid))
}

/// `POST /api/entities/{id}/ai-stats`. Err is (status, reason). The same `client_key` returns the run it
/// already started, so a retry after a dropped connection does not ask the GPU twice.
pub fn start(cfg: &Config, db: &Connection, wid: i64, user_id: i64, entity_id: i64, input: &Value, lang: &str) -> Result<i64, (u16, String)> {
    if !ensure_tables(db) {
        return Err((500, "Could not prepare the stats tables".into()));
    }
    if db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![entity_id, wid], |_| Ok(())).is_err() {
        return Err((404, "No such entity in this world".into()));
    }
    let key = input.get("client_key").and_then(Value::as_str).unwrap_or("").chars().take(64).collect::<String>();
    if !key.is_empty() {
        if let Some(rid) = db.query_row("SELECT id FROM ai_stat_runs WHERE entity_id=?1 AND client_key=?2", params![entity_id, key], |r| r.get(0)).optional().unwrap_or(None) {
            return Ok(rid);
        }
    }
    if db.query_row("SELECT 1 FROM ai_stat_runs WHERE entity_id=?1 AND status IN ('running','waiting')", params![entity_id], |_| Ok(())).is_ok() {
        return Err((409, "A draft for this entity is already being written".into()));
    }
    if crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let opts = opts_from(input);
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_stat_runs (world_id, entity_id, client_key, status, phase, note, options_json, created_by, lang, created_at, updated_at) VALUES (?1,?2,?3,'running','context','Reading the entity…',?4,?5,?6,?7,?7)",
        params![wid, entity_id, key, serde_json::to_string(&opts).unwrap_or_default(), user_id, lang, now],
    ).map_err(|_| (500, "Could not start the run".to_string()))?;
    let rid = db.last_insert_rowid();
    let _ = db.execute("DELETE FROM ai_stat_runs WHERE entity_id=?1 AND status NOT IN ('running','waiting') AND id NOT IN (SELECT id FROM ai_stat_runs WHERE entity_id=?1 ORDER BY created_at DESC LIMIT ?2)", params![entity_id, KEEP]);
    spawn(cfg.clone(), wid, rid, None);
    Ok(rid)
}

/// The run goes on its own worker, so it does not depend on the request that started it or on a tokio
/// runtime the caller may not have.
fn spawn(cfg: Config, wid: i64, rid: i64, redo: Option<(usize, u8)>) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(async move { run(cfg, wid, rid, redo).await });
        }
    });
}

/// "Try again" on one build of a finished run: only that build is asked for again, and the ladder starts at plain mode (the structured-output option
/// is what most often fails on a real server). The other builds stay as they are.
pub fn retry(cfg: &Config, db: &Connection, wid: i64, rid: i64, n: i64) -> Result<(), (u16, String)> {
    let Some((status, entity_id, opts)) = db.query_row("SELECT status, entity_id, options_json FROM ai_stat_runs WHERE id=?1 AND world_id=?2", params![rid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))).ok() else {
        return Err((404, "No such run in this world".into()));
    };
    if matches!(status.as_str(), "running" | "waiting") {
        return Err((409, "This run is still going".into()));
    }
    if db.query_row("SELECT 1 FROM ai_stat_runs WHERE entity_id=?1 AND status IN ('running','waiting') AND id<>?2", params![entity_id, rid], |_| Ok(())).is_ok() {
        return Err((409, "A draft for this entity is already being written".into()));
    }
    let builds = serde_json::from_str::<Opts>(&opts).map(|o| o.variants.max(1)).unwrap_or(1) as i64;
    if n < 1 || n > builds {
        return Err((400, "No such build in this run".into()));
    }
    if crate::ai::backend(db).is_none() {
        return Err((400, "The AI is not set up: choose a model in Settings first".into()));
    }
    let _ = db.execute("UPDATE ai_stat_runs SET status='running', phase='writing', note='Asking again…', error='', updated_at=?1 WHERE id=?2", params![now_secs(), rid]);
    spawn(cfg.clone(), wid, rid, Some((n as usize, 2)));
    Ok(())
}

/// Answering the question a run asked: the answer is added to its saved conversation and it carries on.
pub fn resume(cfg: &Config, db: &Connection, wid: i64, rid: i64, answer: String) {
    let _ = db.execute("UPDATE ai_stat_runs SET status='running', phase='writing', note='Going on with the answer…', ask_id=0, asks=asks+1, updated_at=?1 WHERE id=?2 AND world_id=?3", params![now_secs(), rid, wid]);
    let _ = db.execute("UPDATE ai_stat_runs SET messages_json=?1 WHERE id=?2", params![json!([{"role": "user", "content": answer}]).to_string(), rid]);
    spawn(cfg.clone(), wid, rid, None);
}

async fn run(cfg: Config, wid: i64, rid: i64, redo: Option<(usize, u8)>) {
    let Some(db) = crate::writes::open(&cfg) else { return };
    let (entity_id, oblob, lang, mblob) = match db.query_row("SELECT entity_id, options_json, lang, messages_json FROM ai_stat_runs WHERE id=?1 AND world_id=?2", params![rid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))) {
        Ok(v) => v,
        Err(_) => return,
    };
    // what the GM answered since the run asked (usually one message)
    let prior: Vec<Value> = serde_json::from_str::<Value>(&mblob).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    if stopped(&db, rid) {
        return;
    }
    let opts: Opts = serde_json::from_str(&oblob).unwrap_or_default();
    let entity = match entity_row(&db, wid, entity_id) { Some(e) => e, None => return };
    let target = format::target_for(&db, wid, &entity, opts.use_template);
    let mut ctx = match context::gather(&db, wid, entity_id, &opts) { Ok(c) => c, Err(_) => return };
    let evidence: Vec<Value> = ctx.rules.iter().chain(ctx.examples.iter()).chain(ctx.data.iter()).chain(ctx.media.iter())
        .map(|p| json!({"id": p.id, "kind": p.kind, "title": p.title, "excerpt": p.text.chars().take(400).collect::<String>(), "url": p.url})).collect();
    let _ = db.execute("UPDATE ai_stat_runs SET evidence_json=?1, target_json=?2, phase='writing', note='Asking the model…', updated_at=?3 WHERE id=?4", params![serde_json::to_string(&evidence).unwrap_or_default(), target_json(&target), now_secs(), rid]);

    let (backend, model) = match crate::ai::backend(&db) {
        Some(b) => {
            let m = crate::ai::resolve_model(&b, "").await.0;
            (b, m)
        }
        None => {
            let _ = db.execute("UPDATE ai_stat_runs SET status='error', error='The AI is not set up: choose a model in Settings first', updated_at=?1 WHERE id=?2", params![now_secs(), rid]);
            return;
        }
    };
    if opts.read_media {
        context::complete(&cfg, &backend, &model, wid, &mut ctx, &opts).await;
        let _ = db.execute("UPDATE ai_stat_runs SET media_note=?1 WHERE id=?2", params![ctx.media_note, rid]);
    }
    if stopped(&db, rid) {
        return;
    }
    let caps: String = ctx.rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>().join("\n");
    let world: WorldStats = check::world_stats(&db, wid, entity.get("kind").and_then(Value::as_str).unwrap_or(""));
    let builds = opts.variants.max(1);
    // a run of one build may stop and ask (at most twice): only then does the schema offer the questions as an answer
    let may_ask = builds == 1 && db.query_row("SELECT asks FROM ai_stat_runs WHERE id=?1", params![rid], |r| r.get::<_, i64>(0)).unwrap_or(0) < 2;
    let ask_schema: Option<Value> = if may_ask { serde_json::from_str(crate::world_workbench::ask::ASK_SCHEMA).ok() } else { None };
    let schema = prompt::schema(&target, ask_schema.as_ref());
    let fields: Vec<(String, String)> = match &target.mode {
        format::Mode::Fields { fields, .. } => fields.iter().map(|f| (f.id.clone(), f.label.clone())).collect(),
        _ => Vec::new(),
    };
    // what the GM answered since the run asked (usually one message) goes into the same user message as the task: one user turn, whatever the chat template
    let prior_text: String = prior.iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>().join("\n\n");
    let window = context::window_for(opts.window);
    let level = super::answer::level_for(&backend, &model, &opts.think);
    // a re-run of one build keeps the others as they are
    let mut drafts: Vec<Value> = Vec::new();
    let mut attempts_all: Map<String, Value> = Map::new();
    if redo.is_some() {
        if let Ok((d, a)) = db.query_row("SELECT drafts_json, attempts_json FROM ai_stat_runs WHERE id=?1", params![rid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            drafts = serde_json::from_str::<Value>(&d).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().into_iter().filter(|x| x.get("n").is_some()).collect();
            attempts_all = serde_json::from_str::<Value>(&a).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        }
    }
    for k in 1..=builds {
        if stopped(&db, rid) {
            return;
        }
        if redo.is_some_and(|(n, _)| n != k) {
            continue;
        }
        let earlier: Vec<Value> = drafts.iter().filter(|d| d.get("n").and_then(Value::as_u64).is_some_and(|n| (n as usize) < k)).cloned().collect();
        let compose = |ctx: &context::Ctx| -> String {
            let mut u = prompt::user_message(ctx, &opts, &target, k, builds, &earlier, builds == 1);
            if !prior_text.trim().is_empty() {
                u.push_str("\n\n");
                u.push_str(prior_text.trim());
            }
            u
        };
        // the prompt must leave room for the answer and its thinking: evidence goes before the answer is squeezed (examples, then the catalog, pictures, rules)
        let need = super::answer::json_need(fields.len()) + super::answer::think_room(level);
        let allowed = (window - super::answer::MARGIN - need.min(window * 7 / 10)).max(1_024);
        let mut user = compose(&ctx);
        let mut shrunk = false;
        for _ in 0..60 {
            if crate::long_io::est(&user) + crate::long_io::est(prompt::STATS_SYSTEM) <= allowed {
                break;
            }
            if ctx.examples.pop().is_some() || ctx.data.pop().is_some() || ctx.media.pop().is_some() {
            } else if ctx.rules.len() > 1 {
                ctx.rules.truncate((ctx.rules.len() + 1) / 2);
            } else if let Some(r) = ctx.rules.first_mut() {
                let keep = r.text.chars().count() / 2;
                if keep < 200 {
                    break;
                }
                r.text = r.text.chars().take(keep).collect();
            } else {
                break;
            }
            shrunk = true;
            user = compose(&ctx);
        }
        if shrunk {
            let evidence: Vec<Value> = ctx.rules.iter().chain(ctx.examples.iter()).chain(ctx.data.iter()).chain(ctx.media.iter())
                .map(|p| json!({"id": p.id, "kind": p.kind, "title": p.title, "excerpt": p.text.chars().take(400).collect::<String>(), "url": p.url})).collect();
            let _ = db.execute("UPDATE ai_stat_runs SET evidence_json=?1 WHERE id=?2", params![serde_json::to_string(&evidence).unwrap_or_default(), rid]);
        }
        let prompt_tokens = crate::long_io::est(&user) + crate::long_io::est(prompt::STATS_SYSTEM) + 60;
        let ask = super::answer::Ask {
            backend: &backend, model: &model, system: prompt::STATS_SYSTEM, user: &user, schema: &schema, fields: fields.clone(),
            think: &opts.think, window, prompt_tokens, temperature: (0.3 + 0.25 * (k - 1) as f64).min(1.0),
            start_try: redo.map(|(_, t)| t).unwrap_or(1), kit: None,
        };
        let note_prefix = if builds > 1 { format!("Build {k} of {builds}: ") } else { String::new() };
        let ans = super::answer::ask_build(&ask, &|_, words| {
            set(&db, rid, "writing", &format!("{note_prefix}{words}"), None);
            !stopped(&db, rid)
        }).await;
        if stopped(&db, rid) {
            return;
        }
        attempts_all.insert(k.to_string(), json!(ans.attempts));
        let _ = db.execute("UPDATE ai_stat_runs SET attempts_json=?1 WHERE id=?2", params![Value::Object(attempts_all.clone()).to_string(), rid]);
        let Some(mut d) = ans.draft.clone() else {
            let f = ans.failure.clone().unwrap_or(super::answer::Failure { code: "empty", text: "The model did not answer".into(), hint: String::new() });
            let raw = ans.attempts.iter().rev().filter_map(|a| a.get("raw").and_then(Value::as_str)).find(|r| !r.is_empty()).unwrap_or("").chars().take(600).collect::<String>();
            put(&mut drafts, json!({"n": k, "label": format!("Build {k}"), "state": "error", "error": f.text, "error_code": f.code, "hint": f.hint, "raw": raw}));
            set(&db, rid, "writing", &format!("Build {k} failed"), Some(&json!(drafts)));
            continue;
        };
        // the model may stop and ask the GM instead of guessing (only when a single build was asked for)
        let asked = d.get("ask").filter(|a| a.is_object()).cloned();
        d.as_object_mut().map(|o| o.remove("ask"));
        if builds == 1 && asked.is_some() && db.query_row("SELECT asks FROM ai_stat_runs WHERE id=?1", params![rid], |r| r.get::<_, i64>(0)).unwrap_or(0) < 2 {
            if let Some(v) = asked.as_ref().and_then(|a| super::super::world_workbench::ask::normalize(a).ok()).map(|a| a.to_value()) {
                if v.get("questions").and_then(Value::as_array).map(|q| !q.is_empty()).unwrap_or(false) {
                    let mut with_id = v.clone();
                    let _ = db.execute("INSERT INTO ai_asks (world_id, origin, entity_id, run_id, round, status, preface, questions_json, created_at) VALUES (?1,'stats',?2,?3,1,'waiting','',?4,?5)", params![wid, entity_id, rid, v.to_string(), now_secs()]);
                    let aid = db.last_insert_rowid();
                    with_id["id"] = json!(aid);
                    let _ = db.execute("UPDATE ai_stat_runs SET status='waiting', phase='writing', note='The GM must choose first', ask_id=?1, drafts_json=?2, updated_at=?3 WHERE id=?4", params![aid, json!([{"ask": with_id}]).to_string(), now_secs(), rid]);
                    return;
                }
            }
        }
        if d.get("label").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
            d["label"] = json!(format!("Build {k}"));
        }
        let built = format::build(&target, &entity, &d);
        let flags = check::check(&built, &d, &target, &ctx, &world, &check::caps_from_rules(&caps));
        let mut flag_values: Vec<Value> = flags.iter().map(|f| json!({"field": f.field, "level": f.level, "code": f.code, "message": f.message})).collect();
        if ans.cut {
            flag_values.insert(0, json!({"field": "", "level": "warn", "code": "cut_short", "message": "The model's answer was cut off (it ran out of room), so this draft may be missing values. Check it, or press Try again."}));
        }
        if ans.via > 1 {
            flag_values.push(json!({"field": "", "level": "info", "code": "fallback_mode", "message": format!("Written in {} mode (try {}): the model did not manage the structured format on the first try.", if ans.via == 2 { "plain-JSON" } else { "plain-list" }, ans.via)}));
        }
        d["state"] = json!("ready");
        d["n"] = json!(k);
        d["cut"] = json!(ans.cut);
        d["via"] = json!({"try": ans.via, "mode": ans.mode});
        d["summary"] = json!(built.section_md.chars().take(200).collect::<String>());
        d["built"] = json!({"body": built.body, "custom_fields": Value::Object(built.custom_fields.clone()), "template_id": built.template_id, "section_md": built.section_md, "warnings": built.warnings});
        d["flags"] = json!(flag_values);
        put(&mut drafts, d);
        set(&db, rid, "checking", &format!("Build {k} of {builds} is ready"), Some(&json!(drafts)));
    }
    let any = drafts.iter().any(|d| d["state"] == json!("ready"));
    let why = drafts.iter().find(|d| d["state"] == json!("error")).and_then(|d| d["error"].as_str()).unwrap_or("The model did not answer with a usable draft").to_string();
    let _ = db.execute(
        "UPDATE ai_stat_runs SET status=?1, phase='done', note=?2, drafts_json=?3, error=?4, updated_at=?5 WHERE id=?6",
        params![if any { "done" } else { "error" }, if any { "Drafts ready — nothing has been changed yet" } else { "No draft came back" }, serde_json::to_string(&drafts).unwrap_or_default(), if any { "" } else { why.as_str() }, now_secs(), rid],
    );
    let _ = lang;
}

/// Put a build into the list in its place (a re-run replaces the build of the same number).
fn put(drafts: &mut Vec<Value>, d: Value) {
    let n = d.get("n").and_then(Value::as_i64);
    match drafts.iter().position(|x| x.get("n").and_then(Value::as_i64) == n) {
        Some(i) => drafts[i] = d,
        None => drafts.push(d),
    }
    drafts.sort_by_key(|x| x.get("n").and_then(Value::as_i64).unwrap_or(0));
}

fn entity_row(db: &Connection, wid: i64, entity_id: i64) -> Option<Map<String, Value>> {
    db.query_row(
        "SELECT id, name, kind, COALESCE(subtype,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2",
        params![entity_id, wid],
        |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "subtype": r.get::<_, String>(3)?, "summary": r.get::<_, String>(4)?, "body": r.get::<_, String>(5)?, "template_id": r.get::<_, i64>(6)?, "custom_fields_json": r.get::<_, String>(7)?})),
    )
    .ok()
    .and_then(|v| v.as_object().cloned())
}

fn target_json(t: &format::Target) -> String {
    json!({"mode": match &t.mode { format::Mode::Fields { template_id, fields } => json!({"fields_for": template_id, "count": fields.len()}), format::Mode::Attributes => json!("attributes"), format::Mode::Section => json!("section") }, "heading": t.heading, "describe": t.describe()}).to_string()
}

/// The model's answer, taken out of a fence or of surrounding prose and repaired the way `answer::parse_lenient` does (also used by the Workbench's
/// `stats` block).
pub(crate) fn parse_object(raw: &str) -> Option<Value> {
    super::answer::parse_object(raw)
}

/// `GET /api/ai-stats/runs/{rid}` — the drafts, the evidence, the question if it is waiting.
pub fn view(db: &Connection, wid: i64, rid: i64) -> Option<Value> {
    let r = db.query_row(
        "SELECT entity_id, status, phase, note, drafts_json, ask_id, evidence_json, media_note, error, options_json, target_json, attempts_json FROM ai_stat_runs WHERE id=?1 AND world_id=?2",
        params![rid, wid],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?, r.get::<_, String>(6)?, r.get::<_, String>(7)?, r.get::<_, String>(8)?, r.get::<_, String>(9)?, r.get::<_, String>(10)?, r.get::<_, String>(11)?)),
    ).ok()?;
    Some(json!({
        "ok": true, "id": rid, "entity_id": r.0, "status": r.1, "phase": r.2, "note": r.3,
        "drafts": drafts_view(db, wid, r.0, &r.4),
        "ask": super::super::world_workbench::ask::saved(db, r.5),
        "evidence": serde_json::from_str::<Value>(&r.6).unwrap_or(json!([])),
        "media_note": r.7, "error": r.8,
        "options": serde_json::from_str::<Value>(&r.9).unwrap_or(json!({})),
        "target": serde_json::from_str::<Value>(&r.10).unwrap_or(json!(null)),
        // what each try of each build got back (GM-only, like the whole run): the dialog's "What the model said"
        "attempts": serde_json::from_str::<Value>(&r.11).unwrap_or(json!({})),
    }))
}

/// What the entity page opens with: the target, the stats that are there now, what is waiting to be read.
pub fn panel(db: &Connection, wid: i64, entity_id: i64, use_template: Option<i64>) -> Option<Value> {
    let entity = entity_row(db, wid, entity_id)?;
    let target = format::target_for(db, wid, &entity, use_template);
    let fields_text = entity_fields_text(db, &entity);
    let section = super::format::find_section(entity.get("body").and_then(Value::as_str).unwrap_or(""), &["Stats", "Stat block", "Statistics", "Attributes"]).map(|r| entity.get("body").and_then(Value::as_str).unwrap_or("")[r].to_string()).unwrap_or_default();
    let mut pending = 0usize;
    let mut read = 0usize;
    for (_, st) in crate::world_workbench::media::entity_media(db, wid, entity_id) {
        match st {
            crate::world_workbench::media::State::Read { .. } => read += 1,
            crate::world_workbench::media::State::Pending => pending += 1,
            _ => {}
        }
    }
    let latest: Option<i64> = db.query_row("SELECT id FROM ai_stat_runs WHERE entity_id=?1 ORDER BY created_at DESC LIMIT 1", params![entity_id], |r| r.get(0)).ok();
    Some(json!({
        "ok": true,
        "entity": {"id": entity.get("id"), "name": entity.get("name"), "kind": entity.get("kind"), "subtype": entity.get("subtype")},
        "target": target_json(&target),
        "current": {"fields_text": fields_text, "section_md": section},
        "media": {"read": read, "pending": pending},
        "latest_run": latest,
    }))
}

fn entity_fields_text(db: &Connection, entity: &Map<String, Value>) -> String {
    crate::entity_fields::entity_fields_text(db, entity.get("template_id").and_then(Value::as_i64).unwrap_or(0), entity.get("custom_fields_json").and_then(Value::as_str).unwrap_or("{}"))
}

pub fn cancel(db: &Connection, wid: i64, rid: i64) -> bool {
    db.execute("UPDATE ai_stat_runs SET status='cancelled', note='Stopped', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('running','waiting')", params![now_secs(), rid, wid]).unwrap_or(0) > 0
}

/// A run that was writing when the server stopped did not finish. A `waiting` one is left alone: it waits for
/// the GM, not for the process.
pub fn sweep(db: &Connection) -> usize {
    db.execute("UPDATE ai_stat_runs SET status='interrupted', error='The server restarted while this draft was being written. Start it again.', updated_at=?1 WHERE status='running'", params![now_secs()]).unwrap_or(0)
}

/// The drafts with a before/after diff of the body against the entity as it is now, so the dialog shows what
/// Apply would change without staging anything first.
fn drafts_view(db: &Connection, wid: i64, entity_id: i64, blob: &str) -> Value {
    let list = serde_json::from_str::<Value>(blob).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let now = entity_row(db, wid, entity_id).and_then(|e| e.get("body").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    Value::Array(list.into_iter().map(|mut d| {
        if let Some(b) = d.get("built").cloned() {
            let after = b.get("body").and_then(Value::as_str).unwrap_or("").to_string();
            if after != now {
                let (lines, added, removed, cut) = crate::entity_history::compact_diff(&crate::entity_history::diff_lines(&now, &after), 2);
                d["diff"] = json!({"body": lines, "added": added, "removed": removed, "cut": cut});
            }
        }
        d
    }).collect())
}
