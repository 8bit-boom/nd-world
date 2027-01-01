//! The AI steps of the Entities tab (docs/ENTITIES_TAB_PLAN.md, 3.3): one step at a time per draft, each a row in `ai_project_jobs` (playbook `entity_step`)
//! on its own thread, so Stop, "waiting for the chat" and the restart sweep work as for every other job and no request waits for the model. What a step brings
//! back is written in one transaction: an empty field is filled, a field with text only gets a suggestion, and a result for a draft that was deleted, made or
//! stopped meanwhile is dropped. The words and readers are in `entity_steps.rs`.
use super::entity_pictures as pictures;
use super::entity_draft::{self, Draft};
use super::entity_steps::{self as steps, Style};
use super::{agent, drafts, entity_ask, entity_ideas, light, prose};
use crate::ai::Backend;
use crate::config::Config;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

pub(crate) const PLAYBOOK: &str = "entity_step";
const MAX_WISH: usize = 500;
/// The tries a text request gets when the model says nothing
const TRIES: usize = 3;
const NOT_READY: &str = "The AI is not set up: choose a model in Settings first";

// ── is there an AI ──────────────────────────────────────────────────────────────────────────────────────────────────────

/// Does anything answer at the model server's address? A closed port is told at once, before the GM presses a button that cannot work.
fn reachable(b: &Backend) -> bool {
    use std::net::ToSocketAddrs;
    let port = if b.scheme == "https" { 443 } else { 80 };
    let with_port = if b.host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) { b.host.clone() } else { format!("{}:{port}", b.host) };
    with_port.to_socket_addrs().map(|mut a| a.any(|a| std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_millis(1_500)).is_ok())).unwrap_or(false)
}

/// `{ready, reason, tier}` for the page
pub(super) fn ai_state(db: &Connection, wid: i64, pid: i64) -> Value {
    let Some(b) = super::settings::backend_for(db, wid, pid) else { return json!({"ready": false, "reason": NOT_READY, "tier": ""}) };
    let caps = light::caps_for(&b, &b.model, Some(&light::setting_of(db, wid, pid, None)), light::window_now(&b));
    if !reachable(&b) {
        return json!({"ready": false, "reason": "The model server does not answer. Start it, or check its address in Settings.", "tier": caps.tier.name()});
    }
    json!({"ready": true, "reason": "", "tier": caps.tier.name()})
}

// ── the state of a step ─────────────────────────────────────────────────────────────────────────────────────────────────

fn job_id(d: &Draft) -> i64 {
    d.run.get("job_id").and_then(Value::as_i64).unwrap_or(0)
}

/// The step's job status together with the draft that goes with it. The draft was read a moment before the job is, and a step may end in between: then the
/// job no longer runs while that row still says "running". A step's end writes both at once, so the row is read again after a job that is not running; only
/// if it still says "running" has the job ended without its draft (a restart, a removed row). The status is read once and handed on to `run_view`: read a
/// second time, it could again be newer than the row.
pub(super) fn settle(db: &Connection, wid: i64, pid: i64, d: &Draft) -> (Option<Draft>, String) {
    if d.run.get("state").and_then(Value::as_str) != Some("running") {
        return (None, String::new());
    }
    let status = agent::job_status(db, job_id(d));
    if status == "running" {
        return (None, status);
    }
    match entity_draft::fetch(db, wid, pid, d.id) {
        // another step was started meanwhile: its own job answers for it
        Some(now) if job_id(&now) != job_id(d) => {
            let status = agent::job_status(db, job_id(&now));
            (Some(now), status)
        }
        now => (now, status),
    }
}

/// The draft's step as it really is: one recorded as running whose job is no longer running has ended some other way, and is said so
pub(super) fn run_view(cfg: &Config, db: &Connection, d: &Draft, job: &str) -> Value {
    let mut run = d.run.clone();
    if run.is_empty() {
        return json!({});
    }
    let jid = job_id(d);
    if run.get("state").and_then(Value::as_str) == Some("running") {
        match job {
            "running" => {
                let started = run.get("started").and_then(Value::as_i64).unwrap_or(0);
                run.insert("seconds".into(), json!((super::now_secs() - started).max(0)));
                run.insert("waiting".into(), json!(super::priority::is_waiting(&cfg.db_path, jid)));
            }
            "cancelled" => {
                run.insert("state".into(), json!("stopped"));
            }
            _ => {
                let why: String = db.query_row("SELECT error FROM ai_project_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or_default();
                run.insert("state".into(), json!("failed"));
                run.insert("error".into(), json!(if why.is_empty() { "Stopped by a server restart".to_string() } else { why }));
            }
        }
    }
    Value::Object(run)
}

fn running(db: &Connection, d: &Draft) -> bool {
    d.run.get("state").and_then(Value::as_str) == Some("running") && agent::job_status(db, job_id(d)) == "running"
}

/// Stop the draft's step, if one runs: its job is cancelled, so the call ends and nothing it brings is written
pub(super) fn cancel(db: &Connection, d: &Draft) {
    if d.run.get("state").and_then(Value::as_str) != Some("running") {
        return;
    }
    let _ = db.execute("UPDATE ai_project_jobs SET status='cancelled', updated_at=?1 WHERE id=?2 AND status='running' AND playbook=?3", params![super::now_secs(), job_id(d), PLAYBOOK]);
    let mut run = d.run.clone();
    run.insert("state".into(), json!("stopped"));
    let _ = db.execute("UPDATE ai_entity_drafts SET run_json=?1 WHERE id=?2", params![Value::Object(run).to_string(), d.id]);
}

/// `POST …/entity-drafts/{did}/stop`
pub(super) fn stop(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64) -> Response<Body> {
    let Some(d) = entity_draft::load(db, wid, pid, did) else { return entity_draft::missing_draft() };
    pictures::request_skip(&cfg.db_path, &format!("draft:{did}"));
    cancel(db, &d);
    match entity_draft::fetch(db, wid, pid, did) {
        Some(d) => entity_draft::answer(cfg, db, wid, pid, &d, StatusCode::OK),
        None => entity_draft::missing_draft(),
    }
}

// ── starting a step ─────────────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub(super) struct Request {
    pub wid: i64,
    pub pid: i64,
    pub did: i64,
    pub jid: i64,
    pub step: String,
    pub field: String,
    pub how: String,
    pub wish: String,
    /// the language of this step (language.rs)
    pub lang: super::language::OutLang,
}

/// Why this request cannot run on this draft
fn refuse(db: &Connection, wid: i64, d: &Draft, step: &str, field: &str, how: &str) -> Option<&'static str> {
    match step {
        "write" if how == "continue" => {
            let at = d.run.get("cut_in").and_then(Value::as_str).unwrap_or("body");
            d.text(at).trim().is_empty().then_some("There is no text to continue")
        }
        // an entity that exists is never written over as a whole
        "write" if d.target > 0 => Some("On an existing entity, ask for one field at a time"),
        "write" if how.is_empty() => ["name", "summary", "body"].iter().all(|k| d.text(k).trim().is_empty()).then_some("Write a few words about what you want to make first").filter(|_| d.idea.trim().is_empty() && entity_ask::answered_text(d).is_none()),
        "questions" => entity_ask::refuse(d, how),
        "ideas" => entity_ideas::refuse(d, how),
        "check" => ["name", "summary", "body"].iter().all(|k| d.text(k).trim().is_empty()).then_some("There is no text to check yet"),
        "field" => {
            if !steps::HOWS.contains(&how) {
                return Some("how must be suggest, improve, shorter, longer or fix");
            }
            let Some(t) = steps::target(db, wid, d, field) else { return Some("There is no AI help for this field") };
            (how != "suggest" && steps::current(d, &t.key).trim().is_empty()).then_some("The field is empty: there is nothing to change yet")
        }
        _ => Some("This step is not available"),
    }
}

/// `POST …/entity-drafts/{did}/run` `{step: questions|ideas|write|field|check, field?, how?, wish?, keep?}`: 202 and the draft; 409 while a step runs; 503 without an AI
pub(super) fn start(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>, page: &str) -> Response<Body> {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (step, field, how, wish) = (text("step"), text("field"), text("how"), text("wish"));
    let over = match super::language::override_of(input) { Ok(o) => o, Err(e) => return super::detail(StatusCode::UNPROCESSABLE_ENTITY, &e) };
    let mut lang = super::language::OutLang::default();
    if wish.chars().count() > MAX_WISH {
        return super::detail(StatusCode::BAD_REQUEST, "The wish is too long (at most 500 characters)");
    }
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    if crate::ai::backend(db).is_none() {
        return super::detail(StatusCode::SERVICE_UNAVAILABLE, NOT_READY);
    }
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return super::detail(StatusCode::SERVICE_UNAVAILABLE, "The database is busy; try again");
    }
    let started = (|| -> Result<i64, (StatusCode, &'static str)> {
        let mut d = entity_draft::fetch(db, wid, pid, did).ok_or((StatusCode::NOT_FOUND, "No such draft in this project"))?;
        if d.status != "open" {
            return Err((StatusCode::CONFLICT, "This draft has already made its entity"));
        }
        // suggestions and checks are optional: writing does not wait for them
        if running(db, &d) && matches!(step.as_str(), "write" | "field") && matches!(d.run.get("step").and_then(Value::as_str), Some("ideas" | "check")) {
            cancel(db, &d);
            d = entity_draft::fetch(db, wid, pid, did).ok_or((StatusCode::NOT_FOUND, "No such draft in this project"))?;
        }
        if running(db, &d) {
            return Err((StatusCode::CONFLICT, "A step is already running: wait for it, or stop it"));
        }
        if let Some(why) = refuse(db, wid, &d, &step, &field, &how) {
            return Err((StatusCode::BAD_REQUEST, why));
        }
        let failed = (StatusCode::INTERNAL_SERVER_ERROR, "Could not start the step");
        if step == "questions" {
            if let Some(picks) = input.get("keep") {
                entity_ask::keep(db, &mut d, picks).map_err(|_| (StatusCode::BAD_REQUEST, "The answers on the card do not fit its questions"))?;
            }
        }
        let jid = agent::insert_job(db, wid, pid, PLAYBOOK, &json!([{"step": step, "detail": "Entities tab"}]), &json!({"draft": did, "goal": d.text("name")})).ok_or(failed)?;
        let (chosen, switch) = step_language(db, wid, pid, &d, &step, &field, &how, &wish, over.as_deref(), page);
        lang = chosen;
        let mut run = json!({"job_id": jid, "step": step, "field": field, "how": how, "wish": wish, "state": "running", "phase": "text", "started": super::now_secs(), "lang": lang});
        if !switch.is_null() { run["switch"] = switch; }
        if let Some(o) = &over { run["over"] = json!(o); }
        if how == "continue" {
            run["cut_in"] = d.run.get("cut_in").cloned().unwrap_or(json!("body"));
        }
        db.execute("UPDATE ai_entity_drafts SET run_json=?1, updated_at=?2 WHERE id=?3", params![run.to_string(), super::now_secs(), did]).map_err(|_| failed)?;
        Ok(jid)
    })();
    let jid = match started {
        Ok(jid) if db.execute_batch("COMMIT").is_ok() => jid,
        other => {
            let _ = db.execute_batch("ROLLBACK");
            let (status, why) = other.err().unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, "Could not start the step"));
            return super::detail(status, why);
        }
    };
    pictures::clear_skip(&cfg.db_path, &format!("draft:{did}"));
    spawn(cfg.clone(), Request { wid, pid, did, jid, step, field, how, wish, lang });
    match entity_draft::fetch(db, wid, pid, did) {
        Some(d) => entity_draft::answer(cfg, db, wid, pid, &d, StatusCode::ACCEPTED),
        None => entity_draft::missing_draft(),
    }
}

/// (Pass 1b) The language of a step, and what the page is told when it differs from the entry's own: `{note, code, name}` ("write it in that one instead").
/// A step that continues a text keeps that text's language. Improve, Shorter, Longer and Fix keep the entry's own unless the request names another.
#[allow(clippy::too_many_arguments)]
fn step_language(db: &Connection, wid: i64, pid: i64, d: &Draft, step: &str, field: &str, how: &str, wish: &str, over: Option<&str>, page: &str) -> (super::language::OutLang, Value) {
    use super::language::{self, OutLang};
    if how == "continue" && over.is_none() {
        if let Some(l) = d.run.get("lang").and_then(|l| serde_json::from_value::<OutLang>(l.clone()).ok()).filter(OutLang::named) {
            return (l, Value::Null);
        }
    }
    let names = language::known_names(db, wid);
    let message = format!("{} {} {} {} {wish}", d.idea, d.text("name"), d.text("summary"), steps::public(&d.text("body")));
    let setting = super::settings::entity_output_language(db, wid, pid);
    let mut chosen = language::resolve(&setting, over, &message, page, &names);
    // Automatic on an English page stays English unless the idea is clearly written in another script (Russian, Japanese …)
    let auto = over.unwrap_or(&setting) == "auto" && language::asked_in(&message).is_none() && page == "en";
    if !chosen.named() || (auto && matches!(chosen.code.as_str(), "es" | "de" | "fr" | "it" | "pt" | "pl" | "tr" | "nl" | "sv" | "cs" | "vi" | "id")) {
        chosen = OutLang::of("en");
    }
    if step != "field" && step != "write" {
        return (chosen, Value::Null);
    }
    let text = if step == "field" && !steps::current(d, field).trim().is_empty() && how != "suggest" { steps::current(d, field) } else if d.target > 0 { d.text("body") } else { return (chosen, Value::Null) };
    let Some(own) = language::detect(&language::prose(&steps::public(&text), &names)).map(OutLang::of).filter(|o| o.named() && o.code != chosen.code) else { return (chosen, Value::Null) };
    if matches!(how, "improve" | "shorter" | "longer" | "fix") {
        if over.is_some() {
            return (chosen, Value::Null);
        }
        let switch = json!({"own": own.name, "keeps": true, "code": chosen.value(), "name": chosen.name});
        return (own, switch);
    }
    let switch = json!({"own": own.name, "keeps": false, "code": own.value(), "name": own.name});
    (chosen, switch)
}

/// The job runs on its own thread with its own runtime, as the batch does: it must not depend on the request that started it
fn spawn(cfg: Config, q: Request) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(async move { crate::ai::call::in_job(agent::still_running(&cfg, q.jid), run(cfg, q)).await });
        }
    });
}

// ── writing what came back ──────────────────────────────────────────────────────────────────────────────────────────────

/// One transaction on the draft, only while this job is still the one it waits for. False: the result is dropped.
pub(super) fn commit(cfg: &Config, q: &Request, change: impl FnOnce(&Connection, &mut Draft)) -> bool {
    let Some(db) = super::writes::open(cfg) else { return false };
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return false;
    }
    let mine = entity_draft::fetch(&db, q.wid, q.pid, q.did).filter(|d| d.status == "open" && job_id(d) == q.jid && agent::job_status(&db, q.jid) == "running");
    let Some(mut d) = mine else {
        let _ = db.execute_batch("ROLLBACK");
        return false;
    };
    change(&db, &mut d);
    let ok = db.execute(
        "UPDATE ai_entity_drafts SET fields_json=?1, offers_json=?2, undo_json=?3, run_json=?4, updated_at=?5, ask_json=?7, ideas_json=?8 WHERE id=?6",
        params![Value::Object(d.fields).to_string(), Value::Object(d.offers).to_string(), Value::Object(d.undo).to_string(), Value::Object(d.run).to_string(), super::now_secs(), q.did, Value::Object(d.ask).to_string(), Value::Object(d.ideas).to_string()],
    ).is_ok() && db.execute_batch("COMMIT").is_ok();
    if !ok {
        let _ = db.execute_batch("ROLLBACK");
    }
    ok
}

/// A value the AI wrote into a field. `over`: the revision the GM's devices saw before any AI text, so a save from there still wins.
fn set_by_ai(d: &mut Draft, key: &str, value: Value) {
    let rev = d.rev(key);
    let over = d.fields.get(key).filter(|f| f["by"] == "ai").and_then(|f| f["over"].as_i64()).unwrap_or(rev);
    d.fields.insert(key.to_string(), json!({"v": value, "rev": rev + 1, "by": "ai", "over": over}));
}

fn set_template_value(d: &mut Draft, id: &str, value: Value) {
    let mut all = d.value("fields").as_object().cloned().unwrap_or_default();
    all.insert(id.to_string(), value);
    let mut ids = ai_ids(d, &all);
    ids.retain(|x| x.as_str() != Some(id));
    ids.push(json!(id));
    set_by_ai(d, "fields", Value::Object(all));
    d.fields["fields"]["ai"] = Value::Array(ids);
}

/// The template fields the AI filled that still hold what it wrote, once the values become `now`
pub(super) fn ai_ids(d: &Draft, now: &Map<String, Value>) -> Vec<Value> {
    let old = d.value("fields");
    d.fields.get("fields").and_then(|f| f["ai"].as_array()).cloned().unwrap_or_default().into_iter()
        .filter(|id| id.as_str().is_some_and(|id| now.get(id) == old.get(id))).collect()
}

fn offer_of(options: Vec<Value>, cut: bool, note: &str) -> Value {
    json!({"options": options, "cut": cut, "note": note})
}

/// The rule of 3.3: an empty field is filled; a field with text gets a suggestion and is not touched
fn fill_or_offer(d: &mut Draft, key: &str, value: Value, cut: bool, note: &str) {
    let now = match key.strip_prefix("tf:") {
        Some(id) => d.value("fields").get(id).cloned().unwrap_or(Value::Null),
        None => d.value(key),
    };
    if steps::is_empty(&value) || now == value {
        return;
    }
    if !steps::is_empty(&now) {
        // the model was given the plain reading: styled words the GM wrote come back (nd-render plain.rs restyle)
        let value = restyled(&now, value);
        if now == value {
            return;
        }
        d.offers.insert(key.to_string(), offer_of(vec![value], cut, note));
        return;
    }
    d.offers.remove(key);
    match key.strip_prefix("tf:") {
        Some(id) => set_template_value(d, id, value),
        None => set_by_ai(d, key, value),
    }
}

fn restyled(old: &Value, new: Value) -> Value {
    match (old.as_str(), new.as_str()) {
        (Some(o), Some(n)) => json!(nd_render::plain::restyle(o, n)),
        _ => new,
    }
}

/// The GM saved a field from a device that had not yet seen what the AI wrote into it: what was typed stays, the AI's text is kept as a suggestion (template
/// values and connections are joined, the GM's first)
pub(super) fn yield_to_gm(key: &str, ai: Value, gm: Value, offers: &mut Map<String, Value>) -> Value {
    match (ai, gm) {
        (Value::Object(mut a), Value::Object(g)) => {
            for (k, v) in g {
                if !steps::is_empty(&v) {
                    if let Some(old) = a.insert(k.clone(), v.clone()).filter(|old| *old != v && !steps::is_empty(old)) {
                        offers.insert(format!("tf:{k}"), offer_of(vec![old], false, ""));
                    }
                }
            }
            Value::Object(a)
        }
        (Value::Array(a), Value::Array(mut g)) => {
            for r in a {
                if g.len() < drafts::MAX_RELATIONS && !g.iter().any(|x| x["to_id"] == r["to_id"]) {
                    g.push(r);
                }
            }
            Value::Array(g)
        }
        (ai, gm) => {
            if !steps::is_empty(&ai) && ai != gm && ai.is_string() && key != "kind" {
                offers.insert(key.to_string(), offer_of(vec![ai], false, ""));
            }
            gm
        }
    }
}

pub(super) fn finish(db: &Connection, q: &Request, d: &mut Draft, cut: bool, cut_in: &str, note: &str) {
    d.run.insert("state".into(), json!("done"));
    d.run.insert("cut".into(), json!(cut));
    d.run.insert("cut_in".into(), json!(cut_in));
    d.run.insert("note".into(), json!(note));
    agent::job_finish(db, q.jid, "completed", &json!({"draft": q.did}), "");
}

pub(super) fn fail(cfg: &Config, q: &Request, why: &str) {
    let why = crate::doc_import::proposal::one_line(why, 400);
    commit(cfg, q, |db, d| {
        d.run.insert("state".into(), json!("failed"));
        d.run.insert("error".into(), json!(why));
        agent::job_finish(db, q.jid, "failed", &json!({"draft": q.did}), &why);
    });
}

// ── the job ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

pub(super) struct Model {
    pub backend: Backend,
    pub name: String,
    pub tier: light::Tier,
    pub wide: bool,
    pub window: i64,
}

pub(super) fn wanted(cfg: &Config, jid: i64) -> bool {
    super::writes::open(cfg).is_some_and(|db| agent::job_status(&db, jid) == "running")
}

/// A plain text answer and whether the length limit cut it. An answer of nothing (or of thought only) is asked for again, three tries in all.
pub(super) async fn ask_text(cfg: &Config, q: &Request, m: &Model, system: &str, user: &str, temperature: f64, budget: i64) -> Result<(String, bool, bool), String> {
    ask_shown(cfg, q, m, system, user, &[], temperature, budget).await
}

/// `ask_text` with pictures after the words
#[allow(clippy::too_many_arguments)]
async fn ask_shown(cfg: &Config, q: &Request, m: &Model, system: &str, user: &str, shown: &[Value], temperature: f64, budget: i64) -> Result<(String, bool, bool), String> {
    let content = if shown.is_empty() { json!(user) } else {
        let mut parts = vec![json!({"type": "text", "text": user})];
        parts.extend(shown.iter().cloned());
        json!(parts)
    };
    let mut extra = Map::new();
    extra.insert("temperature".into(), json!(temperature));
    extra.insert("num_predict".into(), json!(budget));
    extra.insert("_tier".into(), json!(m.tier.name()));
    let mut thought = false;
    for _ in 0..TRIES {
        if !wanted(cfg, q.jid) {
            break;
        }
        let out = crate::ai::chat_detail_unlooped(&m.backend, &m.name, system, &[json!({"role": "user", "content": content.clone()})], false, &extra, None).await;
        if out.status == 0 || out.status >= 400 {
            return Err(format!("The model server failed: {}", out.error));
        }
        thought = !out.reasoning.trim().is_empty() || !out.content.trim().is_empty();
        let mut text = out.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let mut looped = false;
        if let Some(keep) = light::repeating_tail(&text) {
            text.truncate(keep);
            looped = true;
        }
        let cut = out.finish == "length" && !looped;
        if cut {
            text = steps::keep_complete(&text);
        }
        return Ok((text, cut, looped));
    }
    Err(if thought { "The model only thought about it and wrote no answer. Turn thinking off for this model, or try again.".into() } else { "The model gave an empty answer".into() })
}

const LOOPED: &str = "The model started repeating itself; the repeat was cut.";

async fn run(cfg: Config, q: Request) {
    if !agent::after_chat(&cfg, q.jid).await {
        return;
    }
    let (backend, asked) = {
        let Some(db) = super::writes::open(&cfg) else { return };
        (super::settings::backend_for(&db, q.wid, q.pid), crate::ai::import_model_choice(&cfg, ""))
    };
    let Some(backend) = backend else {
        // the questions have a built-in set, so they never end without a card
        return if q.step == "questions" { questions(&cfg, &q, None).await } else { fail(&cfg, &q, NOT_READY) };
    };
    let name = crate::ai::resolve_model(&backend, &asked).await.0;
    super::refresh_levels(&backend, &name).await;
    let model = {
        let Some(db) = super::writes::open(&cfg) else { return };
        let setting = light::setting_of(&db, q.wid, q.pid, None);
        let window = light::window_now(&backend);
        let tier = light::caps_for(&backend, &name, Some(&setting), window).tier;
        let wide = light::wide(&backend, &name, Some(&setting), window);
        Model { backend, name, tier, wide, window }
    };
    match (q.step.as_str(), q.how.as_str()) {
        ("questions", _) => questions(&cfg, &q, Some(&model)).await,
        ("ideas", _) => entity_ideas::ideas(&cfg, &q, &model).await,
        ("check", _) => entity_ideas::check(&cfg, &q, &model).await,
        ("write", "continue") => continue_writing(&cfg, &q, &model).await,
        ("write", _) => write(&cfg, &q, &model).await,
        _ => field(&cfg, &q, &model).await,
    }
}

/// What a step reads before it asks or writes
#[derive(Default)]
pub(super) struct Entries {
    pub cites: Vec<Value>,
    /// the entries as the request holds them
    pub block: String,
    pub report: super::primary::Report,
    /// the pictures that go with a writing request, for a model large enough
    pub shown: Vec<pictures::Picture>,
}

/// The entries a step reads, their pictures described first, all noted on its run so the tab can say what was read and looked at
pub(super) async fn read_entries(cfg: &Config, q: &Request, m: Option<&Model>, open_only: bool) -> Entries {
    let window = m.map_or(0, |m| m.window);
    let (mut found, setting) = {
        let Some((db, d, _)) = draft_and_style(cfg, q) else { return Entries::default() };
        let (tagged, mentioned) = super::focus::draft_ids(&db, q.wid, &d, &q.wish, open_only);
        let setting = if d.look.is_empty() { super::settings::look_pictures(&db, q.wid, q.pid) } else { d.look.clone() };
        (pictures::choose(&db, q.wid, &tagged, &mentioned, &setting, open_only), setting)
    };
    let mut blind = false;
    if let Some(m) = m.filter(|_| found.iter().any(|p| matches!(p.state, "new" | "known"))) {
        let mut say = |text: String| {
            commit(cfg, q, |_, d| {
                d.run.insert("phase".into(), json!("looking"));
                d.run.insert("looking".into(), json!(text));
            });
        };
        blind = pictures::look(cfg, &m.backend, &m.name, q.wid, &mut found, pictures::limit_of(m.tier, window), &format!("draft:{}", q.did), &mut say).await;
    }
    let Some((db, d, _)) = draft_and_style(cfg, q) else { return Entries::default() };
    let (cites, report) = super::focus::for_draft(&db, q.wid, &d, &q.wish, window, open_only);
    drop(db);
    let block = super::focus::block(&cites, &report);
    let shown = match m {
        Some(m) if !blind && pictures::sends_pictures(m.tier, window) => pictures::to_send(&found, &setting),
        _ => vec![],
    };
    let listed = pictures::report(&found);
    let waiting = d.run.get("phase").and_then(Value::as_str) == Some("looking");
    commit(cfg, q, |_, d| {
        d.run.insert("read".into(), json!(&report.entries));
        d.run.insert("pictures".into(), json!(listed));
        d.run.insert("blind".into(), json!(blind && listed.iter().any(|p| p["state"] == "blind")));
        if waiting || d.run.contains_key("looking") {
            d.run.insert("phase".into(), json!("text"));
            d.run.remove("looking");
        }
    });
    Entries { cites, block, report, shown }
}

pub(super) fn draft_and_style(cfg: &Config, q: &Request) -> Option<(crate::writes::Pooled, Draft, Style)> {
    let db = super::writes::open(cfg)?;
    let d = entity_draft::fetch(&db, q.wid, q.pid, q.did)?;
    let style = steps::style(&db, q.wid, q.pid, &q.lang);
    Some((db, d, style))
}

/// The kind the entry is written as: the chosen one, else the one the idea's words suggest
pub(super) fn kind_of(db: &Connection, wid: i64, d: &Draft) -> String {
    let chosen = d.text("kind");
    if !chosen.is_empty() {
        return chosen;
    }
    super::entity_ideas::word_kind(db, wid, &d.idea).unwrap_or_default()
}

/// Step "questions" (4.1): the model's questions, or the built-in ones; it never fails for what the model said
async fn questions(cfg: &Config, q: &Request, m: Option<&Model>) {
    let tier = m.map_or(light::Tier::Large, |m| m.tier);
    let window = m.map_or(0, |m| m.window);
    let found = read_entries(cfg, q, m, false).await;
    let (entries, read, missing) = (found.block.clone(), super::focus::read_texts(&found.cites, &found.report), super::focus::missing(&found.report));
    let (user, kind, names, style) = {
        let Some((db, d, style)) = draft_and_style(cfg, q) else { return };
        let kind = kind_of(&db, q.wid, &d);
        let query = format!("{} {}", d.idea, d.text("name"));
        let ru = style.lang.russian();
        let names = super::language::known_names(&db, q.wid);
        let world = m.map(|m| steps::brief(&db, q.wid, q.pid, &kind, &query, m.tier, m.wide, m.window)).unwrap_or_default() + entries.as_str();
        // what the draft holds already, as much of it as the window has room for
        let per_field = (super::focus::draft_room(window) * 3).clamp(3_000, 60_000) as usize;
        let known = steps::facts(&db, q.wid, &d, &kind, "", false, per_field);
        let user = entity_ask::request(&d, &kind, &world, &known, tier, &style, ru) + super::ask_first::entry_rules(&read, &missing).as_str();
        // the language line stays the last one
        let user = if read.is_empty() { user } else { format!("{user}{}", style.language) };
        (user, kind, names, style)
    };
    let model = entity_ask::Model { backend: m.map(|m| &m.backend), name: m.map_or("", |m| &m.name), window: m.map_or(0, |m| m.window) };
    let found = entity_ask::ask_model(&model, &user, &style.lang, &names, steps::temperature(&style), &|| wanted(cfg, q.jid)).await;
    commit(cfg, q, |db, d| {
        let note = entity_ask::apply(db, q.wid, d, found, &kind, &q.how, tier, &style.lang.code, &read);
        finish(db, q, d, false, "body", note);
    });
}

/// Step "write" (4.3): the text first, saved as soon as it is there; then one request that reads tags, connections and the template's fields out of it
async fn write(cfg: &Config, q: &Request, m: &Model) {
    let found = read_entries(cfg, q, Some(m), false).await;
    let entries = found.block + pictures::sent_note(&found.shown).as_str();
    let shown = pictures::parts(&found.shown);
    let (user, temperature, budget, kind) = {
        let Some((db, d, style)) = draft_and_style(cfg, q) else { return };
        let kind = kind_of(&db, q.wid, &d);
        let query = format!("{} {}", d.idea, d.text("name"));
        let links = super::world_fit::connections(&db, q.wid, q.pid, &format!("{query} {}", q.wish), m.tier);
        let world = steps::brief(&db, q.wid, q.pid, &kind, &query, m.tier, m.wide, m.window) + links.as_str() + entries.as_str();
        (steps::write_request(&db, q.wid, &d, &kind, &world, &style), steps::temperature(&style), steps::write_budget(&style), kind)
    };
    let (text, cut, looped) = match ask_shown(cfg, q, m, steps::write_system(), &user, &shown, temperature, budget).await {
        Ok(x) => x,
        Err(why) => return fail(cfg, q, &why),
    };
    let Some(mut written) = steps::read_written(&text) else { return fail(cfg, q, "The model's answer held no text for an entry") };
    let mut note = if looped { LOOPED.to_string() } else { String::new() };
    // each field is checked on its own; a wrong one is rewritten once
    let mut entry: Map<String, Value> = [("name", &written.name), ("summary", &written.summary), ("body", &written.body), ("secrets", &written.secrets)].into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    let names = super::writes::open(cfg).map(|db| super::language::known_names(&db, q.wid)).unwrap_or_default();
    let fixed = super::language::repair_entry(&m.backend, &m.name, &q.lang, &mut entry, &names).await;
    if !fixed.is_empty() {
        let get = |k: &str| entry[k].as_str().unwrap_or("").to_string();
        (written.summary, written.body, written.secrets) = (get("summary"), get("body"), get("secrets"));
        (written.entry.summary, written.entry.body, written.entry.secrets) = (written.summary.clone(), written.body.clone(), written.secrets.clone());
        note = std::iter::once(note).chain(fixed).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(" ");
    }
    let tags = written.tags.join(", ");
    let cut_in = if written.secrets.is_empty() { "body" } else { "gm_note" };
    let saved = commit(cfg, q, |_, d| {
        d.offers.clear();
        let given = d.text("name");
        let body = super::paste::titled(&written.body, if given.is_empty() { &written.name } else { &given });
        fill_or_offer(d, "kind", json!(if d.text("kind").is_empty() { kind.clone() } else { String::new() }), false, "");
        for (key, value) in [("name", &written.name), ("summary", &written.summary), ("body", &body), ("gm_note", &written.secrets), ("tags", &tags)] {
            fill_or_offer(d, key, json!(value), cut && key == cut_in, "");
        }
        d.run.insert("phase".into(), json!("facts"));
        d.run.insert("cut".into(), json!(cut));
        d.run.insert("cut_in".into(), json!(cut_in));
    });
    if !saved {
        return;
    }
    // the facts
    let (kinds, labels) = {
        let Some((db, d, _)) = draft_and_style(cfg, q) else { return };
        let chosen = d.text("kind");
        let kinds = if chosen.is_empty() { super::gen::world_kinds(&db, q.wid, &[]) } else { vec![chosen.clone()] };
        let labels: Vec<String> = entity_draft::template_of(&db, q.wid, &d, &chosen).map(|t| crate::entity_fields::template_fields(&db, t).into_iter().filter(|f| f.ftype != "list").map(|f| f.label).take(24).collect()).unwrap_or_default();
        (kinds, labels)
    };
    let found = if wanted(cfg, q.jid) { prose::extract(&m.backend, &m.name, m.tier.name(), &kinds, &labels, std::slice::from_ref(&written.entry), &q.lang).await } else { None };
    commit(cfg, q, |db, d| {
        let mut notes: Vec<String> = if note.is_empty() { vec![] } else { vec![note.clone()] };
        match found.as_deref().and_then(|f| prose::found_for(f, &written.entry, 0)) {
            Some(found) => notes.extend(apply_facts(db, q.wid, d, &written, found)),
            None => notes.push("Tags and fields were not filled.".into()),
        }
        finish(db, q, d, cut, cut_in, &notes.join(" "));
    });
}

/// What the extraction read, into the empty fields. Returns the notes for the GM.
fn apply_facts(db: &Connection, wid: i64, d: &mut Draft, written: &steps::Written, found: &Map<String, Value>) -> Vec<String> {
    let mut notes = Vec::new();
    let (facts, check) = prose::draft(&written.entry, Some(found), "");
    let text = |k: &str| facts.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    // a secret the extraction found in the public text leaves it, where the text is still the AI's own
    for (key, was, now) in [("body", &written.body, text("body")), ("summary", &written.summary, text("summary")), ("gm_note", &written.secrets, text("secrets"))] {
        if *was == now {
            continue;
        }
        let untouched = d.fields.get(key).is_some_and(|f| f["by"] == "ai") && d.text(key) == *was;
        if untouched {
            set_by_ai(d, key, json!(now));
        } else {
            fill_or_offer(d, key, json!(now), false, "");
        }
    }
    if check {
        notes.push("Check the public text: the model named a secret that could not be found in it.".to_string());
    }
    if d.text("kind").is_empty() {
        if let Some(k) = found.get("kind").and_then(Value::as_str).and_then(|k| super::normalize_entity_kind(db, wid, k)) {
            fill_or_offer(d, "kind", json!(k), false, "");
        }
    }
    let kind = d.text("kind");
    if let Some(sub) = found.get("subtype").and_then(Value::as_str).and_then(|s| steps::subtype_of(&steps::subtypes_of(db, wid, &kind), s)) {
        fill_or_offer(d, "subtype", json!(sub), false, "");
    }
    let tags: Vec<String> = facts.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
    if !tags.is_empty() {
        fill_or_offer(d, "tags", json!(tags.join(", ")), false, "");
    }
    super::entity_ideas::note_unknown(db, wid, d, facts.get("relations").unwrap_or(&Value::Null));
    if steps::is_empty(&d.value("relations")) {
        let links = steps::relations_of(db, wid, facts.get("relations").unwrap_or(&Value::Null));
        if !links.is_empty() {
            set_by_ai(d, "relations", json!(links));
        }
    }
    if let Some(f) = facts.get("fields").and_then(Value::as_object) {
        let (values, left) = steps::template_values(db, entity_draft::template_of(db, wid, d, &kind), f);
        for (id, v) in values {
            fill_or_offer(d, &format!("tf:{id}"), v, false, "");
        }
        if !left.is_empty() {
            notes.push(format!("Left out: {}.", left.join(", ")));
        }
    }
    notes
}

/// "Continue writing": the last part of the cut text goes out, what comes back is added to it (with one step back)
async fn continue_writing(cfg: &Config, q: &Request, m: &Model) {
    let (at, user, temperature, budget) = {
        let Some((_, d, style)) = draft_and_style(cfg, q) else { return };
        let at = if d.run.get("cut_in").and_then(Value::as_str) == Some("gm_note") { "gm_note" } else { "body" };
        (at, steps::continue_request(&d.text(at), &style), steps::temperature(&style), steps::write_budget(&style))
    };
    let (text, cut, looped) = match ask_text(cfg, q, m, steps::write_system(), &user, temperature, budget).await {
        Ok(x) => x,
        Err(why) => return fail(cfg, q, &why),
    };
    // a model that opens with its Secrets part is heard: those lines do not join the public text
    let Some(entry) = prose::parse(&format!("# x\n{text}")).into_iter().next() else { return fail(cfg, q, "The model added nothing") };
    let (more, secret) = if at == "body" { (entry.body, entry.secrets) } else { (text.trim().to_string(), String::new()) };
    if more.is_empty() && secret.is_empty() {
        return fail(cfg, q, "The model added nothing");
    }
    commit(cfg, q, |db, d| {
        let old = d.text(at);
        if !more.is_empty() {
            let joint = if old.trim_end().ends_with(['.', '!', '?', '…']) { "\n\n" } else { " " };
            let whole: String = format!("{}{joint}{more}", old.trim_end()).chars().take(drafts::MAX_BODY).collect();
            d.undo.insert(at.to_string(), json!({"v": old, "by": d.fields.get(at).map(|f| f["by"].clone()).unwrap_or(json!("gm"))}));
            set_by_ai(d, at, json!(whole));
        }
        if !secret.is_empty() {
            fill_or_offer(d, "gm_note", json!(secret), false, "");
        }
        finish(db, q, d, cut, at, if looped { LOOPED } else { "" });
    });
}

/// Step "field" (4.4): one field, on the GM's wish
async fn field(cfg: &Config, q: &Request, m: &Model) {
    // a public field is never written from the secrets
    let entries = read_entries(cfg, q, Some(m), q.field != "gm_note").await.block;
    let (target, user, before, kind, temperature, budget) = {
        let Some((db, d, style)) = draft_and_style(cfg, q) else { return };
        let Some(target) = steps::target(&db, q.wid, &d, &q.field) else { return fail(cfg, q, "There is no AI help for this field") };
        let kind = kind_of(&db, q.wid, &d);
        let query = format!("{} {}", d.idea, d.text("name"));
        let world = steps::brief(&db, q.wid, q.pid, &kind, &query, m.tier, m.wide, m.window) + entries.as_str();
        let before = steps::current(&d, &q.field);
        let user = steps::field_request(&db, q.wid, &d, &target, &q.how, &q.wish, &world, &style);
        let budget = steps::field_budget(&target, &q.how, &before, &style);
        (target, user, before, kind, steps::temperature(&style), budget)
    };
    let answered: Result<(Vec<Value>, bool, String), String> = if target.several() {
        match super::gen::items(&m.backend, &m.name, steps::FIELD_SYSTEM, &user, temperature).await {
            Ok(list) => match super::writes::open(cfg) {
                Some(db) => {
                    let options = steps::read_options(&db, q.wid, q.pid, &target, &kind, list);
                    if options.is_empty() { Err("The model gave no usable suggestion".into()) } else { Ok((options.into_iter().map(Value::String).collect(), false, String::new())) }
                }
                None => return,
            },
            Err(e) => Err(e),
        }
    } else {
        match ask_text(cfg, q, m, steps::FIELD_SYSTEM, &user, temperature, budget).await {
            Ok((text, cut, looped)) => steps::read_field(&target, &q.how, &before, &text).map(|(v, note)| (vec![json!(v)], cut, if looped { LOOPED.to_string() } else { note })),
            Err(e) => Err(e),
        }
    };
    let (mut options, cut, mut note) = match answered {
        Ok(x) => x,
        Err(why) => return fail(cfg, q, &why),
    };
    if matches!(target.key.as_str(), "body" | "summary" | "gm_note") && q.how != "fix" {
        let names = super::writes::open(cfg).map(|db| super::language::known_names(&db, q.wid)).unwrap_or_default();
        for o in options.iter_mut() {
            let Some(text) = o.as_str().map(str::to_string) else { continue };
            let Some(got) = super::language::drifted(&super::language::prose(&text, &names), &q.lang) else { continue };
            let fixed = super::language::repair(&m.backend, &m.name, &q.lang, &text, &names).await;
            note = format!("The answer came out in {got}; {}", if fixed.is_some() { format!("one request rewrote it in {}.", q.lang.name) } else { "the rewrite failed, so it is kept as it was.".to_string() });
            if let Some(t) = fixed { *o = json!(t); }
        }
    }
    commit(cfg, q, |db, d| {
        let empty = steps::current(d, &target.key).trim().is_empty();
        d.offers.remove(&target.key);
        if empty {
            let first = options.remove(0);
            fill_or_offer(d, &target.key, first, cut, &note);
        }
        if !empty {
            let old = json!(steps::current(d, &target.key));
            options = std::mem::take(&mut options).into_iter().map(|o| restyled(&old, o)).collect();
        }
        options.retain(|o| o.as_str() != Some(steps::current(d, &target.key).as_str()));
        if !options.is_empty() {
            d.offers.insert(target.key.clone(), offer_of(options, cut, &note));
        }
        finish(db, q, d, false, "body", &note);
    });
}

// ── using a suggestion ──────────────────────────────────────────────────────────────────────────────────────────────────

/// `POST …/entity-drafts/{did}/offer` `{field, action: use|add|dismiss|undo, index?, rev}`
pub(super) fn offer(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>) -> Response<Body> {
    let field = input.get("field").and_then(Value::as_str).unwrap_or("").to_string();
    let action = input.get("action").and_then(Value::as_str).unwrap_or("").to_string();
    let index = input.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
    let seen = input.get("rev").and_then(Value::as_i64).unwrap_or(0);
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return super::detail(StatusCode::SERVICE_UNAVAILABLE, "The database is busy; try again");
    }
    let done = (|| -> Result<(), (StatusCode, String)> {
        let no = |s: StatusCode, w: &str| (s, w.to_string());
        let mut d = entity_draft::fetch(db, wid, pid, did).ok_or_else(|| no(StatusCode::NOT_FOUND, "No such draft in this project"))?;
        if d.status != "open" {
            return Err(no(StatusCode::CONFLICT, "This draft has already made its entity"));
        }
        let template = field.strip_prefix("tf:").map(str::to_string);
        let key = if template.is_some() { "fields".to_string() } else { field.clone() };
        if action == "dismiss" {
            d.offers.remove(&field).ok_or_else(|| no(StatusCode::NOT_FOUND, "That suggestion is gone"))?;
        } else {
            if seen != d.rev(&key) {
                return Err(no(StatusCode::CONFLICT, "The field was changed meanwhile: look again"));
            }
            let now = match &template {
                Some(id) => d.value("fields").get(id).cloned().unwrap_or_else(|| json!("")),
                None => d.value(&key),
            };
            let by = d.fields.get(&key).map(|f| f["by"].clone()).unwrap_or_else(|| json!("gm"));
            let (value, by_now) = match action.as_str() {
                "use" | "add" => {
                    let chosen = d.offers.get(&field).and_then(|o| o["options"].get(index)).cloned().ok_or_else(|| no(StatusCode::NOT_FOUND, "That suggestion is gone"))?;
                    let value = if action == "add" {
                        if !matches!(key.as_str(), "body" | "gm_note") {
                            return Err(no(StatusCode::BAD_REQUEST, "Only the description and the GM note can be added to"));
                        }
                        let old = d.text(&key);
                        let add = chosen.as_str().unwrap_or("");
                        // below text that is already there, a second "# Name" title would only break it up
                        let under = add.strip_prefix("# ").and_then(|t| t.split_once('\n')).map_or(add, |(_, rest)| rest.trim_start());
                        json!(if old.trim().is_empty() { add.to_string() } else { format!("{}\n\n{under}", old.trim_end()) })
                    } else {
                        chosen
                    };
                    d.undo.insert(field.clone(), json!({"v": now, "by": by}));
                    d.offers.remove(&field);
                    (value, json!("ai"))
                }
                "undo" => {
                    let back = d.undo.remove(&field).ok_or_else(|| no(StatusCode::NOT_FOUND, "There is nothing to undo"))?;
                    (back["v"].clone(), back["by"].clone())
                }
                _ => return Err(no(StatusCode::BAD_REQUEST, "action must be use, add, dismiss or undo")),
            };
            let value = match &template {
                Some(id) => {
                    let mut all = d.value("fields").as_object().cloned().unwrap_or_default();
                    all.insert(id.clone(), value);
                    Value::Object(all)
                }
                None => value,
            };
            // an undone empty kind or text is kept as it was; anything else is held to the field's own limits
            let value = if value.is_null() { value } else { entity_draft::accept(db, wid, &key, &value).map_err(|e| (StatusCode::BAD_REQUEST, e))? };
            let rev = d.rev(&key);
            let mut entry = json!({"v": value, "rev": rev + 1, "by": by_now});
            if let Some(id) = &template {
                let mut ids = ai_ids(&d, value.as_object().unwrap_or(&Map::new()));
                if action == "use" {
                    ids.push(json!(id));
                }
                entry["ai"] = Value::Array(ids);
            }
            d.fields.insert(key, entry);
        }
        db.execute("UPDATE ai_entity_drafts SET fields_json=?1, offers_json=?2, undo_json=?3, updated_at=?4 WHERE id=?5",
            params![Value::Object(d.fields).to_string(), Value::Object(d.offers).to_string(), Value::Object(d.undo).to_string(), super::now_secs(), did])
            .map_err(|_| no(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the draft"))?;
        Ok(())
    })();
    if let Err((status, why)) = done {
        let _ = db.execute_batch("ROLLBACK");
        return super::detail(status, &why);
    }
    if db.execute_batch("COMMIT").is_err() {
        let _ = db.execute_batch("ROLLBACK");
        return super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the draft");
    }
    match entity_draft::fetch(db, wid, pid, did) {
        Some(d) => entity_draft::answer(cfg, db, wid, pid, &d, StatusCode::OK),
        None => entity_draft::missing_draft(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step that ends between the reading of the draft and of its job is not a step that was cut off by a restart
    #[test]
    fn a_step_that_ends_while_the_draft_is_read_is_not_called_interrupted() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE ai_entity_drafts (id INTEGER PRIMARY KEY, world_id INTEGER, project_id INTEGER, status TEXT DEFAULT 'open', step TEXT DEFAULT 'form', idea TEXT DEFAULT '', primary_json TEXT DEFAULT '', look TEXT DEFAULT '',
                fields_json TEXT DEFAULT '{}', change_id INTEGER DEFAULT 0, entity_id INTEGER DEFAULT 0, creates INTEGER DEFAULT 0, updated_at INTEGER DEFAULT 0,
                offers_json TEXT DEFAULT '{}', undo_json TEXT DEFAULT '{}', run_json TEXT DEFAULT '{}', ask_json TEXT DEFAULT '{}', ideas_json TEXT DEFAULT '{}', target_id INTEGER DEFAULT 0, edit_json TEXT DEFAULT '{}');
            CREATE TABLE ai_project_jobs (id INTEGER PRIMARY KEY, status TEXT, error TEXT DEFAULT '');
            INSERT INTO ai_project_jobs (id, status) VALUES (6, 'running');
            INSERT INTO ai_entity_drafts (id, world_id, project_id, run_json) VALUES (1, 1, 11, '{\"job_id\":6,\"state\":\"running\"}');").unwrap();
        let before = entity_draft::fetch(&db, 1, 11, 1).unwrap();
        assert!(settle(&db, 1, 11, &before).0.is_none(), "still running");
        // the step ends now: draft and job together, as `finish` writes them
        db.execute_batch("UPDATE ai_entity_drafts SET fields_json='{\"name\":{\"v\":\"Mara\",\"rev\":1}}', run_json='{\"job_id\":6,\"state\":\"done\"}' WHERE id=1;
            UPDATE ai_project_jobs SET status='completed' WHERE id=6;").unwrap();
        let (now, _) = settle(&db, 1, 11, &before);
        let now = now.expect("read again");
        assert_eq!((now.run["state"].as_str(), now.text("name").as_str()), (Some("done"), "Mara"));
        // a job that ended without its draft keeps its "running" row, which `run_view` calls interrupted
        db.execute_batch("UPDATE ai_entity_drafts SET run_json='{\"job_id\":6,\"state\":\"running\"}' WHERE id=1").unwrap();
        let (orphan, status) = settle(&db, 1, 11, &before);
        assert_eq!((orphan.unwrap().run["state"].as_str(), status.as_str()), (Some("running"), "completed"));
    }
}
