//! World Workbench background jobs that use the model: the tool-loop **agent** and the **deep continuity audit**.
//!
//! Both are bounded and visible: each one is a row in `ai_project_jobs` whose `result_json` carries its progress (`done` / `total`, a step log) and which the
//! existing cancel route stops between steps. Neither ever applies a change — the agent can only stage drafts (`ai_project_changes`, status `draft`) that the GM
//! reviews and applies, and the audit only reports findings (an `audit` artifact) with a suggested repair in words.

use super::*;
use std::collections::HashSet;

/// The tools the agent may name: the read tools and `stage`. Anything else is refused and the model is told so.
const READ_TOOLS: [&str; 7] = ["search_entities", "get_entity", "search_facts", "list_quests", "get_rules", "list_sessions", "search_project_sources"];

const MAX_STEPS: i64 = 14;
const OBSERVATION_CHARS: usize = 5000;

pub(super) fn job_status(db: &Connection, jid: i64) -> String {
    db.query_row("SELECT status FROM ai_project_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or_default()
}

/// (LM-10) "is this job still running?", asked while one of its model calls runs, so that Stop ends the call at once
pub(crate) fn still_running(cfg: &Config, jid: i64) -> crate::ai::call::Wanted {
    let cfg = cfg.clone();
    std::sync::Arc::new(move || writes::open(&cfg).is_none_or(|db| job_status(&db, jid) == "running"))
}

/// (LM-11) Stand aside while a chat turn runs. False: the job was stopped meanwhile.
pub(super) async fn after_chat(cfg: &Config, jid: i64) -> bool {
    let wanted = still_running(cfg, jid);
    super::priority::wait_for_chat(&cfg.db_path, Some(jid), || wanted()).await
}

pub(super) fn job_progress(db: &Connection, jid: i64, result: &Value) {
    // a cancelled job stays cancelled: progress never turns it back into 'running'
    let _ = db.execute(
        "UPDATE ai_project_jobs SET result_json=?1,updated_at=?2 WHERE id=?3 AND status='running'",
        params![nd_render::py_dumps_compact(result), now_secs(), jid],
    );
}

pub(super) fn job_finish(db: &Connection, jid: i64, status: &str, result: &Value, error: &str) {
    let _ = db.execute(
        "UPDATE ai_project_jobs SET status=?1,result_json=?2,error=?3,updated_at=?4 WHERE id=?5 AND status='running'",
        params![status, nd_render::py_dumps_compact(result), error, now_secs(), jid],
    );
}

pub(super) fn insert_job(db: &Connection, wid: i64, pid: i64, playbook: &str, plan: &Value, result: &Value) -> Option<i64> {
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_project_jobs (world_id,project_id,playbook,status,plan_json,result_json,created_at,updated_at) VALUES (?1,?2,?3,'running',?4,?5,?6,?7)",
        params![wid, pid, playbook, nd_render::py_dumps_compact(plan), nd_render::py_dumps_compact(result), now, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

fn insert_artifact(db: &Connection, wid: i64, pid: i64, kind: &str, title: &str, body: &str, citations: &Value) -> Option<i64> {
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,'review',?7,?8)",
        params![wid, pid, kind, clean(title, 256), body, nd_render::py_dumps_compact(citations), now, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

/// The JSON object in a model reply, however it is wrapped (a code fence, a sentence before it).
fn json_in(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let (a, b) = (t.find('{')?, t.rfind('}')?);
    if b <= a {
        return None;
    }
    serde_json::from_str(&t[a..=b]).ok()
}

// ── the agent ───────────────────────────────────────────────────────────────────────────────────────────────────────

/// Start the agent: the job row, then the loop in the background. Returns the job id.
pub(super) fn start_agent(cfg: &Config, db: &Connection, wid: i64, pid: i64, goal: &str, max_steps: i64, lang: String, think: super::Think) -> Option<i64> {
    let max_steps = max_steps.clamp(1, MAX_STEPS);
    let jid = insert_job(db, wid, pid, "agent", &json!([{"step":"goal","detail":clean(goal,300)}]), &json!({"goal":clean(goal,500),"done":0,"total":max_steps,"think":think.label(),"log":[]}))?;
    let (cfg, goal) = (cfg.clone(), goal.to_string());
    tokio::runtime::Handle::try_current().ok()?.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_agent(cfg, wid, pid, jid, goal, max_steps, lang, think, None)).await });
    Some(jid)
}

/// Continuing a job that stopped to ask: its state comes back from the job row, the GM's answer (or the skip
/// line) is pushed as the next observation, and the loop carries on at the step after the ask.
pub(super) fn resume_agent(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64, answer: String) -> bool {
    let Some((status, blob)) = db.query_row("SELECT status, result_json FROM ai_project_jobs WHERE id=?1 AND world_id=?2 AND project_id=?3", params![jid, wid, pid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).ok() else {
        return false;
    };
    if status != "waiting" {
        return false;
    }
    let saved = serde_json::from_str::<Value>(&blob).unwrap_or(json!({}));
    let mut state: AgentState = saved.get("state").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    state.messages.push(json!({"role": "user", "content": format!("Observation (the GM answered):\n{answer}")}));
    let goal = clean(saved["goal"].as_str().unwrap_or(""), 500);
    let lang = saved["lang"].as_str().unwrap_or("").to_string();
    let max_steps = saved["total"].as_i64().unwrap_or(6).clamp(1, MAX_STEPS as i64);
    let think = super::Think::from_value(&saved.get("think_state").cloned().unwrap_or(json!({})));
    let _ = db.execute("UPDATE ai_project_jobs SET status='running', updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
    let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
        let _ = db.execute("UPDATE ai_project_jobs SET status='running', updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
        return true;
    };
    let (cfg, wid, pid) = (cfg.clone(), wid, pid);
    handle.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_agent(cfg, wid, pid, jid, goal, max_steps, lang, think, Some(state))).await });
    true
}

/// Drafts one `stage_many` step may stage
pub(crate) const MAX_STAGE_MANY: usize = 10;
/// The tokens of the creation brief the agent's system text carries (the chat's is larger)
const AGENT_BRIEF_TOKENS: i64 = 800;

/// The shape of an entity draft, told to the agent (WB-14): the fields the draft normaliser reads, so nothing is silently dropped.
const DRAFT_SHAPE_TEXT: &str = "An entity draft's payload: {name (required), kind (one of the KINDS below), subtype, summary (one sentence), body (plain prose in the world's voice, no markers or citation chips), tags [..], aliases [..], folder, relations [{to: an existing name, type}], fields {template field label: text}, secrets (GM-only text; the server wraps it in a closed [gmonly] block)}. Drafts are GM-only until the GM turns them on; never put secrets in body. \"stage_many\" {drafts: [up to 10 of {kind: \"entity\", action: \"create\", title, payload}]} stages several in one step and answers one line per draft.";

/// Stage one draft for the agent: (what the model is told, the change id when staged, whether it was applied, the line for the step log).
fn stage_one(db: &Connection, wid: i64, pid: i64, input: &Value, auto_apply: bool) -> (String, Option<i64>, bool, String) {
    // (WB-06) a draft that is certainly an entity the world already has is refused, with the id, unless the agent says `allow_duplicate`
    let sure = if input["kind"] == "entity" && input.get("action").and_then(Value::as_str).unwrap_or("create") == "create" && input["payload"]["allow_duplicate"] != json!(true) {
        input["payload"].as_object().and_then(|p| { let h = super::drafts::dupes(db, wid, pid, p, 0); super::drafts::sure_duplicate(&h).cloned() })
    } else { None };
    if let Some(h) = sure {
        let target = if h["id"].is_i64() { format!("entity #{} “{}”", h["id"], h["name"].as_str().unwrap_or("")) } else { format!("draft #{} “{}”", h["change_id"], h["name"].as_str().unwrap_or("")) };
        return (format!("Not staged: this is already {target} ({}). Stage an update of it instead (action \"update\", ref = its id), or set payload.allow_duplicate to true only if it is really a different one.", h["how"].as_str().unwrap_or("same name")), None, false, format!("Not staged: it already exists as {target}"));
    }
    match stage_change(db, wid, pid, input) {
        Ok(list) => {
            let op = input["operation_id"].as_str().unwrap_or("");
            let id = list["changes"].as_array().and_then(|a| a.iter().find(|c| c["operation_id"] == op)).and_then(|c| c["id"].as_i64());
            let warn: Vec<String> = id.and_then(|i| db.query_row("SELECT COALESCE(checks_json,'') FROM ai_project_changes WHERE id=?1", params![i], |r| r.get::<_, String>(0)).ok())
                .and_then(|c| serde_json::from_str::<Value>(&c).ok()).and_then(|c| c["warnings"].as_array().map(|w| w.iter().filter_map(|x| x.as_str().map(|t| clean(t, 160))).take(3).collect())).unwrap_or_default();
            let warn_text = if warn.is_empty() { String::new() } else { format!(" Warnings: {}", warn.join(" ")) };
            // an auto-applying project writes the draft at once (undo stays available in Drafts & Changes); a refusal (a conflict ...) leaves it a draft.
            // AI statistics are never auto-applied: the GM reads the diff and clicks Apply (plan D7, OD-2).
            let did_apply = match (auto_apply, id) {
                (true, Some(id)) if input.get("kind").and_then(Value::as_str) != Some("entity_stats") => apply_change_response(db, wid, pid, id).status() == StatusCode::OK,
                _ => false,
            };
            let title = input["title"].as_str().unwrap_or("");
            if did_apply {
                (format!("Staged and applied as change #{} (applied hidden from players; the GM can show it and can undo it).{warn_text}", id.unwrap_or(0)), id, true, format!("Applied #{} ({title})", id.unwrap_or(0)))
            } else {
                let msg = if auto_apply { format!("Staged as draft change #{} but it could not be applied automatically; the GM reviews it.{warn_text}", id.unwrap_or(0)) } else { format!("Staged as draft change #{}. It is not applied; the GM reviews it.{warn_text}", id.unwrap_or(0)) };
                (msg, id, false, format!("Staged draft #{} ({title})", id.unwrap_or(0)))
            }
        }
        Err((_, message)) => (format!("The draft was refused: {message}"), None, false, format!("Refused: {message}")),
    }
}

fn agent_system(max_steps: i64) -> String {
    format!(
        "You are the nd-world World Workbench agent. You work for the game master on their campaign world, in at most {max_steps} steps. Each step you answer with ONE JSON object:\n\
         {{\"reasoning\": <what you know, what is missing, one or two sentences>, \"action\": <name>, \"args\": {{...}}, \"note\": \"why\"}}\n\
         Read tools (they only look things up): search_entities {{query}}, get_entity {{entity_id}}, search_facts {{query}}, list_quests {{query}}, get_rules {{}}, list_sessions {{query}}, search_project_sources {{query}}.\n\
         \"stage\" proposes a change for the GM to review; it never changes the world. args: {{kind: entity|quest|fact|rule|session|random_table, action: create|update, title, ref (the id when updating), payload: {{...the new row's fields...}}}}. {draft_shape}\n\
         \"finish\" ends the job: args {{answer}} — your findings or what you staged, citing evidence as [S1]/[E12] labels shown in the observations. Say plainly what is unknown; never invent canon the observations do not show.\n\
         {}\n\
         Look things up before staging, stage only what the goal asks for, and finish before you run out of steps.",
        super::tools::AGENT_TEXT,
        draft_shape = DRAFT_SHAPE_TEXT,
    )
}

/// `reasoning` comes first and is required: llama.cpp writes the required keys first, so a model that does not think on its own works in `reasoning` before it
/// picks the action (it is capped, so it cannot eat the step) (SM-02).
/// `ask` is offered only while the project allows questions and the job has rounds left (plan D3, AQ-09).
fn agent_schema(allow_ask: bool) -> Value {
    let mut names: Vec<&str> = READ_TOOLS.to_vec();
    names.extend(super::tools::WORK_TOOLS);
    names.extend(["stage", "stage_many", "finish", "make_stats"]);
    if allow_ask {
        names.push("ask");
    }
    json!({"type":"object","properties":{"reasoning":{"type":"string","maxLength":400},"action":{"type":"string","enum":names},"args":{"type":"object"},"note":{"type":"string"}},"required":["reasoning","action","args"]})
}

/// What the loop needs to carry on where it stopped, saved on the job (`result_json.state`) so closing the
/// page, or restarting the server, loses nothing.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct AgentState {
    pub messages: Vec<Value>,
    pub log: Vec<Value>,
    pub staged: Vec<i64>,
    pub applied: Vec<i64>,
    pub made: Vec<Value>,
    pub cites: Vec<Value>,
    pub seen: Vec<String>,
    pub source_labels: Vec<String>,
    pub step: i64,
    pub asks: i64,
}

const STATE_MESSAGE_CHARS: usize = 4000;
const STATE_TOTAL_CHARS: usize = 200_000;

impl AgentState {
    /// Capped on the way in: a long observation is shortened, and the oldest messages go first when the whole
    /// state would not fit a job row.
    fn to_value(&self) -> Value {
        let mut s = self.clone();
        for m in s.messages.iter_mut() {
            if let Some(t) = m.get("content").and_then(Value::as_str) {
                m["content"] = json!(clean(t, STATE_MESSAGE_CHARS));
            }
        }
        while serde_json::to_string(&s).map(|j| j.len()).unwrap_or(0) > STATE_TOTAL_CHARS && s.messages.len() > 2 {
            s.messages.remove(0);
        }
        serde_json::to_value(&s).unwrap_or(json!({}))
    }
}

/// Citation labels shared by a whole run: `[S1]` for a project source, `[E12]` for an entity, the same label every time the same thing is seen again.
#[derive(Default)]
struct Labels {
    cites: Vec<Value>,
    seen: HashSet<String>,
}
impl Labels {
    fn add(&mut self, label: String, cite: Value) {
        if self.seen.insert(label) {
            self.cites.push(cite);
        }
    }
}

/// Relabel the `search_project_sources` result so that each source keeps one `[S#]` across the whole run.
fn relabel_sources(result: &mut Value, source_labels: &mut Vec<String>, labels: &mut Labels) {
    for key in ["matches", "citations"] {
        let Some(list) = result.get_mut(key).and_then(Value::as_array_mut) else { continue };
        for item in list.iter_mut() {
            let sid = item.get("source_id").and_then(Value::as_i64).unwrap_or(0);
            // a built-in world item has no source row (id 0): it is told apart by what it is
            let ident = format!("{sid}:{}:{}", item["kind"].as_str().unwrap_or(""), item["ref"].as_str().unwrap_or(""));
            let n = match source_labels.iter().position(|x| *x == ident) {
                Some(i) => i + 1,
                None => {
                    source_labels.push(ident.clone());
                    source_labels.len()
                }
            };
            let label = format!("S{n}");
            if key == "matches" {
                item["citation"] = json!(label);
            } else {
                item["id"] = json!(label);
            }
            if key == "citations" {
                labels.add(label.clone(), json!({"id":label,"source_id":sid,"title":item["title"],"excerpt":item["excerpt"]}));
            }
        }
    }
}

async fn run_agent(cfg: Config, wid: i64, pid: i64, jid: i64, goal: String, max_steps: i64, lang: String, think: super::Think, resume: Option<AgentState>) {
    let mut log: Vec<Value> = resume.as_ref().map(|s| s.log.clone()).unwrap_or_default();
    let mut staged: Vec<i64> = resume.as_ref().map(|s| s.staged.clone()).unwrap_or_default();
    let mut made: Vec<Value> = resume.as_ref().map(|s| s.made.clone()).unwrap_or_default();
    let mut labels = Labels::default();
    if let Some(s) = resume.as_ref() {
        labels.cites = s.cites.clone();
        labels.seen = s.seen.iter().cloned().collect();
    }
    let mut source_labels: Vec<String> = resume.as_ref().map(|s| s.source_labels.clone()).unwrap_or_default();
    let mut answer = String::new();
    let mut failure = String::new();
    let mut asks = resume.as_ref().map(|s| s.asks).unwrap_or(0);

    let setup = {
        let Some(db) = writes::open(&cfg) else { return };
        let b = crate::ai::backend(&db);
        let notes: String = db.query_row("SELECT COALESCE(notes,'') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
        (b, notes, super::settings::project_ask(&db, wid, pid))
    };
    let (Some(backend), notes, ask_cfg) = setup else {
        if let Some(db) = writes::open(&cfg) {
            job_finish(&db, jid, "failed", &json!({"ok":false,"log":[]}), "The AI backend is not configured (Settings > System)");
        }
        return;
    };
    let (model, _) = crate::ai::resolve_model(&backend, "").await;
    let auto_apply = match writes::open(&cfg) { Some(db) => write_policy(&db, wid, pid) == "auto_apply", None => false };
    let mut applied: Vec<i64> = resume.as_ref().map(|s| s.applied.clone()).unwrap_or_default();
    let allow_ask = ask_cfg.mode != "never" && asks < ask_cfg.max_asks;
    let system = format!("{}{}{}{}{lang}", agent_system(max_steps),
        if think.name() != "low" { "" } else { " Method: in `reasoning`, first work through the step: what you know so far from the observations, what is still missing, and why this action is the right next one; check anything you are about to stage or claim against what you have actually read." },
        if auto_apply { " IMPORTANT: this project auto-applies: every draft you stage is written into the world at once (the GM can undo it afterwards), so stage only what the goal asks for, once, and correctly." } else { "" },
        // the agent can pause and ask, but only for a choice that truly belongs to the GM
        if allow_ask { " You may also stop and ASK the GM: {\"action\":\"ask\",\"args\":{\"preface\":\"one line\",\"questions\":[{\"id\":\"tier\",\"question\":\"…\",\"options\":[{\"label\":\"…\",\"description\":\"…\"}]}]}} — 2 to 4 options each, at most 4 questions. Use it only for a choice only the GM can make (which tier, which tone, which of two things the world leaves open), never for permission, never twice for the same thing, and never when the evidence already answers it." } else { "" });
    // (WB-14) the facts a new entity must fit: kinds, template fields, names in use, tags (small: the agent's context also holds every observation)
    let system = match writes::open(&cfg) {
        Some(db) => {
            let hint = super::create_ctx::kind_hint_of(&db, wid, &goal).unwrap_or_default();
            format!("{system}\n\n{}{}", super::create_ctx::brief(&db, wid, pid, &hint, &goal, AGENT_BRIEF_TOKENS), super::settings::prefs_text(&super::settings::project_prefs(&db, wid, pid)))
        }
        None => system,
    };
    let mut messages: Vec<Value> = match resume.as_ref() {
        Some(s) if !s.messages.is_empty() => s.messages.clone(),
        _ => vec![json!({"role":"user","content":format!("Goal: {goal}\n\nProject notes: {}", if notes.trim().is_empty() { "(none)".to_string() } else { clean(&notes, 2000) })})],
    };
    let schema = agent_schema(ask_cfg.mode != "never" && asks < ask_cfg.max_asks);

    let start_step = resume.as_ref().map(|s| s.step).unwrap_or(0);
    let mut steps_done = start_step;
    for step in (start_step + 1)..=max_steps {
        if !after_chat(&cfg, jid).await {
            return; // cancelled from the Workbench (the cancel route has already set the status)
        }
        let reply = super::think::deliberate(&backend, &model, &system, &messages, &think, Some(&schema)).await;
        steps_done = step;
        messages.push(json!({"role":"assistant","content":clean(&reply, 4000)}));
        let Some(call) = json_in(&reply).filter(Value::is_object) else {
            if reply.starts_with("[AI unavailable") || reply.starts_with("[AI error") {
                failure = reply;
                break;
            }
            log.push(json!({"step":step,"action":"invalid","summary":"The reply was not a JSON object"}));
            messages.push(json!({"role":"user","content":"That was not one JSON object. Answer with {\"action\":..., \"args\":{...}}."}));
            continue;
        };
        let action = call.get("action").and_then(Value::as_str).unwrap_or("").to_string();
        let args = call.get("args").cloned().filter(Value::is_object).unwrap_or(json!({}));
        let observation: String;
        if action == "finish" {
            answer = args.get("answer").and_then(Value::as_str).or_else(|| call.get("note").and_then(Value::as_str)).unwrap_or("").trim().to_string();
            log.push(json!({"step":step,"action":"finish","summary":clean(&answer,200)}));
            break;
        } else if action == "stage" {
            let Some(db) = writes::open(&cfg) else { return };
            let mut input = args.clone();
            if input.get("operation_id").and_then(Value::as_str).unwrap_or("").is_empty() {
                input["operation_id"] = json!(format!("agent-{jid}-{step}"));
            }
            if input.get("title").and_then(Value::as_str).unwrap_or("").is_empty() {
                input["title"] = json!(format!("Agent draft (job {jid})"));
            }
            let (obs, id, did_apply, summary) = stage_one(&db, wid, pid, &input, auto_apply);
            if let Some(id) = id {
                staged.push(id);
                if did_apply { applied.push(id); }
            }
            log.push(json!({"step":step,"action":"stage","summary":summary}));
            observation = obs;
        } else if action == "stage_many" {
            // (WB-14) up to MAX_STAGE_MANY drafts in one step: one observation line each, warnings included
            let Some(db) = writes::open(&cfg) else { return };
            let list: Vec<Value> = args.get("drafts").or_else(|| args.get("entities")).or_else(|| args.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
            if list.is_empty() {
                log.push(json!({"step":step,"action":"stage_many","summary":"no drafts"}));
                observation = "\"stage_many\" needs args {drafts: [ {kind, action, title, payload} ... ]} with 1 to 10 drafts.".to_string();
            } else {
                let mut lines: Vec<String> = Vec::new();
                let (mut ok, mut refused) = (0, 0);
                for (k, d) in list.iter().enumerate() {
                    if k >= MAX_STAGE_MANY {
                        lines.push(format!("{}. Not staged: at most {MAX_STAGE_MANY} drafts per stage_many; send the rest in another step.", k + 1));
                        refused += 1;
                        continue;
                    }
                    let mut input = d.clone();
                    // a bare entity object (name, kind, body ...) is an entity draft
                    if !input.get("payload").is_some_and(Value::is_object) {
                        if input.is_object() { input = json!({"kind": "entity", "action": "create", "payload": d}); } else { lines.push(format!("{}. Not staged: not an object.", k + 1)); refused += 1; continue; }
                    }
                    if input.get("kind").and_then(Value::as_str).unwrap_or("").is_empty() { input["kind"] = json!("entity"); }
                    input["operation_id"] = json!(format!("agent-{jid}-{step}-{}", k + 1));
                    if input.get("title").and_then(Value::as_str).unwrap_or("").is_empty() {
                        input["title"] = json!(input["payload"].get("name").or_else(|| input["payload"].get("title")).and_then(Value::as_str).map(|n| format!("Create {n}")).unwrap_or_else(|| format!("Agent draft (job {jid})")));
                    }
                    let (obs, id, did_apply, _) = stage_one(&db, wid, pid, &input, auto_apply);
                    if let Some(id) = id {
                        staged.push(id);
                        if did_apply { applied.push(id); }
                        ok += 1;
                    } else { refused += 1; }
                    lines.push(format!("{}. {}", k + 1, clean(&obs, 400)));
                }
                log.push(json!({"step":step,"action":"stage_many","summary":format!("Staged {ok} draft(s), {refused} not staged")}));
                observation = lines.join("\n");
            }
        } else if action == "make_stats" {
            // one build, waited for here, staged in THIS project's Drafts & Changes — never applied (D7, OD-2)
            let eid = args.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
            if eid <= 0 {
                log.push(json!({"step":step,"action":"make_stats","summary":"no entity_id"}));
                observation = "\"make_stats\" needs args {entity_id}, the id of an entity of this world.".to_string();
            } else {
                match crate::ai_stats::run::build_and_stage(&cfg, wid, pid, eid, &args).await {
                    Ok((cid, label)) => {
                        staged.push(cid);
                        log.push(json!({"step":step,"action":"make_stats","summary":format!("Staged stats draft #{cid} ({label})")}));
                        observation = format!("Staged statistics draft #{cid} for entity {eid} (“{label}”). It is a draft: the GM reads the diff and applies it, or discards it. Do not write the numbers yourself.");
                    }
                    Err((e, _rid)) => {
                        log.push(json!({"step":step,"action":"make_stats","summary":format!("Failed: {}", clean(&e, 160))}));
                        observation = format!("The statistics could not be made: {}.", clean(&e, 200));
                    }
                }
            }
        } else if READ_TOOLS.contains(&action.as_str()) {
            let Some(db) = writes::open(&cfg) else { return };
            let mut result = run_read_tool(&db, wid, pid, &action, &args);
            if action == "search_project_sources" {
                relabel_sources(&mut result, &mut source_labels, &mut labels);
            }
            if action == "get_entity" {
                if let Some(e) = result.get("entity") {
                    let label = format!("E{}", e["id"].as_i64().unwrap_or(0));
                    labels.add(label.clone(), json!({"id":label,"entity_id":e["id"],"title":e["name"],"excerpt":clean(e["summary"].as_str().unwrap_or(""),300)}));
                    result["label"] = json!(label);
                }
            }
            let text = nd_render::py_dumps_compact(&result);
            log.push(json!({"step":step,"action":action,"args":args,"summary":clean(&text,160)}));
            observation = clean(&text, OBSERVATION_CHARS);
        } else if super::tools::WORK_TOOLS.contains(&action.as_str()) {
            let Some(db) = writes::open(&cfg) else { return };
            let result = super::tools::run(&cfg, &db, wid, pid, &action, &args, "agent", jid);
            let mut entry = json!({"step":step,"action":action,"args":clean(&nd_render::py_dumps_compact(&args),300),"summary":super::tools::summarize(&action, &result)});
            if action == "create_file" && result["ok"] == json!(true) {
                made.push(result["file"].clone());
                entry["file"] = result["file"].clone();
            }
            if action == "run_script" {
                // the script and what it printed, for the collapsed block in the job log
                entry["script"] = json!({"code": clean(args.get("code").and_then(Value::as_str).unwrap_or(""), 4000), "output": clean(result["output"].as_str().unwrap_or(""), 4000), "ok": result["ok"], "error": result["error"]});
            }
            log.push(entry);
            observation = clean(&nd_render::py_dumps_compact(&result), OBSERVATION_CHARS);
        } else if action == "ask" {
            // the agent stops and asks the GM, exactly like a chat turn: the job waits, its state is saved on
            // the job row, and answering resumes the same loop at the next step
            let raw = args.get("ask").cloned().filter(|v| v.is_object()).unwrap_or(args.clone());
            match super::ask::normalize(&raw) {
                Err(e) => {
                    log.push(json!({"step":step,"action":"ask","summary":format!("Not a valid question set: {}", clean(&e, 120))}));
                    observation = format!("That ask was not valid: {e}. Ask with {{\"questions\":[{{\"id\":\"…\",\"question\":\"…\",\"options\":[{{\"label\":\"…\"}}]}}]}} (2 to 4 options each, at most 4 questions), or decide yourself and state the assumption.");
                }
                Ok(a) => {
                    let earlier: Vec<super::ask::Ask> = writes::open(&cfg).map(|db| db.prepare("SELECT questions_json FROM ai_asks WHERE job_id=?1 AND status IN ('answered','skipped')").and_then(|mut s| s.query_map(params![jid], |r| r.get::<_, String>(0)).map(|it| it.flatten().filter_map(|j| serde_json::from_str::<Value>(&j).ok()).filter_map(|v| super::ask::Ask::from_value(&v)).collect::<Vec<_>>())).unwrap_or_default()).unwrap_or_default();
                    let (kept, dropped) = super::ask::dedupe(a, &earlier);
                    // the same rules as a chat turn (WB-12/WB-19/WB-31): a choice the GM already remembered, a yes/no or wrong-script question, and one the world's own
                    // text answers are not asked; the options that are left are grounded in the world's names
                    let mut kept = kept;
                    let (mut by_prefs, mut by_world) = (0usize, 0usize);
                    if !kept.questions.is_empty() {
                        let Some(db) = writes::open(&cfg) else { return };
                        let prefs = super::settings::project_prefs(&db, wid, pid);
                        let n0 = kept.questions.len();
                        kept = super::ask::drop_decided(kept, &prefs).0;
                        by_prefs = n0 - kept.questions.len();
                        let _ = super::ask::quality(&mut kept, &goal);
                        let n1 = kept.questions.len();
                        kept = super::ask::answered_by_world(&db, wid, kept);
                        by_world = n1 - kept.questions.len();
                        super::ask::ground_options(&db, wid, &mut kept);
                    }
                    if kept.questions.is_empty() {
                        let (what, tell) = if by_prefs + by_world > 0 && dropped == 0 {
                            ("Answered already", format!("The GM's saved choices ({by_prefs}) and the world's own text ({by_world}) already answer those questions. Do not ask them again: use the world's text and the saved choices, state any assumption, and carry on."))
                        } else {
                            ("Already asked", format!("You already asked that ({dropped} duplicate question(s)). Decide yourself, state the assumption, and carry on."))
                        };
                        log.push(json!({"step":step,"action":"ask","summary":what}));
                        observation = tell;
                    } else {
                        let Some(db) = writes::open(&cfg) else { return };
                        let now = now_secs();
                        let _ = db.execute("INSERT INTO ai_asks (world_id, origin, project_id, job_id, round, status, preface, questions_json, created_at) VALUES (?1,'job',?2,?3,?4,'waiting',?5,?6,?7)", params![wid, pid, jid, asks + 1, args.get("preface").and_then(Value::as_str).unwrap_or(""), kept.to_value().to_string(), now]);
                        let aid = db.last_insert_rowid();
                        let state = AgentState { messages: messages.clone(), log: log.clone(), staged: staged.clone(), applied: applied.clone(), made: made.clone(), cites: labels.cites.clone(), seen: labels.seen.iter().cloned().collect(), source_labels: source_labels.clone(), step, asks: asks + 1 };
                        let result = json!({"goal":clean(&goal,500),"done":step,"total":max_steps,"think":think.label(),"think_state":think.to_value(),"lang":lang.clone(),"staged":staged,"applied":applied,"files":made,"log":log,"ask_id":aid,"state":state.to_value()});
                        let _ = db.execute("UPDATE ai_project_jobs SET status='waiting', result_json=?1 WHERE id=?2 AND status='running'", params![result.to_string(), jid]);
                        return;
                    }
                }
            }
        } else {
            log.push(json!({"step":step,"action":"refused","summary":format!("Unknown action \"{}\"", clean(&action,60))}));
            observation = format!("\"{}\" is not a tool. Use one of: {}, {}, stage, finish.", clean(&action, 60), READ_TOOLS.join(", "), super::tools::WORK_TOOLS.join(", "));
        }
        messages.push(json!({"role":"user","content":format!("Observation (step {step} of {max_steps}):\n{observation}")}));
        if let Some(db) = writes::open(&cfg) {
            let state = AgentState { messages: messages.clone(), log: log.clone(), staged: staged.clone(), applied: applied.clone(), made: made.clone(), cites: labels.cites.clone(), seen: labels.seen.iter().cloned().collect(), source_labels: source_labels.clone(), step, asks };
            job_progress(&db, jid, &json!({"goal":clean(&goal,500),"done":step,"total":max_steps,"think":think.label(),"staged":staged,"applied":applied,"files":made,"log":log,"state":state.to_value()}));
        }
    }

    let Some(db) = writes::open(&cfg) else { return };
    if job_status(&db, jid) != "running" {
        return;
    }
    if !failure.is_empty() {
        job_finish(&db, jid, "failed", &json!({"goal":clean(&goal,500),"done":steps_done,"total":max_steps,"think":think.label(),"staged":staged,"log":log}), &failure);
        return;
    }
    let finished = !answer.is_empty();
    if !finished {
        answer = "The agent stopped at its step limit without a final answer.".into();
    }
    let pending: Vec<i64> = staged.iter().copied().filter(|id| !applied.contains(id)).collect();
    let mut staged_note = String::new();
    if !applied.is_empty() {
        staged_note.push_str(&format!("\n\nApplied to the world automatically (this project auto-applies; undo them in Drafts & Changes): {}", applied.iter().map(|id| format!("change #{id}")).collect::<Vec<_>>().join(", ")));
    }
    if !pending.is_empty() {
        staged_note.push_str(&format!("\n\nStaged for your review (nothing is applied): {}", pending.iter().map(|id| format!("change #{id}")).collect::<Vec<_>>().join(", ")));
    }
    if !made.is_empty() {
        staged_note.push_str(&format!("\n\nFiles made (download them in Reports): {}", made.iter().map(|f| f["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(", ")));
    }
    let body = format!("{answer}{staged_note}");
    let artifact = insert_artifact(&db, wid, pid, "agent_report", &format!("Agent: {}", clean(&goal, 80)), &body, &Value::Array(labels.cites.clone()));
    let result = json!({"ok":true,"goal":clean(&goal,500),"done":steps_done,"total":max_steps,"think":think.label(),"finished":finished,"staged":staged,"applied":applied,"files":made,"artifact_id":artifact,"citations":labels.cites,"log":log});
    job_finish(&db, jid, if finished { "completed" } else { "incomplete" }, &result, "");
}

// ── the deep continuity audit ───────────────────────────────────────────────────────────────────────────────────────

/// Ids a JSON list of links holds: bare numbers, or objects with `entity_id` / `id` (an object marked `pc` or `kind: "pc"` is a player character, not an entity).
fn linked_entity_ids(text: &str) -> Vec<i64> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else { return vec![] };
    items
        .iter()
        .filter_map(|v| match v {
            Value::Number(n) => n.as_i64(),
            Value::Object(o) => {
                let kind = o.get("kind").and_then(Value::as_str).unwrap_or("entity");
                if kind != "entity" || o.contains_key("pc_id") {
                    return None;
                }
                o.get("entity_id").or_else(|| o.get("id")).and_then(Value::as_i64)
            }
            _ => None,
        })
        .collect()
}

/// References that point at nothing: entity links to a missing entity, sessions' NPC lists and quests' linked entities naming a missing entity id.
pub(super) fn dangling_references(db: &Connection, wid: i64) -> Vec<Value> {
    let mut findings = Vec::new();
    let exists = |id: i64| -> bool { db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |_| Ok(())).is_ok() };
    // entity_links has no world column: a link is this world's when one of its ends is one of this world's entities
    if let Ok(mut st) = db.prepare(
        "SELECT l.source_id, l.target_id, s.name, t.name FROM entity_links l
         LEFT JOIN entities s ON s.id=l.source_id LEFT JOIN entities t ON t.id=l.target_id
         WHERE (s.world_id=?1 AND t.id IS NULL) OR (t.world_id=?1 AND s.id IS NULL) LIMIT 200",
    ) {
        let rows = st
            .query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default();
        for (src, dst, sname, tname) in rows {
            let (live, live_id, missing) = match (sname, tname) {
                (Some(n), None) => (n, src, dst),
                (None, Some(n)) => (n, dst, src),
                _ => continue,
            };
            findings.push(json!({"severity":"medium","kind":"dangling_reference","source":"rules",
                "title":format!("{live} is linked to an entity that no longer exists (#{missing})"),
                "detail":format!("The entity link between #{src} and #{dst} points at a deleted entity, so the link shows nothing on {live}'s page."),
                "entity_id":live_id,"missing_entity_id":missing,"suggested_repair":"Remove the link, or recreate the missing entity"}));
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id, title, COALESCE(npcs_json,'[]') FROM game_sessions WHERE world_id=?1") {
        let rows = st
            .query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default();
        for (id, title, npcs) in rows {
            for missing in linked_entity_ids(&npcs).into_iter().filter(|i| !exists(*i)) {
                findings.push(json!({"severity":"medium","kind":"dangling_reference","source":"rules",
                    "title":format!("Session \"{title}\" lists an NPC that no longer exists (#{missing})"),
                    "detail":"The session's NPC list names an entity id that is not in this world.",
                    "session_id":id,"missing_entity_id":missing,"suggested_repair":"Remove the NPC from the session, or recreate the entity"}));
            }
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id, title, COALESCE(linked_entities_json,'[]') FROM quests WHERE world_id=?1") {
        let rows = st
            .query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default();
        for (id, title, links) in rows {
            for missing in linked_entity_ids(&links).into_iter().filter(|i| !exists(*i)) {
                findings.push(json!({"severity":"medium","kind":"dangling_reference","source":"rules",
                    "title":format!("Quest \"{title}\" links an entity that no longer exists (#{missing})"),
                    "detail":"The quest's linked entities name an entity id that is not in this world.",
                    "quest_id":id,"missing_entity_id":missing,"suggested_repair":"Remove the link, or recreate the entity"}));
            }
        }
    }
    findings
}

/// The world's text as labelled lines (`[E12 Name] ...`), cut into pieces of about `size` characters for the model to read one at a time.
fn world_pieces(db: &Connection, wid: i64, size: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut push = |label: String, text: String| {
        let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() {
            lines.push(format!("[{label}] {}", clean(&t, 900)));
        }
    };
    // the Campaign Summary is AI output and is not read back as a source
    if let Ok(mut st) = db.prepare(&format!("SELECT id, name, kind, COALESCE(summary,''), COALESCE(body,'') FROM entities WHERE world_id=?1 AND {} ORDER BY kind, name", crate::campaign_summary::NOT_SUMMARY_SQL)) {
        for (id, name, kind, sum, body) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            push(format!("E{id} {name} ({kind})"), format!("{sum} {body}"));
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id, content FROM facts WHERE world_id=?1 ORDER BY id") {
        for (id, content) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            push(format!("F{id} fact"), content);
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id, title, COALESCE(summary,''), COALESCE(body,'') FROM quests WHERE world_id=?1 ORDER BY id") {
        for (id, title, sum, body) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            push(format!("Q{id} quest {title}"), format!("{sum} {body}"));
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id, session_num, title, COALESCE(summary,'') FROM game_sessions WHERE world_id=?1 ORDER BY session_num, id") {
        for (id, num, title, sum) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            push(format!("G{id} session {num} {title}"), sum);
        }
    }
    let mut pieces = Vec::new();
    let mut cur = String::new();
    for l in lines {
        if !cur.is_empty() && cur.chars().count() + l.chars().count() + 1 > size {
            pieces.push(std::mem::take(&mut cur));
        }
        cur.push_str(&l);
        cur.push('\n');
    }
    if !cur.is_empty() {
        pieces.push(cur);
    }
    pieces
}

fn audit_schema() -> Value {
    json!({"type":"object","properties":{"reasoning":{"type":"string","maxLength":600},"findings":{"type":"array","items":{"type":"object","properties":{
        "severity":{"type":"string","enum":["high","medium","low"]},
        "kind":{"type":"string","enum":["timeline","faction","rules","continuity"]},
        "title":{"type":"string"},"detail":{"type":"string"},
        "quote_a":{"type":"string"},"quote_b":{"type":"string"},
        "refs":{"type":"array","items":{"type":"string"}}
    },"required":["severity","kind","title","quote_a"]}}},"required":["reasoning","findings"]})
}

/// Pieces scanned at most per run (each is one model call); the result says when the world was bigger than that.
const MAX_PIECES: usize = 12;

/// Start the deep audit job. Returns the job id.
pub(super) fn start_deep_audit(cfg: &Config, db: &Connection, wid: i64, pid: i64, lang: String, think: super::Think) -> Option<i64> {
    let jid = insert_job(db, wid, pid, "deep_audit", &json!([{"step":"references","detail":"Check links and lists for missing entities"},{"step":"scan","detail":"Read the world in pieces for contradictions"},{"step":"report","detail":"Rank the findings into an audit artifact"}]), &json!({"done":0,"total":0,"phase":"references"}))?;
    let cfg = cfg.clone();
    tokio::runtime::Handle::try_current().ok()?.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_deep_audit(cfg, wid, pid, jid, lang, think)).await });
    Some(jid)
}

fn severity_rank(v: &Value) -> i32 {
    match v["severity"].as_str() {
        Some("high") => 3,
        Some("medium") => 2,
        _ => 1,
    }
}

async fn run_deep_audit(cfg: Config, wid: i64, pid: i64, jid: i64, lang: String, think: super::Think) {
    let (mut findings, pieces, backend) = {
        let Some(db) = writes::open(&cfg) else { return };
        let mut f = audit_findings(&db, wid);
        f.extend(dangling_references(&db, wid));
        (f, world_pieces(&db, wid, 5000), crate::ai::backend(&db))
    };
    let deterministic = findings.len();
    let total_pieces = pieces.len();
    let scan: Vec<String> = pieces.into_iter().take(MAX_PIECES).collect();
    let mut model_findings = 0usize;
    let mut scanned = 0usize;
    let mut model_note = String::new();
    match backend {
        None => model_note = "Model scan skipped: the AI backend is not configured (Settings > System).".into(),
        Some(b) if scan.is_empty() => {
            let _ = b;
            model_note = "Model scan skipped: the world has no text yet.".into();
        }
        Some(b) => {
            let (model, _) = crate::ai::resolve_model(&b, "").await;
            let system = format!("{}{}{lang}", "You are a continuity editor for a tabletop campaign world. You are given a piece of the world's text as lines like `[E12 Name (kind)] text`. Find places where the text CONTRADICTS itself: timeline (dates, order of events, ages), faction (who leads, who allies with whom, membership) and rules (a mechanic stated two ways). Report only real contradictions you can quote: `quote_a` and `quote_b` must be copied word for word from the text, `refs` are the bracket labels they come from. Do not report gaps, style, or things merely unmentioned. If there are none, answer {\"findings\": []}. `quote_a` / `quote_b` stay word for word as in the text.",
                if think.name() != "low" { "" } else { " Method: in `reasoning`, first go through the text, list the statements that could clash and check each pair; only then fill `findings`." });
            let schema = audit_schema();
            for (i, piece) in scan.iter().enumerate() {
                if !after_chat(&cfg, jid).await {
                    return; // cancelled
                }
                {
                    let Some(db) = writes::open(&cfg) else { return };
                    job_progress(&db, jid, &json!({"phase":"scan","done":i,"total":scan.len(),"pieces_in_world":total_pieces,"findings":findings.len()}));
                }
                let reply = super::think::deliberate_low(&b, &model, &system, &[json!({"role":"user","content":piece})], &think, Some(&schema)).await;
                scanned += 1;
                if reply.starts_with("[AI unavailable") || reply.starts_with("[AI error") {
                    model_note = format!("Model scan stopped: {}", clean(&reply, 200));
                    break;
                }
                let lower = piece.to_lowercase();
                let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
                let lower_norm = norm(&lower);
                for f in json_in(&reply).and_then(|v| v.get("findings").cloned()).and_then(|v| v.as_array().cloned()).unwrap_or_default() {
                    let title = f.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    let qa = f.get("quote_a").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    let qb = f.get("quote_b").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    // a finding must quote the text: a quote that is not in the piece is a hallucination and is dropped
                    if title.is_empty() || qa.is_empty() || !lower_norm.contains(&norm(&qa)) || (!qb.is_empty() && !lower_norm.contains(&norm(&qb))) {
                        continue;
                    }
                    let severity = match f.get("severity").and_then(Value::as_str) { Some("high") => "high", Some("low") => "low", _ => "medium" };
                    let kind = match f.get("kind").and_then(Value::as_str) { Some(k @ ("timeline" | "faction" | "rules")) => k, _ => "continuity" };
                    let quotes: Vec<String> = [qa, qb].into_iter().filter(|q| !q.is_empty()).collect();
                    findings.push(json!({"severity":severity,"kind":format!("contradiction_{kind}"),"source":"model","verified":false,
                        "title":clean(&title,200),"detail":clean(f.get("detail").and_then(Value::as_str).unwrap_or(""),800),
                        "quotes":quotes,
                        "refs":f.get("refs").cloned().unwrap_or(json!([])),
                        "suggested_repair":"Decide which statement is canon, then edit the other (nothing is changed automatically)"}));
                    model_findings += 1;
                }
            }
        }
    }
    // rules findings first within a severity (they are checked facts), then the model's (read by a model, to be checked by the GM)
    findings.sort_by(|a, b| severity_rank(b).cmp(&severity_rank(a)).then_with(|| (a["source"] == "model").cmp(&(b["source"] == "model"))));
    let Some(db) = writes::open(&cfg) else { return };
    if job_status(&db, jid) != "running" {
        return;
    }
    let artifact = insert_artifact(&db, wid, pid, "audit", "Deep continuity audit", &nd_render::py_dumps_compact(&Value::Array(findings.clone())), &json!([]));
    let result = json!({"ok":true,"phase":"done","done":scanned,"total":scan.len(),"pieces_in_world":total_pieces,
        "pieces_scanned":scanned,"truncated":total_pieces > scan.len(),
        "findings":findings.len(),"rule_findings":deterministic,"model_findings":model_findings,
        "model_note":model_note,"artifact_id":artifact,"applied":false});
    job_finish(&db, jid, "completed", &result, "");
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_and_audit_schemas_make_the_model_reason_before_it_decides() {
        for (schema, max, next) in [(agent_schema(true), 400, "action"), (agent_schema(false), 400, "action"), (audit_schema(), 600, "findings")] {
            crate::schema_check::assert_schema_compiles(&schema);
            assert_eq!(schema["properties"].as_object().unwrap().keys().next().unwrap(), "reasoning");
            assert_eq!(schema["required"][0], "reasoning");
            assert_eq!(schema["required"][1], next);
            assert_eq!(schema["properties"]["reasoning"]["maxLength"], max);
        }
    }

    use super::*;

    #[test]
    fn world_pieces_skip_the_campaign_summary() {
        let db = Connection::open_in_memory().unwrap();
        db.execute("CREATE TABLE entities (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, kind TEXT, summary TEXT, body TEXT, tags TEXT)", []).unwrap();
        for (id, name, tags) in [(1, "Salt Guild", "lore"), (2, "Summary A", "lore, campaign-summary"), (3, "Summary B", "lore,campaign-summary"), (4, "Summary C", "Campaign-Summary")] {
            db.execute("INSERT INTO entities VALUES (?1, 1, ?2, 'note', 's', 'b', ?3)", rusqlite::params![id, name, tags]).unwrap();
        }
        let text = world_pieces(&db, 1, 100_000).join("\n");
        assert!(text.contains("Salt Guild"), "{text}");
        for id in [2, 3, 4] {
            assert!(!text.contains(&format!("[E{id} ")), "{text}");
        }
    }
}
